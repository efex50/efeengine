//! The `engine.shader` v2 script namespace (design section 5; 2D layered sprite API).

use efeengine_core::efevm::{ApiType as T, Caller, GuestSlice, HostFn, HostOk, Trap};
use efeengine_core::prelude::{Engine, TextureHandle};
use efeengine_core::scripting::{ScriptHost, WIRE_VEC2, WIRE_VEC4, ensure_wire_vec, read_wire_vec2, read_wire_vec4};

use crate::shader::{MAX_NAME_BYTES, ShaderId, ShaderStatus, SpriteQuad, SpriteSubmissions};

use super::state::{NS, NS_VERSION, OWNER, ShaderModState};

fn caller_shader(c: &mut Caller<'_, ScriptHost>, state: &ShaderModState, name: &str) -> Result<Option<ShaderId>, Trap> {
    let module = c.host().current_module().ok_or_else(|| Trap::Host("engine.shader: called outside a module".into()))?;
    Ok(state.lookup_for_module(module, name))
}

fn submit_script_sprite(
    c: &mut Caller<'_, ScriptHost>,
    state: &ShaderModState,
    subs: &SpriteSubmissions,
    name_slice: GuestSlice,
    quad: Option<SpriteQuad>,
) -> Result<ShaderStatus, Trap> {
    let module = c.host().current_module().ok_or_else(|| Trap::Host("engine.shader: called outside a module".into()))?;
    // Reject overlong names before copying guest memory; malformed pointers still trap.
    if name_slice.len > MAX_NAME_BYTES as u64 {
        return Ok(ShaderStatus::BadArgument);
    }
    let Some(quad) = quad else {
        return Ok(ShaderStatus::BadArgument);
    };
    let name = c.read_str(name_slice)?;
    Ok(match state.lookup_for_module(module, &name) {
        Some(id) => subs.submit(id, quad),
        None => ShaderStatus::Unknown,
    })
}

