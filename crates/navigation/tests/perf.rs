//! Ignored release runtime performance benchmarks covering table 19.1, scenes 1/2/3/6/8 of 19.2,
//! idle carving, 256 moved obstacles per tick, and 1,000 stale agents after a publish.
//!
//! Run individual benchmarks in release:
//! `cargo test --offline -p efeengine-navigation --release --features scripts --test perf -- --ignored --nocapture <name>`

#[path = "fixtures/perf/alloc.rs"]
mod alloc_count;
#[path = "fixtures/perf/mod.rs"]
mod scenes;

use std::hint::black_box;
use std::time::Instant;

use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_navigation::{
    BakeConfig, BakeInput, BakeLimits, CarveConfig, FilterId, FollowerState, NavAgent, NavAgents, NavCarving, NavConfig, NavExtent,
    NavGoal, NavPoint, NavPosition, NavSteering, Navigation, NavigationPlugin, Obstacle, ObstacleEffect, ObstacleShape, PathQuery,
    Polygon2, RequestStatus, TopDownBakeConfig, TopDownInput,
};
use scenes::{Dist, Rng};

const DT: f64 = 1.0 / 60.0;
const WARMUP: usize = 300;
const FRAMES: usize = 3000;

fn run_frames_timed(engine: &mut Engine, warmup: usize, frames: usize) -> (Dist, alloc_count::AllocStats) {
    engine.run_frames(warmup, DT);
    let mut times = Vec::with_capacity(frames);
    let ((), allocs) = alloc_count::measure(|| {
        for _ in 0..frames {
            let t0 = Instant::now();
            engine.run_frames(1, DT);
            times.push(t0.elapsed().as_nanos() as u64);
        }
    });
    (Dist::from_nanos(times), allocs)
}

#[test]
#[ignore = "release benchmark: empty baseline vs installed idle plugin"]
fn perf_empty_baseline_vs_plugin() {
    let mut no_nav = Engine::with_config(EngineConfig::headless()).expect("engine");
    let (d0, a0) = run_frames_timed(&mut no_nav, WARMUP, FRAMES);
    println!("{} allocs={} bytes={}", d0.fmt_line("no_nav_engine"), a0.allocs, a0.bytes);

    let mut empty = Engine::with_config(EngineConfig::headless()).expect("engine");
    empty.add_plugin(NavigationPlugin::new()).expect("plugin");
    let (d1, a1) = run_frames_timed(&mut empty, WARMUP, FRAMES);
    let st1 = *empty.resources().get::<Navigation>().unwrap().stats();
    println!(
        "{} allocs={} bytes={} work={} q={} active={}",
        d1.fmt_line("empty_plugin"),
        a1.allocs,
        a1.bytes,
        st1.total_work,
        st1.queued_requests,
        st1.active_searches
    );

    let mut full = Engine::with_config(EngineConfig::headless()).expect("engine");
    full.add_plugin(NavigationPlugin::new().with_agents().with_carving(CarveConfig::default())).expect("plugin");
    let (d2, a2) = run_frames_timed(&mut full, WARMUP, FRAMES);
    let st2 = *full.resources().get::<Navigation>().unwrap().stats();
    println!(
        "{} allocs={} bytes={} work={} q={} active={}",
        d2.fmt_line("empty_plugin_agents_carve"),
        a2.allocs,
        a2.bytes,
        st2.total_work,
        st2.queued_requests,
        st2.active_searches
    );
}

