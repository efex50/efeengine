//! Opt-in 3D rendering for efeengine: GLB models, materials, lights and a forward renderer
//! installed in the engine's `Renderer3D` slot. See `structure.md` for the module map and
//! `docs/reports/2026-12-25-3d-renderer.md` for the design.
//!
//! `engine.add_plugin(Render3DPlugin::default())`, load models into [`Assets3D`] (embedded bytes
//! or a stream from the game's asset store) and spawn a `MeshHandle` with a `Transform3D` next to
//! a perspective camera; `examples/model_viewer` does all of it.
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
pub mod lines;
pub mod plugin;
pub mod prepare;
pub mod settings;
#[cfg(feature = "shader-registry")]
pub mod shader;

pub use assets::{AssetState, Assets3D};
pub use components::{
    AnimationPlayer, Billboard, BoneSocket, Decal, DirectionalLight, MaterialHandle, PointLight, RenderLayer, ShadowCaster, ShadowConfig,
    ShadowLight,
};
pub use contract::{
    AnimationLayer, AnimationLayers, AssetError, BillboardMode, BlendMode, BoneMask, Clip, Cubemap, CubemapHandle, EnvironmentLight,
    FrameSettings, ImportError, ImportLimits, ImportWarning, ImportedModel, MAX_ANIM_LAYERS, MAX_CASCADES, MAX_MASK_NODES,
    MAX_PARTICLES_PER_FRAME, MAX_SHADOW_POINT_LIGHTS, MaterialAsset, ModelAsset, ParticleEmitter, ShadowSettings, Sky, ViewmodelDepth,
    ViewmodelSettings,
};
pub use gpu::ForwardRenderer;
pub use import::{generate_tangents, import_glb};
pub use lines::{DebugLineVertex, DebugLines3D, MAX_DEBUG_LINE_SEGMENTS};
pub use plugin::{Render3DPlugin, query_joint_transform, query_joint_transform_by_name};
pub use prepare::{PrepareScratch, prepare_view};
pub use settings::{Diagnostics, Render3DSettings, Render3DStatus};
#[cfg(feature = "shader-registry")]
pub use shader::{
    ShaderAccess, ShaderDesc, ShaderDraw, ShaderError, ShaderFrame, ShaderId, ShaderKind, ShaderOwner, ShaderParams, ShaderRegistry,
    ShaderStatus, Stages,
};

/// The code of the user guide, compiled.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/RENDER3D.md")]
pub struct UserGuide;