pub(super) fn register(engine: &mut Engine, state: ShaderModState) -> Result<(), String> {
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());

    map_err(engine.define_namespace(
        NS,
        NS_VERSION,
        OWNER,
        "Control shaders declared by the calling mod in [[meta.shader]]. Only the caller's own shaders are reachable (anything else returns status 3, Unknown). Status codes: 0 Ready, 1 Pending, 2 Disabled, 3 Unknown, 4 Denied, 5 Unsupported, 6 BadArgument, 7 Limit, 8 Pipeline, 9 DeviceLost. `material_id` returns a positive MaterialHandle id or a negative status. `draw_sprite` and `draw_sprite_ex` take `layer` (`i32`) and canonical `Vec2`/`Vec4` wire vectors. `set_texture` binds a live texture id (0 = white fallback) to a declared sprite texture slot when `shader.textures` is granted.",
    ))?;
    ensure_wire_vec(engine, 2, OWNER)?;
    ensure_wire_vec(engine, 4, OWNER)?;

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
    let s = state.clone();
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

    let vec2 = || T::Struct(WIRE_VEC2.to_string());
    let vec4 = || T::Struct(WIRE_VEC4.to_string());

    // draw_sprite(name: str, layer: i32, pos: Vec2, size: Vec2, color: Vec4) -> i32
    let subs = state.registry().sprite_submissions();
    let s = state.clone();
    reg!(
        HostFn::new(NS, "draw_sprite")
            .doc("Queue one unrotated sprite quad with zero data0/data1 on `layer` for the current frame using a sprite shader owned by the calling mod. Returns a ShaderStatus code (0 Ready or 1 Pending accepted).")
            .param("name", T::Str)
            .param("layer", T::I32)
            .param("pos", vec2())
            .param("size", vec2())
            .param("color", vec4())
            .result("status", T::I32),
        move |c, a, r| {
            let name_slice = a.str(0)?;
            let layer = a.i32(1)?;
            let pos = read_wire_vec2(c, a.ptr(2)?)?;
            let size = read_wire_vec2(c, a.ptr(3)?)?;
            let color = read_wire_vec4(c, a.ptr(4)?)?;
            let quad = match (pos, size, color) {
                (Some(center), Some(size), Some(color)) => {
                    Some(SpriteQuad { center, size, radians: 0.0, layer, color, data0: [0.0; 4], data1: [0.0; 4] })
                }
                _ => None,
            };
            let status = submit_script_sprite(c, &s, &subs, name_slice, quad)?;
            r.set_i32(0, status as i32)?;
            Ok(HostOk::Continue)
        }
    );

    // draw_sprite_ex(name: str, layer: i32, pos: Vec2, size: Vec2, radians: f32, color: Vec4, data0: Vec4, data1: Vec4) -> i32
    let subs = state.registry().sprite_submissions();
    let state_for_tex = state.clone();
    let s = state;
    reg!(
        HostFn::new(NS, "draw_sprite_ex")
            .doc("Queue one rotated sprite quad with per-instance `data0`/`data1` on `layer` for the current frame using a sprite shader owned by the calling mod. Returns a ShaderStatus code (0 Ready or 1 Pending accepted).")
            .param("name", T::Str)
            .param("layer", T::I32)
            .param("pos", vec2())
            .param("size", vec2())
            .param("radians", T::F32)
            .param("color", vec4())
            .param("data0", vec4())
            .param("data1", vec4())
            .result("status", T::I32),
        move |c, a, r| {
            let name_slice = a.str(0)?;
            let layer = a.i32(1)?;
            let pos = read_wire_vec2(c, a.ptr(2)?)?;
            let size = read_wire_vec2(c, a.ptr(3)?)?;
            let radians = a.f32(4)?;
            let color = read_wire_vec4(c, a.ptr(5)?)?;
            let data0 = read_wire_vec4(c, a.ptr(6)?)?;
            let data1 = read_wire_vec4(c, a.ptr(7)?)?;
            let quad = match (pos, size, color, data0, data1) {
                (Some(center), Some(size), Some(color), Some(data0), Some(data1)) => {
                    Some(SpriteQuad { center, size, radians, layer, color, data0, data1 })
                }
                _ => None,
            };
            let status = submit_script_sprite(c, &s, &subs, name_slice, quad)?;
            r.set_i32(0, status as i32)?;
            Ok(HostOk::Continue)
        }
    );

    // set_texture(name: str, slot: i32, texture: i32) -> i32
    let s = state_for_tex;
    reg!(
        HostFn::new(NS, "set_texture")
            .doc("Bind a live texture handle id (0 = none / white fallback) to declared sprite shader texture `slot` (0..textures.len()). Negative or unknown slots and texture ids, and another mod's private shader PNG textures, return status 6 (BadArgument) without changing the slot. Requires `shader.textures` permission (else status 4, Denied). Returns a ShaderStatus code.")
            .param("name", T::Str)
            .param("slot", T::I32)
            .param("texture", T::I32)
            .result("status", T::I32),
        move |c, a, r| {
            let name_slice = a.str(0)?;
            let slot = a.i32(1)?;
            let texture = a.i32(2)?;
            let module = c.host().current_module().ok_or_else(|| Trap::Host("engine.shader: called outside a module".into()))?;
            let status = if name_slice.len > MAX_NAME_BYTES as u64 {
                ShaderStatus::BadArgument
            } else {
                let name = c.read_str(name_slice)?;
                match s.lookup_for_module(module, &name) {
                    None => ShaderStatus::Unknown,
                    Some(id) => match (u32::try_from(slot), u32::try_from(texture)) {
                        (Ok(slot_u32), Ok(tex_u32)) if s.can_use_texture(module, tex_u32) => {
                            s.registry().set_texture(id, slot_u32, TextureHandle { id: tex_u32 })
                        }
                        _ => ShaderStatus::BadArgument,
                    },
                }
            };
            r.set_i32(0, status as i32)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
