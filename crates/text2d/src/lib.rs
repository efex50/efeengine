//! World-space 2D text rendered as textured quads through [`Quads2D`](efeengine_core::render::Quads2D).
//!
//! [`WorldText`] lives in the world like a sprite: camera zoom scales it, rotation and non-uniform
//! scale of `GlobalTransform` transform the whole text block, and sprites on higher layers cover
//! it. Shaping and glyph rasterisation reuse `efeengine-ui`'s `text_kit` (`cosmic-text` with the
//! bundled Inter faces), so it works natively (wgpu and SDL modes) and on `wasm32` without pulling
//! in iced or taffy.
//!
//! Install [`Text2DPlugin`] to extract [`WorldText`] components into `Quads2D` at rank
//! [`TEXT_QUAD_RANK`] (`20`) and register the `engine.text2d` script namespace.
//!
//! Use [`WorldText`] for signs, banners, and world labels that belong to the scene. Use
//! `efeengine-world-ui`'s `Text2D` for crisp constant-screen-size nameplates, health bars, and
//! floating HUD tags drawn over the scene.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod cache;
mod component;
pub mod layout;
mod plugin;
pub mod scripting;

pub use cache::{OVERFLOW_SHRINK_FACTOR, WorldTextCache, WorldTextStats};
pub use component::{MAX_RASTER_PX, MAX_TEXT_CHARS, MIN_RASTER_PX, TEXT_QUAD_RANK, TextAlign, WorldText, sanitize_text};
pub use plugin::{EXTRACT_SYSTEM, SCRIPT_PUMP_SYSTEM, Text2DPlugin};
pub use scripting::Text2DScripts;
