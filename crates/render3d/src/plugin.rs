//! Installs the renderer, the resources and the systems.

use efeengine_core::engine::config::GraphicsMode;
use efeengine_core::prelude::*;

use crate::assets::{Assets3D, loading_system};
use crate::components::{AnimationPlayer, DirectionalLight, MaterialHandle, PointLight, ShadowCaster, ShadowLight};
use crate::extract::scene_extract;
use crate::gpu::ForwardRenderer;
use crate::settings::{Diagnostics, Render3DSettings, Render3DStatus};

mod playback;

/// 3D rendering for a game: `engine.add_plugin(Render3DPlugin::default())`, during setup.
///
/// Registers [`MaterialHandle`], [`DirectionalLight`], [`PointLight`],
/// [`ShadowLight`], [`ShadowCaster`] and [`AnimationPlayer`], inserts [`Assets3D`],
/// [`Render3DSettings`], [`Render3DStatus`] and [`Diagnostics`], and installs the
/// [`ForwardRenderer`] once graphics are up. In SDL mode the status says `Unavailable` and the
/// game keeps running in 2D.
#[derive(Clone, Copy, Debug, Default)]
pub struct Render3DPlugin {
    /// The starting value of the [`Render3DSettings`] resource.
    pub settings: Render3DSettings,
}

impl Plugin for Render3DPlugin {
    fn name(&self) -> &str {
        "efeengine-render3d"
    }

    fn build(&self, engine: &mut Engine) {
        let registered = [
            engine.register_component_owned::<MaterialHandle>(self.name()),
            engine.register_component_owned::<DirectionalLight>(self.name()),
            engine.register_component_owned::<PointLight>(self.name()),
            engine.register_component_owned::<ShadowLight>(self.name()),
            engine.register_component_owned::<ShadowCaster>(self.name()),
            engine.register_component_owned::<AnimationPlayer>(self.name()),
        ];
        for error in registered.into_iter().filter_map(Result::err) {
            global_error(&format!("3D: component registration failed: {error}"));
        }

        let mut assets = Assets3D::default();
        assets.set_budget(self.settings.max_asset_bytes);
        let diagnostics = Diagnostics::default();
        engine.insert_resource(assets);
        engine.insert_resource(self.settings);
        engine.insert_resource(Render3DStatus::default());
        engine.insert_resource(diagnostics.clone());

        engine.add_system(Stage::PreUpdate, loading_system()).name("render3d_loading").order(order::EARLY);
        engine.add_system(Stage::PreUpdate, sync).name("render3d_sync").order(order::EARLY);
        engine.add_system(Stage::PostUpdate, playback::advance_animations).name("render3d_animation");
        engine.add_system(Stage::RenderExtract, scene_extract).name("render3d_extract").order(order::USER + 100);
        engine.on_graphics_ready(move |engine, mode| graphics_ready(engine, mode, diagnostics));
    }
}

fn graphics_ready(engine: &mut Engine, mode: GraphicsMode, diagnostics: Diagnostics) {
    if mode == GraphicsMode::Sdl {
        let status = Render3DStatus::Unavailable("the SDL graphics mode draws 2D only");
        diagnostics.set_status(status.clone());
        engine.insert_resource(status);
        global_warn("3D is not available in the SDL graphics mode; meshes are not drawn");
    } else {
        engine.set_renderer_3d(ForwardRenderer::new(diagnostics));
    }
}

/// The renderer's status into its resource, and the asset budget of the settings into the store.
/// Writes only what changed, so that change detection stays quiet.
fn sync(cx: &mut Ctx<'_>) {
    if let Some(status) = cx.resources.get::<Diagnostics>().map(|d| d.status())
        && cx.resources.get::<Render3DStatus>().is_some_and(|s| *s != status)
    {
        cx.resources.insert(status);
    }
    if let Some(budget) = cx.resources.get::<Render3DSettings>().map(|s| s.max_asset_bytes)
        && cx.resources.get::<Assets3D>().is_some_and(|a| a.budget() != budget)
        && let Some(assets) = cx.resources.get_mut::<Assets3D>()
    {
        assets.set_budget(budget);
    }
}

#[cfg(test)]
mod tests {
    use efeengine_core::prelude::EngineConfig;

    use super::*;

    fn engine() -> Engine {
        let mut engine = Engine::with_config(EngineConfig { headless: true, ..EngineConfig::new("render3d plugin") }).unwrap();
        engine.add_plugin(Render3DPlugin::default()).unwrap();
        engine
    }

    #[test]
    fn sdl_mode_is_reported_unavailable() {
        let mut engine = engine();
        let diagnostics = engine.resources().get::<Diagnostics>().unwrap().clone();
        graphics_ready(&mut engine, GraphicsMode::Sdl, diagnostics.clone());
        assert!(matches!(diagnostics.status(), Render3DStatus::Unavailable(_)));
        assert!(matches!(*engine.resources().get::<Render3DStatus>().unwrap(), Render3DStatus::Unavailable(_)));
    }

    #[test]
    fn the_renderer_status_reaches_the_resource() {
        let mut engine = engine();
        engine.resources().get::<Diagnostics>().unwrap().set_status(Render3DStatus::Failed("no".into()));
        engine.run_frames(1, 1.0 / 60.0);
        assert_eq!(*engine.resources().get::<Render3DStatus>().unwrap(), Render3DStatus::Failed("no".into()));
    }
}
