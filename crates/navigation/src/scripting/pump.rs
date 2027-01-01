//! Deterministic command pumping, module reload/unload cleanup and immutable snapshot publishing.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::size_of;
use std::sync::Arc;

use efeengine_core::ecs::entity_from_bits;
use efeengine_core::prelude::Ctx;
use efeengine_core::scripting::ModuleId;

use crate::config::AgentProfile;
use crate::graph::builder::NavGraphBuilder;
use crate::graph::region::{LinkDirection, LinkSpec, RegionKind, TransitionSpec};
use crate::ids::{FilterId, MapId, RegionId};
use crate::query::astar::PathQuery;
use crate::query::filter::NavFilter;
use crate::query::nearest::{NavLocation, NearestQuery};
use crate::runtime::scheduler::Navigation;
use crate::runtime::stats::RequestStatus;
use crate::units::{NavExtent, NavMode, Quantizer};

use super::state::{
    CARVE_BAKING, CARVE_FAILED, CARVE_IDLE, CARVE_SETTLING, ERR_INVALID_ARG, ERR_INVALID_HANDLE, ERR_LIMIT, ERR_NOT_READY, GameMapInfo,
    MAX_MOD_RETAINED_BYTES, MapTarget, NavCmd, NavScripts, PublishedPayload, PublishedRequest, QueuedCmd, STATUS_FAILED, STATUS_PENDING,
    nav_error_to_code, path_retained_bytes, status_and_reason,
};

/// Drains queued script commands in deterministic `(module_id, generation, local_seq)` order,
/// cleans up unloaded or reloaded modules, and builds/drops mod-owned maps.
pub(crate) fn pump(scripts: &NavScripts, cx: &mut Ctx<'_>) {
    let (mut cmds, drop_maps, release_reqs, remove_obs, alive_mods, default_extents, mut drafts) = {
        let mut g = scripts.lock();
        g.begin_frame();

        let mut owners: HashSet<u32> = g.mods.keys().copied().collect();
        owners.extend(g.cmds.iter().map(|c| c.module_id));
        let mut owner_list: Vec<u32> = owners.into_iter().collect();
        owner_list.sort_unstable();

        for m in owner_list {
            match cx.scripting.module_generation(ModuleId(m)) {
                None => g.drop_module(m),
                Some(generation) => {
                    let prev = g.mods.get(&m).map(|st| (st.generation, st.trusted));
                    if let Some((old_gen, trusted)) = prev
                        && old_gen != generation
                    {
                        g.reset_module_for_generation(m, generation, trusted);
                    }
                }
            }
        }

        let cmds = std::mem::take(&mut g.cmds);
        let drop_maps = std::mem::take(&mut g.pending_drop_maps);
        let release_reqs = std::mem::take(&mut g.pending_release_requests);
        let remove_obs = std::mem::take(&mut g.pending_remove_obstacles);
        let alive_mods: HashMap<u32, (u64, bool)> = g.mods.iter().map(|(&id, st)| (id, (st.generation, st.trusted))).collect();
        let exts = (g.default_ground_extent, g.default_top_down_extent, g.default_platform_extent);
        let drafts = std::mem::take(&mut g.draft_builders);
        (cmds, drop_maps, release_reqs, remove_obs, alive_mods, exts, drafts)
    };

    let mut agents = cx.resources.remove::<crate::agents::NavAgents>();
    let Some(nav) = cx.resources.get_mut::<Navigation>() else {
        if let Some(a) = agents {
            cx.resources.insert(a);
        }
        scripts.lock().draft_builders = drafts;
        return;
    };

    for rid in release_reqs {
        let _ = nav.release(rid);
    }
    for oid in remove_obs {
        let _ = nav.remove_obstacle(oid);
    }
    for mid in drop_maps {
        let _ = nav.remove_map(mid);
    }

    if cmds.is_empty() {
        if let Some(a) = agents {
            cx.resources.insert(a);
        }
        scripts.lock().draft_builders = drafts;
        return;
    }

    // Strict total deterministic order independent of parallel script lane timing.
    cmds.sort_by_key(|c| (c.module_id, c.generation, c.local_seq));

    let mut applied_any = false;
    for cmd in cmds {
        if alive_mods.get(&cmd.module_id).is_none_or(|&(hgen, _)| hgen != cmd.generation) {
            continue;
        }
        let trusted = alive_mods.get(&cmd.module_id).is_some_and(|&(_, t)| t);
        if let Some(effect) = apply_cmd(nav, agents.as_mut(), &mut drafts, scripts, default_extents, trusted, cmd) {
            apply_effect(&mut scripts.lock(), effect);
            applied_any = true;
        }
    }

    for id in std::mem::take(&mut scripts.lock().pending_remove_obstacles) {
        let _ = nav.remove_obstacle(id);
    }
    if let Some(a) = agents {
        cx.resources.insert(a);
    }
    // Persist unfinished draft builders (for multi-frame map authoring).
    let mut g = scripts.lock();
    g.draft_builders = drafts;
    if applied_any {
        g.snapshot_dirty = true;
    }
}

