//! Canonical `repr(C)` wire vector structs (`BukeVec2`, `BukeVec3`, `BukeVec4`) shared by host
//! scripting namespaces that pass `Vec2`, `Vec3` or `Vec4` values through the script ABI.
//!
//! Layout matches `buke::structs::wire_vec_desc`: `n` (`2..=4`) little-endian `f64` fields named
//! `x`, `y`, `z`, `w` at offsets `0, 8, 16, 24`, alignment `8`, non-component (`component = None`).

use efevm::{Caller, FieldDesc, GuestSlice, Prim, StructDesc, Trap};

use crate::Engine;
use crate::engine::scripting::ScriptHost;

/// Canonical wire struct name for `Vec2` (`f64` x, y).
pub const WIRE_VEC2: &str = "BukeVec2";
/// Canonical wire struct name for `Vec3` (`f64` x, y, z).
pub const WIRE_VEC3: &str = "BukeVec3";
/// Canonical wire struct name for `Vec4` (`f64` x, y, z, w).
pub const WIRE_VEC4: &str = "BukeVec4";

const AXES: [&str; 4] = ["x", "y", "z", "w"];

/// Canonical wire struct name for a vector of `n` (`2..=4`) `f64` coordinates.
pub fn wire_vec_name(n: u8) -> Option<&'static str> {
    match n {
        2 => Some(WIRE_VEC2),
        3 => Some(WIRE_VEC3),
        4 => Some(WIRE_VEC4),
        _ => None,
    }
}

/// Build the canonical [`StructDesc`] for `BukeVec2`, `BukeVec3` or `BukeVec4` (`f64` fields).
pub fn wire_vec_desc(n: u8, owner: &str) -> Result<StructDesc, String> {
    let name = wire_vec_name(n).ok_or_else(|| format!("invalid wire vector arity {n} (expected 2..=4)"))?;
    let mut desc = StructDesc::new(name, u32::from(n) * 8, 8).doc(format!("Wire representation of `Vec{n}` (`f64` coordinates)."));
    for (i, axis) in AXES.iter().take(usize::from(n)).enumerate() {
        desc = desc.field(FieldDesc::new(*axis, (i as u32) * 8, Prim::F64, 1));
    }
    desc.owner = owner.to_string();
    Ok(desc)
}

/// Return the vector arity (`2..=4`) when `desc` matches the canonical non-component layout.
pub fn is_canonical_wire_vec(desc: &StructDesc) -> Option<u8> {
    let n = match desc.name.as_str() {
        WIRE_VEC2 => 2,
        WIRE_VEC3 => 3,
        WIRE_VEC4 => 4,
        _ => return None,
    };
    let count = usize::from(n);
    let ok = desc.component.is_none()
        && desc.align == 8
        && desc.size == u32::from(n) * 8
        && desc.fields.len() == count
        && desc
            .fields
            .iter()
            .zip(AXES.iter().take(count))
            .enumerate()
            .all(|(i, (f, axis))| f.name == *axis && f.ty == Prim::F64 && f.count == 1 && f.offset == (i as u32) * 8);
    ok.then_some(n)
}

/// Register `BukeVec2`, `BukeVec3` or `BukeVec4` once in the engine's API index.
///
/// If the struct is already registered with the canonical layout this returns `Ok(())`. If it
/// is already registered with any other layout (or as a component), an error is returned.
pub fn ensure_wire_vec(engine: &mut Engine, n: u8, owner: &str) -> Result<(), String> {
    let name = wire_vec_name(n).ok_or_else(|| format!("invalid wire vector arity {n} (expected 2..=4)"))?;
    if let Some(existing) = engine.api_index().struct_type(name) {
        return if is_canonical_wire_vec(existing) == Some(n) {
            Ok(())
        } else {
            Err(format!("wire vector `{name}` is already registered with a non-canonical layout"))
        };
    }
    let desc = wire_vec_desc(n, owner)?;
    engine.register_struct(desc).map(|_| ()).map_err(|e| e.to_string())
}

fn read_wire_array<const N: usize>(c: &Caller<'_, ScriptHost>, ptr: u64) -> Result<Option<[f32; N]>, Trap> {
    let byte_len = N * 8;
    let bytes = c.read_bytes(GuestSlice::new(ptr, byte_len as u64))?;
    if bytes.len() != byte_len {
        return Err(Trap::OutOfBounds);
    }
    let mut out = [0.0f32; N];
    for (i, slot) in out.iter_mut().enumerate() {
        let off = i * 8;
        let mut arr = [0u8; 8];
        arr.copy_from_slice(&bytes[off..off + 8]);
        let v = f64::from_le_bytes(arr);
        if !v.is_finite() {
            return Ok(None);
        }
        let f = v as f32;
        if !f.is_finite() {
            return Ok(None);
        }
        *slot = f;
    }
    Ok(Some(out))
}

