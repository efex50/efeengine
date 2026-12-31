//! Mod-owned waypoint graph, convex polygon and platformer surface map authoring under `nav`.

use std::mem::size_of;

use efeengine_core::efevm::{ApiType as T, HostFn, HostOk};
use efeengine_core::math::{Vec2, Vec3};
use efeengine_core::prelude::Engine;
use efeengine_core::scripting::{WIRE_VEC2, WIRE_VEC3, read_wire_vec2, read_wire_vec3};

use crate::graph::region::RegionKind;
use crate::units::{MAX_AREAS, NavMode, NavPoint};

use super::state::{
    ERR_INVALID_ARG, ERR_INVALID_HANDLE, ERR_LIMIT, ERR_OK, ERR_WRONG_DIMENSION, Inner, KIND_MOD_MAP, MAX_HANDLE_SLOTS, MAX_MOD_MAPS,
    MAX_MOD_REGIONS_PER_MAP, MAX_MOD_TRANSITIONS_PER_MAP, MAX_MOD_VERTICES_PER_MAP, MAX_TRUSTED_MAPS, MAX_TRUSTED_REGIONS_PER_MAP,
    MAX_TRUSTED_TRANSITIONS_PER_MAP, MAX_TRUSTED_VERTICES_PER_MAP, ModMapSlot, NS, NavCmd, NavScripts, Who, encode_handle, mode_from_i32,
    run,
};
use super::wire::action_kind_from_i32;

const APPROX_REGION_BYTES: usize = 96;
const APPROX_VERTEX_BYTES: usize = 16;
const APPROX_TRANSITION_BYTES: usize = 128;

fn check_area(area: i32) -> Option<u8> {
    if area >= 0 && (area as usize) < MAX_AREAS { Some(area as u8) } else { None }
}

fn mod_map_limits(trusted: bool) -> (usize, usize, usize, usize) {
    if trusted {
        (MAX_TRUSTED_MAPS, MAX_TRUSTED_REGIONS_PER_MAP, MAX_TRUSTED_VERTICES_PER_MAP, MAX_TRUSTED_TRANSITIONS_PER_MAP)
    } else {
        (MAX_MOD_MAPS, MAX_MOD_REGIONS_PER_MAP, MAX_MOD_VERTICES_PER_MAP, MAX_MOD_TRANSITIONS_PER_MAP)
    }
}

fn draft_slot_mut(g: &mut Inner, w: &Who, raw_map: i64, func: &'static str) -> Result<(u32, u32, NavMode), i32> {
    let Some(h) = g.validate_owner_handle(w, raw_map, KIND_MOD_MAP) else {
        return Err(g.deny(w, func, ERR_INVALID_HANDLE));
    };
    let Some(st) = g.mods.get(&w.id) else {
        return Err(g.deny(w, func, ERR_INVALID_HANDLE));
    };
    let Some(slot) = st.mod_maps.get(h.slot as usize) else {
        return Err(g.deny(w, func, ERR_INVALID_HANDLE));
    };
    if slot.retired || slot.dropped || slot.generation != h.generation {
        return Err(g.deny(w, func, ERR_INVALID_HANDLE));
    }
    if slot.built || slot.failed {
        return Err(g.deny(w, func, ERR_INVALID_ARG));
    }
    Ok((h.slot, h.generation, slot.mode))
}