enum CmdEffect {
    MapBuilt { module_id: u32, slot: u32, hgen: u32, runtime_id: MapId, revision: u64 },
    MapFailed { module_id: u32, slot: u32, hgen: u32, code: i32 },
    MapDropped { module_id: u32, slot: u32, hgen: u32 },
    RequestBound { module_id: u32, slot: u32, hgen: u32, runtime_id: crate::ids::RequestId, map_id: MapId },
    RequestFailed { module_id: u32, slot: u32, hgen: u32, code: i32 },
    RequestCancelled { module_id: u32, slot: u32, hgen: u32 },
    RequestReleased { module_id: u32, slot: u32, hgen: u32 },
    ObstacleBound { module_id: u32, slot: u32, hgen: u32, runtime_id: crate::ids::ObstacleId },
    ObstacleFailed { module_id: u32, slot: u32, hgen: u32 },
}

fn default_profile(mode: NavMode, radius: f32) -> AgentProfile {
    match mode {
        NavMode::Ground3D => {
            let height = (2.0 * radius).max(1.8);
            AgentProfile { radius, height, ..AgentProfile::ground_default() }
        }
        NavMode::TopDown2D => AgentProfile::top_down(radius),
        NavMode::Platform2D => AgentProfile::platformer(radius, (2.0 * radius).max(1.0), 1.0),
    }
}

fn link_snap_extent(mode: NavMode) -> NavExtent {
    match mode {
        NavMode::Ground3D => NavExtent::uniform(1.0),
        NavMode::TopDown2D => NavExtent::top_down(1.0),
        NavMode::Platform2D => NavExtent { horizontal: 1.0, up: 1.0, down: 1.0 },
    }
}

