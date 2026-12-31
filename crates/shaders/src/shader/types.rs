//! Shared types for shader validation, frames and the registry (design sections 2, 5 and 7).

use std::fmt;
use std::sync::Arc;

use efeengine_core::bytemuck::{Pod, Zeroable};
use efeengine_core::scripting::ModuleId;

use super::textures::SpriteTextureDesc;

/// Maximum number of `vec4<f32>` slots in [`ShaderParams`].
pub const MAX_PARAM_SLOTS: usize = 16;

/// Maximum byte length of a formatted [`ShaderError`] message.
pub const MAX_ERROR_BYTES: usize = 512;

/// Maximum byte length of a shader or stable owner name.
pub const MAX_NAME_BYTES: usize = 128;

/// Maximum number of unread denial reports queued in the registry.
pub const MAX_QUEUED_REPORTS: usize = 256;

/// Maximum enabled sprite shaders per owner (applies to both plugin and mod owners).
pub const MAX_OWNER_ACTIVE_SPRITES: usize = 4;

/// Maximum enabled sprite shaders globally across all owners.
pub const MAX_GLOBAL_ACTIVE_SPRITES: usize = 32;

/// Maximum accepted sprite quad submissions per owner per frame (applies to both plugin and mod owners).
pub const MAX_OWNER_SPRITE_QUADS: usize = 512;

/// Maximum accepted sprite quad submissions globally per frame across all owners.
pub const MAX_GLOBAL_SPRITE_QUADS: usize = 4_096;

/// Monotonic shader registration identifier; never reused within a registry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ShaderId(pub(crate) u64);

impl ShaderId {
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ShaderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Owner of a registered shader. Mod owners carry both module id and load generation so a reload
/// never collides with stale registrations or late GPU completions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum ShaderOwner {
    Plugin(&'static str),
    Mod { module: ModuleId, generation: u64 },
}

impl fmt::Display for ShaderOwner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShaderOwner::Plugin(name) => write!(f, "plugin:{name}"),
            ShaderOwner::Mod { module, generation } => write!(f, "mod:{}:gen{generation}", module.0),
        }
    }
}

/// Pipeline stages reflected from a shader module or granted to a mod.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct Stages {
    pub vertex: bool,
    pub fragment: bool,
    pub compute: bool,
}

impl Stages {
    pub const NONE: Self = Self { vertex: false, fragment: false, compute: false };
    pub const VERTEX: Self = Self { vertex: true, fragment: false, compute: false };
    pub const FRAGMENT: Self = Self { vertex: false, fragment: true, compute: false };
    pub const COMPUTE: Self = Self { vertex: false, fragment: false, compute: true };
    pub const ALL: Self = Self { vertex: true, fragment: true, compute: true };

    pub const fn is_empty(self) -> bool {
        !self.vertex && !self.fragment && !self.compute
    }

    pub const fn contains(self, required: Self) -> bool {
        (!required.vertex || self.vertex) && (!required.fragment || self.fragment) && (!required.compute || self.compute)
    }

    /// Stages set in `required` that are not set in `self`.
    pub const fn missing(self, required: Self) -> Self {
        Self {
            vertex: required.vertex && !self.vertex,
            fragment: required.fragment && !self.fragment,
            compute: required.compute && !self.compute,
        }
    }

    pub const fn intersect(self, other: Self) -> Self {
        Self { vertex: self.vertex && other.vertex, fragment: self.fragment && other.fragment, compute: self.compute && other.compute }
    }

    pub const fn union(self, other: Self) -> Self {
        Self { vertex: self.vertex || other.vertex, fragment: self.fragment || other.fragment, compute: self.compute || other.compute }
    }
}

impl fmt::Display for Stages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for (present, label) in [(self.vertex, "vertex"), (self.fragment, "fragment"), (self.compute, "compute")] {
            if present {
                if !first {
                    f.write_str(", ")?;
                }
                f.write_str(label)?;
                first = false;
            }
        }
        if first {
            f.write_str("none")?;
        }
        Ok(())
    }
}