fn create_graph(g: &mut Inner, w: &Who, mode_raw: i32, radius: f32) -> i64 {
    let Some(mode) = mode_from_i32(mode_raw) else {
        return i64::from(g.deny(w, "create_graph", ERR_INVALID_ARG));
    };
    if !radius.is_finite() || radius <= 0.0 {
        return i64::from(g.deny(w, "create_graph", ERR_INVALID_ARG));
    }
    if let Err(code) = g.reserve_cmd(w, "create_graph") {
        return i64::from(code);
    }
    let (max_maps, _, _, _) = mod_map_limits(w.trusted);
    let base_bytes = size_of::<ModMapSlot>();
    let (slot_idx, generation, lease) = {
        let st = match g.ensure_mod(w) {
            Ok(s) => s,
            Err(code) => return i64::from(code),
        };
        if st.live_mod_maps >= max_maps {
            return i64::from(g.deny(w, "create_graph", ERR_LIMIT));
        }
        let reusable = st.mod_maps.iter().position(|s| s.dropped && !s.retired);
        let (slot_idx, generation) = if let Some(idx) = reusable {
            let slot = &mut st.mod_maps[idx];
            let next_gen = slot.generation.wrapping_add(1);
            if next_gen == 0 || u64::from(next_gen) >= (1u64 << 28) {
                slot.retired = true;
                return i64::from(g.deny(w, "create_graph", ERR_LIMIT));
            }
            slot.generation = next_gen;
            slot.mode = mode;
            slot.built = false;
            slot.dropped = false;
            slot.failed = false;
            slot.build_err = 0;
            slot.runtime_id = None;
            slot.revision = 0;
            slot.region_kinds.clear();
            slot.vertex_count = 0;
            slot.transition_count = 0;
            slot.approx_bytes = base_bytes;
            (idx as u32, next_gen)
        } else {
            if st.mod_maps.len() >= MAX_HANDLE_SLOTS {
                return i64::from(g.deny(w, "create_graph", ERR_LIMIT));
            }
            let idx = st.mod_maps.len() as u32;
            st.mod_maps.push(ModMapSlot {
                generation: 1,
                retired: false,
                mode,
                built: false,
                dropped: false,
                failed: false,
                build_err: 0,
                runtime_id: None,
                revision: 0,
                region_kinds: Vec::new(),
                vertex_count: 0,
                transition_count: 0,
                approx_bytes: base_bytes,
            });
            (idx, 1)
        };
        st.live_mod_maps += 1;
        (slot_idx, generation, st.lease)
    };
    if let Err(code) = g.account_retained_add(w, base_bytes, "create_graph") {
        if let Some(st) = g.mods.get_mut(&w.id)
            && let Some(slot) = st.mod_maps.get_mut(slot_idx as usize)
        {
            slot.dropped = true;
            slot.approx_bytes = 0;
            st.live_mod_maps = st.live_mod_maps.saturating_sub(1);
        }
        return i64::from(code);
    }
    let Some(handle) = encode_handle(KIND_MOD_MAP, lease, slot_idx, generation) else {
        return i64::from(g.deny(w, "create_graph", ERR_LIMIT));
    };
    if let Err(code) = g.push_cmd(w, NavCmd::CreateGraph { slot: slot_idx, hgen: generation, mode, radius }) {
        return i64::from(code);
    }
    handle
}

fn add_region_common(
    g: &mut Inner,
    w: &Who,
    raw_map: i64,
    func: &'static str,
    kind: RegionKind,
    vertex_add: usize,
    op_builder: impl FnOnce(u32, u32) -> NavCmd,
) -> i32 {
    let (slot, hgen, _) = match draft_slot_mut(g, w, raw_map, func) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if let Err(code) = g.reserve_cmd(w, func) {
        return code;
    }
    let (_, max_regions, max_verts, _) = mod_map_limits(w.trusted);
    let delta_bytes = APPROX_REGION_BYTES + vertex_add * APPROX_VERTEX_BYTES;
    let region_id = {
        let Some(st) = g.mods.get(&w.id) else {
            return ERR_INVALID_HANDLE;
        };
        let Some(ms) = st.mod_maps.get(slot as usize) else {
            return ERR_INVALID_HANDLE;
        };
        if ms.region_kinds.len() >= max_regions || ms.vertex_count + vertex_add > max_verts {
            return g.deny(w, func, ERR_LIMIT);
        }
        ms.region_kinds.len() as i32
    };
    if let Err(code) = g.account_retained_add(w, delta_bytes, func) {
        return code;
    }
    if let Some(st) = g.mods.get_mut(&w.id)
        && let Some(ms) = st.mod_maps.get_mut(slot as usize)
    {
        ms.region_kinds.push(kind);
        ms.vertex_count += vertex_add;
        ms.approx_bytes += delta_bytes;
    }
    if let Err(code) = g.push_cmd(w, op_builder(slot, hgen)) {
        return code;
    }
    region_id
}

fn add_poly_checked(
    g: &mut Inner,
    w: &Who,
    raw_map: i64,
    func: &'static str,
    area_raw: i32,
    want_mode: NavMode,
    verts: Vec<NavPoint>,
) -> i32 {
    let Some(area) = check_area(area_raw) else {
        return g.deny(w, func, ERR_INVALID_ARG);
    };
    let (_, _, mode) = match draft_slot_mut(g, w, raw_map, func) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if mode != want_mode {
        return g.deny(w, func, ERR_WRONG_DIMENSION);
    }
    let vcount = verts.len();
    add_region_common(g, w, raw_map, func, RegionKind::ConvexPolygon, vcount, |slot, hgen| NavCmd::AddPolygon { slot, hgen, verts, area })
}

