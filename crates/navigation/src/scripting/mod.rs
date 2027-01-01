//! Script and mod access to navigation via the `nav` host namespace.
//!
//! Matches the engine's plugin scripting pattern (`physics2d`, `physics3d`, `particles2d`):
//! - Registers `nav` version `1` (owner `efeengine-navigation`) only when `Engine::api_open()`.
//! - Registers canonical wire vectors `BukeVec2` and `BukeVec3` when absent (and verifies layout).
//! - Mods must declare `"nav"` in `[permissions].namespaces` and be granted it by the host's
//!   `ModPolicy`; no `PresetPolicy` grants `"nav"` automatically.
//! - Queued commands drain deterministically in `(module_id, generation, local_seq)` order at
//!   `Stage::PreUpdate` (`order::INPUT + 30`), after `script_reload`.
//! - Immutable read snapshots are published at `Stage::Update` (`order::SCRIPTS - 1`) so parallel
//!   script lanes read without races or per-read allocations.

mod agents;
mod codes;
mod events;
mod maps;
mod maps_links;
mod obstacles;
pub(crate) mod pump;
mod queries;
mod query_reads;
mod state;
mod wire;

use efeengine_core::prelude::*;
use efeengine_core::scripting::ensure_wire_vec;

pub use agents::{
    AGENT_ACTING, AGENT_ARRIVED, AGENT_BLOCKED, AGENT_FAILED, AGENT_IDLE, AGENT_MOVING, AGENT_WAITING, NAV_STEERING2_STRUCT,
    NAV_STEERING3_STRUCT,
};
pub(crate) use events::emit_agent_events;
pub use events::{
    ACTION_RESULT_CANCELLED, ACTION_RESULT_DONE, ACTION_RESULT_FAILED, EV_ACTION_FINISHED, EV_ACTION_STARTED, EV_ARRIVED, EV_PATH_FAILED,
    NAV_ACTION_FINISHED_STRUCT, NAV_ACTION_STARTED_STRUCT, NAV_ARRIVED_STRUCT, NAV_PATH_FAILED_STRUCT,
};
pub(crate) use pump::{begin_script_stage, end_script_stage, pump};
pub use state::{
    CARVE_BAKING, CARVE_FAILED, CARVE_IDLE, CARVE_SETTLING, DEFAULT_MOD_MAX_DOWN, DEFAULT_MOD_MAX_HORIZONTAL, DEFAULT_MOD_MAX_UP,
    ERR_DENIED, ERR_GOAL_OUTSIDE, ERR_INDEX_OUT_OF_RANGE, ERR_INVALID_ARG, ERR_INVALID_HANDLE, ERR_LIMIT, ERR_NOT_READY, ERR_OK,
    ERR_PROFILE_MISMATCH, ERR_SEARCH_LIMIT, ERR_START_OUTSIDE, ERR_UNAVAILABLE, ERR_WRONG_DIMENSION, MAX_DIAGNOSTICS,
    MAX_MOD_COMMANDS_PER_FRAME, MAX_MOD_MAPS, MAX_MOD_OBSTACLES, MAX_MOD_OUTSTANDING_REQUESTS, MAX_MOD_READS_PER_FRAME,
    MAX_MOD_REGIONS_PER_MAP, MAX_MOD_RETAINED_BYTES, MAX_MOD_SEARCH_STATES, MAX_MOD_SEARCHES_PER_FRAME, MAX_MOD_TRANSITIONS_PER_MAP,
    MAX_MOD_VERTICES_PER_MAP, NS, NavScripts, NavViolation, OWNER, REASON_GOAL_OUTSIDE, REASON_SEARCH_LIMIT, REASON_UNREACHABLE,
    STATUS_CANCELLED, STATUS_COMPLETE, STATUS_FAILED, STATUS_NO_PATH, STATUS_PARTIAL, STATUS_PENDING, STATUS_STALE, VALID_BLOCKED,
    VALID_CURSOR_OUT_OF_RANGE, VALID_MAP_REMOVED, VALID_OK, VALID_STALE,
};
pub use wire::{NAV_ACTION2_STRUCT, NAV_ACTION3_STRUCT, NAV_POINT2_STRUCT, NAV_POINT3_STRUCT};

/// Registers the `nav` namespace, wire vectors, result structs and host functions, and inserts
/// [`NavScripts`] as an engine resource. Returns `None` if API registration is already closed.
pub(crate) fn register(engine: &mut Engine) -> Option<NavScripts> {
    if !engine.api_open() {
        global_warn(
            "[navigation] scripting API not registered: API registration is closed (add NavigationPlugin before the game loop starts)",
        );
        return None;
    }
    match register_all(engine) {
        Ok(scripts) => {
            events::mark_host_only(engine);
            engine.insert_resource(scripts.clone());
            Some(scripts)
        }
        Err(e) => {
            global_warn(&format!("[navigation] scripting API not registered: {e}"));
            None
        }
    }
}

fn register_all(engine: &mut Engine) -> Result<NavScripts, String> {
    let scripts = NavScripts::new();
    engine
        .define_namespace(
            NS,
            1,
            OWNER,
            "Deterministic 2D/3D navigation for scripts and mods. Lookup game maps with nav.map/nav.filter or author mod-owned waypoint graphs, convex triangles/quads, platformer surfaces and action links (create_graph, add_waypoint2/3, add_tri2/3, add_quad2/3, add_surface, connect, connect_shared_edges, add_link2/3, build_map, drop_map). Submit async requests with path2/3 and nearest2/3; poll status/reason/count/action_count/cost/valid; read NavPoint2/3 and NavAction2/3; cancel and release handles. Modes: 0=Ground3D, 1=TopDown2D, 2=Platform2D. Action kinds: 0=Step, 1=Jump, 2=Drop, 3=DropThrough, 4=Ladder, 5=Door, 6=Lift, 7=Teleport, 8=Custom. Status: 0 pending, 1 complete, 2 partial, 3 no path, 4 cancelled, 5 stale, 6 failed. Errors: -1 invalid handle, -2 index out of range, -3 limit, -4 denied, -5 bad arg, -6 unavailable, -7 wrong dimension, -8 start outside, -9 goal outside, -10 search limit, -11 not ready, -12 profile mismatch. Dynamic overlays: add_disc2/add_box2/add_cylinder3/add_box3, move_disc2/move_box2/move_cylinder3/move_box3, remove_obstacle, set_link_enabled (mods may only mutate their own maps/obstacles). Agents: agent_state, agent_steering2/3, finish_action, fail_action (trusted scripts only), plus host-only events nav.action_started, nav.action_finished, nav.arrived, nav.path_failed. Per-mod limits: 32 live requests, 16 searches/frame, 1024 reads/frame, 256 KiB retained, 8 mod maps (256 regions, 2048 verts, 1024 transitions each), 64 obstacles. Mods need the \"nav\" namespace permission.",
        )
        .map_err(|e| e.to_string())?;
    ensure_wire_vec(engine, 2, OWNER)?;
    ensure_wire_vec(engine, 3, OWNER)?;
    wire::register_structs(engine)?;
    maps::register(engine, &scripts)?;
    maps_links::register(engine, &scripts)?;
    queries::register(engine, &scripts)?;
    query_reads::register(engine, &scripts)?;
    obstacles::register(engine, &scripts)?;
    agents::register(engine, &scripts)?;
    events::register(engine, NS)?;
    Ok(scripts)
}
