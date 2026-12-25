//! Installs the renderer, the resources and the systems. Not implemented yet: adding the plugin
//! does nothing.

use efeengine_core::prelude::*;

use crate::settings::Render3DSettings;

/// 3D rendering for a game: `engine.add_plugin(Render3DPlugin::default())`.
///
/// To do in `build`: register the components; insert `Assets3D`, the settings, the status and
/// the diagnostics; add [`loading_system`](crate::assets::loading_system) to `PreUpdate` and
/// [`scene_extract`](crate::extract::scene_extract) to `RenderExtract` at `order::USER + 100`;
/// install the [`ForwardRenderer`](crate::ForwardRenderer), or report `Unavailable` in SDL mode.
#[derive(Clone, Copy, Debug, Default)]
pub struct Render3DPlugin {
    pub settings: Render3DSettings,
}

impl Plugin for Render3DPlugin {
    fn name(&self) -> &str {
        "efeengine-render3d"
    }

    fn build(&self, _engine: &mut Engine) {}
}
