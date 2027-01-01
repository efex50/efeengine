//! Map/filter lookup, path & nearest queries, result reading, validation, cancel and release.

use std::sync::Arc;

use efeengine_core::efevm::{ApiType as T, HostFn, HostOk};
use efeengine_core::math::{Vec2, Vec3};
use efeengine_core::prelude::Engine;
use efeengine_core::scripting::{WIRE_VEC2, WIRE_VEC3, read_wire_vec2, read_wire_vec3};

use crate::config::DEFAULT_MAX_STATES;
use crate::units::{NavExtent, NavMode, NavPoint};

use super::state::{
    ERR_INVALID_ARG, ERR_INVALID_HANDLE, ERR_LIMIT, ERR_UNAVAILABLE, ERR_WRONG_DIMENSION, FilterRef, GameMapRef, Inner, KIND_FILTER,
    KIND_GAME_MAP, KIND_MOD_MAP, KIND_REQUEST, MAX_HANDLE_SLOTS, MAX_MOD_OUTSTANDING_REQUESTS, MAX_MOD_OWN_MAP_EXTENT,
    MAX_MOD_SEARCH_STATES, MAX_MOD_SEARCHES_PER_FRAME, MAX_TRUSTED_REQUESTS, MapTarget, NS, NavCmd, NavScripts, PublishedRequest,
    RequestSlot, Who, decode_handle, encode_handle, mode_to_i32, run, script_owner_key,
};

fn lookup_game_map(g: &mut Inner, scripts: &NavScripts, w: &Who, name: &str) -> i64 {
    if let Err(code) = g.reserve_read(w, "map") {
        return i64::from(code);
    }
    let snap = scripts.snap_read();
    if !snap.active {
        return i64::from(g.deny(w, "map", ERR_UNAVAILABLE));
    }
    let Some(&info) = snap.game_maps.get(name) else {
        return i64::from(ERR_INVALID_HANDLE);
    };
    let st = match g.ensure_mod(w) {
        Ok(s) => s,
        Err(code) => return i64::from(code),
    };
    if let Some((idx, Some(existing))) = st.game_map_refs.iter().enumerate().find(|(_, e)| e.as_ref().is_some_and(|m| m.id == info.id)) {
        return encode_handle(KIND_GAME_MAP, st.lease, idx as u32, existing.generation).unwrap_or(i64::from(ERR_LIMIT));
    }
    if st.game_map_refs.len() >= MAX_HANDLE_SLOTS {
        return i64::from(g.deny(w, "map", ERR_LIMIT));
    }
    let idx = st.game_map_refs.len() as u32;
    let generation = 1;
    st.game_map_refs.push(Some(GameMapRef { generation, id: info.id, mode: info.mode }));
    encode_handle(KIND_GAME_MAP, st.lease, idx, generation).unwrap_or(i64::from(ERR_LIMIT))
}

fn lookup_filter(g: &mut Inner, scripts: &NavScripts, w: &Who, name: &str) -> i64 {
    if let Err(code) = g.reserve_read(w, "filter") {
        return i64::from(code);
    }
    let snap = scripts.snap_read();
    if !snap.active {
        return i64::from(g.deny(w, "filter", ERR_UNAVAILABLE));
    }
    let Some(&fid) = snap.game_filters.get(name) else {
        return i64::from(ERR_INVALID_HANDLE);
    };
    let st = match g.ensure_mod(w) {
        Ok(s) => s,
        Err(code) => return i64::from(code),
    };
    if let Some((idx, Some(existing))) = st.filter_refs.iter().enumerate().find(|(_, e)| e.as_ref().is_some_and(|f| f.id == fid)) {
        return encode_handle(KIND_FILTER, st.lease, idx as u32, existing.generation).unwrap_or(i64::from(ERR_LIMIT));
    }
    if st.filter_refs.len() >= MAX_HANDLE_SLOTS {
        return i64::from(g.deny(w, "filter", ERR_LIMIT));
    }
    let idx = st.filter_refs.len() as u32;
    let generation = 1;
    st.filter_refs.push(Some(FilterRef { generation, id: fid }));
    encode_handle(KIND_FILTER, st.lease, idx, generation).unwrap_or(i64::from(ERR_LIMIT))
}