#[test]
#[ignore = "release benchmark: scene 1 straight corridors (128 simultaneous 8-transition queries)"]
fn perf_scene1_straight_corridors() {
    let (mesh, pairs) = scenes::straight_corridors_mesh();
    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map("corridors", mesh).unwrap();
    nav.prewarm(NavConfig::default().concurrent_searches, 128).unwrap();

    // Warm up allocator/pools with one wave.
    for _ in 0..3 {
        let reqs: Vec<_> = pairs
            .iter()
            .enumerate()
            .map(|(i, &(s, g))| {
                let mut q = PathQuery::new(map, s, g, FilterId::INVALID, NavExtent::top_down(0.5));
                q.owner = i as u64;
                nav.request_path(q).unwrap()
            })
            .collect();
        for _ in 0..32 {
            nav.advance_tick();
            if reqs.iter().all(|&r| nav.status(r).unwrap().is_terminal()) {
                break;
            }
        }
        for r in reqs {
            nav.release(r).unwrap();
        }
    }

    let mut tick_times = Vec::with_capacity(FRAMES);
    let mut done_in_8_first_wave = 0usize;
    let mut max_queue = 0usize;
    let mut max_work = 0u64;
    let mut total_work = 0u64;
    let mut partial = 0u64;
    let mut rejected = 0u64;
    let mut waves = 0usize;
    let mut total_allocs = 0u64;
    let mut total_bytes = 0u64;

    let mut reqs: Vec<_> = Vec::with_capacity(128);
    let mut measured = 0usize;
    while measured < FRAMES {
        reqs.clear();
        let start_tick = nav.stats().current_tick;
        let rej0 = nav.stats().rejected_queue_full + nav.stats().rejected_owner_quota;
        let ((), aa) = alloc_count::measure(|| {
            for (i, &(s, g)) in pairs.iter().enumerate() {
                let mut q = PathQuery::new(map, s, g, FilterId::INVALID, NavExtent::top_down(0.5));
                q.owner = i as u64;
                if let Ok(id) = nav.request_path(q) {
                    reqs.push(id);
                }
            }
        });
        total_allocs += aa.allocs;
        total_bytes += aa.bytes;
        rejected += (nav.stats().rejected_queue_full + nav.stats().rejected_owner_quota) - rej0;
        let mut wave_counted = false;
        while measured < FRAMES {
            let t0 = Instant::now();
            let ((), st) = alloc_count::measure(|| {
                nav.begin_frame();
                nav.advance_tick();
            });
            tick_times.push(t0.elapsed().as_nanos() as u64);
            total_allocs += st.allocs;
            total_bytes += st.bytes;
            measured += 1;
            let ns = nav.stats();
            max_queue = max_queue.max(ns.queued_requests);
            max_work = max_work.max(ns.last_tick_work);
            total_work += ns.last_tick_work;
            let elapsed_ticks = ns.current_tick - start_tick;
            if !wave_counted && elapsed_ticks <= 8 && (elapsed_ticks == 8 || reqs.iter().all(|&r| nav.status(r).unwrap().is_terminal())) {
                if waves == 0 {
                    done_in_8_first_wave = reqs.iter().filter(|&&r| nav.status(r).unwrap() == RequestStatus::Complete).count();
                }
                wave_counted = true;
            }
            if reqs.iter().all(|&r| nav.status(r).unwrap().is_terminal()) {
                partial += reqs.iter().filter(|&&r| matches!(nav.status(r).unwrap(), RequestStatus::Partial(_))).count() as u64;
                for &r in &reqs {
                    nav.release(r).unwrap();
                }
                waves += 1;
                break;
            }
        }
    }
    let d = Dist::from_nanos(tick_times);
    println!(
        "{} waves={} done_in_8={}/128 ({:.1}%) max_q={} max_work={} total_work={} allocs={} bytes={} partial={} rejected={}",
        d.fmt_line("scene1_corridors_128"),
        waves,
        done_in_8_first_wave,
        done_in_8_first_wave as f64 * 100.0 / 128.0,
        max_queue,
        max_work,
        total_work,
        total_allocs,
        total_bytes,
        partial,
        rejected
    );
}

