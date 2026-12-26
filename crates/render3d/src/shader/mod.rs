//! Re-exports of the shared shader registry, WGSL ABI v1 validation and frame snapshot types
//! from [`efeengine_shaders::shader`]. Gated behind the `shader-registry` feature.

pub(crate) use efeengine_shaders::shader::ShaderReporter;
pub use efeengine_shaders::shader::{
    MAX_ERROR_BYTES, MAX_NAME_BYTES, MAX_PARAM_SLOTS, MAX_QUEUED_REPORTS, ShaderAccess, ShaderBinding, ShaderCapabilities, ShaderDesc,
    ShaderDraw, ShaderError, ShaderFrame, ShaderId, ShaderKind, ShaderLimits, ShaderOwner, ShaderParams, ShaderRegistry, ShaderStatus,
    Stages, TrustLevel, ValidatedShader, validate_shader, validate_shader_with_limits,
};
