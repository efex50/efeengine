//! Installs the renderer, the resources and the systems.

use efeengine_core::engine::config::GraphicsMode;
use efeengine_core::prelude::*;

use crate::assets::{Assets3D, loading_system};
use crate::components::{
    AnimationPlayer, Billboard, BoneSocket, Decal, DirectionalLight, MaterialHandle, PointLight, RenderLayer, ShadowCaster, ShadowConfig,
    ShadowLight,
};
use crate::extract::scene_extract;
use crate::gpu::ForwardRenderer;
use crate::lines::DebugLines3D;
use crate::settings::{Diagnostics, Render3DSettings, Render3DStatus};

mod particles;
mod playback;
mod sockets;

pub use sockets::{query_joint_transform, query_joint_transform_by_name};

/// 3D rendering for a game: `engine.add_plugin(Render3DPlugin::default())`, during setup.
///
/// Registers [`MaterialHandle`], [`DirectionalLight`], [`PointLight`],
/// [`ShadowLight`], [`ShadowConfig`], [`ShadowCaster`], [`AnimationPlayer`], [`BoneSocket`],
/// [`Billboard`], [`Decal`] and [`RenderLayer`], inserts [`Assets3D`],
/// [`Render3DSettings`], [`Render3DStatus`], [`Diagnostics`] and [`DebugLines3D`], and installs the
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
            engine.register_component_owned::<ShadowConfig>(self.name()),
            engine.register_component_owned::<ShadowCaster>(self.name()),
            engine.register_component_owned::<AnimationPlayer>(self.name()),
            engine.register_component_owned::<BoneSocket>(self.name()),
            engine.register_component_owned::<Billboard>(self.name()),
            engine.register_component_owned::<Decal>(self.name()),
            engine.register_component_owned::<RenderLayer>(self.name()),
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
        engine.insert_resource(DebugLines3D::default());

        engine.add_system(Stage::PreUpdate, loading_system()).name("render3d_loading").order(order::EARLY);
        engine.add_system(Stage::PreUpdate, sync).name("render3d_sync").order(order::EARLY);
        engine.add_system(Stage::PostUpdate, playback::advance_animations).name("render3d_animation");
        engine.add_system(Stage::PostUpdate, sockets::socket_system()).name("render3d_sockets").order(order::TRANSFORM - 10);
        engine.add_system(Stage::PostUpdate, particles::advance_particles).name("render3d_particles").order(order::TRANSFORM + 10);
        engine.add_system(Stage::RenderExtract, scene_extract).name("render3d_extract").order(order::USER + 100);
        #[cfg(feature = "shader-registry")]
        {
            let shaders = efeengine_shaders::ensure_registry(engine);
            shaders.add_capabilities(efeengine_shaders::ShaderCapabilities { scene: true, sprite: false });
            engine.add_system(Stage::PostUpdate, shader_system(shaders.clone())).name("render3d_shaders");
            #[cfg(feature = "shader-mods")]
            if let Err(e) = efeengine_shaders::ensure_mod_bridge(engine) {
                global_warn(&format!("[render3d] shader mod API not registered: {e}"));
            }
            engine.on_graphics_ready(move |engine, mode| graphics_ready(engine, mode, diagnostics, shaders));
        }
        #[cfg(not(feature = "shader-registry"))]
        engine.on_graphics_ready(move |engine, mode| graphics_ready(engine, mode, diagnostics));
    }
}

fn graphics_ready(
    engine: &mut Engine,
    mode: GraphicsMode,
    diagnostics: Diagnostics,
    #[cfg(feature = "shader-registry")] shaders: crate::shader::ShaderRegistry,
) {
    if mode == GraphicsMode::Sdl {
        let status = Render3DStatus::Unavailable("the SDL graphics mode draws 2D only");
        diagnostics.set_status(status.clone());
        engine.insert_resource(status);
        #[cfg(feature = "shader-registry")]
        shaders.set_supported(false);
        global_warn("3D is not available in the SDL graphics mode; meshes are not drawn");
    } else {
        engine.set_renderer_3d(ForwardRenderer::new(diagnostics));
    }
}

/// Gives every enabled material shader a standalone fallback material in [`Assets3D`] and
/// releases handles whose shader is gone. Denial reports are drained by `efeengine_shaders`.
#[cfg(feature = "shader-registry")]
fn shader_system(shaders: crate::shader::ShaderRegistry) -> impl FnMut(&mut Ctx<'_>) + 'static {
    let mut owned: Vec<(crate::shader::ShaderId, MaterialHandle)> = Vec::new();
    let mut failed_warned: Vec<crate::shader::ShaderId> = Vec::new();
    move |cx| {
        let Some(assets) = cx.resources.get_mut::<Assets3D>() else { return };
        let (needing, gone) = shaders.sync_materials(&owned);
        if !gone.is_empty() {
            owned.retain(|&(id, handle)| {
                if gone.contains(&id) {
                    assets.remove_material(handle);
                    false
                } else {
                    true
                }
            });
            failed_warned.retain(|id| !gone.contains(id));
        }
        for id in needing {
            if failed_warned.contains(&id) {
                continue;
            }
            match assets.add_material(crate::contract::MaterialAsset::default()) {
                Ok(handle) => {
                    if shaders.set_material(id, handle) {
                        owned.push((id, handle));
                    } else {
                        assets.remove_material(handle);
                    }
                }
                Err(e) => {
                    failed_warned.push(id);
                    global_warn(&format!("3D: could not allocate fallback material for shader {id}: {e}"));
                }
            }
        }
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
        #[cfg(feature = "shader-registry")]
        let shaders = engine.resources().get::<crate::shader::ShaderRegistry>().unwrap().clone();
        graphics_ready(
            &mut engine,
            GraphicsMode::Sdl,
            diagnostics.clone(),
            #[cfg(feature = "shader-registry")]
            shaders.clone(),
        );
        assert!(matches!(diagnostics.status(), Render3DStatus::Unavailable(_)));
        assert!(matches!(*engine.resources().get::<Render3DStatus>().unwrap(), Render3DStatus::Unavailable(_)));
        #[cfg(feature = "shader-registry")]
        {
            let id = shaders
                .register(
                    "test",
                    crate::shader::ShaderDesc {
                        name: "fx".into(),
                        kind: crate::shader::ShaderKind::Effect { order: 0 },
                        wgsl: std::sync::Arc::from("@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }"),
                        vertex: None,
                        fragment: Some("fs_main".into()),
                        compute: None,
                        params: Vec::new(),
                        textures: Vec::new(),
                    },
                )
                .unwrap();
            assert_eq!(shaders.enable(id), crate::shader::ShaderStatus::Unsupported);
        }
    }

    #[test]
    fn the_renderer_status_reaches_the_resource() {
        let mut engine = engine();
        engine.resources().get::<Diagnostics>().unwrap().set_status(Render3DStatus::Failed("no".into()));
        engine.run_frames(1, 1.0 / 60.0);
        assert_eq!(*engine.resources().get::<Render3DStatus>().unwrap(), Render3DStatus::Failed("no".into()));
    }
}