#[test]
#[ignore = "release benchmark: scene 2 open floor 100x100m with 1,000 following agents"]
fn perf_scene2_open_floor_1000_agents() {
    // Baseline: same 1,000 ECS entities with no NavigationPlugin.
    let mut base = Engine::with_config(EngineConfig::headless()).expect("engine");
    let base_ents: Vec<Entity> = (0..1000)
        .map(|i| {
            let x = 2.0 + (i % 40) as f32 * 0.4;
            let y = 2.0 + (i / 40) as f32 * 3.5;
            base.world_mut().spawn((
                NavPosition { feet: NavPoint::Two(Vec2::new(x, y)), grounded: true },
                NavGoal { position: NavPoint::Two(Vec2::new(98.0, y)), allow_partial: false },
            ))
        })
        .collect();
    base.run_frames(WARMUP, DT);
    let mut base_times = Vec::with_capacity(FRAMES);
    let ((), base_allocs) = alloc_count::measure(|| {
        for _ in 0..FRAMES {
            for &ent in &base_ents {
                if let Ok(mut p) = base.world_mut().get::<&mut NavPosition>(ent)
                    && let NavPoint::Two(v) = p.feet
                {
                    p.feet = NavPoint::Two(Vec2::new(v.x + 0.005, v.y));
                }
            }
            let t0 = Instant::now();
            base.run_frames(1, DT);
            base_times.push(t0.elapsed().as_nanos() as u64);
        }
    });
    println!(
        "{} allocs={} bytes={}",
        Dist::from_nanos(base_times).fmt_line("scene2_disabled_1000_entities"),
        base_allocs.allocs,
        base_allocs.bytes
    );

    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::with_config(NavConfig { max_requests: 1024, ..NavConfig::default() }).with_agents()).expect("plugin");
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("floor", scenes::open_floor_mesh()).unwrap();
    let ents: Vec<Entity> = (0..1000)
        .map(|i| {
            let x = 2.0 + (i % 40) as f32 * 0.4;
            let y = 2.0 + (i / 40) as f32 * 3.5;
            e.world_mut().spawn((
                NavAgent { replan_cooldown_ticks: 60, ..NavAgent::new(i as u64 + 1, map) },
                NavPosition { feet: NavPoint::Two(Vec2::new(x, y)), grounded: true },
                NavGoal { position: NavPoint::Two(Vec2::new(98.0, y)), allow_partial: false },
            ))
        })
        .collect();
    // Warm up until all 1,000 are Moving (at least 300 ticks).
    e.run_frames(WARMUP, DT);
    let moving =
        ents.iter().filter(|&&ent| e.world().get::<&NavSteering>(ent).is_ok_and(|s| s.direction != NavPoint::Two(Vec2::ZERO))).count();

    let mut times = Vec::with_capacity(FRAMES);
    let ((), allocs) = alloc_count::measure(|| {
        for _ in 0..FRAMES {
            // Oscillate agents along their path well inside the 100 m floor so they stay Moving without arriving.
            for &ent in &ents {
                if let Ok(mut p) = e.world_mut().get::<&mut NavPosition>(ent)
                    && let NavPoint::Two(v) = p.feet
                {
                    p.feet = NavPoint::Two(Vec2::new(v.x + 0.005, v.y));
                    black_box(p.feet);
                }
            }
            let t0 = Instant::now();
            e.run_frames(1, DT);
            times.push(t0.elapsed().as_nanos() as u64);
        }
    });
    let st = *e.resources().get::<Navigation>().unwrap().stats();
    println!(
        "sizes: Navigation={} NavAgents={} | {} moving={}/1000 allocs={} bytes={} work={} q={} active={}",
        std::mem::size_of::<Navigation>(),
        std::mem::size_of::<efeengine_navigation::NavAgents>(),
        Dist::from_nanos(times).fmt_line("scene2_open_floor_1000_agents"),
        moving,
        allocs.allocs,
        allocs.bytes,
        st.total_work,
        st.queued_requests,
        st.active_searches
    );
}

