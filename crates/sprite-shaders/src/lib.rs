//! 2D sprite shader renderer wrapper, error-scoped pipeline cache, GPU budgets and engine plugin.
//!
//! Install [`SpriteShaderPlugin`] during setup to enable `ShaderKind::Sprite` shaders alongside
//! the built-in `SpriteRenderer`. See `structure.md` for the module graph.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod frame;
mod gpu;
mod limits;
mod pipelines;
mod plugin;
mod renderer;

pub use frame::PublishedSpriteFrame;
pub use limits::{
    DiagnosticsSnapshot, MAX_CACHED_VARIANTS_PER_SHADER, MAX_GLOBAL_VIEWPORT_AREAS, MAX_IN_FLIGHT_PIPELINE_JOBS,
    MAX_NEW_PIPELINE_JOBS_PER_FRAME, MAX_OWNER_VIEWPORT_AREAS, MAX_SPRITE_BUFFER_BYTES, SpriteShaderDiagnostics, WindowSpriteStats,
};
pub use plugin::SpriteShaderPlugin;
pub use renderer::ShaderSpriteRenderer;

/// Trusted vertex WGSL source used for every sprite shader pipeline (ABI tests).
#[doc(hidden)]
pub const TRUSTED_VERTEX_WGSL: &str = pipelines::TRUSTED_VERTEX_WGSL;
