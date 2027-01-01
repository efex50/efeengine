//! Tests for WP3 runtime `Navigation`: map publication/replacement while requests run,
//! generational handles, cancellation, TTL expiry, priorities, urgent reservation, fairness,
//! anti-starvation aging, determinism across runs, scratch return on every failure path, and
//! zero heap allocations when idle or after warm-up.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    AgentProfile, FilterId, MapId, NavConfig, NavError, NavExtent, NavFilter, NavGraphBuilder, NavMesh, NavMode, NavPoint, Navigation,
    NearestQuery, PathOutcome, PathQuery, PathValidity, RequestPriority, RequestStatus, TransitionSpec, WorkBudget,
};

struct CountingAlloc;

thread_local! {
    static COUNTING_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static THREAD_ALLOCS: Cell<usize> = const { Cell::new(0) };
    static THREAD_BYTES: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: forwards every allocation and deallocation straight to `std::alloc::System`.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNTING_ACTIVE.try_with(|active| {
            if active.get() {
                let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get() + 1));
                let _ = THREAD_BYTES.try_with(|b| b.set(b.get() + layout.size()));
            }
        });
        // SAFETY: forwarded directly to the system allocator with matching layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded directly to the system allocator with matching ptr and layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn measure_allocs<R>(f: impl FnOnce() -> R) -> (R, usize, usize) {
    THREAD_ALLOCS.with(|c| c.set(0));
    THREAD_BYTES.with(|b| b.set(0));
    COUNTING_ACTIVE.with(|a| a.set(true));
    let out = f();
    COUNTING_ACTIVE.with(|a| a.set(false));
    (out, THREAD_ALLOCS.with(Cell::get), THREAD_BYTES.with(Cell::get))
}

fn small_cfg() -> NavConfig {
    NavConfig {
        max_requests: 256,
        max_requests_per_owner: 256,
        concurrent_searches: 4,
        urgent_reserved_searches: 1,
        work_per_tick: 64,
        max_work_per_frame: 512,
        work_per_request_turn: 8,
        max_states_per_request: 256,
        max_path_points: 128,
        max_corridor_transitions: 256,
        result_ttl_ticks: None,
        max_obstacles: 1024,
    }
}

fn build_chain_2d(len: usize, extra_detour: bool) -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let mut ids = Vec::with_capacity(len);
    for i in 0..len {
        let y = if extra_detour && i > 0 && i + 1 < len { 2.0 } else { 0.0 };
        ids.push(b.add_waypoint(NavPoint::Two(Vec2::new(i as f32 * 2.0, y)), 0).unwrap());
    }
    for pair in ids.windows(2) {
        b.connect_both(pair[0], pair[1], TransitionSpec::waypoint_edge()).unwrap();
    }
    b.build().unwrap()
}

fn build_two_rooms_2d() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let a = b.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
    let c = b.add_waypoint(NavPoint::Two(Vec2::new(4.0, 0.0)), 0).unwrap();
    b.connect_both(a, c, TransitionSpec::waypoint_edge()).unwrap();
    let _isolated = b.add_waypoint(NavPoint::Two(Vec2::new(20.0, 0.0)), 0).unwrap();
    b.build().unwrap()
}