#[test]
#[ignore = "release benchmark: scene 3 10,000-region maze resident memory and scheduled search"]
fn perf_scene3_maze_10k_memory_and_search() {
    let ((mesh, open_pts, unreachable), mem) = alloc_count::measure(|| scenes::maze_10k_mesh(0x5EED_0003));
    let regions = mesh.region_count();
    let transitions = mesh.transition_count();
    let verts = mesh.vertices().len();
    let portals = mesh.portal_count();
    println!(
        "scene3_maze_10k_mem: regions={regions} transitions={transitions} verts={verts} portals={portals} mesh_plus_builders_live_end={} B ({:.2} MiB) peak={} B ({:.2} MiB)",
        mem.live_end,
        mem.live_end as f64 / (1024.0 * 1024.0),
        mem.peak_live,
        mem.peak_live as f64 / (1024.0 * 1024.0)
    );

    // Measure just cloning/holding the built mesh (resident graph memory without builder Vecs).
    let (clone_mesh, cmem) = alloc_count::measure(|| mesh.clone());
    println!(
        "scene3_maze_10k_resident_exact: bytes={} ({:.2} MiB) allocs={}",
        cmem.live_end,
        cmem.live_end as f64 / (1024.0 * 1024.0),
        cmem.allocs
    );
    drop(clone_mesh);

    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map("maze", mesh).unwrap();
    nav.prewarm(NavConfig::default().concurrent_searches, 256).unwrap();
    let mut rng = Rng(0xABCD_1234);

    let submit_batch = |nav: &mut Navigation, rng: &mut Rng, live: &mut Vec<_>| {
        while live.len() < 16 {
            let roll = rng.usize(10);
            let si = rng.usize(open_pts.len());
            let s = open_pts[si];
            let g = if roll == 0 {
                unreachable
            } else if roll < 6 {
                // Short request within nearby indices (same row neighborhood).
                open_pts[(si + 1 + rng.usize(12)) % open_pts.len()]
            } else {
                open_pts[rng.usize(open_pts.len())]
            };
            let mut q = PathQuery::new(map, NavPoint::Two(s), NavPoint::Two(g), FilterId::INVALID, NavExtent::top_down(1.0));
            q.allow_partial = roll == 0;
            q.owner = live.len() as u64;
            match nav.request_path(q) {
                Ok(id) => live.push(id),
                Err(_) => break,
            }
        }
    };

    let mut live = Vec::with_capacity(32);
    for _ in 0..WARMUP {
        submit_batch(&mut nav, &mut rng, &mut live);
        nav.begin_frame();
        nav.advance_tick();
        live.retain(|&id| {
            if nav.status(id).unwrap().is_terminal() {
                let _ = nav.release(id);
                false
            } else {
                true
            }
        });
    }
    let st_before = *nav.stats();
    let mut times = Vec::with_capacity(FRAMES);
    let mut max_work = 0u64;
    let mut max_q = 0usize;
    let ((), allocs) = alloc_count::measure(|| {
        for _ in 0..FRAMES {
            submit_batch(&mut nav, &mut rng, &mut live);
            let t0 = Instant::now();
            nav.begin_frame();
            nav.advance_tick();
            times.push(t0.elapsed().as_nanos() as u64);
            let ns = nav.stats();
            max_work = max_work.max(ns.last_tick_work);
            max_q = max_q.max(ns.queued_requests);
            live.retain(|&id| {
                if nav.status(id).unwrap().is_terminal() {
                    let _ = nav.release(id);
                    false
                } else {
                    true
                }
            });
        }
    });
    let st_after = *nav.stats();
    println!(
        "{} max_q={} max_work={} work_delta={} completed={} partial={} failed={} rejected={} allocs={} bytes={}",
        Dist::from_nanos(times).fmt_line("scene3_maze_10k_search"),
        max_q,
        max_work,
        st_after.total_work - st_before.total_work,
        st_after.completed_total - st_before.completed_total,
        st_after.partial_total - st_before.partial_total,
        st_after.failed_total - st_before.failed_total,
        (st_after.rejected_queue_full + st_after.rejected_owner_quota) - (st_before.rejected_queue_full + st_before.rejected_owner_quota),
        allocs.allocs,
        allocs.bytes
    );
}

/// Walks the agents of the door scene along their steering, passes doors at once and sends an agent
/// that arrived back to where it came from. Returns the doors passed and the arrivals.
fn walk_door_agents(e: &mut Engine, agents: &[Entity]) -> (usize, usize) {
    let (mut doors, mut arrivals) = (0, 0);
    let mut nav_agents = e.resources_mut().remove::<NavAgents>().unwrap();
    for &agent in agents {
        // The first frame can run without a fixed tick; then there is no steering yet.
        let Ok(steer) = e.world().get::<&NavSteering>(agent).map(|s| *s) else { continue };
        let NavPoint::Two(feet) = e.world().get::<&NavPosition>(agent).unwrap().feet else { unreachable!() };
        let to = match nav_agents.state(agent) {
            Some(FollowerState::Acting) => {
                let serial = nav_agents.action_serial(agent).unwrap();
                nav_agents.finish_action(agent, serial).unwrap();
                doors += 1;
                steer.target
            }
            Some(FollowerState::Arrived) => {
                let mut goal = e.world_mut().get::<&mut NavGoal>(agent).unwrap();
                let NavPoint::Two(at) = goal.position else { unreachable!() };
                // A frame without a fixed tick still shows the arrival at the goal before this one.
                if at.distance(feet) > 1.0 {
                    continue;
                }
                goal.position = NavPoint::Two(Vec2::new(36.0 - at.x, at.y));
                arrivals += 1;
                continue;
            }
            _ => NavPoint::Two(feet + steer.direction.as_two().unwrap() * (4.0 * DT as f32)),
        };
        e.world_mut().get::<&mut NavPosition>(agent).unwrap().feet = to;
    }
    e.resources_mut().insert(nav_agents);
    (doors, arrivals)
}

