//! Deterministic acceptance guards run in the normal test suite (counts and bytes, never wall time).

#[path = "fixtures/perf/alloc.rs"]
mod alloc_count;
#[path = "fixtures/perf/mod.rs"]
mod scenes;

use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_navigation::{
    FilterId, FollowerState, NavAgent, NavConfig, NavExtent, NavGoal, NavPoint, NavPosition, NavSteering, Navigation, NavigationPlugin,
    PathQuery, RequestStatus,
};

const DT: f64 = 1.0 / 60.0;

fn spawn_open_floor_agents(engine: &mut Engine, map: efeengine_navigation::MapId, count: usize) -> Vec<Entity> {
    (0..count)
        .map(|i| {
            let x = 2.0 + (i % 40) as f32 * 0.4;
            let y = 2.0 + (i / 40) as f32 * 3.5;
            engine.world_mut().spawn((
                NavAgent { replan_cooldown_ticks: 60, ..NavAgent::new(i as u64 + 1, map) },
                NavPosition { feet: NavPoint::Two(Vec2::new(x, y)), grounded: true },
                NavGoal { position: NavPoint::Two(Vec2::new(98.0, y)), allow_partial: false },
            ))
        })
        .collect()
}

#[test]
fn zero_allocations_per_tick_for_1000_following_agents() {
    // Compare 1,000 steady following agents against 1 steady following agent so the fixed
    // engine/resource remove-insert cost cancels out while any per-agent or sort allocation fails.
    let run_case = |count: usize| {
        let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
        e.add_plugin(NavigationPlugin::with_config(NavConfig { max_requests: 1024, ..NavConfig::default() }).with_agents())
            .expect("plugin");
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("floor", scenes::open_floor_mesh()).unwrap();
        let ents = spawn_open_floor_agents(&mut e, map, count);
        e.run_frames(150, DT);
        for &ent in &ents {
            assert_eq!(e.world().get::<&efeengine_navigation::NavFollower>(ent).unwrap().state, FollowerState::Moving);
        }
        let ((), stats) = alloc_count::measure(|| {
            for _ in 0..10 {
                for &ent in &ents {
                    let dir = e.world().get::<&NavSteering>(ent).unwrap().direction.as_two().unwrap();
                    let mut p = e.world_mut().get::<&mut NavPosition>(ent).unwrap();
                    if let NavPoint::Two(v) = p.feet {
                        p.feet = NavPoint::Two(v + dir * (0.3 * DT as f32));
                    }
                }
                e.run_frames(1, DT);
            }
        });
        stats
    };
    let one = run_case(1);
    let thousand = run_case(1000);
    assert_eq!(
        (thousand.allocs, thousand.bytes),
        (one.allocs, one.bytes),
        "1000 steady following agents allocated more than 1 agent over 10 ticks: 1000=({}, {} B) vs 1=({}, {} B)",
        thousand.allocs,
        thousand.bytes,
        one.allocs,
        one.bytes
    );
}

#[test]
fn installed_empty_plugin_does_zero_work_and_zero_plugin_allocations() {
    let mut dummy = Engine::with_config(EngineConfig::headless()).expect("dummy");
    dummy.add_system(Stage::PreUpdate, |_| {}).order(order::INPUT + 25).name("d1");
    dummy.add_system(Stage::FixedUpdate, |_| {}).order(order::EARLY + 10).name("d2");
    dummy.add_system(Stage::FixedUpdate, |_| {}).order(order::EARLY + 30).name("d3");
    dummy.add_system(Stage::Update, |_| {}).order(order::LATE).name("d4");
    dummy.run_frames(10, DT);

    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::new()).expect("plugin");
    e.run_frames(10, DT);

    let ((), d_stats) = alloc_count::measure(|| dummy.run_frames(50, DT));
    let ((), n_stats) = alloc_count::measure(|| e.run_frames(50, DT));
    let st = *e.resources().get::<Navigation>().unwrap().stats();
    assert_eq!(st.total_work, 0);
    assert_eq!(st.scratch_allocated, 0);
    assert_eq!(st.queued_requests, 0);
    assert_eq!(st.active_searches, 0);
    assert!(
        n_stats.allocs <= d_stats.allocs && n_stats.bytes <= d_stats.bytes,
        "installed empty NavigationPlugin allocated above 4 no-op systems: nav=({}, {} B) dummy=({}, {} B)",
        n_stats.allocs,
        n_stats.bytes,
        d_stats.allocs,
        d_stats.bytes
    );
}

#[test]
fn search_work_per_tick_never_exceeds_budget() {
    let cfg = NavConfig::default();
    let (mesh, open_pts, unreachable) = scenes::maze_10k_mesh(0x5EED_0004);
    let mut nav = Navigation::new(cfg);
    let map = nav.insert_map("maze", mesh).unwrap();
    let mut rng = scenes::Rng(0xBEEF_1234);

    let mut live = Vec::new();
    for _ in 0..200 {
        while live.len() < 32 {
            let s = open_pts[rng.usize(open_pts.len())];
            let g = if rng.usize(5) == 0 { unreachable } else { open_pts[rng.usize(open_pts.len())] };
            let mut q = PathQuery::new(map, NavPoint::Two(s), NavPoint::Two(g), FilterId::INVALID, NavExtent::top_down(1.0));
            q.allow_partial = true;
            q.owner = live.len() as u64;
            if let Ok(id) = nav.request_path(q) {
                live.push(id);
            } else {
                break;
            }
        }
        nav.begin_frame();
        nav.advance_tick();
        let st = nav.stats();
        assert!(st.last_tick_work <= cfg.work_per_tick, "tick work {} exceeded budget {}", st.last_tick_work, cfg.work_per_tick);
        assert!(
            st.last_frame_work <= cfg.max_work_per_frame,
            "frame work {} exceeded budget {}",
            st.last_frame_work,
            cfg.max_work_per_frame
        );
        live.retain(|&id| {
            if nav.status(id).unwrap().is_terminal() {
                let _ = nav.release(id);
                false
            } else {
                true
            }
        });
    }
}

#[test]
fn corridors_128_short_requests_95_percent_complete_within_8_ticks() {
    let (mesh, pairs) = scenes::straight_corridors_mesh();
    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map("corridors", mesh).unwrap();
    let reqs: Vec<_> = pairs
        .iter()
        .enumerate()
        .map(|(i, &(s, g))| {
            let mut q = PathQuery::new(map, s, g, FilterId::INVALID, NavExtent::top_down(0.5));
            q.owner = i as u64;
            nav.request_path(q).unwrap()
        })
        .collect();
    for _ in 0..8 {
        nav.begin_frame();
        nav.advance_tick();
    }
    let done = reqs.iter().filter(|&&r| nav.status(r).unwrap() == RequestStatus::Complete).count();
    let needed = (pairs.len() * 95).div_ceil(100);
    assert!(done >= needed, "only {done}/{} requests completed within 8 ticks (need >= {needed})", pairs.len());
}

#[test]
fn maze_10k_resident_graph_memory_under_8_mib() {
    let (mesh, _, _) = scenes::maze_10k_mesh(0x5EED_0003);
    assert_eq!(mesh.region_count(), 10_000);
    let (cloned, stats) = alloc_count::measure(|| mesh.clone());
    assert_eq!(cloned.region_count(), 10_000);
    const EIGHT_MIB: usize = 8 * 1024 * 1024;
    assert!(
        stats.live_end < EIGHT_MIB,
        "10,000-region graph uses {} B ({:.2} MiB), exceeding 8 MiB limit",
        stats.live_end,
        stats.live_end as f64 / (1024.0 * 1024.0)
    );
}
