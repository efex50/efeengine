//! Engine plugin wiring the shared shader registry, mod bridge, frame submission schedule and
//! [`ShaderSpriteRenderer`] wrapper with SDL fallback.

use efeengine_core::engine::config::GraphicsMode;
use efeengine_core::prelude::*;
use efeengine_core::render::SpriteRenderer;
use efeengine_shaders::{ShaderCapabilities, ShaderRegistry, ensure_mod_bridge, ensure_registry};

use crate::frame::PublishedSpriteFrame;
use crate::limits::SpriteShaderDiagnostics;
use crate::renderer::ShaderSpriteRenderer;

struct SpriteShaderInstalled;

/// Opt-in 2D sprite shader plugin.
///
/// Installs the shared [`ShaderRegistry`] (with `sprite: true` capability), ensures the
/// `engine.shader` v2 mod bridge exists, schedules the transient submission lifecycle around
/// `order::SCRIPTS` and `Stage::RenderExtract`, and wraps [`SpriteRenderer`] when wgpu comes up.
/// In SDL mode the built-in 2D renderer stays installed and shaders transition to `Unsupported`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SpriteShaderPlugin {
    /// Use linear texture filtering in the wrapped [`SpriteRenderer`] (nearest when `false`).
    pub linear_filtering: bool,
}

impl Plugin for SpriteShaderPlugin {
    fn name(&self) -> &str {
        "efeengine-sprite-shaders"
    }

    fn build(&self, engine: &mut Engine) {
        if engine.resources().get::<SpriteShaderInstalled>().is_some() {
            return;
        }
        engine.insert_resource(SpriteShaderInstalled);

        let registry = ensure_registry(engine);
        registry.add_capabilities(ShaderCapabilities { scene: false, sprite: true });
        if let Err(err) = ensure_mod_bridge(engine) {
            global_warn(&format!("[sprite-shaders] shader mod API not registered: {err}"));
        }

        let submissions = registry.sprite_submissions();
        let published = PublishedSpriteFrame::new();
        let diagnostics = SpriteShaderDiagnostics::new();
        engine.insert_resource(published.clone());
        engine.insert_resource(diagnostics.clone());

        // Clear transient commands and the previous frame's snapshot right after `script_reload`.
        let reset_subs = submissions.clone();
        let reset_pub = published.clone();
        engine
            .add_system(Stage::PreUpdate, move |cx: &mut Ctx<'_>| {
                reset_subs.reset(cx.time.frame());
                reset_pub.clear();
            })
            .name("sprite_shaders_reset")
            .order(order::INPUT + 30);

        let open_subs = submissions.clone();
        engine
            .add_system(Stage::Update, move |_cx: &mut Ctx<'_>| {
                open_subs.open();
            })
            .name("sprite_shaders_open")
            .order(order::SCRIPTS - 1);

        let close_subs = submissions.clone();
        engine
            .add_system(Stage::Update, move |_cx: &mut Ctx<'_>| {
                close_subs.close();
            })
            .name("sprite_shaders_close")
            .order(order::SCRIPTS + 1);

        let extract_pub = published.clone();
        engine
            .add_system(Stage::RenderExtract, move |_cx: &mut Ctx<'_>| {
                let frame = submissions.finish();
                extract_pub.set(frame);
            })
            .name("sprite_shaders_extract")
            .order(order::USER + 110);

        let linear_filtering = self.linear_filtering;
        engine.on_graphics_ready(move |engine, mode| {
            graphics_ready(engine, mode, linear_filtering, registry, published, diagnostics);
        });
    }
}