#[test]
#[ignore = "release benchmark: scene 6 door churn (50 doors, 20 moving blockers, 256 walking agents)"]
fn perf_scene6_door_churn_256_agents() {
    let (mesh, door_ids) = scenes::door_churn_mesh();
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::with_config(NavConfig { max_requests: 1024, ..NavConfig::default() }).with_agents()).expect("plugin");
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("doors", mesh).unwrap();
    // A blocker walks up and down in the middle room of every second row and closes that room.
    let blocker_at = |i: usize, tick: usize| ObstacleShape::Disc2 {
        center: Vec2::new(18.0 + (tick as f32 * 0.05).sin() * 2.0, (2 * i) as f32 * scenes::DOOR_ROW + 1.5),
        radius: 0.4,
    };
    let blockers: Vec<_> = (0..20usize)
        .map(|i| {
            let obstacle = Obstacle { shape: blocker_at(i, 0), clearance: 0.0, effect: ObstacleEffect::Block, owner: 0, carve: false };
            e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(map, obstacle).unwrap()
        })
        .collect();
    let agents: Vec<Entity> = (0..256usize)
        .map(|i| {
            let y = (i % scenes::DOOR_ROWS) as f32 * scenes::DOOR_ROW + 1.5;
            e.world_mut().spawn((
                NavAgent::new(i as u64 + 1, map),
                NavPosition { feet: NavPoint::Two(Vec2::new(2.0, y)), grounded: true },
                NavGoal { position: NavPoint::Two(Vec2::new(34.0, y)), allow_partial: false },
            ))
        })
        .collect();
    let mut times = Vec::with_capacity(FRAMES);
    let (mut max_work, mut max_q, mut doors, mut arrivals) = (0u64, 0usize, 0, 0);
    let mut st_before = *e.resources().get::<Navigation>().unwrap().stats();
    for tick in 0..WARMUP + FRAMES {
        {
            let nav = e.resources_mut().get_mut::<Navigation>().unwrap();
            // Half of the doors are closed, and every three seconds these are the others. An agent
            // needs 1.5 s to the next open door, so a shorter time would let none of them pass.
            if tick % 180 == 0 {
                for (i, &door) in door_ids.iter().enumerate() {
                    nav.set_link_enabled(map, door, (i / 2 + tick / 180) % 2 == 0).unwrap();
                }
            }
            for (i, &blocker) in blockers.iter().enumerate() {
                nav.move_obstacle(blocker, blocker_at(i, tick)).unwrap();
            }
        }
        if tick == WARMUP {
            st_before = *e.resources().get::<Navigation>().unwrap().stats();
            (doors, arrivals) = (0, 0);
        }
        let t0 = Instant::now();
        e.run_frames(1, DT);
        if tick >= WARMUP {
            times.push(t0.elapsed().as_nanos() as u64);
        }
        let stats = *e.resources().get::<Navigation>().unwrap().stats();
        max_work = max_work.max(stats.last_tick_work);
        max_q = max_q.max(stats.queued_requests);
        let (d, a) = walk_door_agents(&mut e, &agents);
        doors += d;
        arrivals += a;
    }
    let st_after = *e.resources().get::<Navigation>().unwrap().stats();
    let (completed, failed) = (st_after.completed_total - st_before.completed_total, st_after.failed_total - st_before.failed_total);
    println!(
        "{} max_q={max_q} max_work={max_work} work_delta={} completed={completed} partial={} failed={failed} doors={doors} arrivals={arrivals}",
        Dist::from_nanos(times).fmt_line("scene6_door_churn_256"),
        st_after.total_work - st_before.total_work,
        st_after.partial_total - st_before.partial_total,
    );
    assert!(arrivals > 256 && doors > 256, "the agents do not walk: {doors} doors, {arrivals} arrivals");
}