fn apply_cmd(
    nav: &mut Navigation,
    agents: Option<&mut crate::agents::NavAgents>,
    drafts: &mut HashMap<(u32, u32, u32), NavGraphBuilder>,
    scripts: &NavScripts,
    default_extents: (NavExtent, NavExtent, NavExtent),
    _trusted: bool,
    cmd: QueuedCmd,
) -> Option<CmdEffect> {
    let m = cmd.module_id;
    match cmd.op {
        NavCmd::CreateGraph { slot, hgen, mode, radius } => {
            let profile = default_profile(mode, radius);
            if profile.validate(mode).is_err() {
                return Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: ERR_INVALID_ARG });
            }
            let builder = NavGraphBuilder::new(mode, profile).with_quantizer(Quantizer::meters());
            drafts.insert((m, slot, hgen), builder);
            None
        }
        NavCmd::AddWaypoint { slot, hgen, pos, area } => {
            if let Some(b) = drafts.get_mut(&(m, slot, hgen))
                && let Err(e) = b.add_waypoint(pos, area)
            {
                drafts.remove(&(m, slot, hgen));
                return Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: nav_error_to_code(e) });
            }
            None
        }
        NavCmd::AddPolygon { slot, hgen, verts, area } => {
            if let Some(b) = drafts.get_mut(&(m, slot, hgen))
                && let Err(e) = b.add_polygon(&verts, area)
            {
                drafts.remove(&(m, slot, hgen));
                return Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: nav_error_to_code(e) });
            }
            None
        }
        NavCmd::AddSurface { slot, hgen, a, b, support, area } => {
            if let Some(builder) = drafts.get_mut(&(m, slot, hgen))
                && let Err(e) = builder.add_surface(a, b, support, area)
            {
                drafts.remove(&(m, slot, hgen));
                return Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: nav_error_to_code(e) });
            }
            None
        }
        NavCmd::Connect { slot, hgen, from, to, both, cost, kind } => {
            if let Some(b) = drafts.get_mut(&(m, slot, hgen)) {
                let spec = match kind {
                    RegionKind::Waypoint => TransitionSpec::WaypointEdge { traversal_cost: cost, required_capabilities: 0, link_id: 0 },
                    RegionKind::ConvexPolygon => TransitionSpec::SharedEdge { traversal_cost: cost, required_capabilities: 0, link_id: 0 },
                    RegionKind::SurfaceInterval => {
                        drafts.remove(&(m, slot, hgen));
                        return Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: ERR_INVALID_ARG });
                    }
                };
                let res =
                    if both { b.connect_both(RegionId(from), RegionId(to), spec) } else { b.connect(RegionId(from), RegionId(to), spec) };
                if let Err(e) = res {
                    drafts.remove(&(m, slot, hgen));
                    return Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: nav_error_to_code(e) });
                }
            }
            None
        }
        NavCmd::ConnectSharedEdges { slot, hgen } => {
            if let Some(b) = drafts.get_mut(&(m, slot, hgen))
                && let Err(e) = b.connect_shared_edges()
            {
                drafts.remove(&(m, slot, hgen));
                return Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: nav_error_to_code(e) });
            }
            None
        }
        NavCmd::AddLink { slot, hgen, mode, from, to, kind, both, cost, link_id, tag, duration_ticks } => {
            if let Some(b) = drafts.get_mut(&(m, slot, hgen)) {
                let spec = LinkSpec {
                    id: link_id,
                    from,
                    to,
                    snap_extent: link_snap_extent(mode),
                    direction: if both { LinkDirection::Both } else { LinkDirection::Forward },
                    kind,
                    required_capabilities: 0,
                    area: 0,
                    traversal_cost: cost,
                    user_tag: tag,
                    enabled: true,
                    initial_velocity: None,
                    duration_ticks,
                };
                if let Err(e) = b.add_link(spec) {
                    drafts.remove(&(m, slot, hgen));
                    return Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: nav_error_to_code(e) });
                }
            }
            None
        }
        NavCmd::BuildMap { slot, hgen } => {
            let Some(builder) = drafts.remove(&(m, slot, hgen)) else {
                return Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: ERR_INVALID_ARG });
            };
            match builder.build() {
                Ok(mesh) => match nav.insert_scoped_map(mesh) {
                    Ok(map_id) => Some(CmdEffect::MapBuilt { module_id: m, slot, hgen, runtime_id: map_id, revision: 1 }),
                    Err(e) => Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: nav_error_to_code(e) }),
                },
                Err(e) => Some(CmdEffect::MapFailed { module_id: m, slot, hgen, code: nav_error_to_code(e) }),
            }
        }
        NavCmd::DropMap { slot, hgen } => {
            drafts.remove(&(m, slot, hgen));
            let runtime_id = scripts
                .lock()
                .mods
                .get(&m)
                .and_then(|st| st.mod_maps.get(slot as usize))
                .and_then(|ms| if ms.generation == hgen { ms.runtime_id } else { None });
            if let Some(mid) = runtime_id {
                let _ = nav.remove_map(mid);
            }
            Some(CmdEffect::MapDropped { module_id: m, slot, hgen })
        }
        NavCmd::RequestPath { req_slot, req_gen, target, start, goal, filter, partial, max_states, owner } => {
            let (map_id, is_mod_map) = match resolve_target(scripts, target) {
                Ok(v) => v,
                Err(code) => return Some(CmdEffect::RequestFailed { module_id: m, slot: req_slot, hgen: req_gen, code }),
            };
            let resolved_filter = match resolve_script_filter(nav, filter, is_mod_map) {
                Ok(f) => f,
                Err(code) => return Some(CmdEffect::RequestFailed { module_id: m, slot: req_slot, hgen: req_gen, code }),
            };
            let Ok(mode) = nav.map_mode(map_id) else {
                return Some(CmdEffect::RequestFailed { module_id: m, slot: req_slot, hgen: req_gen, code: ERR_INVALID_HANDLE });
            };
            let extent = match mode {
                NavMode::Ground3D => default_extents.0,
                NavMode::TopDown2D => default_extents.1,
                NavMode::Platform2D => default_extents.2,
            };
            let mut q = PathQuery::new(map_id, start, goal, FilterId::INVALID, extent);
            q.allow_partial = partial;
            q.max_states = max_states.min(nav.config().max_states_per_request);
            q.owner = owner;
            match nav.request_path_with_filter(q, resolved_filter) {
                Ok(rid) => Some(CmdEffect::RequestBound { module_id: m, slot: req_slot, hgen: req_gen, runtime_id: rid, map_id }),
                Err(e) => Some(CmdEffect::RequestFailed { module_id: m, slot: req_slot, hgen: req_gen, code: nav_error_to_code(e) }),
            }
        }
        NavCmd::RequestNearest { req_slot, req_gen, target, point, extent, filter, owner } => {
            let (map_id, is_mod_map) = match resolve_target(scripts, target) {
                Ok(v) => v,
                Err(code) => return Some(CmdEffect::RequestFailed { module_id: m, slot: req_slot, hgen: req_gen, code }),
            };
            let resolved_filter = match resolve_script_filter(nav, filter, is_mod_map) {
                Ok(f) => f,
                Err(code) => return Some(CmdEffect::RequestFailed { module_id: m, slot: req_slot, hgen: req_gen, code }),
            };
            let q = NearestQuery::new(point, extent);
            match nav.request_nearest_with_filter(map_id, resolved_filter, q, crate::config::RequestPriority::Normal, owner) {
                Ok(rid) => Some(CmdEffect::RequestBound { module_id: m, slot: req_slot, hgen: req_gen, runtime_id: rid, map_id }),
                Err(e) => Some(CmdEffect::RequestFailed { module_id: m, slot: req_slot, hgen: req_gen, code: nav_error_to_code(e) }),
            }
        }
        NavCmd::CancelRequest { req_slot, req_gen } => {
            let rid = scripts
                .lock()
                .mods
                .get(&m)
                .and_then(|st| st.requests.get(req_slot as usize))
                .and_then(|rs| if rs.generation == req_gen { rs.runtime_id } else { None });
            if let Some(id) = rid {
                let _ = nav.cancel(id);
                let _ = nav.release(id);
            }
            Some(CmdEffect::RequestCancelled { module_id: m, slot: req_slot, hgen: req_gen })
        }
        NavCmd::ReleaseRequest { req_slot, req_gen } => {
            let rid = scripts
                .lock()
                .mods
                .get(&m)
                .and_then(|st| st.requests.get(req_slot as usize))
                .and_then(|rs| if rs.generation == req_gen { rs.runtime_id } else { None });
            if let Some(id) = rid {
                let _ = nav.release(id);
            }
            Some(CmdEffect::RequestReleased { module_id: m, slot: req_slot, hgen: req_gen })
        }
        NavCmd::AddObstacle { slot, hgen, target, obstacle } => {
            let Ok((map_id, _)) = resolve_target(scripts, target) else {
                return Some(CmdEffect::ObstacleFailed { module_id: m, slot, hgen });
            };
            match nav.add_obstacle(map_id, obstacle) {
                Ok(oid) => Some(CmdEffect::ObstacleBound { module_id: m, slot, hgen, runtime_id: oid }),
                Err(_) => Some(CmdEffect::ObstacleFailed { module_id: m, slot, hgen }),
            }
        }
        NavCmd::MoveObstacle { slot, hgen, shape } => {
            let oid = scripts
                .lock()
                .mods
                .get(&m)
                .and_then(|st| st.obstacles.get(slot as usize))
                .and_then(|os| if os.generation == hgen { os.runtime_id } else { None });
            if let Some(id) = oid {
                let _ = nav.move_obstacle(id, shape);
            }
            None
        }
        NavCmd::SetObstacleCarve { slot, hgen, carve } => {
            let oid = scripts
                .lock()
                .mods
                .get(&m)
                .and_then(|st| st.obstacles.get(slot as usize))
                .and_then(|os| if os.generation == hgen { os.runtime_id } else { None });
            if let Some(id) = oid {
                let _ = nav.set_obstacle_carve(id, carve);
            }
            None
        }
        NavCmd::SetLinkEnabled { target, link_id, enabled } => {
            if let Ok((map_id, _)) = resolve_target(scripts, target) {
                let _ = nav.set_link_enabled(map_id, link_id, enabled);
            }
            None
        }
        NavCmd::FinishAction { entity_bits, serial } => {
            if let Some(ag) = agents
                && let Some(ent) = entity_from_bits(entity_bits)
            {
                let _ = ag.finish_action(ent, serial);
            }
            None
        }
        NavCmd::FailAction { entity_bits, serial } => {
            if let Some(ag) = agents
                && let Some(ent) = entity_from_bits(entity_bits)
            {
                let _ = ag.fail_action(ent, serial);
            }
            None
        }
    }
}