fn write_wire_array<const N: usize>(c: &mut Caller<'_, ScriptHost>, ptr: u64, v: [f32; N]) -> Result<(), Trap> {
    let mut buf = [0u8; 32];
    let byte_len = N * 8;
    for (i, &coord) in v.iter().enumerate() {
        let off = i * 8;
        buf[off..off + 8].copy_from_slice(&f64::from(coord).to_le_bytes());
    }
    c.write_bytes(ptr, &buf[..byte_len])
}

/// Read a canonical `BukeVec2` (`f64 x, y`) from guest memory.
///
/// Returns `Ok(None)` if any coordinate is non-finite in `f64` or overflows to non-finite `f32`.
pub fn read_wire_vec2(c: &Caller<'_, ScriptHost>, ptr: u64) -> Result<Option<[f32; 2]>, Trap> {
    read_wire_array(c, ptr)
}

/// Read a canonical `BukeVec3` (`f64 x, y, z`) from guest memory.
///
/// Returns `Ok(None)` if any coordinate is non-finite in `f64` or overflows to non-finite `f32`.
pub fn read_wire_vec3(c: &Caller<'_, ScriptHost>, ptr: u64) -> Result<Option<[f32; 3]>, Trap> {
    read_wire_array(c, ptr)
}

/// Read a canonical `BukeVec4` (`f64 x, y, z, w`) from guest memory.
///
/// Returns `Ok(None)` if any coordinate is non-finite in `f64` or overflows to non-finite `f32`.
pub fn read_wire_vec4(c: &Caller<'_, ScriptHost>, ptr: u64) -> Result<Option<[f32; 4]>, Trap> {
    read_wire_array(c, ptr)
}

/// Write a `Vec2` as a canonical `BukeVec2` (`f64 x, y`) to guest memory.
pub fn write_wire_vec2(c: &mut Caller<'_, ScriptHost>, ptr: u64, v: [f32; 2]) -> Result<(), Trap> {
    write_wire_array(c, ptr, v)
}

/// Write a `Vec3` as a canonical `BukeVec3` (`f64 x, y, z`) to guest memory.
pub fn write_wire_vec3(c: &mut Caller<'_, ScriptHost>, ptr: u64, v: [f32; 3]) -> Result<(), Trap> {
    write_wire_array(c, ptr, v)
}