#[test]
#[ignore = "release benchmark: 256 obstacles moved every tick"]
fn perf_256_obstacles_moved_every_tick() {
    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map("floor", scenes::open_floor_mesh()).unwrap();
    let ids: Vec<_> = (0..256usize)
        .map(|i| {
            let x = 5.0 + (i % 16) as f32 * 5.5;
            let y = 5.0 + (i / 16) as f32 * 5.5;
            nav.add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Disc2 { center: Vec2::new(x, y), radius: 0.4 },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 0,
                    carve: false,
                },
            )
            .unwrap()
        })
        .collect();
    nav.publish_pending();
    for tick in 0..WARMUP {
        let off = (tick as f32 * 0.03).sin() * 1.5;
        for (i, &id) in ids.iter().enumerate() {
            let x = 5.0 + (i % 16) as f32 * 5.5 + off;
            let y = 5.0 + (i / 16) as f32 * 5.5;
            nav.move_obstacle(id, ObstacleShape::Disc2 { center: Vec2::new(x, y), radius: 0.4 }).unwrap();
        }
        nav.begin_frame();
        nav.advance_tick();
    }
    let mut times = Vec::with_capacity(FRAMES);
    let ((), allocs) = alloc_count::measure(|| {
        for tick in 0..FRAMES {
            let off = ((WARMUP + tick) as f32 * 0.03).sin() * 1.5;
            let t0 = Instant::now();
            for (i, &id) in ids.iter().enumerate() {
                let x = 5.0 + (i % 16) as f32 * 5.5 + off;
                let y = 5.0 + (i / 16) as f32 * 5.5;
                nav.move_obstacle(id, ObstacleShape::Disc2 { center: Vec2::new(x, y), radius: 0.4 }).unwrap();
            }
            nav.begin_frame();
            nav.advance_tick();
            times.push(t0.elapsed().as_nanos() as u64);
        }
    });
    println!("{} allocs={} bytes={}", Dist::from_nanos(times).fmt_line("obstacles_256_moved_every_tick"), allocs.allocs, allocs.bytes);
}

#[test]
#[ignore = "release benchmark: 1,000 agents whose path becomes stale after a publish"]
fn perf_1000_agents_stale_after_publish() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::with_config(NavConfig { max_requests: 1024, ..NavConfig::default() }).with_agents()).expect("plugin");
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("floor", scenes::open_floor_mesh()).unwrap();
    let ents: Vec<Entity> = (0..1000)
        .map(|i| {
            let x = 2.0 + (i % 40) as f32 * 0.4;
            let y = 2.0 + (i / 40) as f32 * 3.5;
            e.world_mut().spawn((
                NavAgent { replan_cooldown_ticks: 60, ..NavAgent::new(i as u64 + 1, map) },
                NavPosition { feet: NavPoint::Two(Vec2::new(x, y)), grounded: true },
                NavGoal { position: NavPoint::Two(Vec2::new(98.0, y)), allow_partial: false },
            ))
        })
        .collect();
    e.run_frames(WARMUP, DT);
    let st_before = *e.resources().get::<Navigation>().unwrap().stats();
    e.resources_mut().get_mut::<Navigation>().unwrap().queue_replace_map(map, scenes::open_floor_mesh()).unwrap();

    let ((), spike_allocs) = alloc_count::measure(|| {
        let t0 = Instant::now();
        e.run_frames(1, DT);
        let spike_us = t0.elapsed().as_nanos() as f64 / 1000.0;
        let ns = *e.resources().get::<Navigation>().unwrap().stats();
        println!(
            "stale_1000_publish_tick: time={spike_us:.2}us submitted={} queued={} active={} work={} rejected={}",
            ns.submitted_total - st_before.submitted_total,
            ns.queued_requests,
            ns.active_searches,
            ns.last_tick_work,
            (ns.rejected_queue_full + ns.rejected_owner_quota) - (st_before.rejected_queue_full + st_before.rejected_owner_quota)
        );
    });
    let mut recovery_ticks = 0usize;
    let mut times = Vec::new();
    for _ in 0..200 {
        let t0 = Instant::now();
        e.run_frames(1, DT);
        times.push(t0.elapsed().as_nanos() as u64);
        recovery_ticks += 1;
        let (q, a) = {
            let ns = *e.resources().get::<Navigation>().unwrap().stats();
            (ns.queued_requests, ns.active_searches)
        };
        if q == 0 && a == 0 {
            break;
        }
    }
    let moving =
        ents.iter().filter(|&&ent| e.world().get::<&NavSteering>(ent).is_ok_and(|s| s.direction != NavPoint::Two(Vec2::ZERO))).count();
    println!(
        "{} recovery_ticks={recovery_ticks} moving={moving}/1000 spike_allocs={} spike_bytes={}",
        Dist::from_nanos(times).fmt_line("stale_1000_recovery"),
        spike_allocs.allocs,
        spike_allocs.bytes
    );
}

