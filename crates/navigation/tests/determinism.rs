//! Determinism verification (repeated ties, insertion order, budget independence) and
//! zero-allocation verification using a thread-scoped counting global allocator.

#[path = "fixtures/graph/mod.rs"]
mod fixtures;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    ActionKind, AgentProfile, FilterId, LinkDirection, LinkSpec, MapId, NavExtent, NavFilter, NavGraphBuilder, NavMode, NavPath, NavPoint,
    NavSearch, NearestQuery, PathOutcome, PathQuery, SearchProgress, SearchScratch, TransitionSpec, WorkBudget, find_path_blocking,
    nearest_point,
};

struct CountingAlloc;

thread_local! {
    static COUNTING_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static THREAD_ALLOCS: Cell<usize> = const { Cell::new(0) };
    static THREAD_BYTES: Cell<usize> = const { Cell::new(0) };
}

static _DUMMY: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards every allocation and deallocation directly to `std::alloc::System`.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNTING_ACTIVE.try_with(|active| {
            if active.get() {
                let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get() + 1));
                let _ = THREAD_BYTES.try_with(|b| b.set(b.get() + layout.size()));
            }
        });
        // SAFETY: forwarded directly to the system allocator with identical layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded directly to the system allocator with matching ptr/layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn measure_allocs<R>(f: impl FnOnce() -> R) -> (R, usize, usize) {
    let _ = _DUMMY.load(Ordering::Relaxed);
    THREAD_ALLOCS.with(|c| c.set(0));
    THREAD_BYTES.with(|b| b.set(0));
    COUNTING_ACTIVE.with(|a| a.set(true));
    let out = f();
    COUNTING_ACTIVE.with(|a| a.set(false));
    let count = THREAD_ALLOCS.with(Cell::get);
    let bytes = THREAD_BYTES.with(Cell::get);
    (out, count, bytes)
}