fn resolve_target(scripts: &NavScripts, target: MapTarget) -> Result<(MapId, bool), i32> {
    match target {
        MapTarget::Game(id) => Ok((id, false)),
        MapTarget::ModOwned { module_id, slot, hgen } => {
            let g = scripts.lock();
            let ms = g.mods.get(&module_id).and_then(|st| st.mod_maps.get(slot as usize)).ok_or(ERR_INVALID_HANDLE)?;
            if ms.dropped || ms.generation != hgen {
                return Err(ERR_INVALID_HANDLE);
            }
            if ms.failed {
                return Err(ms.build_err);
            }
            match ms.runtime_id {
                Some(id) => Ok((id, true)),
                None => Err(ERR_NOT_READY),
            }
        }
    }
}

fn resolve_script_filter(nav: &Navigation, filter: Option<FilterId>, is_mod_map: bool) -> Result<NavFilter, i32> {
    match filter {
        Some(fid) => nav.resolve_filter(fid).map_err(nav_error_to_code),
        // On game maps, filter 0 grants no link capabilities; on a mod's own map, all areas & links are permitted.
        None if is_mod_map => Ok(NavFilter::all()),
        None => Ok(NavFilter::walkable_only()),
    }
}

fn apply_effect(g: &mut super::state::Inner, effect: CmdEffect) {
    match effect {
        CmdEffect::MapBuilt { module_id, slot, hgen, runtime_id, revision } => {
            if let Some(st) = g.mods.get_mut(&module_id)
                && let Some(ms) = st.mod_maps.get_mut(slot as usize)
                && ms.generation == hgen
                && !ms.dropped
            {
                ms.runtime_id = Some(runtime_id);
                ms.revision = revision;
            } else {
                g.pending_drop_maps.push(runtime_id);
            }
        }
        CmdEffect::MapFailed { module_id, slot, hgen, code } => {
            if let Some(st) = g.mods.get_mut(&module_id)
                && let Some(ms) = st.mod_maps.get_mut(slot as usize)
                && ms.generation == hgen
                // The first error is the cause; `build_map` on the discarded draft only follows from it.
                && !ms.failed
            {
                ms.failed = true;
                ms.build_err = code;
            }
        }
        CmdEffect::MapDropped { module_id, slot, hgen } => {
            if let Some(st) = g.mods.get_mut(&module_id)
                && let Some(ms) = st.mod_maps.get_mut(slot as usize)
                && ms.generation == hgen
            {
                ms.runtime_id = None;
                ms.revision = 0;
            }
        }
        CmdEffect::RequestBound { module_id, slot, hgen, runtime_id, map_id } => {
            if let Some(st) = g.mods.get_mut(&module_id)
                && let Some(rs) = st.requests.get_mut(slot as usize)
                && rs.generation == hgen
                && rs.alive
                && !rs.releasing
            {
                rs.runtime_id = Some(runtime_id);
                rs.published = Arc::new(PublishedRequest::pending(rs.mode, map_id));
            } else {
                g.pending_release_requests.push(runtime_id);
            }
        }
        CmdEffect::RequestFailed { module_id, slot, hgen, code } => {
            if let Some(st) = g.mods.get_mut(&module_id)
                && let Some(rs) = st.requests.get_mut(slot as usize)
                && rs.generation == hgen
                && rs.alive
            {
                rs.published = Arc::new(PublishedRequest::failed(rs.mode, rs.published.map, STATUS_FAILED, code));
            }
        }
        CmdEffect::RequestCancelled { module_id, slot, hgen } => {
            if let Some(st) = g.mods.get_mut(&module_id)
                && let Some(rs) = st.requests.get_mut(slot as usize)
                && rs.generation == hgen
                && rs.alive
            {
                rs.cancelled = true;
                rs.runtime_id = None;
                if rs.published.status == STATUS_PENDING {
                    let (s, r) = status_and_reason(RequestStatus::Cancelled);
                    rs.published = Arc::new(PublishedRequest::failed(rs.mode, rs.published.map, s, r));
                }
            }
        }
        CmdEffect::RequestReleased { module_id, slot, hgen } => {
            if let Some(st) = g.mods.get_mut(&module_id)
                && let Some(rs) = st.requests.get_mut(slot as usize)
                && rs.generation == hgen
                && rs.alive
            {
                rs.alive = false;
                rs.releasing = false;
                rs.cancelled = false;
                rs.runtime_id = None;
                let freed = std::mem::take(&mut rs.retained_bytes);
                st.retained_bytes = st.retained_bytes.saturating_sub(freed);
                st.outstanding_requests = st.outstanding_requests.saturating_sub(1);
                rs.published = Arc::new(PublishedRequest::failed(rs.mode, MapId::INVALID, STATUS_PENDING, 0));
            }
        }
        CmdEffect::ObstacleBound { module_id, slot, hgen, runtime_id } => {
            if let Some(st) = g.mods.get_mut(&module_id)
                && let Some(os) = st.obstacles.get_mut(slot as usize)
                && os.generation == hgen
                && os.alive
            {
                os.runtime_id = Some(runtime_id);
            } else {
                g.pending_remove_obstacles.push(runtime_id);
            }
        }
        CmdEffect::ObstacleFailed { module_id, slot, hgen } => {
            if let Some(st) = g.mods.get_mut(&module_id)
                && let Some(os) = st.obstacles.get_mut(slot as usize)
                && os.generation == hgen
                && os.alive
            {
                os.alive = false;
                st.live_obstacles = st.live_obstacles.saturating_sub(1);
            }
        }
    }
}