#[test]
#[ignore = "release benchmark: 1,000 agents with carving plugin installed but idle"]
fn perf_carving_installed_idle_with_agents() {
    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 100.0, 100.0, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.35).with_top_down(TopDownBakeConfig::new(0.35).with_cell_sizes(1.0, 16.0));
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(
        NavigationPlugin::with_config(NavConfig { max_requests: 1024, ..NavConfig::default() })
            .with_agents()
            .with_carving(CarveConfig::default()),
    )
    .expect("plugin");
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("floor", scenes::open_floor_mesh()).unwrap();
    let nav = e.resources_mut().remove::<Navigation>().unwrap();
    let _ = e.resources_mut().get_mut::<NavCarving>().unwrap().register_source(
        &nav,
        map,
        BakeInput::TopDown2D(input),
        cfg,
        BakeLimits::default(),
    );
    e.resources_mut().insert(nav);
    for i in 0..1000 {
        let x = 2.0 + (i % 40) as f32 * 0.4;
        let y = 2.0 + (i / 40) as f32 * 3.5;
        e.world_mut().spawn((
            NavAgent { replan_cooldown_ticks: 60, ..NavAgent::new(i as u64 + 1, map) },
            NavPosition { feet: NavPoint::Two(Vec2::new(x, y)), grounded: true },
            NavGoal { position: NavPoint::Two(Vec2::new(98.0, y)), allow_partial: false },
        ));
    }
    let (d, a) = run_frames_timed(&mut e, WARMUP, FRAMES);
    println!("{} allocs={} bytes={}", d.fmt_line("carving_idle_1000_agents"), a.allocs, a.bytes);
}

#[cfg(feature = "scripts")]
#[test]
#[ignore = "release benchmark: scene 8 scripting workload (4 modules polling 100 paths over 10,000 frames)"]
fn perf_scene8_scripting_10000_frames() {
    use efeengine_core::efa::asm::MemSource;
    use efeengine_core::mods::{Grant, LoadInput};

    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::new().with_scripts()).expect("plugin");
    e.set_mod_policy(|r: &efeengine_core::mods::ModRequest<'_>| {
        Ok(Grant { namespaces: r.manifest.permissions.namespaces.clone(), budget: 50_000_000, ..Grant::default() })
    });
    e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("floor", scenes::open_floor_mesh()).unwrap();

    for m in 0..4usize {
        let id = format!("nav_poll_{m}");
        let toml = format!(
            "[mod]\nid = \"{id}\"\nversion = \"0.1.0\"\n\n[permissions]\nnamespaces = [\"nav\"]\n\n[build]\nentry = \"src/main.buke\"\n"
        );
        let code = format!(
            "
import nav

var reqs: List[int] = []
var sum_x := 0.0
var submitted := 0
var hits := 0

func init():
    pass

func frame(dt: float):
    if submitted < 25:
        var map := nav.map(\"floor\")
        if map > 0:
            var batch := 16
            if 25 - submitted < batch:
                batch = 25 - submitted
            for k in 0..batch:
                var i := submitted + k
                var y := 2.0 + float(i) * 3.0 + float({m}) * 0.5
                reqs.push(nav.path2(map, Vec2(2.0, y), Vec2(96.0, y), 0, false))
            submitted += batch
        return
    for r in reqs:
        if nav.status(r) == 1:
            var p := nav.point2(r, 0)
            if p.status == 0:
                sum_x += p.position.x
                hits += 1
"
        );
        let files = MemSource::new().with("mod.toml", &toml).with("src/main.buke", &code);
        let label = format!("nav_poll_{m}");
        e.load_input(LoadInput::Folder { label: &label, files: &files, assets: &[] }).expect("load mod");
    }
    e.run_frames(WARMUP, DT);
    let mut times = Vec::with_capacity(10_000);
    let ((), allocs) = alloc_count::measure(|| {
        for _ in 0..10_000 {
            let t0 = Instant::now();
            e.run_frames(1, DT);
            times.push(t0.elapsed().as_nanos() as u64);
        }
    });
    let errs = e
        .scripting()
        .log_lines()
        .filter(|l| l.level == efeengine_core::scripting::LogLevel::Error || l.level == efeengine_core::scripting::LogLevel::Warn)
        .count();
    println!(
        "{} errs_or_warns={errs} allocs={} bytes={}",
        Dist::from_nanos(times).fmt_line("scene8_scripting_4mods_100paths_10k"),
        allocs.allocs,
        allocs.bytes
    );
}
