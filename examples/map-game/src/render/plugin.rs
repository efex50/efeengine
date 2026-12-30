//! Plugin helper that installs [`MapRenderer`] on an [`Engine`].

use efeengine_core::prelude::{Engine, Plugin};

use super::renderer::MapRenderer;
use crate::view::{MapSlot, SharedMapView};

/// Installs [`MapRenderer`] as the engine's 2D renderer using the given [`SharedMapView`].
pub struct MapRenderPlugin {
    view: SharedMapView,
}

impl MapRenderPlugin {
    pub fn new(view: SharedMapView) -> Self {
        Self { view }
    }
}

impl Plugin for MapRenderPlugin {
    fn name(&self) -> &str {
        "map_render"
    }

    fn build(&self, engine: &mut Engine) {
        install_map_renderer(engine, self.view.clone());
    }
}

/// Replaces the engine's 2D renderer with a [`MapRenderer`] backed by `view`.
pub fn install_map_renderer(engine: &mut Engine, view: SharedMapView) {
    engine.set_renderer_2d(MapRenderer::new(view));
}

/// Replaces the engine's 2D renderer with a deferred [`MapRenderer`] waiting on `slot`.
pub fn install_pending_map_renderer(engine: &mut Engine, slot: MapSlot) {
    engine.set_renderer_2d(MapRenderer::pending(slot));
}