fn connect_regions(g: &mut Inner, w: &Who, raw_map: i64, from_raw: i32, to_raw: i32, both: bool, cost_raw: i64) -> i32 {
    if from_raw < 0 || to_raw < 0 || from_raw == to_raw || cost_raw < 0 {
        return g.deny(w, "connect", ERR_INVALID_ARG);
    }
    let (slot, hgen, _) = match draft_slot_mut(g, w, raw_map, "connect") {
        Ok(v) => v,
        Err(code) => return code,
    };
    if let Err(code) = g.reserve_cmd(w, "connect") {
        return code;
    }
    let (_, _, _, max_trans) = mod_map_limits(w.trusted);
    let add_count = if both { 2 } else { 1 };
    let kind = {
        let Some(st) = g.mods.get(&w.id) else {
            return ERR_INVALID_HANDLE;
        };
        let Some(ms) = st.mod_maps.get(slot as usize) else {
            return ERR_INVALID_HANDLE;
        };
        let (Some(&fk), Some(&tk)) = (ms.region_kinds.get(from_raw as usize), ms.region_kinds.get(to_raw as usize)) else {
            return g.deny(w, "connect", ERR_INVALID_ARG);
        };
        if fk != tk || !matches!(fk, RegionKind::Waypoint | RegionKind::ConvexPolygon) {
            return g.deny(w, "connect", ERR_INVALID_ARG);
        }
        if ms.transition_count + add_count > max_trans {
            return g.deny(w, "connect", ERR_LIMIT);
        }
        fk
    };
    let delta_bytes = add_count * APPROX_TRANSITION_BYTES;
    if let Err(code) = g.account_retained_add(w, delta_bytes, "connect") {
        return code;
    }
    if let Some(st) = g.mods.get_mut(&w.id)
        && let Some(ms) = st.mod_maps.get_mut(slot as usize)
    {
        ms.transition_count += add_count;
        ms.approx_bytes += delta_bytes;
    }
    if let Err(code) =
        g.push_cmd(w, NavCmd::Connect { slot, hgen, from: from_raw as u32, to: to_raw as u32, both, cost: cost_raw as u64, kind })
    {
        return code;
    }
    ERR_OK
}

fn add_link_common(
    g: &mut Inner,
    w: &Who,
    raw_map: i64,
    func: &'static str,
    from: NavPoint,
    to: NavPoint,
    kind_raw: i32,
    both: bool,
    cost_raw: i64,
    link_id_raw: i64,
    tag_raw: i32,
    duration_raw: i32,
) -> i32 {
    let Some(kind) = action_kind_from_i32(kind_raw) else {
        return g.deny(w, func, ERR_INVALID_ARG);
    };
    if cost_raw < 0 || link_id_raw < 0 || duration_raw < 0 {
        return g.deny(w, func, ERR_INVALID_ARG);
    }
    let (slot, hgen, mode) = match draft_slot_mut(g, w, raw_map, func) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !from.matches_mode(mode) || !to.matches_mode(mode) {
        return g.deny(w, func, ERR_WRONG_DIMENSION);
    }
    if let Err(code) = g.reserve_cmd(w, func) {
        return code;
    }
    let (_, _, _, max_trans) = mod_map_limits(w.trusted);
    let add_count = if both { 2 } else { 1 };
    let ok_cap =
        g.mods.get(&w.id).and_then(|st| st.mod_maps.get(slot as usize)).is_some_and(|ms| ms.transition_count + add_count <= max_trans);
    if !ok_cap {
        return g.deny(w, func, ERR_LIMIT);
    }
    let delta_bytes = add_count * APPROX_TRANSITION_BYTES;
    if let Err(code) = g.account_retained_add(w, delta_bytes, func) {
        return code;
    }
    if let Some(st) = g.mods.get_mut(&w.id)
        && let Some(ms) = st.mod_maps.get_mut(slot as usize)
    {
        ms.transition_count += add_count;
        ms.approx_bytes += delta_bytes;
    }
    if let Err(code) = g.push_cmd(
        w,
        NavCmd::AddLink {
            slot,
            hgen,
            mode,
            from,
            to,
            kind,
            both,
            cost: cost_raw as u64,
            link_id: link_id_raw as u64,
            tag: tag_raw as u32,
            duration_ticks: duration_raw as u32,
        },
    ) {
        return code;
    }
    ERR_OK
}