fn alloc_request_slot(
    g: &mut Inner,
    w: &Who,
    func: &'static str,
    mode: NavMode,
    map_id: crate::ids::MapId,
) -> Result<(u32, u32, i64), i32> {
    g.reserve_cmd(w, func)?;
    let st = g.ensure_mod(w)?;
    let max_out = if w.trusted { MAX_TRUSTED_REQUESTS } else { MAX_MOD_OUTSTANDING_REQUESTS };
    if st.outstanding_requests >= max_out {
        return Err(g.deny(w, func, ERR_LIMIT));
    }
    if !w.trusted && st.searches_this_frame >= MAX_MOD_SEARCHES_PER_FRAME {
        return Err(g.deny(w, func, ERR_LIMIT));
    }
    let reusable = st.requests.iter().position(|s| !s.alive && !s.retired && !s.releasing);
    let (slot_idx, generation) = if let Some(idx) = reusable {
        let slot = &mut st.requests[idx];
        let next_gen = slot.generation.wrapping_add(1);
        if next_gen == 0 || u64::from(next_gen) >= (1u64 << 28) {
            slot.retired = true;
            return Err(g.deny(w, func, ERR_LIMIT));
        }
        slot.generation = next_gen;
        slot.alive = true;
        slot.cancelled = false;
        slot.releasing = false;
        slot.mode = mode;
        slot.runtime_id = None;
        slot.published = Arc::new(PublishedRequest::pending(mode, map_id));
        slot.retained_bytes = 0;
        (idx as u32, next_gen)
    } else {
        if st.requests.len() >= MAX_HANDLE_SLOTS {
            return Err(g.deny(w, func, ERR_LIMIT));
        }
        let idx = st.requests.len() as u32;
        st.requests.push(RequestSlot {
            generation: 1,
            retired: false,
            alive: true,
            cancelled: false,
            releasing: false,
            mode,
            runtime_id: None,
            published: Arc::new(PublishedRequest::pending(mode, map_id)),
            retained_bytes: 0,
        });
        (idx, 1)
    };
    let Some(handle) = encode_handle(KIND_REQUEST, st.lease, slot_idx, generation) else {
        let slot = &mut st.requests[slot_idx as usize];
        slot.alive = false;
        return Err(g.deny(w, func, ERR_LIMIT));
    };
    st.outstanding_requests += 1;
    if !w.trusted {
        st.searches_this_frame += 1;
    }
    Ok((slot_idx, generation, handle))
}

pub(super) fn check_request_slot<'a>(g: &'a Inner, w: &Who, raw_req: i64) -> Option<(u32, &'a RequestSlot)> {
    let h = g.validate_owner_handle(w, raw_req, KIND_REQUEST)?;
    let st = g.mods.get(&w.id)?;
    let slot = st.requests.get(h.slot as usize)?;
    if !slot.alive || slot.releasing || slot.retired || slot.generation != h.generation {
        return None;
    }
    Some((h.slot, slot))
}

pub(super) fn read_published_req(
    g: &mut Inner,
    scripts: &NavScripts,
    w: &Who,
    raw_req: i64,
    func: &'static str,
) -> Result<(Arc<PublishedRequest>, bool), i32> {
    g.reserve_read(w, func)?;
    let Some(h) = g.validate_owner_handle(w, raw_req, KIND_REQUEST) else {
        return Err(g.deny(w, func, ERR_INVALID_HANDLE));
    };
    let cancelled = {
        let Some(st) = g.mods.get(&w.id) else {
            return Err(ERR_INVALID_HANDLE);
        };
        let Some(slot) = st.requests.get(h.slot as usize) else {
            return Err(ERR_INVALID_HANDLE);
        };
        if !slot.alive || slot.releasing || slot.retired || slot.generation != h.generation {
            return Err(g.deny(w, func, ERR_INVALID_HANDLE));
        }
        slot.cancelled
    };
    let snap = scripts.snap_read();
    if let Some(pub_req) = snap.requests.get(&(w.id, h.slot, h.generation)) {
        return Ok((pub_req.clone(), cancelled));
    }
    let st = g.mods.get(&w.id).ok_or(ERR_INVALID_HANDLE)?;
    let slot = st.requests.get(h.slot as usize).ok_or(ERR_INVALID_HANDLE)?;
    Ok((slot.published.clone(), cancelled))
}

fn submit_path(
    g: &mut Inner,
    w: &Who,
    func: &'static str,
    raw_map: i64,
    start: NavPoint,
    goal: NavPoint,
    filter_raw: i64,
    partial: bool,
    is_3d: bool,
) -> i64 {
    let Some((target, mode)) = g.validate_map_handle(w, raw_map) else {
        return i64::from(g.deny(w, func, ERR_INVALID_HANDLE));
    };
    if is_3d != mode.is_3d() {
        return i64::from(g.deny(w, func, ERR_WRONG_DIMENSION));
    }
    let filter = match g.resolve_filter_handle(w, filter_raw) {
        Ok(f) => f,
        Err(code) => return i64::from(g.deny(w, func, code)),
    };
    let map_id = match target {
        MapTarget::Game(id) => id,
        MapTarget::ModOwned { .. } => crate::ids::MapId::INVALID,
    };
    let (slot, hgen, handle) = match alloc_request_slot(g, w, func, mode, map_id) {
        Ok(v) => v,
        Err(code) => return i64::from(code),
    };
    let max_states = if w.trusted { DEFAULT_MAX_STATES } else { MAX_MOD_SEARCH_STATES };
    let owner = script_owner_key(w.id, w.generation);
    if let Err(code) =
        g.push_cmd(w, NavCmd::RequestPath { req_slot: slot, req_gen: hgen, target, start, goal, filter, partial, max_states, owner })
    {
        return i64::from(code);
    }
    handle
}

