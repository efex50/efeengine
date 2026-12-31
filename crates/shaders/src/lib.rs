//! Shared shader contract types, registry, WGSL ABI v1 validation, mod bridge and non-blocking
//! GPU error-scope helpers for efeengine renderers.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod contract;
#[cfg(feature = "registry")]
mod plugin;
pub mod scopes;
#[cfg(feature = "registry")]
pub mod shader;
#[cfg(feature = "mods")]
pub mod shader_mods;

pub use contract::{BlendMode, LightGpu, MAX_LIGHTS, Mat4Cols, MaterialGpu, MaterialHandle, ViewGpu};
#[cfg(feature = "mods")]
pub use plugin::ensure_mod_bridge;
#[cfg(feature = "registry")]
pub use plugin::ensure_registry;
#[cfg(feature = "registry")]
pub use shader::{
    MAX_GLOBAL_ACTIVE_SPRITES, MAX_GLOBAL_SPRITE_QUADS, MAX_OWNER_ACTIVE_SPRITES, MAX_OWNER_SPRITE_QUADS, MAX_SPRITE_TEXTURE_BYTES,
    MAX_SPRITE_TEXTURE_DIM, MAX_SPRITE_TEXTURE_FILE_BYTES, MAX_SPRITE_TEXTURES, ShaderAccess, ShaderCapabilities, ShaderDesc, ShaderDraw,
    ShaderError, ShaderFrame, ShaderId, ShaderKind, ShaderLimits, ShaderOwner, ShaderParams, ShaderRegistry, ShaderStatus, SpriteBlend,
    SpriteCommand, SpriteFilter, SpriteQuad, SpriteShaderFrame, SpriteSubmissions, SpriteTextureDesc, SpriteWrap, Stages,
};
