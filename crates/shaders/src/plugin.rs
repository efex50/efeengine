//! Idempotent engine installation helpers for the shared [`ShaderRegistry`] and mod bridge.

use efeengine_core::prelude::*;

use crate::shader::ShaderRegistry;

struct DenialDrainInstalled;
#[cfg(feature = "mods")]
struct ModBridgeInstalled;

/// Return the engine's shared [`ShaderRegistry`], inserting one with empty renderer capabilities
/// on first installation and registering denial-report draining once in `PostUpdate`.
pub fn ensure_registry(engine: &mut Engine) -> ShaderRegistry {
    let existing = engine.resources().get::<ShaderRegistry>().map(|r| r.clone());
    let registry = match existing {
        Some(existing) => existing,
        None => {
            let created = ShaderRegistry::with_empty_capabilities();
            engine.insert_resource(created.clone());
            created
        }
    };
    let installed = engine.resources().get::<DenialDrainInstalled>().is_some();
    if !installed {
        let drain_reg = registry.clone();
        engine
            .add_system(Stage::PostUpdate, move |_cx: &mut Ctx<'_>| {
                for report in drain_reg.drain_reports() {
                    global_warn(&report);
                }
            })
            .name("shaders_drain_reports");
        engine.insert_resource(DenialDrainInstalled);
    }
    registry
}

/// Install the `engine.shader` v2 namespace and `shaders/` mod asset handler once.
///
/// Fails without storing the installed marker if API registration is already closed or if
/// namespace/function registration returns an error.
#[cfg(feature = "mods")]
pub fn ensure_mod_bridge(engine: &mut Engine) -> Result<(), String> {
    if engine.resources().get::<ModBridgeInstalled>().is_some() {
        return Ok(());
    }
    if !engine.api_open() {
        return Err("API registration is closed (add the shader plugin before the game loop starts)".to_string());
    }
    let registry = ensure_registry(engine);
    crate::shader_mods::install(engine, registry)?;
    engine.insert_resource(ModBridgeInstalled);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use efeengine_core::scripting::ModuleId;

    use super::*;
    use crate::shader::{ShaderAccess, ShaderCapabilities, ShaderDesc, ShaderKind, ShaderStatus};

    const MIN_EFFECT: &str = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";

    fn effect_desc(name: &str) -> ShaderDesc {
        ShaderDesc {
            name: name.into(),
            kind: ShaderKind::Effect { order: 0 },
            wgsl: Arc::from(MIN_EFFECT),
            vertex: None,
            fragment: Some("fs_main".into()),
            compute: None,
            params: Vec::new(),
            textures: Vec::new(),
        }
    }

    #[test]
    fn ensure_registry_starts_with_empty_capabilities_and_unions() {
        let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
        let reg = ensure_registry(&mut engine);
        let reg2 = ensure_registry(&mut engine);

        let id = reg.register("test", effect_desc("fx")).unwrap();
        assert_eq!(reg2.status(id), ShaderStatus::Disabled);
        assert_eq!(reg.enable(id), ShaderStatus::Unsupported);

        reg2.add_capabilities(ShaderCapabilities { scene: true, sprite: false });
        assert_eq!(reg.enable(id), ShaderStatus::Pending);
        let snap = reg.snapshot();
        let reporter = snap.reporter().expect("snapshot reporter");
        assert!(reporter.is_live(id, 1));
        assert!(reporter.report_status(id, 1, ShaderStatus::Ready));
        assert_eq!(reg.status(id), ShaderStatus::Ready);

        // Authorized mod denied without fragment grant emits one report drained in PostUpdate.
        let denied = reg.register_mod(ModuleId(1), 1, "m", ShaderAccess::NONE, effect_desc("d")).unwrap();
        assert_eq!(reg.enable(denied), ShaderStatus::Denied);
        engine.run_frames(1, 1.0 / 60.0);
        assert!(reg.drain_reports().is_empty());
    }

    #[test]
    fn ensure_registry_preserves_preexisting_registry() {
        let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
        let pre = ShaderRegistry::default();
        let id = pre.register("test", effect_desc("fx")).unwrap();
        engine.insert_resource(pre);

        let reg = ensure_registry(&mut engine);
        assert_eq!(reg.enable(id), ShaderStatus::Pending);
    }

    #[cfg(feature = "mods")]
    #[test]
    fn ensure_mod_bridge_is_idempotent_and_rejects_closed_api() {
        let mut closed = Engine::with_config(EngineConfig::headless()).unwrap();
        closed.run_frames(1, 1.0 / 60.0);
        assert!(ensure_mod_bridge(&mut closed).is_err());
        assert!(closed.resources().get::<ModBridgeInstalled>().is_none());

        let mut open = Engine::with_config(EngineConfig::headless()).unwrap();
        ensure_mod_bridge(&mut open).unwrap();
        ensure_mod_bridge(&mut open).unwrap();
        assert!(open.resources().get::<ModBridgeInstalled>().is_some());

        let idx = open.api_index();
        let ns = idx.namespaces.iter().find(|n| n.name == "engine.shader").expect("engine.shader");
        assert_eq!(ns.version, 2);
        assert_eq!(ns.owner, "render3d");
        for name in ["enable", "disable", "set4", "status", "material_id", "draw_sprite", "draw_sprite_ex"] {
            assert!(idx.function("engine.shader", name).is_some(), "missing {name}");
        }
    }
}