fn submit_nearest(
    g: &mut Inner,
    w: &Who,
    func: &'static str,
    raw_map: i64,
    point: NavPoint,
    horizontal: f32,
    up: f32,
    down: f32,
    filter_raw: i64,
    is_3d: bool,
) -> i64 {
    let Some((target, mode)) = g.validate_map_handle(w, raw_map) else {
        return i64::from(g.deny(w, func, ERR_INVALID_HANDLE));
    };
    if is_3d != mode.is_3d() {
        return i64::from(g.deny(w, func, ERR_WRONG_DIMENSION));
    }
    let extent = NavExtent { horizontal, up, down };
    if extent.validate().is_err() {
        return i64::from(g.deny(w, func, ERR_INVALID_ARG));
    }
    if !w.trusted {
        let (max_h, max_u, max_d) = match target {
            MapTarget::Game(_) => (g.max_mod_horizontal, g.max_mod_up, g.max_mod_down),
            MapTarget::ModOwned { .. } => (MAX_MOD_OWN_MAP_EXTENT, MAX_MOD_OWN_MAP_EXTENT, MAX_MOD_OWN_MAP_EXTENT),
        };
        if horizontal > max_h || up > max_u || down > max_d {
            return i64::from(g.deny(w, func, ERR_LIMIT));
        }
    }
    let filter = match g.resolve_filter_handle(w, filter_raw) {
        Ok(f) => f,
        Err(code) => return i64::from(g.deny(w, func, code)),
    };
    let map_id = match target {
        MapTarget::Game(id) => id,
        MapTarget::ModOwned { .. } => crate::ids::MapId::INVALID,
    };
    let (slot, hgen, handle) = match alloc_request_slot(g, w, func, mode, map_id) {
        Ok(v) => v,
        Err(code) => return i64::from(code),
    };
    let owner = script_owner_key(w.id, w.generation);
    if let Err(code) = g.push_cmd(w, NavCmd::RequestNearest { req_slot: slot, req_gen: hgen, target, point, extent, filter, owner }) {
        return i64::from(code);
    }
    handle
}