/// Write a `Vec4` as a canonical `BukeVec4` (`f64 x, y, z, w`) to guest memory.
pub fn write_wire_vec4(c: &mut Caller<'_, ScriptHost>, ptr: u64, v: [f32; 4]) -> Result<(), Trap> {
    write_wire_array(c, ptr, v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::config::EngineConfig;
    use efevm::{ApiType, FuncType, FunctionBuilder, HostFn, HostOk, ModuleBuilder};
    use std::sync::{Arc, Mutex};

    #[test]
    fn canonical_layout_and_arity_checks() {
        for bad in [0u8, 1, 5, 255] {
            assert_eq!(wire_vec_name(bad), None);
            assert!(wire_vec_desc(bad, "owner").is_err());
        }
        for (n, name, axes) in
            [(2u8, "BukeVec2", &["x", "y"][..]), (3, "BukeVec3", &["x", "y", "z"]), (4, "BukeVec4", &["x", "y", "z", "w"])]
        {
            let desc = wire_vec_desc(n, "test_owner").unwrap();
            assert_eq!(desc.name, name);
            assert_eq!(desc.owner, "test_owner");
            assert_eq!(desc.size, u32::from(n) * 8);
            assert_eq!(desc.align, 8);
            assert!(desc.component.is_none());
            assert_eq!(desc.fields.len(), axes.len());
            for (i, (f, axis)) in desc.fields.iter().zip(axes).enumerate() {
                assert_eq!((f.name.as_str(), f.offset, f.ty, f.count), (*axis, (i as u32) * 8, Prim::F64, 1));
            }
            assert_eq!(is_canonical_wire_vec(&desc), Some(n));
        }

        let bad_field =
            StructDesc::new(WIRE_VEC2, 16, 8).field(FieldDesc::new("x", 0, Prim::F32, 1)).field(FieldDesc::new("y", 8, Prim::F64, 1));
        assert_eq!(is_canonical_wire_vec(&bad_field), None);
    }

    #[test]
    fn ensure_wire_vec_is_idempotent_and_rejects_collision() {
        let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
        assert!(ensure_wire_vec(&mut engine, 1, "a").is_err());
        assert!(ensure_wire_vec(&mut engine, 2, "a").is_ok());
        assert!(ensure_wire_vec(&mut engine, 2, "b").is_ok());
        assert!(ensure_wire_vec(&mut engine, 4, "a").is_ok());
        assert!(engine.api_index().struct_type(WIRE_VEC2).is_some());
        assert!(engine.api_index().struct_type(WIRE_VEC4).is_some());

        let bad = StructDesc::new(WIRE_VEC3, 12, 4)
            .field(FieldDesc::new("x", 0, Prim::F32, 1))
            .field(FieldDesc::new("y", 4, Prim::F32, 1))
            .field(FieldDesc::new("z", 8, Prim::F32, 1));
        engine.register_struct(bad).unwrap();
        let err = ensure_wire_vec(&mut engine, 3, "c").unwrap_err();
        assert!(err.contains("non-canonical"), "{err}");
    }

    #[test]
    fn read_and_write_round_trip_and_reject_non_finite() {
        let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
        engine.define_namespace("test", 1, "t", "Wire vec test.").unwrap();
        ensure_wire_vec(&mut engine, 2, "t").unwrap();
        ensure_wire_vec(&mut engine, 4, "t").unwrap();

        let results: Arc<Mutex<Vec<Option<[f32; 4]>>>> = Arc::new(Mutex::new(Vec::new()));
        let read2_res: Arc<Mutex<Vec<Option<[f32; 2]>>>> = Arc::new(Mutex::new(Vec::new()));
        let out_res = Arc::clone(&results);
        let out_r2 = Arc::clone(&read2_res);
        engine
            .register_host_fn(
                HostFn::new("test", "read4")
                    .doc("Read a vec4.")
                    .param("v", ApiType::Struct(WIRE_VEC4.to_string()))
                    .result("ok", ApiType::I32),
                move |c, a, r| {
                    let v = read_wire_vec4(c, a.ptr(0)?)?;
                    let ok = v.is_some();
                    out_res.lock().unwrap().push(v);
                    r.set_i32(0, i32::from(ok))?;
                    Ok(HostOk::Continue)
                },
            )
            .unwrap();
        engine
            .register_host_fn(
                HostFn::new("test", "read2")
                    .doc("Read a vec2.")
                    .param("v", ApiType::Struct(WIRE_VEC2.to_string()))
                    .result("ok", ApiType::I32),
                move |c, a, r| {
                    let v = read_wire_vec2(c, a.ptr(0)?)?;
                    let ok = v.is_some();
                    out_r2.lock().unwrap().push(v);
                    r.set_i32(0, i32::from(ok))?;
                    Ok(HostOk::Continue)
                },
            )
            .unwrap();
        engine
            .register_host_fn(
                HostFn::new("test", "write2").doc("Write a vec2.").param("out", ApiType::Struct(WIRE_VEC2.to_string())),
                |c, a, _| write_wire_vec2(c, a.ptr(0)?, [1.5, -2.25]).map(|()| HostOk::Continue),
            )
            .unwrap();

        let read4_ty = engine.api_index().function("test", "read4").unwrap().func_type();
        let read2_ty = engine.api_index().function("test", "read2").unwrap().func_type();
        let write_ty = engine.api_index().function("test", "write2").unwrap().func_type();
        let mut mb = ModuleBuilder::new();
        let read4_fn = mb.import("test", "read4", read4_ty);
        let read2_fn = mb.import("test", "read2", read2_ty);
        let write_fn = mb.import("test", "write2", write_ty);
        mb.memory(1, None);
        let pack = |vals: [f64; 4]| -> Vec<u8> { vals.iter().flat_map(|v| v.to_le_bytes()).collect() };
        mb.data(0, &pack([1.0, -2.0, 3.5, 0.25]));
        mb.data(32, &pack([1.0, f64::NAN, 0.0, 0.0]));
        mb.data(64, &pack([1.0, 0.0, f64::INFINITY, 0.0]));
        mb.data(96, &pack([1.0, 0.0, 0.0, 1e300]));
        let mut f = FunctionBuilder::new(8);
        for off in [0i64, 32, 64, 96] {
            f.const_i64(2, off);
            f.call(read4_fn, 2);
        }
        f.const_i64(2, 128);
        f.call(write_fn, 2);
        f.const_i64(2, 128);
        f.call(read2_fn, 2);
        f.ret(0);
        let id = mb.add_func(FuncType::new([efevm::ValType::F32], []), f);
        mb.export_func("frame", id);
        let module = mb.finish().unwrap();
        engine.load_mod(&module.encode(), crate::engine::scripting::ModOptions::new("wv").allow("test")).unwrap();
        engine.run_frames(1, 1.0 / 60.0);

        let got = results.lock().unwrap().clone();
        assert_eq!(got, vec![Some([1.0, -2.0, 3.5, 0.25]), None, None, None]);
        assert_eq!(read2_res.lock().unwrap().clone(), vec![Some([1.5, -2.25])]);
    }
}
