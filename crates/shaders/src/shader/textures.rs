//! Sprite shader texture slot types, limits, descriptor checks and runtime binding setter.

use efeengine_core::prelude::TextureHandle;

use super::abi::ShaderBinding;
use super::registry::ShaderRegistry;
use super::types::{ShaderDesc, ShaderError, ShaderId, ShaderKind, ShaderStatus};

/// Maximum number of texture slots (`tex0`..`tex3`) available to a sprite shader.
pub const MAX_SPRITE_TEXTURES: usize = 4;

/// Maximum width or height (in pixels) of a mod sprite shader PNG texture.
pub const MAX_SPRITE_TEXTURE_DIM: u32 = 1024;

/// Maximum decoded RGBA8 bytes across all unique sprite shader PNGs of one mod (4 MiB).
pub const MAX_SPRITE_TEXTURE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum compressed size of a single sprite shader PNG file and of all unique PNGs of one mod
/// (5 MiB: leaves headroom for an incompressible 1024x1024 RGBA noise PNG plus headers/chunks).
pub const MAX_SPRITE_TEXTURE_FILE_BYTES: usize = 5 * 1024 * 1024;

/// Sampling filter mode for a sprite shader texture slot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SpriteFilter {
    /// Nearest-neighbour filtering (crisp texels).
    #[default]
    Nearest,
    /// Bilinear filtering (smooth interpolation).
    Linear,
}

/// Address wrap mode for a sprite shader texture slot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SpriteWrap {
    /// Clamp coordinates outside `0..1` to edge texels.
    #[default]
    Clamp,
    /// Tile coordinates outside `0..1`.
    Repeat,
}

/// Declaration of one sprite shader texture slot (group 2 bindings `2 * slot` and `2 * slot + 1`).
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct SpriteTextureDesc {
    /// Optional mod asset path under `shaders/*.png`. `None` leaves the slot white until bound at
    /// run time via [`ShaderRegistry::set_texture`] or `engine.shader.set_texture`.
    pub path: Option<String>,
    /// Filtering mode of this slot's sampler (defaults to [`SpriteFilter::Nearest`]).
    pub filter: SpriteFilter,
    /// Wrap mode of this slot's sampler (defaults to [`SpriteWrap::Clamp`]).
    pub wrap: SpriteWrap,
}

/// Validate [`ShaderDesc::textures`] and return the fixed sampler configuration array.
pub(super) fn check_descriptor_textures(desc: &ShaderDesc) -> Result<[(SpriteFilter, SpriteWrap); MAX_SPRITE_TEXTURES], ShaderError> {
    if !matches!(desc.kind, ShaderKind::Sprite { .. }) && !desc.textures.is_empty() {
        return Err(ShaderError::abi("only sprite shaders may declare texture slots"));
    }
    if desc.textures.len() > MAX_SPRITE_TEXTURES {
        return Err(ShaderError::Limit {
            what: "sprite texture slots",
            value: desc.textures.len() as u64,
            limit: MAX_SPRITE_TEXTURES as u64,
        });
    }
    let mut modes = [(SpriteFilter::Nearest, SpriteWrap::Clamp); MAX_SPRITE_TEXTURES];
    for (slot, tex) in desc.textures.iter().enumerate() {
        modes[slot] = (tex.filter, tex.wrap);
    }
    Ok(modes)
}

/// Check that every group 2 binding in a sprite shader refers to a declared texture slot and
/// return the bitmask of used slots (`bit i` = slot `i`).
///
/// Declared slots that the shader does not bind are allowed so shaders can keep a slot declaration
/// while iterating or after dead-code stripping.
pub(super) fn check_sprite_texture_bindings(
    kind: ShaderKind,
    bindings: &[ShaderBinding],
    declared_count: usize,
) -> Result<u8, ShaderError> {
    if !matches!(kind, ShaderKind::Sprite { .. }) {
        return Ok(0);
    }
    let mut mask = 0u8;
    for b in bindings {
        if b.group != 2 {
            continue;
        }
        let slot = (b.binding / 2) as usize;
        if slot >= declared_count {
            return Err(ShaderError::abi(format!(
                "sprite shader uses texture slot {slot} (@group(2) @binding({})) which is not declared in `textures`",
                b.binding
            )));
        }
        mask |= 1u8 << slot;
    }
    Ok(mask)
}

impl ShaderRegistry {
    /// Bind `texture` to sprite shader texture `slot` (`0..textures.len()`).
    ///
    /// [`TextureHandle::NONE`] clears the slot back to the 1x1 white fallback. A missing shader
    /// returns [`ShaderStatus::Unknown`]; a non-sprite shader or out-of-range slot returns
    /// [`ShaderStatus::BadArgument`] leaving the previous binding untouched; a shader without
    /// `shader.textures` permission returns [`ShaderStatus::Denied`] leaving the previous binding
    /// untouched.
    pub fn set_texture(&self, id: ShaderId, slot: u32, texture: TextureHandle) -> ShaderStatus {
        let mut state = self.lock();
        let Some(entry) = state.entries.get_mut(&id) else {
            return ShaderStatus::Unknown;
        };
        if !matches!(entry.kind, ShaderKind::Sprite { .. }) {
            return ShaderStatus::BadArgument;
        }
        let idx = slot as usize;
        if idx >= entry.texture_count {
            return ShaderStatus::BadArgument;
        }
        if !entry.granted.textures {
            return ShaderStatus::Denied;
        }
        entry.textures[idx] = texture;
        entry.status
    }
}