/// Registers lookup, query, read, validation, cancel and release host functions in `nav`.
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
        HostFn::new(NS, "map")
            .doc("Look up a game-registered navigation map by name. Returns a positive handle or negative ERR_*.")
            .param("name", T::Str)
            .result("map", T::I64),
        move |c, a, r| {
            let name = c.read_str(a.str(0)?)?;
            let h = run(c, &sc.shared, |g, w| lookup_game_map(g, &sc, w, &name))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "filter")
            .doc("Look up a game-registered navigation filter by name. Returns a positive handle or negative ERR_*.")
            .param("name", T::Str)
            .result("filter", T::I64),
        move |c, a, r| {
            let name = c.read_str(a.str(0)?)?;
            let h = run(c, &sc.shared, |g, w| lookup_filter(g, &sc, w, &name))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "mode")
            .doc("Return the map mode (0=Ground3D, 1=TopDown2D, 2=Platform2D) or negative ERR_*.")
            .param("map", T::I64)
            .result("mode", T::I32),
        move |c, a, r| {
            let raw = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| {
                if let Err(code) = g.reserve_read(w, "mode") {
                    return code;
                }
                let Some((_, mode)) = g.validate_map_handle(w, raw) else {
                    return g.deny(w, "mode", ERR_INVALID_HANDLE);
                };
                mode_to_i32(mode)
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "revision")
            .doc("Return the current revision of `map`: 0 while the draft is not built yet, negative ERR_* if building it failed.")
            .param("map", T::I64)
            .result("revision", T::I64),
        move |c, a, r| {
            let raw = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| {
                if let Err(code) = g.reserve_read(w, "revision") {
                    return i64::from(code);
                }
                let Some(h) = decode_handle(raw) else {
                    return i64::from(g.deny(w, "revision", ERR_INVALID_HANDLE));
                };
                let Some((target, _)) = g.validate_map_handle(w, raw) else {
                    return i64::from(g.deny(w, "revision", ERR_INVALID_HANDLE));
                };
                let snap = sc.snap_read();
                match target {
                    MapTarget::Game(id) => snap.live_revisions.get(&id).map_or(i64::from(ERR_INVALID_HANDLE), |&rev| rev as i64),
                    MapTarget::ModOwned { module_id, slot, hgen } if h.kind == KIND_MOD_MAP => {
                        if let Some(&(_, rev, err)) = snap.mod_map_revisions.get(&(module_id, slot, hgen)) {
                            if err == 0 { rev as i64 } else { i64::from(err) }
                        } else {
                            g.mods.get(&module_id).and_then(|st| st.mod_maps.get(slot as usize)).map_or(0, |ms| ms.revision as i64)
                        }
                    }
                    MapTarget::ModOwned { .. } => i64::from(ERR_INVALID_HANDLE),
                }
            })?;
            r.set_i64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "nearest2")
            .doc("Submit a bounded 2D nearest-point query. Returns a request handle (count 0 or 1 when complete) or negative ERR_*.")
            .param("map", T::I64)
            .param("position", vec2())
            .param("horizontal", T::F32)
            .param("up", T::F32)
            .param("down", T::F32)
            .param("filter", T::I64)
            .result("request", T::I64),
        move |c, a, r| {
            let map = a.i64(0)?;
            let pos = read_wire_vec2(c, a.ptr(1)?)?;
            let (h, u, d, filter) = (a.f32(2)?, a.f32(3)?, a.f32(4)?, a.i64(5)?);
            let out = match pos {
                Some(p) => run(c, &sc.shared, |g, w| {
                    submit_nearest(g, w, "nearest2", map, NavPoint::Two(Vec2::from_array(p)), h, u, d, filter, false)
                })?,
                None => run(c, &sc.shared, |g, w| i64::from(g.deny(w, "nearest2", ERR_INVALID_ARG)))?,
            };
            r.set_i64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "nearest3")
            .doc("Submit a bounded 3D nearest-point query. Returns a request handle (count 0 or 1 when complete) or negative ERR_*.")
            .param("map", T::I64)
            .param("position", vec3())
            .param("horizontal", T::F32)
            .param("up", T::F32)
            .param("down", T::F32)
            .param("filter", T::I64)
            .result("request", T::I64),
        move |c, a, r| {
            let map = a.i64(0)?;
            let pos = read_wire_vec3(c, a.ptr(1)?)?;
            let (h, u, d, filter) = (a.f32(2)?, a.f32(3)?, a.f32(4)?, a.i64(5)?);
            let out = match pos {
                Some(p) => run(c, &sc.shared, |g, w| {
                    submit_nearest(g, w, "nearest3", map, NavPoint::Three(Vec3::from_array(p)), h, u, d, filter, true)
                })?,
                None => run(c, &sc.shared, |g, w| i64::from(g.deny(w, "nearest3", ERR_INVALID_ARG)))?,
            };
            r.set_i64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "path2")
            .doc("Submit a 2D pathfinding request. Filter 0 uses walkable_only on game maps or all on mod-owned maps.")
            .param("map", T::I64)
            .param("start", vec2())
            .param("goal", vec2())
            .param("filter", T::I64)
            .param("partial", T::Bool)
            .result("request", T::I64),
        move |c, a, r| {
            let map = a.i64(0)?;
            let (start, goal) = (read_wire_vec2(c, a.ptr(1)?)?, read_wire_vec2(c, a.ptr(2)?)?);
            let (filter, partial) = (a.i64(3)?, a.bool(4)?);
            let out = match (start, goal) {
                (Some(s), Some(gl)) => run(c, &sc.shared, |g, w| {
                    submit_path(
                        g,
                        w,
                        "path2",
                        map,
                        NavPoint::Two(Vec2::from_array(s)),
                        NavPoint::Two(Vec2::from_array(gl)),
                        filter,
                        partial,
                        false,
                    )
                })?,
                _ => run(c, &sc.shared, |g, w| i64::from(g.deny(w, "path2", ERR_INVALID_ARG)))?,
            };
            r.set_i64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "path3")
            .doc("Submit a 3D pathfinding request. Filter 0 uses walkable_only on game maps or all on mod-owned maps.")
            .param("map", T::I64)
            .param("start", vec3())
            .param("goal", vec3())
            .param("filter", T::I64)
            .param("partial", T::Bool)
            .result("request", T::I64),
        move |c, a, r| {
            let map = a.i64(0)?;
            let (start, goal) = (read_wire_vec3(c, a.ptr(1)?)?, read_wire_vec3(c, a.ptr(2)?)?);
            let (filter, partial) = (a.i64(3)?, a.bool(4)?);
            let out = match (start, goal) {
                (Some(s), Some(gl)) => run(c, &sc.shared, |g, w| {
                    submit_path(
                        g,
                        w,
                        "path3",
                        map,
                        NavPoint::Three(Vec3::from_array(s)),
                        NavPoint::Three(Vec3::from_array(gl)),
                        filter,
                        partial,
                        true,
                    )
                })?,
                _ => run(c, &sc.shared, |g, w| i64::from(g.deny(w, "path3", ERR_INVALID_ARG)))?,
            };
            r.set_i64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