/// Registers all mod-owned map authoring host functions in `nav`.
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
        HostFn::new(NS, "create_graph")
            .doc("Create a draft mod-owned navigation map. Modes: 0=Ground3D, 1=TopDown2D, 2=Platform2D. Returns a positive handle or negative ERR_*.")
            .param("mode", T::I32)
            .param("radius", T::F32)
            .result("map", T::I64),
        move |c, a, r| {
            let mode = a.i32(0)?;
            let radius = a.f32(1)?;
            let h = run(c, &sc.shared, |g, w| create_graph(g, w, mode, radius))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_waypoint2")
            .doc("Add a 2D waypoint (TopDown2D or Platform2D) to a draft map. Returns region index (>= 0) or negative ERR_*.")
            .param("map", T::I64)
            .param("position", vec2())
            .param("area", T::I32)
            .result("region", T::I32),
        move |c, a, r| {
            let map = a.i64(0)?;
            let pos = read_wire_vec2(c, a.ptr(1)?)?;
            let area_raw = a.i32(2)?;
            let out = match (pos, check_area(area_raw)) {
                (Some(p), Some(area)) => run(c, &sc.shared, |g, w| {
                    let (_, _, mode) = match draft_slot_mut(g, w, map, "add_waypoint2") {
                        Ok(v) => v,
                        Err(code) => return code,
                    };
                    if !mode.is_2d() {
                        return g.deny(w, "add_waypoint2", ERR_WRONG_DIMENSION);
                    }
                    add_region_common(g, w, map, "add_waypoint2", RegionKind::Waypoint, 1, |slot, hgen| NavCmd::AddWaypoint {
                        slot,
                        hgen,
                        pos: NavPoint::Two(Vec2::from_array(p)),
                        area,
                    })
                })?,
                _ => run(c, &sc.shared, |g, w| g.deny(w, "add_waypoint2", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_waypoint3")
            .doc("Add a 3D waypoint (Ground3D) to a draft map. Returns region index (>= 0) or negative ERR_*.")
            .param("map", T::I64)
            .param("position", vec3())
            .param("area", T::I32)
            .result("region", T::I32),
        move |c, a, r| {
            let map = a.i64(0)?;
            let pos = read_wire_vec3(c, a.ptr(1)?)?;
            let area_raw = a.i32(2)?;
            let out = match (pos, check_area(area_raw)) {
                (Some(p), Some(area)) => run(c, &sc.shared, |g, w| {
                    let (_, _, mode) = match draft_slot_mut(g, w, map, "add_waypoint3") {
                        Ok(v) => v,
                        Err(code) => return code,
                    };
                    if mode != NavMode::Ground3D {
                        return g.deny(w, "add_waypoint3", ERR_WRONG_DIMENSION);
                    }
                    add_region_common(g, w, map, "add_waypoint3", RegionKind::Waypoint, 1, |slot, hgen| NavCmd::AddWaypoint {
                        slot,
                        hgen,
                        pos: NavPoint::Three(Vec3::from_array(p)),
                        area,
                    })
                })?,
                _ => run(c, &sc.shared, |g, w| g.deny(w, "add_waypoint3", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_tri2")
            .doc("Add a CCW 2D triangle polygon to a TopDown2D draft map. Returns region index (>= 0) or negative ERR_*.")
            .param("map", T::I64)
            .param("a", vec2())
            .param("b", vec2())
            .param("c", vec2())
            .param("area", T::I32)
            .result("region", T::I32),
        move |c, args, r| {
            let map = args.i64(0)?;
            let (p0, p1, p2) = (read_wire_vec2(c, args.ptr(1)?)?, read_wire_vec2(c, args.ptr(2)?)?, read_wire_vec2(c, args.ptr(3)?)?);
            let area = args.i32(4)?;
            let out = match (p0, p1, p2) {
                (Some(a), Some(b), Some(cc)) => {
                    let verts =
                        vec![NavPoint::Two(Vec2::from_array(a)), NavPoint::Two(Vec2::from_array(b)), NavPoint::Two(Vec2::from_array(cc))];
                    run(c, &sc.shared, |g, w| add_poly_checked(g, w, map, "add_tri2", area, NavMode::TopDown2D, verts))?
                }
                _ => run(c, &sc.shared, |g, w| g.deny(w, "add_tri2", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_quad2")
            .doc("Add a CCW convex 2D quad polygon to a TopDown2D draft map. Returns region index (>= 0) or negative ERR_*.")
            .param("map", T::I64)
            .param("a", vec2())
            .param("b", vec2())
            .param("c", vec2())
            .param("d", vec2())
            .param("area", T::I32)
            .result("region", T::I32),
        move |c, args, r| {
            let map = args.i64(0)?;
            let (p0, p1, p2, p3) = (
                read_wire_vec2(c, args.ptr(1)?)?,
                read_wire_vec2(c, args.ptr(2)?)?,
                read_wire_vec2(c, args.ptr(3)?)?,
                read_wire_vec2(c, args.ptr(4)?)?,
            );
            let area = args.i32(5)?;
            let out = match (p0, p1, p2, p3) {
                (Some(a), Some(b), Some(cc), Some(d)) => {
                    let verts = vec![
                        NavPoint::Two(Vec2::from_array(a)),
                        NavPoint::Two(Vec2::from_array(b)),
                        NavPoint::Two(Vec2::from_array(cc)),
                        NavPoint::Two(Vec2::from_array(d)),
                    ];
                    run(c, &sc.shared, |g, w| add_poly_checked(g, w, map, "add_quad2", area, NavMode::TopDown2D, verts))?
                }
                _ => run(c, &sc.shared, |g, w| g.deny(w, "add_quad2", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_tri3")
            .doc("Add a CCW 3D triangle (viewed from +Y) to a Ground3D draft map. Returns region index (>= 0) or negative ERR_*.")
            .param("map", T::I64)
            .param("a", vec3())
            .param("b", vec3())
            .param("c", vec3())
            .param("area", T::I32)
            .result("region", T::I32),
        move |c, args, r| {
            let map = args.i64(0)?;
            let (p0, p1, p2) = (read_wire_vec3(c, args.ptr(1)?)?, read_wire_vec3(c, args.ptr(2)?)?, read_wire_vec3(c, args.ptr(3)?)?);
            let area = args.i32(4)?;
            let out = match (p0, p1, p2) {
                (Some(a), Some(b), Some(cc)) => {
                    let verts = vec![
                        NavPoint::Three(Vec3::from_array(a)),
                        NavPoint::Three(Vec3::from_array(b)),
                        NavPoint::Three(Vec3::from_array(cc)),
                    ];
                    run(c, &sc.shared, |g, w| add_poly_checked(g, w, map, "add_tri3", area, NavMode::Ground3D, verts))?
                }
                _ => run(c, &sc.shared, |g, w| g.deny(w, "add_tri3", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_quad3")
            .doc("Add a CCW convex 3D quad (viewed from +Y) to a Ground3D draft map. Returns region index (>= 0) or negative ERR_*.")
            .param("map", T::I64)
            .param("a", vec3())
            .param("b", vec3())
            .param("c", vec3())
            .param("d", vec3())
            .param("area", T::I32)
            .result("region", T::I32),
        move |c, args, r| {
            let map = args.i64(0)?;
            let (p0, p1, p2, p3) = (
                read_wire_vec3(c, args.ptr(1)?)?,
                read_wire_vec3(c, args.ptr(2)?)?,
                read_wire_vec3(c, args.ptr(3)?)?,
                read_wire_vec3(c, args.ptr(4)?)?,
            );
            let area = args.i32(5)?;
            let out = match (p0, p1, p2, p3) {
                (Some(a), Some(b), Some(cc), Some(d)) => {
                    let verts = vec![
                        NavPoint::Three(Vec3::from_array(a)),
                        NavPoint::Three(Vec3::from_array(b)),
                        NavPoint::Three(Vec3::from_array(cc)),
                        NavPoint::Three(Vec3::from_array(d)),
                    ];
                    run(c, &sc.shared, |g, w| add_poly_checked(g, w, map, "add_quad3", area, NavMode::Ground3D, verts))?
                }
                _ => run(c, &sc.shared, |g, w| g.deny(w, "add_quad3", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_surface")
            .doc("Add a Platform2D walking surface interval [a, b]. Returns region index (>= 0) or negative ERR_*.")
            .param("map", T::I64)
            .param("a", vec2())
            .param("b", vec2())
            .param("support", T::I64)
            .param("area", T::I32)
            .result("region", T::I32),
        move |c, args, r| {
            let map = args.i64(0)?;
            let (p0, p1) = (read_wire_vec2(c, args.ptr(1)?)?, read_wire_vec2(c, args.ptr(2)?)?);
            let support = args.i64(3)?;
            let area_raw = args.i32(4)?;
            let out = match (p0, p1, check_area(area_raw)) {
                (Some(a), Some(b), Some(area)) if support >= 0 => run(c, &sc.shared, |g, w| {
                    let (_, _, mode) = match draft_slot_mut(g, w, map, "add_surface") {
                        Ok(v) => v,
                        Err(code) => return code,
                    };
                    if mode != NavMode::Platform2D {
                        return g.deny(w, "add_surface", ERR_WRONG_DIMENSION);
                    }
                    add_region_common(g, w, map, "add_surface", RegionKind::SurfaceInterval, 2, |slot, hgen| NavCmd::AddSurface {
                        slot,
                        hgen,
                        a: Vec2::from_array(a),
                        b: Vec2::from_array(b),
                        support: support as u64,
                        area,
                    })
                })?,
                _ => run(c, &sc.shared, |g, w| g.deny(w, "add_surface", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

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
