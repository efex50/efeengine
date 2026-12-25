//! Opt-in 3D rendering for efeengine: GLB models, materials, lights and a forward renderer
//! installed in the engine's `Renderer3D` slot. See `structure.md` for the module map and
//! `docs/reports/2026-12-25-3d-renderer.md` for the design.
//!
//! The interfaces and the renderer are in place; importing and preparation are not implemented yet.
//!
//! Conventions, everywhere: right-handed, +Y up, cameras and directional lights face their local
//! -Z, matrices are column-major ([`contract::Mat4Cols`]) and multiply column vectors, clip depth
//! is [0, 1], texture coordinate (0, 0) is the top left of the image, front faces wind
//! counter-clockwise, and every colour and intensity is linear.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod assets;
pub mod components;
pub mod contract;
pub mod extract;
#[doc(hidden)]
pub mod fixtures;
pub mod gpu;
pub mod import;
pub mod plugin;
pub mod prepare;
pub mod settings;

pub use assets::{AssetState, Assets3D};
pub use components::{DirectionalLight, MaterialHandle, PointLight};
pub use contract::{AssetError, ImportError, ImportLimits, ImportWarning, ImportedModel, MaterialAsset, ModelAsset};
pub use gpu::ForwardRenderer;
pub use import::import_glb;
pub use plugin::Render3DPlugin;
pub use prepare::{PrepareScratch, prepare_view};
pub use settings::{Diagnostics, Render3DSettings, Render3DStatus};
