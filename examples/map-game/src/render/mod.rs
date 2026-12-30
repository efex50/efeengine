//! WebGL2-compatible province map renderer (`Renderer2D`).
//!
//! Static province meshes and border segment instances are uploaded once per LOD. Province looks
//! live in a power-of-two-wide `Rgba16Uint` texture (`owner`, `occupier`, `flags`) updated only
//! when [`MapView::revision`](crate::view::MapView::revision) changes, and country colours live in
//! an `Rgba8UnormSrgb` palette texture decoded to linear space on `textureLoad` (matching
//! `SpriteRenderer`). Shaders use `textureLoad` exclusively with no storage buffers.
//!
//! Instead of 4x MSAA (which would need a large per-window multisample buffer and a resolve copy
//! that conflicts with `target.clear == false`), borders are rendered into a single-sample
//! `Rgba8Unorm` coverage mask with `BlendOperation::Max` and anti-aliased round caps, covering
//! polygon edges without translucent overlap darkening.

pub mod geometry;
mod gpu;
mod plugin;
mod renderer;
pub mod state;

pub use plugin::{MapRenderPlugin, install_map_renderer, install_pending_map_renderer};
pub use renderer::MapRenderer;