/// Harvests newly finished request results from `Navigation` and publishes an immutable read
/// snapshot before `Stage::Update`'s parallel script lanes run.
pub(crate) fn begin_script_stage(scripts: &NavScripts, cx: &mut Ctx<'_>) {
    let mut agents_active = false;
    let mut agent_snaps = BTreeMap::new();
    if let Some(agents) = cx.resources.get::<crate::agents::NavAgents>() {
        agents_active = true;
        for (bits, _sid, state, steering) in agents.iter_snapshots() {
            agent_snaps.insert(bits, super::state::AgentReadSnap { state, steering });
        }
    }

    let carve_statuses_src: Option<BTreeMap<MapId, i32>> = cx.resources.get::<crate::carve::NavCarving>().map(|c| {
        let mut m = BTreeMap::new();
        if let Some(nav) = cx.resources.get::<Navigation>() {
            for (_name, id, _mode, _rev) in nav.iter_named_maps() {
                let code = match c.status(id) {
                    crate::carve::CarveStatus::Settling => CARVE_SETTLING,
                    crate::carve::CarveStatus::Baking => CARVE_BAKING,
                    crate::carve::CarveStatus::Failed(_) => CARVE_FAILED,
                    crate::carve::CarveStatus::Idle => CARVE_IDLE,
                };
                m.insert(id, code);
            }
        }
        m
    });

    let Some(nav) = cx.resources.get_mut::<Navigation>() else {
        let mut snap = scripts.snap_write();
        snap.active = false;
        snap.agents_active = false;
        return;
    };

    let mut game_maps = BTreeMap::new();
    let mut live_revisions = BTreeMap::new();
    let mut live_snapshots = BTreeMap::new();
    let mut carve_statuses = carve_statuses_src.unwrap_or_default();
    for (name, id, mode, rev) in nav.iter_named_maps() {
        game_maps.insert(name.to_string(), GameMapInfo { id, mode });
        live_revisions.insert(id, rev);
        carve_statuses.entry(id).or_insert(CARVE_IDLE);
        if let Ok(s) = nav.snapshot(id) {
            live_snapshots.insert(id, s);
        }
    }
    let mut game_filters = BTreeMap::new();
    for (name, id) in nav.iter_named_filters() {
        game_filters.insert(name.to_string(), id);
    }

    let mut g = scripts.lock();
    let mut mod_map_revisions = BTreeMap::new();
    let mut requests = BTreeMap::new();

    // Sort module keys for strictly deterministic iteration.
    let mut mod_ids: Vec<u32> = g.mods.keys().copied().collect();
    mod_ids.sort_unstable();

    for mid in mod_ids {
        let Some(st) = g.mods.get_mut(&mid) else {
            continue;
        };
        let trusted = st.trusted;
        for (slot_idx, ms) in st.mod_maps.iter().enumerate() {
            if ms.dropped || ms.retired {
                continue;
            }
            if let Some(id) = ms.runtime_id
                && let Ok(rev) = nav.map_revision(id)
            {
                live_revisions.insert(id, rev);
                carve_statuses.entry(id).or_insert(CARVE_IDLE);
                if let Ok(s) = nav.snapshot(id) {
                    live_snapshots.insert(id, s);
                }
                mod_map_revisions.insert((mid, slot_idx as u32, ms.generation), (ms.mode, rev, 0));
            } else if ms.failed {
                mod_map_revisions.insert((mid, slot_idx as u32, ms.generation), (ms.mode, 0, ms.build_err));
            }
        }
        for (slot_idx, rs) in st.requests.iter_mut().enumerate() {
            if !rs.alive || rs.releasing || rs.retired {
                continue;
            }
            if rs.published.status == STATUS_PENDING
                && let Some(rid) = rs.runtime_id
                && let Ok(status) = nav.status(rid)
                && status.is_terminal()
            {
                let (st_code, reason) = status_and_reason(status);
                let map_rev = nav.request_revision(rid).unwrap_or(0);
                let (payload, bytes) = match status {
                    RequestStatus::Complete | RequestStatus::Partial(_) => {
                        if let Ok(path) = nav.path(rid) {
                            let sz = path_retained_bytes(path);
                            (Some(PublishedPayload::Path(path.clone())), sz)
                        } else if let Ok(loc) = nav.location(rid) {
                            let sz = if loc.is_some() { size_of::<NavLocation>() } else { 0 };
                            (Some(PublishedPayload::Nearest(loc)), sz)
                        } else {
                            (None, 0)
                        }
                    }
                    _ => (None, 0),
                };
                // Immediately release the runtime Navigation slot so pooled NavPath memory returns now.
                let _ = nav.release(rid);
                rs.runtime_id = None;
                let next_retained = st.retained_bytes.saturating_add(bytes);
                if !trusted && next_retained > MAX_MOD_RETAINED_BYTES {
                    rs.published = Arc::new(PublishedRequest::failed(rs.mode, rs.published.map, STATUS_FAILED, ERR_LIMIT));
                } else {
                    st.retained_bytes = next_retained;
                    rs.retained_bytes = bytes;
                    rs.published = Arc::new(PublishedRequest {
                        status: st_code,
                        reason,
                        mode: rs.mode,
                        map: rs.published.map,
                        map_revision: map_rev,
                        payload,
                    });
                }
            }
            requests.insert((mid, slot_idx as u32, rs.generation), rs.published.clone());
        }
    }
    g.snapshot_dirty = false;
    drop(g);

    let mut snap = scripts.snap_write();
    snap.active = true;
    snap.agents_active = agents_active;
    snap.game_maps = game_maps;
    snap.game_filters = game_filters;
    snap.live_revisions = live_revisions;
    snap.live_snapshots = live_snapshots;
    snap.mod_map_revisions = mod_map_revisions;
    snap.requests = requests;
    snap.agents = agent_snaps;
    snap.carve_statuses = carve_statuses;
}

/// Marks the read snapshot inactive after `Stage::Update` scripts finish.
pub(crate) fn end_script_stage(scripts: &NavScripts, _cx: &mut Ctx<'_>) {
    let mut snap = scripts.snap_write();
    snap.active = false;
    snap.agents_active = false;
}