#[test]
fn zero_allocations_after_warmup_across_all_query_kinds() {
    let hole = fixtures::build_room_with_hole_2d();
    let hole_snap = hole.clone().snapshot();
    let dust2 = fixtures::build_dust2();
    let dust2_snap = dust2.snapshot();

    // 3D stacked floors with ladder link.
    let mut b3 = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default());
    b3.add_polygon(&fixtures::rect_3d(0.0, 0.0, 10.0, 10.0, 0.0), 0).unwrap();
    b3.add_polygon(&fixtures::rect_3d(0.0, 0.0, 10.0, 10.0, 4.0), 0).unwrap();
    b3.add_link(LinkSpec {
        id: 10,
        from: NavPoint::Three(Vec3::new(8.0, 0.0, 5.0)),
        to: NavPoint::Three(Vec3::new(8.0, 4.0, 5.0)),
        snap_extent: NavExtent::uniform(0.5),
        direction: LinkDirection::Both,
        kind: ActionKind::Ladder,
        required_capabilities: 0,
        area: 0,
        traversal_cost: 1000,
        user_tag: 0,
        enabled: true,
        initial_velocity: None,
        duration_ticks: 30,
    })
    .unwrap();
    let stacked_snap = b3.build().unwrap().snapshot();

    let mut scratch = SearchScratch::with_capacity(256, 128).unwrap();
    let mut path = NavPath::with_capacity(128, 128, 16);
    let filter = NavFilter::all();

    let q_hole = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(2.0, 2.0)),
        NavPoint::Two(Vec2::new(18.0, 18.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    let q_dust = PathQuery::new(
        MapId::INVALID,
        NavPoint::Three(Vec3::from_array(fixtures::DUST2_WAYPOINTS[3])),
        NavPoint::Three(Vec3::from_array(fixtures::DUST2_WAYPOINTS[9])),
        FilterId::INVALID,
        NavExtent::uniform(0.25),
    );
    let q_stack = PathQuery::new(
        MapId::INVALID,
        NavPoint::Three(Vec3::new(1.0, 0.0, 5.0)),
        NavPoint::Three(Vec3::new(1.0, 4.0, 5.0)),
        FilterId::INVALID,
        NavExtent::uniform(0.5),
    );
    let mut q_partial = q_hole;
    q_partial.goal = NavPoint::Two(Vec2::new(40.0, 10.0));
    q_partial.allow_partial = true;

    // Warm-up run.
    scratch = find_path_blocking(hole_snap.clone(), q_hole, filter, scratch, &mut path).unwrap();
    scratch = find_path_blocking(dust2_snap.clone(), q_dust, filter, scratch, &mut path).unwrap();
    scratch = find_path_blocking(stacked_snap.clone(), q_stack, filter, scratch, &mut path).unwrap();
    scratch = find_path_blocking(hole_snap.clone(), q_partial, filter, scratch, &mut path).unwrap();

    // Measure nearest_point.
    let nq = NearestQuery::new(Vec2::new(5.0, 5.0).pipe_two(), NavExtent::top_down(2.0));
    let (loc, allocs, bytes) = measure_allocs(|| nearest_point(&hole, &nq, &filter, &mut scratch, &mut WorkBudget::unlimited()));
    assert!(loc.unwrap().is_some());
    assert_eq!((allocs, bytes), (0, 0), "nearest_point allocated {allocs} times ({bytes} B)");

    // Measure polygon mesh + funnel smoothing.
    let (s1, allocs, bytes) = measure_allocs(|| find_path_blocking(hole_snap.clone(), q_hole, filter, scratch, &mut path));
    scratch = s1.unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    assert_eq!((allocs, bytes), (0, 0), "hole funnel allocated {allocs} times ({bytes} B)");

    // Measure Adana Dust2 waypoint search.
    let (s2, allocs, bytes) = measure_allocs(|| find_path_blocking(dust2_snap.clone(), q_dust, filter, scratch, &mut path));
    scratch = s2.unwrap();
    assert_eq!(path.graph_cost, 29_273_600);
    assert_eq!((allocs, bytes), (0, 0), "dust2 search allocated {allocs} times ({bytes} B)");

    // Measure incremental 1-unit-budget search on 3D stacked floors with ladder link.
    let (s3, allocs, bytes) = measure_allocs(|| {
        let mut search = NavSearch::begin(stacked_snap.clone(), q_stack, filter, scratch).unwrap();
        loop {
            let mut budget = WorkBudget::new(1);
            if search.advance(&mut budget).unwrap() == SearchProgress::Done {
                return search.finish_into(&mut path).unwrap();
            }
        }
    });
    scratch = s3;
    assert_eq!(path.actions().len(), 1);
    assert_eq!((allocs, bytes), (0, 0), "incremental 3D search allocated {allocs} times ({bytes} B)");

    // Measure partial path query.
    let (s4, allocs, bytes) = measure_allocs(|| find_path_blocking(hole_snap, q_partial, filter, scratch, &mut path));
    let _ = s4.unwrap();
    assert_eq!((allocs, bytes), (0, 0), "partial query allocated {allocs} times ({bytes} B)");
}

trait PipeTwo {
    fn pipe_two(self) -> NavPoint;
}
impl PipeTwo for Vec2 {
    fn pipe_two(self) -> NavPoint {
        NavPoint::Two(self)
    }
}

#[test]
fn repeated_ties_and_edge_insertion_order_are_identical() {
    let build = |reverse_edges: bool| {
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
        let s = b.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
        let top = b.add_waypoint(NavPoint::Two(Vec2::new(5.0, 5.0)), 0).unwrap();
        let bot = b.add_waypoint(NavPoint::Two(Vec2::new(5.0, -5.0)), 0).unwrap();
        let g = b.add_waypoint(NavPoint::Two(Vec2::new(10.0, 0.0)), 0).unwrap();
        let mut edges = vec![(s, top), (top, g), (s, bot), (bot, g)];
        if reverse_edges {
            edges.reverse();
        }
        for (u, v) in edges {
            b.connect(u, v, TransitionSpec::waypoint_edge()).unwrap();
        }
        b.build().unwrap().snapshot()
    };

    let s_fwd = build(false);
    let s_rev = build(true);
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::ZERO),
        NavPoint::Two(Vec2::new(10.0, 0.0)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    let mut scratch = SearchScratch::with_capacity(64, 64).unwrap();
    let mut path = NavPath::with_capacity(32, 32, 4);
    scratch = find_path_blocking(s_fwd.clone(), q, NavFilter::all(), scratch, &mut path).unwrap();
    let baseline_corridor: Vec<u32> = path.corridor().iter().map(|r| r.region).collect();
    let baseline_pts = path.points().to_vec();
    let baseline_cost = path.graph_cost;

    for i in 0..100 {
        let snap = if i % 2 == 0 { &s_fwd } else { &s_rev };
        let budget = match i % 3 {
            0 => 1,
            1 => 7,
            _ => u64::MAX,
        };
        let mut search = NavSearch::begin(snap.clone(), q, NavFilter::all(), scratch).unwrap();
        loop {
            let mut b = WorkBudget::new(budget);
            if search.advance(&mut b).unwrap() == SearchProgress::Done {
                scratch = search.finish_into(&mut path).unwrap();
                break;
            }
        }
        assert_eq!(path.graph_cost, baseline_cost);
        assert_eq!(path.corridor().iter().map(|r| r.region).collect::<Vec<_>>(), baseline_corridor);
        assert_eq!(path.points(), baseline_pts.as_slice());
    }
}
