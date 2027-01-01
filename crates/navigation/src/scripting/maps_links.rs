//! Connection, action-link, build and drop host functions for mod-owned maps under `nav`.

use efeengine_core::efevm::{ApiType as T, HostFn, HostOk};
use efeengine_core::math::{Vec2, Vec3};
use efeengine_core::prelude::Engine;
use efeengine_core::scripting::{WIRE_VEC2, WIRE_VEC3, read_wire_vec2, read_wire_vec3};

use crate::units::{NavMode, NavPoint};

use super::maps::{add_link_common, connect_regions, draft_slot_mut};
use super::state::{ERR_INVALID_ARG, ERR_INVALID_HANDLE, ERR_OK, ERR_WRONG_DIMENSION, KIND_MOD_MAP, NS, NavCmd, NavScripts, run};

/// Registers connection, link, build and drop host functions in `nav`.
pub(crate) fn register(engine: &mut Engine, scripts: &NavScripts) -> Result<(), String> {
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let vec2 = || T::Struct(WIRE_VEC2.to_string());
    let vec3 = || T::Struct(WIRE_VEC3.to_string());

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "connect")
            .doc("Connect two waypoints or two adjacent convex polygons (shared edge) in a draft map. Returns 0 or negative ERR_*.")
            .param("map", T::I64)
            .param("from", T::I32)
            .param("to", T::I32)
            .param("both", T::Bool)
            .param("cost", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let (map, from, to, both, cost) = (a.i64(0)?, a.i32(1)?, a.i32(2)?, a.bool(3)?, a.i64(4)?);
            let out = run(c, &sc.shared, |g, w| connect_regions(g, w, map, from, to, both, cost))?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "connect_shared_edges")
            .doc("Automatically connect all collinear overlapping shared edges between convex polygons in a draft map.")
            .param("map", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let map = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| {
                let (slot, hgen, mode) = match draft_slot_mut(g, w, map, "connect_shared_edges") {
                    Ok(v) => v,
                    Err(code) => return code,
                };
                if mode == NavMode::Platform2D {
                    return g.deny(w, "connect_shared_edges", ERR_WRONG_DIMENSION);
                }
                if let Err(code) = g.reserve_cmd(w, "connect_shared_edges") {
                    return code;
                }
                if let Err(code) = g.push_cmd(w, NavCmd::ConnectSharedEdges { slot, hgen }) {
                    return code;
                }
                ERR_OK
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_link2")
            .doc("Add a 2D action link (kind: 0=Step, 1=Jump, 2=Drop, 3=DropThrough, 4=Ladder, 5=Door, 6=Lift, 7=Teleport, 8=Custom).")
            .param("map", T::I64)
            .param("from", vec2())
            .param("to", vec2())
            .param("kind", T::I32)
            .param("both", T::Bool)
            .param("cost", T::I64)
            .param("link_id", T::I64)
            .param("tag", T::I32)
            .param("duration_ticks", T::I32)
            .result("status", T::I32),
        move |c, a, r| {
            let map = a.i64(0)?;
            let (from, to) = (read_wire_vec2(c, a.ptr(1)?)?, read_wire_vec2(c, a.ptr(2)?)?);
            let (kind, both, cost, link_id, tag, duration) = (a.i32(3)?, a.bool(4)?, a.i64(5)?, a.i64(6)?, a.i32(7)?, a.i32(8)?);
            let out = match (from, to) {
                (Some(f), Some(t)) => run(c, &sc.shared, |g, w| {
                    add_link_common(
                        g,
                        w,
                        map,
                        "add_link2",
                        NavPoint::Two(Vec2::from_array(f)),
                        NavPoint::Two(Vec2::from_array(t)),
                        kind,
                        both,
                        cost,
                        link_id,
                        tag,
                        duration,
                    )
                })?,
                _ => run(c, &sc.shared, |g, w| g.deny(w, "add_link2", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_link3")
            .doc("Add a 3D action link (kind: 0=Step, 1=Jump, 2=Drop, 3=DropThrough, 4=Ladder, 5=Door, 6=Lift, 7=Teleport, 8=Custom).")
            .param("map", T::I64)
            .param("from", vec3())
            .param("to", vec3())
            .param("kind", T::I32)
            .param("both", T::Bool)
            .param("cost", T::I64)
            .param("link_id", T::I64)
            .param("tag", T::I32)
            .param("duration_ticks", T::I32)
            .result("status", T::I32),
        move |c, a, r| {
            let map = a.i64(0)?;
            let (from, to) = (read_wire_vec3(c, a.ptr(1)?)?, read_wire_vec3(c, a.ptr(2)?)?);
            let (kind, both, cost, link_id, tag, duration) = (a.i32(3)?, a.bool(4)?, a.i64(5)?, a.i64(6)?, a.i32(7)?, a.i32(8)?);
            let out = match (from, to) {
                (Some(f), Some(t)) => run(c, &sc.shared, |g, w| {
                    add_link_common(
                        g,
                        w,
                        map,
                        "add_link3",
                        NavPoint::Three(Vec3::from_array(f)),
                        NavPoint::Three(Vec3::from_array(t)),
                        kind,
                        both,
                        cost,
                        link_id,
                        tag,
                        duration,
                    )
                })?,
                _ => run(c, &sc.shared, |g, w| g.deny(w, "add_link3", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "build_map")
            .doc("Finalize and publish a draft mod-owned map for path and nearest queries.")
            .param("map", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let map = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| {
                let (slot, hgen, _) = match draft_slot_mut(g, w, map, "build_map") {
                    Ok(v) => v,
                    Err(code) => return code,
                };
                if let Err(code) = g.reserve_cmd(w, "build_map") {
                    return code;
                }
                if let Some(st) = g.mods.get_mut(&w.id)
                    && let Some(ms) = st.mod_maps.get_mut(slot as usize)
                {
                    ms.built = true;
                }
                if let Err(code) = g.push_cmd(w, NavCmd::BuildMap { slot, hgen }) {
                    return code;
                }
                ERR_OK
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "drop_map")
            .doc("Remove a mod-owned map and reclaim its quota and retained bytes.")
            .param("map", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let map = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| {
                let Some(h) = g.validate_owner_handle(w, map, KIND_MOD_MAP) else {
                    return g.deny(w, "drop_map", ERR_INVALID_HANDLE);
                };
                if let Err(code) = g.reserve_cmd(w, "drop_map") {
                    return code;
                }
                let freed = {
                    let Some(st) = g.mods.get_mut(&w.id) else {
                        return ERR_INVALID_HANDLE;
                    };
                    let Some(ms) = st.mod_maps.get_mut(h.slot as usize) else {
                        return ERR_INVALID_HANDLE;
                    };
                    if ms.retired || ms.dropped || ms.generation != h.generation {
                        return g.deny(w, "drop_map", ERR_INVALID_HANDLE);
                    }
                    ms.dropped = true;
                    st.live_mod_maps = st.live_mod_maps.saturating_sub(1);
                    let bytes = std::mem::take(&mut ms.approx_bytes);
                    st.retained_bytes = st.retained_bytes.saturating_sub(bytes);
                    bytes
                };
                let _ = freed;
                if let Err(code) = g.push_cmd(w, NavCmd::DropMap { slot: h.slot, hgen: h.generation }) {
                    return code;
                }
                ERR_OK
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