fn chain_query(map: MapId, len: usize, priority: RequestPriority, owner: u64) -> PathQuery {
    let mut q = PathQuery::new(
        map,
        NavPoint::Two(Vec2::new(0.0, 0.0)),
        NavPoint::Two(Vec2::new((len - 1) as f32 * 2.0, 0.0)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    q.priority = priority;
    q.owner = owner;
    q.max_states = 256;
    q
}

#[test]
fn idle_navigation_performs_zero_work_and_zero_allocations() {
    let mut nav = Navigation::new(small_cfg());
    assert_eq!(nav.stats().scratch_allocated, 0);
    let ((), allocs, bytes) = measure_allocs(|| {
        for _ in 0..100 {
            nav.begin_frame();
            nav.advance_tick();
        }
    });
    assert_eq!((allocs, bytes), (0, 0), "idle Navigation allocated {allocs} times ({bytes} B)");
    assert_eq!(nav.stats().total_work, 0);
    assert_eq!(nav.stats().scratch_allocated, 0);
}

#[test]
fn steady_state_requests_allocate_zero_after_warmup() {
    let mut cfg = small_cfg();
    cfg.work_per_tick = 1024;
    cfg.max_work_per_frame = 8192;
    let mut nav = Navigation::new(cfg);
    let map = nav.insert_map("chain", build_chain_2d(12, false)).unwrap();
    nav.prewarm(4, 16).unwrap();

    // Warm up one complete wave (populates owner table entry too).
    let q = chain_query(map, 12, RequestPriority::Normal, 7);
    let r = nav.request_path(q).unwrap();
    nav.advance_tick();
    assert_eq!(nav.status(r).unwrap(), RequestStatus::Complete);
    nav.release(r).unwrap();

    let ((), allocs, bytes) = measure_allocs(|| {
        for _ in 0..50 {
            let id = nav.request_path(q).unwrap();
            nav.advance_tick();
            assert_eq!(nav.status(id).unwrap(), RequestStatus::Complete);
            assert_eq!(nav.path(id).unwrap().points().len(), 12);
            nav.release(id).unwrap();
        }
    });
    assert_eq!((allocs, bytes), (0, 0), "steady-state path requests allocated {allocs} times ({bytes} B)");

    // Immediate `&self` nearest lookup also allocates zero.
    let (loc, n_allocs, n_bytes) = measure_allocs(|| {
        nav.nearest(map, NavPoint::Two(Vec2::new(4.1, 0.0)), NavExtent::top_down(1.0), FilterId::INVALID, &mut WorkBudget::unlimited())
    });
    assert!(loc.unwrap().is_some());
    assert_eq!((n_allocs, n_bytes), (0, 0), "Navigation::nearest allocated {n_allocs} times ({n_bytes} B)");
}

#[test]
fn replace_map_keeps_inflight_requests_on_old_snapshot_and_marks_old_paths_stale() {
    let mut cfg = small_cfg();
    cfg.work_per_tick = 4; // Force multi-tick execution so replacement happens mid-flight.
    cfg.work_per_request_turn = 4;
    let mut nav = Navigation::new(cfg);

    let map = nav.insert_map("arena", build_chain_2d(10, false)).unwrap();
    assert_eq!(nav.map_revision(map).unwrap(), 1);
    let old_req = nav.request_path(chain_query(map, 10, RequestPriority::Normal, 1)).unwrap();

    // Advance one tick so `old_req` starts running on revision 1 without finishing.
    nav.advance_tick();
    assert_eq!(nav.status(old_req).unwrap(), RequestStatus::Running);

    // Stage a replacement with detour geometry (y=2 on interior waypoints) and publish it.
    nav.queue_replace_map(map, build_chain_2d(10, true)).unwrap();
    assert_eq!(nav.map_revision(map).unwrap(), 1);
    nav.publish_pending();
    assert_eq!(nav.map_revision(map).unwrap(), 2);

    // Submit a new request against revision 2 (match start/goal extent to reach y=2 or y=0).
    let mut q_new = chain_query(map, 10, RequestPriority::Normal, 2);
    q_new.start_extent = NavExtent::top_down(0.5);
    q_new.goal_extent = NavExtent::top_down(0.5);
    let new_req = nav.request_path(q_new).unwrap();

    for _ in 0..80 {
        nav.advance_tick();
        if nav.status(old_req).unwrap().is_terminal() && nav.status(new_req).unwrap().is_terminal() {
            break;
        }
    }
    assert_eq!(nav.status(old_req).unwrap(), RequestStatus::Complete);
    assert_eq!(nav.status(new_req).unwrap(), RequestStatus::Complete);

    let old_path = nav.path(old_req).unwrap().clone();
    let new_path = nav.path(new_req).unwrap().clone();
    assert_eq!(old_path.revision, 1);
    assert_eq!(new_path.revision, 2);
    assert_eq!(old_path.points()[1].position, NavPoint::Two(Vec2::new(2.0, 0.0)));
    assert_eq!(new_path.points()[1].position, NavPoint::Two(Vec2::new(2.0, 2.0)));

    assert_eq!(nav.validate_path(&old_path, 0), PathValidity::Stale);
    assert_eq!(nav.validate_path(&new_path, 0), PathValidity::Valid);
    assert_eq!(nav.validate_path(&new_path, 999), PathValidity::CursorOutOfRange);

    // Removing the map invalidates future lookups and marks paths MapRemoved.
    nav.remove_map(map).unwrap();
    assert_eq!(nav.validate_path(&new_path, 0), PathValidity::MapRemoved);
    assert_eq!(nav.map("arena"), None);
    assert_eq!(nav.snapshot(map).err(), Some(NavError::InvalidHandle));
}

#[test]
fn failed_searches_always_return_scratch_to_pool() {
    let mut cfg = small_cfg();
    cfg.concurrent_searches = 2;
    cfg.urgent_reserved_searches = 0;
    cfg.max_path_points = 4; // Too small for a 10-node chain -> forces try_finish_into(Limit)!
    cfg.work_per_tick = 512;
    let mut nav = Navigation::new(cfg);
    let m_rooms = nav.insert_map("rooms", build_two_rooms_2d()).unwrap();
    let m_chain = nav.insert_map("chain", build_chain_2d(10, false)).unwrap();

    // 1. StartOutside failure during advance.
    let mut q_start_out = chain_query(m_rooms, 2, RequestPriority::Normal, 1);
    q_start_out.start = NavPoint::Two(Vec2::new(-50.0, 0.0));
    let r1 = nav.request_path(q_start_out).unwrap();

    // 2. Unreachable NoPath failure during advance.
    let mut q_no_path = chain_query(m_rooms, 2, RequestPriority::Normal, 2);
    q_no_path.goal = NavPoint::Two(Vec2::new(20.0, 0.0));
    let r2 = nav.request_path(q_no_path).unwrap();

    // 3. Path buffer overflow failure inside try_finish_into.
    let r3 = nav.request_path(chain_query(m_chain, 10, RequestPriority::Normal, 3)).unwrap();

    // 4. SearchLimit failure inside advance.
    let mut q_limit = chain_query(m_chain, 10, RequestPriority::Normal, 4);
    q_limit.max_states = 2;
    let r4 = nav.request_path(q_limit).unwrap();

    for _ in 0..10 {
        nav.advance_tick();
    }
    assert_eq!(nav.status(r1).unwrap(), RequestStatus::Failed(NavError::StartOutside));
    assert_eq!(nav.status(r2).unwrap(), RequestStatus::NoPath);
    assert!(matches!(nav.status(r3).unwrap(), RequestStatus::Failed(NavError::Limit)));
    assert_eq!(nav.status(r4).unwrap(), RequestStatus::Failed(NavError::SearchLimit));

    assert_eq!(nav.stats().scratch_in_use, 0, "failed searches leaked scratch buffers!");
    assert_eq!(nav.stats().scratch_available, nav.stats().scratch_allocated);

    // Subsequent valid nearest query still succeeds using the recycled scratch.
    let nr = nav
        .request_nearest(m_rooms, FilterId::INVALID, NearestQuery::new(Vec2::new(0.2, 0.0).to_nav2(), NavExtent::top_down(1.0)))
        .unwrap();
    nav.advance_tick();
    assert_eq!(nav.status(nr).unwrap(), RequestStatus::Complete);
    assert!(nav.location(nr).unwrap().is_some());
    assert_eq!(nav.stats().scratch_in_use, 0);
}

#[test]
fn generational_handles_cancellation_remove_stale_and_ttl_expiry() {
    let mut cfg = small_cfg();
    cfg.result_ttl_ticks = Some(3);
    cfg.work_per_tick = 16;
    cfg.work_per_request_turn = 4;
    let mut nav = Navigation::new(cfg);
    let map = nav.insert_map("chain", build_chain_2d(12, false)).unwrap();

    let r1 = nav.request_path(chain_query(map, 12, RequestPriority::Normal, 1)).unwrap();
    nav.cancel(r1).unwrap();
    assert_eq!(nav.status(r1).unwrap(), RequestStatus::Cancelled);
    assert_eq!(nav.stats().scratch_in_use, 0);
    nav.release(r1).unwrap();
    // Stale handle fails safely and never aliases the recycled slot.
    assert_eq!(nav.status(r1), Err(NavError::InvalidHandle));
    let r2 = nav.request_path(chain_query(map, 12, RequestPriority::Normal, 1)).unwrap();
    assert_eq!(r1.slot(), r2.slot());
    assert_ne!(r1.generation(), r2.generation());
    assert_eq!(nav.status(r1), Err(NavError::InvalidHandle));

    // Complete r2, then wait for TTL expiry.
    let mut done_tick = None;
    for t in 1..=60 {
        nav.advance_tick();
        if nav.status(r2).unwrap() == RequestStatus::Complete && done_tick.is_none() {
            done_tick = Some(t);
        }
        if done_tick.is_some() {
            break;
        }
    }
    assert!(done_tick.is_some());
    nav.advance_tick();
    nav.advance_tick();
    assert_eq!(nav.status(r2).unwrap(), RequestStatus::Complete);
    nav.advance_tick();
    assert_eq!(nav.status(r2), Err(NavError::InvalidHandle));
    assert!(nav.stats().expired_total >= 1);

    // Removing a map stales queued/running requests referencing it and returns scratch.
    let r3 = nav.request_path(chain_query(map, 12, RequestPriority::Normal, 2)).unwrap();
    nav.advance_tick();
    assert_eq!(nav.status(r3).unwrap(), RequestStatus::Running);
    nav.remove_map(map).unwrap();
    assert_eq!(nav.status(r3).unwrap(), RequestStatus::Stale);
    assert_eq!(nav.stats().scratch_in_use, 0);
}

#[test]
fn priorities_urgent_reservation_owner_fairness_and_aging() {
    let mut cfg = small_cfg();
    cfg.concurrent_searches = 3;
    cfg.urgent_reserved_searches = 1; // 2 non-urgent slots + 1 reserved for Urgent.
    cfg.work_per_tick = 1;
    cfg.work_per_request_turn = 1;
    let mut nav = Navigation::new(cfg);
    let map = nav.insert_map("chain", build_chain_2d(20, false)).unwrap();

    // Owner 1 floods 4 Normal requests; Owner 2 submits 1 Normal request right after.
    let mut o1 = Vec::new();
    for _ in 0..4 {
        o1.push(nav.request_path(chain_query(map, 20, RequestPriority::Normal, 1)).unwrap());
    }
    let o2 = nav.request_path(chain_query(map, 20, RequestPriority::Normal, 2)).unwrap();
    let urgent = nav.request_path(chain_query(map, 20, RequestPriority::Urgent, 9)).unwrap();

    nav.advance_tick();
    // Slot 1: Urgent (uses reserved slot). Slot 2: Owner 1's first. Slot 3: Owner 2 (fairness!).
    assert_eq!(nav.status(urgent).unwrap(), RequestStatus::Running);
    assert_eq!(nav.status(o1[0]).unwrap(), RequestStatus::Running);
    assert_eq!(nav.status(o2).unwrap(), RequestStatus::Running);
    assert_eq!(nav.status(o1[1]).unwrap(), RequestStatus::Queued);
    assert_eq!(nav.stats().active_searches, 3);

    // Owner quota cap.
    let mut qcfg = small_cfg();
    qcfg.max_requests_per_owner = 2;
    let mut qnav = Navigation::new(qcfg);
    let qmap = qnav.insert_map("c", build_chain_2d(4, false)).unwrap();
    assert!(qnav.request_path(chain_query(qmap, 4, RequestPriority::Normal, 5)).is_ok());
    assert!(qnav.request_path(chain_query(qmap, 4, RequestPriority::Normal, 5)).is_ok());
    assert_eq!(qnav.request_path(chain_query(qmap, 4, RequestPriority::Normal, 5)), Err(NavError::Limit));
    assert!(qnav.request_path(chain_query(qmap, 4, RequestPriority::Normal, 6)).is_ok());
    assert_eq!(qnav.stats().rejected_owner_quota, 1);

    // Anti-starvation aging: a Low request held in queue for > 3 * 64 ticks reaches effective tier 3
    // and beats a freshly submitted High request (tier 2) when the single slot opens.
    let mut acfg = small_cfg();
    acfg.concurrent_searches = 1;
    acfg.urgent_reserved_searches = 0;
    acfg.work_per_tick = 1;
    acfg.work_per_request_turn = 1;
    let mut anav = Navigation::new(acfg);
    let amap = anav.insert_map("c", build_chain_2d(80, false)).unwrap();
    let blocker = anav.request_path(chain_query(amap, 80, RequestPriority::Urgent, 1)).unwrap();
    let low = anav.request_path(chain_query(amap, 80, RequestPriority::Low, 2)).unwrap();
    // Advance 200 ticks while blocker keeps running (80-node chain takes > 200 work units at 1/tick).
    for _ in 0..200 {
        anav.advance_tick();
    }
    assert_eq!(anav.status(blocker).unwrap(), RequestStatus::Running);
    assert_eq!(anav.status(low).unwrap(), RequestStatus::Queued);
    let fresh_high = anav.request_path(chain_query(amap, 80, RequestPriority::High, 3)).unwrap();
    // Cancel blocker so the slot opens immediately on the next tick.
    anav.cancel(blocker).unwrap();
    anav.advance_tick();
    assert_eq!(anav.status(low).unwrap(), RequestStatus::Running, "aged Low request must beat fresh High request");
    assert_eq!(anav.status(fresh_high).unwrap(), RequestStatus::Queued);
}

#[test]
fn many_agents_and_100x_determinism_same_completion_ticks_and_paths() {
    let run_once = || {
        let mut cfg = small_cfg();
        cfg.max_requests = 256;
        cfg.concurrent_searches = 8;
        cfg.urgent_reserved_searches = 1;
        cfg.work_per_tick = 128;
        cfg.work_per_request_turn = 16;
        let mut nav = Navigation::new(cfg);
        let map = nav.insert_map("chain", build_chain_2d(10, false)).unwrap();

        let mut reqs = Vec::with_capacity(64);
        for agent in 0..64u64 {
            let prio = if agent % 16 == 0 {
                RequestPriority::Urgent
            } else if agent % 4 == 0 {
                RequestPriority::High
            } else {
                RequestPriority::Normal
            };
            reqs.push(nav.request_path(chain_query(map, 10, prio, agent)).unwrap());
        }

        let mut finish_tick = vec![0u64; reqs.len()];
        let mut tick = 0u64;
        loop {
            tick += 1;
            nav.advance_tick();
            let mut remaining = 0;
            for (i, &id) in reqs.iter().enumerate() {
                if nav.status(id).unwrap().is_pending() {
                    remaining += 1;
                } else if finish_tick[i] == 0 {
                    finish_tick[i] = tick;
                }
            }
            if remaining == 0 {
                break;
            }
            assert!(tick < 500, "scheduler stalled with {remaining} requests remaining");
        }
        let summary: Vec<(u64, PathOutcome, u64, usize)> = reqs
            .iter()
            .enumerate()
            .map(|(i, &id)| {
                let p = nav.path(id).unwrap();
                (finish_tick[i], p.outcome, p.graph_cost, p.points().len())
            })
            .collect();
        summary
    };

    let baseline = run_once();
    for run in 1..100 {
        let got = run_once();
        assert_eq!(got, baseline, "run {run} diverged from deterministic baseline");
    }

    // Wrong dimension & unknown filter fail cleanly without consuming slots.
    let mut nav = Navigation::new(small_cfg());
    let map = nav.insert_map("chain", build_chain_2d(4, false)).unwrap();
    let bad_q = PathQuery::new(map, NavPoint::Three(Vec3::ZERO), NavPoint::Three(Vec3::ONE), FilterId::INVALID, NavExtent::uniform(1.0));
    assert_eq!(nav.request_path(bad_q), Err(NavError::WrongDimension));
    let mut bad_f = NavFilter::all();
    bad_f.area_cost_q8[0] = 0;
    assert_eq!(nav.register_filter("bad", bad_f), Err(NavError::InvalidArgument));
    assert_eq!(nav.stats().submitted_total, 0);
}

trait ToNav2 {
    fn to_nav2(self) -> NavPoint;
}
impl ToNav2 for Vec2 {
    fn to_nav2(self) -> NavPoint {
        NavPoint::Two(self)
    }
}