/// Non-stage permissions plus pipeline stages required by a shader or granted to a mod.
/// Kept separate from [`Stages`] so loop and texture execution are never mixed into a stage set.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ShaderAccess {
    pub stages: Stages,
    /// Allows loops (`for`, `while`, `loop`) in shader code.
    ///
    /// A long or endless loop can freeze the GPU for the whole machine, so grant this only to
    /// trusted mods.
    pub loops: bool,
    /// Allows sprite shaders to bind and sample textures (group 2 bindings 0..=7).
    pub textures: bool,
}

impl ShaderAccess {
    pub const NONE: Self = Self { stages: Stages::NONE, loops: false, textures: false };
    pub const ALL: Self = Self { stages: Stages::ALL, loops: true, textures: true };

    /// Access for `stages` without loop or texture permission.
    pub const fn stages(stages: Stages) -> Self {
        Self { stages, loops: false, textures: false }
    }

    pub const fn is_empty(self) -> bool {
        self.stages.is_empty() && !self.loops && !self.textures
    }

    pub const fn contains(self, required: Self) -> bool {
        self.stages.contains(required.stages) && (!required.loops || self.loops) && (!required.textures || self.textures)
    }

    /// Permissions set in `required` that are not set in `self`.
    pub const fn missing(self, required: Self) -> Self {
        Self {
            stages: self.stages.missing(required.stages),
            loops: required.loops && !self.loops,
            textures: required.textures && !self.textures,
        }
    }
}

impl fmt::Display for ShaderAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for (present, label) in [
            (self.stages.vertex, "vertex"),
            (self.stages.fragment, "fragment"),
            (self.stages.compute, "compute"),
            (self.loops, "loops"),
            (self.textures, "textures"),
        ] {
            if present {
                if !first {
                    f.write_str(", ")?;
                }
                f.write_str(label)?;
                first = false;
            }
        }
        if first {
            f.write_str("none")?;
        }
        Ok(())
    }
}

/// Blend mode for [`ShaderKind::Sprite`] shaders.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SpriteBlend {
    /// Straight-alpha blending (`SrcAlpha`, `OneMinusSrcAlpha`).
    #[default]
    Alpha,
    /// Straight-alpha additive blending (`SrcAlpha`, `One`).
    Additive,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ShaderKind {
    Effect { order: i16 },
    Material,
    Compute, // reserved
    Sprite { blend: SpriteBlend },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShaderDesc {
    pub name: String,
    pub kind: ShaderKind,
    pub wgsl: Arc<str>,
    pub vertex: Option<String>,
    pub fragment: Option<String>,
    pub compute: Option<String>,
    pub params: Vec<[f32; 4]>,
    /// Optional texture slots for [`ShaderKind::Sprite`] (at most 4; must be empty for other kinds).
    pub textures: Vec<SpriteTextureDesc>,
}

/// Group 1 binding 3 (effects) or group 2 binding 0 (materials). 256 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct ShaderParams {
    pub slots: [[f32; 4]; MAX_PARAM_SLOTS],
}

/// Script- and caller-visible shader status codes (design section 5).
#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ShaderStatus {
    Ready = 0,
    Pending = 1,
    Disabled = 2,
    Unknown = 3,
    Denied = 4,
    Unsupported = 5,
    BadArgument = 6,
    Limit = 7,
    Pipeline = 8,
    DeviceLost = 9,
}

/// Validation strictness: plugins are trusted; mod shaders are untrusted.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TrustLevel {
    Trusted,
    Untrusted,
}

/// Per-renderer shader kind capabilities installed on a [`ShaderRegistry`](super::ShaderRegistry).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShaderCapabilities {
    /// Supports scene shader kinds (`Effect` and `Material`).
    pub scene: bool,
    /// Supports 2D sprite shaders (`Sprite`).
    pub sprite: bool,
}

