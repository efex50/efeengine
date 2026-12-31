//! Pluggable shader registry, WGSL ABI v1 validation and frame snapshots (design sections 2, 3,
//! 5, 7 and 9). Gated behind the `registry` feature.

mod abi;
mod registry;
mod state;
mod textures;
mod types;
mod validate;

pub use abi::ShaderBinding;
pub use registry::{ShaderRegistry, SpriteSubmissions};
#[doc(hidden)]
pub use state::ShaderReporter;
pub use state::{ShaderDraw, ShaderFrame, SpriteCommand, SpriteQuad, SpriteShaderFrame};
pub use textures::{
    MAX_SPRITE_TEXTURE_BYTES, MAX_SPRITE_TEXTURE_DIM, MAX_SPRITE_TEXTURE_FILE_BYTES, MAX_SPRITE_TEXTURES, SpriteFilter, SpriteTextureDesc,
    SpriteWrap,
};
pub use types::{
    MAX_ERROR_BYTES, MAX_GLOBAL_ACTIVE_SPRITES, MAX_GLOBAL_SPRITE_QUADS, MAX_NAME_BYTES, MAX_OWNER_ACTIVE_SPRITES, MAX_OWNER_SPRITE_QUADS,
    MAX_PARAM_SLOTS, MAX_QUEUED_REPORTS, ShaderAccess, ShaderCapabilities, ShaderDesc, ShaderError, ShaderId, ShaderKind, ShaderLimits,
    ShaderOwner, ShaderParams, ShaderStatus, SpriteBlend, Stages, TrustLevel,
};
pub use validate::{ValidatedShader, validate_shader, validate_shader_with_limits};
