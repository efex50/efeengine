//! Pluggable shader registry, WGSL ABI v1 validation and frame snapshots (design sections 2, 3,
//! 5, 7 and 9). Gated behind the `registry` feature.

mod abi;
mod registry;
mod state;
mod types;
mod validate;

pub use abi::ShaderBinding;
pub use registry::ShaderRegistry;
#[doc(hidden)]
pub use state::ShaderReporter;
pub use state::{ShaderDraw, ShaderFrame};
pub use types::{
    MAX_ERROR_BYTES, MAX_NAME_BYTES, MAX_PARAM_SLOTS, MAX_QUEUED_REPORTS, ShaderAccess, ShaderCapabilities, ShaderDesc, ShaderError,
    ShaderId, ShaderKind, ShaderLimits, ShaderOwner, ShaderParams, ShaderStatus, Stages, TrustLevel,
};
pub use validate::{ValidatedShader, validate_shader, validate_shader_with_limits};