fn graphics_ready(
    engine: &mut Engine,
    mode: GraphicsMode,
    linear_filtering: bool,
    registry: ShaderRegistry,
    published: PublishedSpriteFrame,
    diagnostics: SpriteShaderDiagnostics,
) {
    if mode == GraphicsMode::Sdl {
        registry.set_supported(false);
        global_warn("sprite shaders are not available in the SDL graphics mode; using the built-in 2D renderer");
    } else {
        let base = if linear_filtering { SpriteRenderer::with_linear_filtering() } else { SpriteRenderer::new() };
        let renderer = ShaderSpriteRenderer::new(base, registry, published).with_diagnostics(diagnostics);
        engine.set_renderer_2d(renderer);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use efeengine_shaders::{ShaderDesc, ShaderKind, ShaderStatus, SpriteBlend, SpriteQuad};

    use super::*;

    const MIN_SPRITE: &str = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";

    fn sprite_desc(name: &str) -> ShaderDesc {
        ShaderDesc {
            name: name.into(),
            kind: ShaderKind::Sprite { blend: SpriteBlend::Alpha },
            wgsl: Arc::from(MIN_SPRITE),
            vertex: None,
            fragment: Some("fs_main".into()),
            compute: None,
            params: Vec::new(),
            textures: Vec::new(),
        }
    }

    fn unit_quad() -> SpriteQuad {
        SpriteQuad { center: [0.0, 0.0], size: [4.0, 4.0], radians: 0.0, layer: 0, color: [1.0; 4], data0: [0.0; 4], data1: [0.0; 4] }
    }

    #[test]
    fn sdl_fallback_keeps_builtin_renderer_and_marks_unsupported() {
        let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
        engine.add_plugin(SpriteShaderPlugin::default()).unwrap();

        let registry = engine.resources().get::<ShaderRegistry>().unwrap().clone();
        let published = engine.resources().get::<PublishedSpriteFrame>().unwrap().clone();
        let diagnostics = engine.resources().get::<SpriteShaderDiagnostics>().unwrap().clone();
        let id = registry.register("test", sprite_desc("pre_sdl")).unwrap();
        assert_eq!(registry.enable(id), ShaderStatus::Pending);

        graphics_ready(&mut engine, GraphicsMode::Sdl, false, registry.clone(), published, diagnostics);
        assert_eq!(registry.status(id), ShaderStatus::Unsupported);
        assert_eq!(registry.enable(id), ShaderStatus::Unsupported);
        assert!(registry.sprite_snapshot().is_empty());
    }

    #[test]
    fn frame_schedule_opens_closes_publishes_and_clears_next_frame() {
        let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
        engine.add_plugin(SpriteShaderPlugin::default()).unwrap();

        let registry = engine.resources().get::<ShaderRegistry>().unwrap().clone();
        let published = engine.resources().get::<PublishedSpriteFrame>().unwrap().clone();
        let id = registry.register("test", sprite_desc("q")).unwrap();
        assert_eq!(registry.enable(id), ShaderStatus::Pending);

        // Submit at order::SCRIPTS (inside open..close), verify closed after order::SCRIPTS + 1.
        let inside_subs = registry.sprite_submissions();
        let outside_subs = registry.sprite_submissions();
        let saw_open = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_open_clone = Arc::clone(&saw_open);
        let saw_closed_clone = Arc::clone(&saw_closed);

        engine
            .add_system(Stage::Update, move |_cx: &mut Ctx<'_>| {
                let status = inside_subs.submit(id, unit_quad());
                saw_open_clone.store(status == ShaderStatus::Pending, std::sync::atomic::Ordering::SeqCst);
            })
            .order(order::SCRIPTS);
        engine
            .add_system(Stage::Update, move |_cx: &mut Ctx<'_>| {
                let status = outside_subs.submit(id, unit_quad());
                saw_closed_clone.store(status == ShaderStatus::BadArgument, std::sync::atomic::Ordering::SeqCst);
            })
            .order(order::SCRIPTS + 2);

        // Frame 1: one command accepted and published, even without a renderer call.
        engine.run_frames(1, 1.0 / 60.0);
        assert!(saw_open.load(std::sync::atomic::Ordering::SeqCst));
        assert!(saw_closed.load(std::sync::atomic::Ordering::SeqCst));
        let frame1 = published.get();
        assert_eq!(frame1.commands.len(), 1);
        assert!(frame1.active.contains_key(&id));

        // PreUpdate reset clears the stale published frame even before RenderExtract runs again.
        let late_pub = published.clone();
        let saw_cleared = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_cleared_clone = Arc::clone(&saw_cleared);
        engine
            .add_system(Stage::PreUpdate, move |_cx: &mut Ctx<'_>| {
                saw_cleared_clone.store(late_pub.get().commands.is_empty(), std::sync::atomic::Ordering::SeqCst);
            })
            .order(order::EARLY);
        engine.run_frames(1, 1.0 / 60.0);
        assert!(saw_cleared.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn plugin_is_idempotent_and_shares_existing_registry() {
        let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
        let pre = ensure_registry(&mut engine);
        pre.add_capabilities(ShaderCapabilities { scene: true, sprite: false });
        efeengine_shaders::ensure_mod_bridge(&mut engine).unwrap();
        engine.add_plugin(SpriteShaderPlugin { linear_filtering: true }).unwrap();
        assert!(engine.add_plugin(SpriteShaderPlugin::default()).is_err());

        let after = engine.resources().get::<ShaderRegistry>().unwrap().clone();
        let effect = ShaderDesc {
            name: "fx".into(),
            kind: ShaderKind::Effect { order: 0 },
            wgsl: Arc::from(MIN_SPRITE),
            vertex: None,
            fragment: Some("fs_main".into()),
            compute: None,
            params: Vec::new(),
            textures: Vec::new(),
        };
        let fx_id = after.register("test", effect).unwrap();
        let sp_id = after.register("test", sprite_desc("sp")).unwrap();
        assert_eq!(pre.enable(fx_id), ShaderStatus::Pending);
        assert_eq!(after.enable(sp_id), ShaderStatus::Pending);

        let idx = engine.api_index();
        let ns = idx.namespaces.iter().find(|n| n.name == "engine.shader").expect("engine.shader namespace");
        assert_eq!(ns.version, 2);
        assert_eq!(ns.owner, "render3d");
    }
}