/// Quotas from design section 7. Untrusted shaders enforce every quota; trusted shaders enforce
/// only ABI/param-slot bounds and `max_global_active_effects`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShaderLimits {
    pub max_mod_shaders: usize,
    pub max_wgsl_bytes: usize,
    pub max_mod_total_wgsl_bytes: usize,
    pub max_mod_active_effects: usize,
    pub max_mod_active_materials: usize,
    pub max_global_active_effects: usize,
    pub max_param_slots: usize,
    pub max_mod_pipeline_variants: usize,
    pub max_functions: usize,
    pub max_expressions: usize,
    pub max_call_depth: usize,
    pub max_local_bytes: u64,
    pub max_private_bytes: u64,
    pub max_type_bytes: u64,
}

impl Default for ShaderLimits {
    fn default() -> Self {
        Self {
            max_mod_shaders: 8,
            max_wgsl_bytes: 64 * 1024,
            max_mod_total_wgsl_bytes: 256 * 1024,
            max_mod_active_effects: 2,
            max_mod_active_materials: 8,
            max_global_active_effects: 4,
            max_param_slots: MAX_PARAM_SLOTS,
            max_mod_pipeline_variants: 32,
            max_functions: 64,
            max_expressions: 4096,
            max_call_depth: 16,
            max_local_bytes: 16 * 1024,
            max_private_bytes: 4 * 1024,
            max_type_bytes: 64 * 1024,
        }
    }
}

/// Why validation or registration failed. Every formatted message is bounded to
/// [`MAX_ERROR_BYTES`] bytes.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ShaderError {
    #[error("WGSL parse error: {0}")]
    Parse(String),
    #[error("WGSL validation error: {0}")]
    Validation(String),
    #[error("ABI mismatch: {0}")]
    Abi(String),
    #[error("forbidden construct: {0}")]
    Forbidden(String),
    #[error("{what} is {value}, limit is {limit}")]
    Limit { what: &'static str, value: u64, limit: u64 },
    #[error("invalid descriptor: {0}")]
    Invalid(String),
    #[error("duplicate shader name: {0}")]
    Duplicate(String),
}

impl ShaderError {
    pub(crate) fn parse(msg: impl AsRef<str>) -> Self {
        Self::Parse(truncate_with_budget(msg.as_ref(), "WGSL parse error: ".len()))
    }

    pub(crate) fn validation(msg: impl AsRef<str>) -> Self {
        Self::Validation(truncate_with_budget(msg.as_ref(), "WGSL validation error: ".len()))
    }

    pub(crate) fn abi(msg: impl AsRef<str>) -> Self {
        Self::Abi(truncate_with_budget(msg.as_ref(), "ABI mismatch: ".len()))
    }

    pub(crate) fn forbidden(msg: impl AsRef<str>) -> Self {
        Self::Forbidden(truncate_with_budget(msg.as_ref(), "forbidden construct: ".len()))
    }

    pub(crate) fn invalid(msg: impl AsRef<str>) -> Self {
        Self::Invalid(truncate_with_budget(msg.as_ref(), "invalid descriptor: ".len()))
    }

    pub(crate) fn duplicate(msg: impl AsRef<str>) -> Self {
        Self::Duplicate(truncate_with_budget(msg.as_ref(), "duplicate shader name: ".len()))
    }
}

/// Truncate `text` on a UTF-8 character boundary so `prefix_len + out.len() <= MAX_ERROR_BYTES`.
pub(crate) fn truncate_with_budget(text: &str, prefix_len: usize) -> String {
    let max_body = MAX_ERROR_BYTES.saturating_sub(prefix_len);
    crate::scopes::truncate_utf8(text, max_body)
}

pub(crate) fn check_name(kind: &str, name: &str) -> Result<(), ShaderError> {
    if name.is_empty() {
        return Err(ShaderError::invalid(format!("{kind} name is empty")));
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(ShaderError::Limit { what: "name bytes", value: name.len() as u64, limit: MAX_NAME_BYTES as u64 });
    }
    if name.chars().any(char::is_control) {
        return Err(ShaderError::invalid(format!("{kind} name contains control characters")));
    }
    Ok(())
}
