//! Display-only world-space UI: text, rectangles, bars, sprites and containers drawn over the
//! 2D or 3D scene.
//!
//! There is no input handling. Each element is anchored to an entity or to a fixed world point
//! with [`Anchor2D`] (projected through the window's 2D camera) or [`Anchor3D`] (projected through
//! the window's 3D camera), and sized in logical pixels, so it keeps its size when a 2D camera
//! zooms or a 3D target moves farther away. Optional [`Depth3D`] adds distance scaling and
//! pluggable wall occlusion via [`OcclusionQuery3D`] (hide or fade). [`Container2D`] stacks its
//! children; children must not carry [`Anchor2D`] or [`Anchor3D`], the container's own anchor
//! places the whole stack.
//!
//! Drawing uses the fallback UI backend's text shaping (cosmic-text, bundled Inter faces) and
//! `Draw2D`, so it runs on native and web alike without pulling in the 3D renderer or physics.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod components;
mod draw;
mod extract;
mod fill;
mod occlusion;
mod project;

use std::cell::RefCell;
use std::rc::Rc;

use efeengine_core::engine::order;
use efeengine_core::prelude::*;

pub use components::{
    Anchor, Anchor2D, Anchor3D, Bar2D, Color, Container2D, Depth3D, DistanceScale, Fill, Floating2D, Order2D, Rect2D, Sprite2D, Target3D,
    Text2D,
};
pub use efeengine_core::render::{NineEdges, NineSlice};
pub use occlusion::{OcclusionCheck, OcclusionQuery3D};

/// Adds the world-space UI systems and overlay.
pub struct WorldUiPlugin;

impl Plugin for WorldUiPlugin {
    fn name(&self) -> &str {
        "efeengine-world-ui"
    }

    fn build(&self, engine: &mut Engine) {
        let shared = Rc::new(RefCell::new(extract::Snapshot::default()));
        install(engine, shared.clone());
        engine.add_world_overlay(draw::WorldUiOverlay::new(shared));
    }
}

/// The systems that fill `shared`, without the overlay that draws it.
fn install(engine: &mut Engine, shared: Rc<RefCell<extract::Snapshot>>) {
    engine.add_system(Stage::PostUpdate, extract::animate);
    // Not `PostUpdate`: the positions there are last frame's until transforms are propagated.
    engine
        .add_system(Stage::RenderExtract, move |cx| {
            let mut snap = shared.borrow_mut();
            extract::run(cx, &mut snap);
        })
        .order(order::LATE);
}

#[cfg(test)]
mod frame_tests;
