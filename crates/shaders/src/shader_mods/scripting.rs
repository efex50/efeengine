//! The `engine.shader` v1 script namespace (design section 5).

use efeengine_core::efevm::{ApiType as T, Caller, HostFn, HostOk, Trap};
use efeengine_core::prelude::Engine;
use efeengine_core::scripting::ScriptHost;

use crate::shader::{ShaderId, ShaderStatus};

use super::state::{NS, NS_VERSION, OWNER, ShaderModState};

fn caller_shader(c: &mut Caller<'_, ScriptHost>, state: &ShaderModState, name: &str) -> Result<Option<ShaderId>, Trap> {
    let module = c.host().current_module().ok_or_else(|| Trap::Host("engine.shader: called outside a module".into()))?;
    Ok(state.lookup_for_module(module, name))
}

pub(super) fn register(engine: &mut Engine, state: ShaderModState) -> Result<(), String> {
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());

    map_err(engine.define_namespace(
        NS,
        NS_VERSION,
        OWNER,
        "Control shaders declared by the calling mod in [[meta.shader]]. Only the caller's own shaders are reachable (anything else returns status 3, Unknown). Status codes: 0 Ready, 1 Pending, 2 Disabled, 3 Unknown, 4 Denied, 5 Unsupported, 6 BadArgument, 7 Limit, 8 Pipeline, 9 DeviceLost. `material_id` returns a positive MaterialHandle id or a negative status.",
    ))?;

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    // enable(name: str) -> i32
    let s = state.clone();
    reg!(
        HostFn::new(NS, "enable")
            .doc("Enable one of the calling mod's shaders. Returns a ShaderStatus code (never traps on ordinary failures).")
            .param("name", T::Str)
            .result("status", T::I32),
        move |c, a, r| {
            let name = c.read_str(a.str(0)?)?;
            let status = match caller_shader(c, &s, &name)? {
                Some(id) => s.registry().enable(id),
                None => ShaderStatus::Unknown,
            };
            r.set_i32(0, status as i32)?;
            Ok(HostOk::Continue)
        }
    );

    // disable(name: str) -> i32
    let s = state.clone();
    reg!(
        HostFn::new(NS, "disable")
            .doc("Disable one of the calling mod's shaders (idempotent). Returns a ShaderStatus code.")
            .param("name", T::Str)
            .result("status", T::I32),
        move |c, a, r| {
            let name = c.read_str(a.str(0)?)?;
            let status = match caller_shader(c, &s, &name)? {
                Some(id) => s.registry().disable(id),
                None => ShaderStatus::Unknown,
            };
            r.set_i32(0, status as i32)?;
            Ok(HostOk::Continue)
        }
    );

    // set4(name: str, slot: i32, x: f32, y: f32, z: f32, w: f32) -> i32
    let s = state.clone();
    reg!(
        HostFn::new(NS, "set4")
            .doc("Set vec4 parameter `slot` (0..params.len()) of one of the calling mod's shaders. Validates bounds and finiteness; may precede enable. Returns a ShaderStatus code.")
            .param("name", T::Str)
            .param("slot", T::I32)
            .param("x", T::F32)
            .param("y", T::F32)
            .param("z", T::F32)
            .param("w", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let name = c.read_str(a.str(0)?)?;
            let slot = a.i32(1)?;
            let value = [a.f32(2)?, a.f32(3)?, a.f32(4)?, a.f32(5)?];
            let status = match caller_shader(c, &s, &name)? {
                None => ShaderStatus::Unknown,
                Some(id) => match u32::try_from(slot) {
                    Ok(slot_u32) => s.registry().set_param(id, slot_u32, value),
                    Err(_) => ShaderStatus::BadArgument,
                },
            };
            r.set_i32(0, status as i32)?;
            Ok(HostOk::Continue)
        }
    );

    // status(name: str) -> i32
    let s = state.clone();
    reg!(
        HostFn::new(NS, "status")
            .doc("Pure status query for one of the calling mod's shaders. Never mutates state or emits warnings.")
            .param("name", T::Str)
            .result("status", T::I32),
        move |c, a, r| {
            let name = c.read_str(a.str(0)?)?;
            let status = match caller_shader(c, &s, &name)? {
                Some(id) => s.registry().status(id),
                None => ShaderStatus::Unknown,
            };
            r.set_i32(0, status as i32)?;
            Ok(HostOk::Continue)
        }
    );

    // material_id(name: str) -> i64
    let s = state;
    reg!(
        HostFn::new(NS, "material_id")
            .doc("Return the positive standalone MaterialHandle id for one of the calling mod's material shaders, or a negative ShaderStatus code.")
            .param("name", T::Str)
            .result("material_id", T::I64),
        move |c, a, r| {
            let name = c.read_str(a.str(0)?)?;
            let out = match caller_shader(c, &s, &name)? {
                None => -(ShaderStatus::Unknown as i64),
                Some(id) => match s.registry().material_status(id) {
                    Ok(handle) => i64::from(handle.id),
                    Err(status) => -(status as i64),
                },
            };
            r.set_i64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
