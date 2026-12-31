//! Fixed query scenes Q01-Q12, Adana 18.2 fixtures, reference Dijkstra differential tests,
//! filters, platformer links and stacked 3D floor queries.

#[path = "fixtures/graph/mod.rs"]
mod fixtures;

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::geometry::distance::dist_ceil_doubled;
use efeengine_navigation::{
    ActionKind, AgentProfile, FilterId, LinkDirection, LinkSpec, MapId, NavError, NavExtent, NavFilter, NavGraphBuilder, NavMesh, NavMode,
    NavPath, NavPoint, NavSearch, NearestQuery, PathOutcome, PathQuery, SearchProgress, SearchScratch, TransitionSpec, WorkBudget,
    find_path_blocking, nearest_point,
};

/// Reference Dijkstra on the exact discrete `(region, incoming_transition)` state model.
fn reference_dijkstra(mesh: &NavMesh, start: NavPoint, goal: NavPoint, extent: NavExtent, filter: &NavFilter) -> Option<u64> {
    let mode = mesh.mode();
    let mut scratch = SearchScratch::with_capacity(64, 64).unwrap();
    let s_loc = nearest_point(mesh, &NearestQuery::new(start, extent), filter, &mut scratch, &mut WorkBudget::unlimited()).unwrap()?;
    let g_loc = nearest_point(mesh, &NearestQuery::new(goal, extent), filter, &mut scratch, &mut WorkBudget::unlimited()).unwrap()?;
    let s_r = s_loc.region.region;
    let g_r = g_loc.region.region;
    let s_q = mesh.quantizer().quantize_point(mode, s_loc.point).unwrap().to_doubled();
    let g_q = mesh.quantizer().quantize_point(mode, g_loc.point).unwrap().to_doubled();

    let start_key = mesh.transition_count() as u32;
    let goal_key = start_key + 1;
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct DijkItem {
        g: u64,
        key: u32,
        rid: u32,
        entry: [i64; 3],
    }
    let mut dist: HashMap<u32, u64> = HashMap::new();
    let mut heap: BinaryHeap<Reverse<DijkItem>> = BinaryHeap::new();
    dist.insert(start_key, 0);
    heap.push(Reverse(DijkItem { g: 0, key: start_key, rid: s_r, entry: [s_q.x, s_q.y, s_q.z] }));

    while let Some(Reverse(DijkItem { g, key, rid, entry: entry_arr })) = heap.pop() {
        if g > *dist.get(&key).unwrap_or(&u64::MAX) {
            continue;
        }
        if key == goal_key {
            return Some(g);
        }
        let entry = efeengine_navigation::Q2Point::new(entry_arr[0], entry_arr[1], entry_arr[2]);
        let r = &mesh.regions()[rid as usize];
        let area_w = filter.area_cost(r.area);

        if rid == g_r {
            let step = if entry == g_q { 0 } else { dist_ceil_doubled(mode, entry, g_q).unwrap() * area_w };
            let ng = g + step;
            if ng < *dist.get(&goal_key).unwrap_or(&u64::MAX) {
                dist.insert(goal_key, ng);
                heap.push(Reverse(DijkItem { g: ng, key: goal_key, rid: g_r, entry: [g_q.x, g_q.y, g_q.z] }));
            }
        }
        for t in mesh.region_transitions(r) {
            let to_r = &mesh.regions()[t.to as usize];
            if !filter.allows_transition(t, to_r.area) {
                continue;
            }
            let inside = if entry == t.exit_point { 0 } else { dist_ceil_doubled(mode, entry, t.exit_point).unwrap() * area_w };
            let ng = g + inside + t.traversal_cost;
            if ng < *dist.get(&t.id).unwrap_or(&u64::MAX) {
                dist.insert(t.id, ng);
                heap.push(Reverse(DijkItem {
                    g: ng,
                    key: t.id,
                    rid: t.to,
                    entry: [t.arrival_point.x, t.arrival_point.y, t.arrival_point.z],
                }));
            }
        }
    }
    None
}

fn run_stepped(mesh: &NavMesh, q: PathQuery, filter: NavFilter, budget_per_step: u64) -> NavPath {
    let mut search = NavSearch::begin(mesh.clone().snapshot(), q, filter, SearchScratch::with_capacity(512, 256).unwrap()).unwrap();
    loop {
        let mut budget = WorkBudget::new(budget_per_step);
        if search.advance(&mut budget).unwrap() == SearchProgress::Done {
            return search.finish().unwrap().0;
        }
    }
}

#[test]
fn q01_q02_q03_q09_basic_scenes() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 10.0, 10.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(20.0, 0.0, 30.0, 10.0), 0).unwrap();
    let mesh = b.build().unwrap();
    let snap = mesh.snapshot();
    let scratch = SearchScratch::with_capacity(64, 64).unwrap();
    let mut path = NavPath::with_capacity(64, 64, 8);

    // Q01: Single convex square (1,1) -> (9,9) -> direct 2 points.
    let q01 = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(1.0, 1.0)),
        NavPoint::Two(Vec2::new(9.0, 9.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    let scratch = find_path_blocking(snap.clone(), q01, NavFilter::all(), scratch, &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    assert_eq!(path.points().len(), 2);
    assert_eq!(path.points()[0].position, NavPoint::Two(Vec2::new(1.0, 1.0)));
    assert_eq!(path.points()[1].position, NavPoint::Two(Vec2::new(9.0, 9.0)));

    // Q02: Same start and goal -> Complete, zero length, 1 point.
    let q02 = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(5.0, 5.0)),
        NavPoint::Two(Vec2::new(5.0, 5.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    let scratch = find_path_blocking(snap.clone(), q02, NavFilter::all(), scratch, &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    assert_eq!(path.graph_cost, 0);
    assert_eq!(path.length, 0.0);
    assert_eq!(path.points().len(), 1);

    // Q03: Two disconnected rooms -> NoPath.
    let q03 = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(2.0, 2.0)),
        NavPoint::Two(Vec2::new(25.0, 5.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    assert_eq!(find_path_blocking(snap.clone(), q03, NavFilter::all(), scratch.clone(), &mut path).unwrap_err(), NavError::NoPath);

    // Q09: Start outside snap range -> StartOutside.
    let q09 = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(-50.0, -50.0)),
        NavPoint::Two(Vec2::new(5.0, 5.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    assert_eq!(find_path_blocking(snap, q09, NavFilter::all(), scratch, &mut path).unwrap_err(), NavError::StartOutside);
}

#[test]
fn q05_q06_q07_q08_q10_q11_q12_scenes() {
    // Q05: Symmetric diamond routes choose the same route every run.
    let mut bd = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let s = bd.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
    let a = bd.add_waypoint(NavPoint::Two(Vec2::new(5.0, 5.0)), 0).unwrap();
    let b = bd.add_waypoint(NavPoint::Two(Vec2::new(5.0, -5.0)), 0).unwrap();
    let g = bd.add_waypoint(NavPoint::Two(Vec2::new(10.0, 0.0)), 0).unwrap();
    bd.connect(s, b, TransitionSpec::waypoint_edge()).unwrap();
    bd.connect(b, g, TransitionSpec::waypoint_edge()).unwrap();
    bd.connect(s, a, TransitionSpec::waypoint_edge()).unwrap();
    bd.connect(a, g, TransitionSpec::waypoint_edge()).unwrap();
    let diamond = bd.build().unwrap();
    let q_d = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::ZERO),
        NavPoint::Two(Vec2::new(10.0, 0.0)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    let first_corridor: Vec<u32> = run_stepped(&diamond, q_d, NavFilter::all(), u64::MAX).corridor().iter().map(|r| r.region).collect();
    assert_eq!(first_corridor, vec![s.0, a.0, g.0]); // Lowest region_id tie break.
    for _ in 0..10 {
        let p = run_stepped(&diamond, q_d, NavFilter::all(), u64::MAX);
        assert_eq!(p.corridor().iter().map(|r| r.region).collect::<Vec<_>>(), first_corridor);
    }

    // Q06: Short expensive mud route (area 1, weight 1024) vs longer ordinary detour (area 0, weight 256).
    let mut bw = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let ws = bw.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
    let w_mud = bw.add_waypoint(NavPoint::Two(Vec2::new(5.0, 0.0)), 1).unwrap();
    let w_detour = bw.add_waypoint(NavPoint::Two(Vec2::new(5.0, 6.0)), 0).unwrap();
    let wg = bw.add_waypoint(NavPoint::Two(Vec2::new(10.0, 0.0)), 0).unwrap();
    bw.connect(ws, w_mud, TransitionSpec::waypoint_edge()).unwrap();
    bw.connect(w_mud, wg, TransitionSpec::waypoint_edge()).unwrap();
    bw.connect(ws, w_detour, TransitionSpec::waypoint_edge()).unwrap();
    bw.connect(w_detour, wg, TransitionSpec::waypoint_edge()).unwrap();
    let weighted = bw.build().unwrap();
    let mut filter = NavFilter::all();
    filter.area_cost_q8[1] = 1024;
    let pw = run_stepped(&weighted, q_d, filter, u64::MAX);
    assert_eq!(pw.corridor().iter().map(|r| r.region).collect::<Vec<_>>(), vec![ws.0, w_detour.0, wg.0]);
    assert_eq!(Some(pw.graph_cost), reference_dijkstra(&weighted, q_d.start, q_d.goal, q_d.start_extent, &filter));

    // Q07: Capability filter excludes restricted transition.
    let mut bc = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let cs = bc.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
    let cg = bc.add_waypoint(NavPoint::Two(Vec2::new(10.0, 0.0)), 0).unwrap();
    let cap_bit = 1u32 << 3;
    bc.connect(cs, cg, TransitionSpec::WaypointEdge { traversal_cost: 0, required_capabilities: cap_bit, link_id: 0 }).unwrap();
    let cap_mesh = bc.build().unwrap();
    let mut no_cap = NavFilter::all();
    no_cap.capabilities = 0;
    let mut path = NavPath::with_capacity(16, 16, 4);
    assert_eq!(
        find_path_blocking(cap_mesh.clone().snapshot(), q_d, no_cap, SearchScratch::with_capacity(32, 32).unwrap(), &mut path).unwrap_err(),
        NavError::NoPath
    );
    let mut with_cap = NavFilter::all();
    with_cap.capabilities = cap_bit;
    assert_eq!(run_stepped(&cap_mesh, q_d, with_cap, u64::MAX).outcome, PathOutcome::Complete);

    // Q08: Low-cost teleporter shortcut triggers admissible Dijkstra fallback and finds exact optimum.
    let mut bt = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let t0 = bt.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
    let t1 = bt.add_waypoint(NavPoint::Two(Vec2::new(50.0, 20.0)), 0).unwrap();
    let t2 = bt.add_waypoint(NavPoint::Two(Vec2::new(100.0, 0.0)), 0).unwrap();
    bt.connect(t0, t1, TransitionSpec::waypoint_edge()).unwrap();
    bt.connect(t1, t2, TransitionSpec::waypoint_edge()).unwrap();
    bt.connect(
        t0,
        t2,
        TransitionSpec::Link {
            kind: ActionKind::Teleport,
            takeoff: NavPoint::Two(Vec2::new(0.0, 0.0)),
            landing: NavPoint::Two(Vec2::new(100.0, 0.0)),
            area: 0,
            traversal_cost: 1,
            required_capabilities: 0,
            link_id: 99,
            initial_velocity: None,
            duration_ticks: 0,
            user_tag: 7,
            enabled: true,
        },
    )
    .unwrap();
    let tp_mesh = bt.build().unwrap();
    let q_tp = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::ZERO),
        NavPoint::Two(Vec2::new(100.0, 0.0)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    let tp_path = run_stepped(&tp_mesh, q_tp, NavFilter::all(), u64::MAX);
    assert_eq!(tp_path.graph_cost, 1);
    assert_eq!(tp_path.actions().len(), 1);
    assert_eq!(tp_path.actions()[0].kind, ActionKind::Teleport);
    assert_eq!(tp_path.actions()[0].link_id, 99);
    assert_eq!(tp_path.traversed_links(), &[99]);

    // Q10: One-way connection (forward succeeds, reverse fails).
    let mut bo = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let o0 = bo.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 4.0), 0).unwrap();
    let o1 = bo.add_polygon(&fixtures::rect_2d(4.0, 0.0, 8.0, 4.0), 0).unwrap();
    bo.connect(o0, o1, TransitionSpec::shared_edge()).unwrap();
    let ow = bo.build().unwrap();
    let q_fwd = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(1.0, 2.0)),
        NavPoint::Two(Vec2::new(7.0, 2.0)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    let q_rev = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(7.0, 2.0)),
        NavPoint::Two(Vec2::new(1.0, 2.0)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    assert_eq!(run_stepped(&ow, q_fwd, NavFilter::all(), u64::MAX).outcome, PathOutcome::Complete);
    assert_eq!(
        find_path_blocking(ow.snapshot(), q_rev, NavFilter::all(), SearchScratch::with_capacity(32, 32).unwrap(), &mut path).unwrap_err(),
        NavError::NoPath
    );

    // Q11: Budget=1 per advance produces identical path as unlimited budget.
    let hole = fixtures::build_room_with_hole_2d();
    let q_h = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(2.0, 2.0)),
        NavPoint::Two(Vec2::new(18.0, 18.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    let p_unlim = run_stepped(&hole, q_h, NavFilter::all(), u64::MAX);
    let p_one = run_stepped(&hole, q_h, NavFilter::all(), 1);
    assert_eq!(p_one.outcome, p_unlim.outcome);
    assert_eq!(p_one.graph_cost, p_unlim.graph_cost);
    assert_eq!(p_one.corridor(), p_unlim.corridor());
    assert_eq!(p_one.points(), p_unlim.points());

    // Q12: Hard max_states limit returns SearchLimit.
    let mut q_lim = q_h;
    q_lim.max_states = 1;
    assert_eq!(
        find_path_blocking(hole.snapshot(), q_lim, NavFilter::all(), SearchScratch::with_capacity(32, 32).unwrap(), &mut path).unwrap_err(),
        NavError::SearchLimit
    );
}

#[test]
fn adana_18_2_exact_routes_costs_and_all_pairs_dijkstra() {
    let assault = fixtures::build_assault();
    let assault_snap = assault.clone().snapshot();
    let dust2 = fixtures::build_dust2();
    let dust2_snap = dust2.clone().snapshot();
    let ext = NavExtent::uniform(0.25);
    let filter = NavFilter::all();

    // Assault 13 -> 11: [13, 14, 12, 11], cost 15,300,352.
    let qa = PathQuery::new(
        MapId::INVALID,
        NavPoint::Three(Vec3::from_array(fixtures::ASSAULT_WAYPOINTS[13])),
        NavPoint::Three(Vec3::from_array(fixtures::ASSAULT_WAYPOINTS[11])),
        FilterId::INVALID,
        ext,
    );
    let mut path = NavPath::with_capacity(64, 64, 8);
    let scratch = find_path_blocking(assault_snap.clone(), qa, filter, SearchScratch::with_capacity(128, 64).unwrap(), &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    assert_eq!(path.corridor().iter().map(|r| r.region).collect::<Vec<_>>(), vec![13, 14, 12, 11]);
    assert_eq!(path.graph_cost, 15_300_352);

    // Dust2 3 -> 9: [3, 4, 5, 6, 7, 8, 9], cost 29,273,600.
    let qd = PathQuery::new(
        MapId::INVALID,
        NavPoint::Three(Vec3::from_array(fixtures::DUST2_WAYPOINTS[3])),
        NavPoint::Three(Vec3::from_array(fixtures::DUST2_WAYPOINTS[9])),
        FilterId::INVALID,
        ext,
    );
    let mut scratch = find_path_blocking(dust2_snap.clone(), qd, filter, scratch, &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    assert_eq!(path.corridor().iter().map(|r| r.region).collect::<Vec<_>>(), vec![3, 4, 5, 6, 7, 8, 9]);
    assert_eq!(path.graph_cost, 29_273_600);

    // Every ordered pair on both graphs is reachable, matches Dijkstra, and uses only valid directed edges.
    for (mesh, snap, wps) in
        [(&assault, &assault_snap, &fixtures::ASSAULT_WAYPOINTS[..]), (&dust2, &dust2_snap, &fixtures::DUST2_WAYPOINTS[..])]
    {
        for (u, upos) in wps.iter().enumerate() {
            for (v, vpos) in wps.iter().enumerate() {
                let q = PathQuery::new(
                    MapId::INVALID,
                    NavPoint::Three(Vec3::from_array(*upos)),
                    NavPoint::Three(Vec3::from_array(*vpos)),
                    FilterId::INVALID,
                    ext,
                );
                scratch = find_path_blocking(snap.clone(), q, filter, scratch, &mut path).unwrap();
                assert_eq!(path.outcome, PathOutcome::Complete, "pair ({u}, {v})");
                let expected = reference_dijkstra(mesh, q.start, q.goal, ext, &filter).unwrap();
                assert_eq!(path.graph_cost, expected, "cost mismatch on ({u}, {v})");
                for pair in path.corridor().windows(2) {
                    let from_r = &mesh.regions()[pair[0].region as usize];
                    assert!(
                        mesh.region_transitions(from_r).iter().any(|t| t.to == pair[1].region && t.enabled),
                        "absent edge {} -> {}",
                        pair[0].region,
                        pair[1].region
                    );
                }
            }
        }
    }

    // Isolating waypoint 19 after removing its incident edges makes it unreachable.
    let filtered_edges: Vec<(usize, usize)> = fixtures::DUST2_EDGES.into_iter().filter(|&(a, b)| a != 19 && b != 19).collect();
    let broken = fixtures::build_waypoint_graph(&fixtures::DUST2_WAYPOINTS, &filtered_edges);
    let q_iso = PathQuery::new(
        MapId::INVALID,
        NavPoint::Three(Vec3::from_array(fixtures::DUST2_WAYPOINTS[0])),
        NavPoint::Three(Vec3::from_array(fixtures::DUST2_WAYPOINTS[19])),
        FilterId::INVALID,
        ext,
    );
    assert_eq!(find_path_blocking(broken.snapshot(), q_iso, filter, scratch, &mut path).unwrap_err(), NavError::NoPath);
}

#[test]
fn differential_dijkstra_on_generated_directed_graphs() {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for graph_idx in 0..20 {
        let n = 10 + (next_u64() % 14) as usize;
        let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default());
        let mut positions = Vec::with_capacity(n);
        let mut ids = Vec::with_capacity(n);
        for _ in 0..n {
            let x = ((next_u64() % 4000) as f32) * 0.01 - 20.0;
            let y = ((next_u64() % 800) as f32) * 0.01;
            let z = ((next_u64() % 4000) as f32) * 0.01 - 20.0;
            let area = (next_u64() % 6) as u8;
            let p = NavPoint::Three(Vec3::new(x, y, z));
            positions.push(p);
            ids.push(b.add_waypoint(p, area).unwrap());
        }
        let edges = n * 3;
        for e_idx in 0..edges {
            let u = (next_u64() % n as u64) as usize;
            let v = (next_u64() % n as u64) as usize;
            if u == v {
                continue;
            }
            let cap = if (next_u64() % 4) == 0 { 1u32 << (next_u64() % 4) } else { 0 };
            if (next_u64() % 5) == 0 {
                // Include occasional cheap shortcut links to stress admissibility fallback.
                let link_cost = next_u64() % 50_000;
                let area = (next_u64() % 6) as u8;
                b.connect(
                    ids[u],
                    ids[v],
                    TransitionSpec::Link {
                        kind: if link_cost < 1000 { ActionKind::Teleport } else { ActionKind::Jump },
                        takeoff: positions[u],
                        landing: positions[v],
                        area,
                        traversal_cost: link_cost,
                        required_capabilities: cap,
                        link_id: (graph_idx * 1000 + e_idx + 1) as u64,
                        initial_velocity: None,
                        duration_ticks: 0,
                        user_tag: 0,
                        enabled: (next_u64() % 6) != 0,
                    },
                )
                .unwrap();
            } else {
                let extra = if (next_u64() % 3) == 0 { next_u64() % 10_000 } else { 0 };
                b.connect(ids[u], ids[v], TransitionSpec::WaypointEdge { traversal_cost: extra, required_capabilities: cap, link_id: 0 })
                    .unwrap();
            }
        }
        let mesh = b.build().unwrap();
        let snap = mesh.clone().snapshot();
        let mut scratch = SearchScratch::with_capacity(512, 256).unwrap();
        let mut path = NavPath::with_capacity(256, 256, 64);

        for _ in 0..10 {
            let s_idx = (next_u64() % n as u64) as usize;
            let g_idx = (next_u64() % n as u64) as usize;
            let mut filter = NavFilter::all();
            // Randomly restrict some areas (always keep start & goal areas enabled or allow StartOutside/GoalOutside).
            filter.allowed_areas = 0b11_1111 & !(1u32 << (next_u64() % 6));
            filter.allowed_areas |= 1u32 << mesh.regions()[s_idx].area;
            filter.allowed_areas |= 1u32 << mesh.regions()[g_idx].area;
            filter.capabilities = (next_u64() % 16) as u32;
            for a in 0..6 {
                filter.area_cost_q8[a] = 128 + (next_u64() % 900) as u16;
            }
            let ext = NavExtent::uniform(0.05);
            let q = PathQuery::new(MapId::INVALID, positions[s_idx], positions[g_idx], FilterId::INVALID, ext);
            let expected = reference_dijkstra(&mesh, q.start, q.goal, ext, &filter);
            let res = find_path_blocking(snap.clone(), q, filter, scratch.clone(), &mut path);
            match (expected, res) {
                (Some(cost), Ok(s_back)) => {
                    scratch = s_back;
                    assert_eq!(path.outcome, PathOutcome::Complete);
                    assert_eq!(path.graph_cost, cost, "graph {graph_idx} ({s_idx} -> {g_idx})");
                }
                (None, Err(NavError::NoPath)) => {}
                (exp, got) => panic!("graph {graph_idx} ({s_idx} -> {g_idx}): expected {exp:?}, got {got:?}"),
            }
        }
    }
}

#[test]
fn platformer_links_and_filter_validation() {
    // Reject zero cost multiplier on permitted area; allow zero on excluded area.
    let mut bad_filter = NavFilter::all();
    bad_filter.area_cost_q8[2] = 0;
    assert_eq!(bad_filter.validate(), Err(NavError::InvalidArgument));
    bad_filter.allowed_areas &= !(1u32 << 2);
    assert!(bad_filter.validate().is_ok());

    let mut b = NavGraphBuilder::new(NavMode::Platform2D, AgentProfile::platformer(0.2, 1.0, 4.0));
    let ground = b.add_surface(Vec2::new(0.0, 0.0), Vec2::new(6.0, 0.0), 1, 0).unwrap();
    let ledge = b.add_surface(Vec2::new(8.5, 2.0), Vec2::new(14.0, 2.0), 2, 0).unwrap();
    b.add_link(LinkSpec {
        id: 101,
        from: NavPoint::Two(Vec2::new(5.5, 0.0)),
        to: NavPoint::Two(Vec2::new(9.0, 2.0)),
        snap_extent: NavExtent::uniform(0.5),
        direction: LinkDirection::Forward,
        kind: ActionKind::Jump,
        required_capabilities: 1,
        area: 0,
        traversal_cost: 5000,
        user_tag: 42,
        enabled: true,
        initial_velocity: Some(NavPoint::Two(Vec2::new(4.0, 10.0))),
        duration_ticks: 59,
    })
    .unwrap();
    let mesh = b.build().unwrap();
    assert_eq!(mesh.regions()[ground.0 as usize].support, 1);
    assert_eq!(mesh.regions()[ledge.0 as usize].support, 2);

    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(1.0, 0.5)),
        NavPoint::Two(Vec2::new(13.0, 2.5)),
        FilterId::INVALID,
        NavExtent::downward(0.5, 1.0),
    );
    let mut no_jump = NavFilter::all();
    no_jump.capabilities = 0;
    let mut path = NavPath::with_capacity(32, 16, 8);
    assert_eq!(
        find_path_blocking(mesh.clone().snapshot(), q, no_jump, SearchScratch::with_capacity(32, 32).unwrap(), &mut path).unwrap_err(),
        NavError::NoPath
    );

    let p = run_stepped(&mesh, q, NavFilter::all(), 1);
    assert_eq!(p.outcome, PathOutcome::Complete);
    assert_eq!(p.actions().len(), 1);
    assert_eq!(p.actions()[0].kind, ActionKind::Jump);
    assert_eq!(p.actions()[0].initial_velocity, Some(NavPoint::Two(Vec2::new(4.0, 10.0))));
    assert_eq!(p.actions()[0].duration_ticks, 59);
    assert_eq!(p.actions()[0].user_tag, 42);
    // Takeoff point carries Some(0) and landing appears in points.
    let takeoff_pt = p.points().iter().find(|pt| pt.action == Some(0)).unwrap();
    assert_eq!(takeoff_pt.position, NavPoint::Two(Vec2::new(5.5, 0.0)));
    assert!(p.points().iter().any(|pt| pt.position == NavPoint::Two(Vec2::new(9.0, 2.0))));
}

#[test]
fn stacked_3d_floors_connected_by_ladder_link() {
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default());
    b.add_polygon(&fixtures::rect_3d(0.0, 0.0, 10.0, 10.0, 0.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_3d(0.0, 0.0, 10.0, 10.0, 4.0), 0).unwrap();
    b.add_link(LinkSpec {
        id: 202,
        from: NavPoint::Three(Vec3::new(9.0, 0.0, 5.0)),
        to: NavPoint::Three(Vec3::new(9.0, 4.0, 5.0)),
        snap_extent: NavExtent::uniform(0.5),
        direction: LinkDirection::Both,
        kind: ActionKind::Ladder,
        required_capabilities: 0,
        area: 0,
        traversal_cost: 2000,
        user_tag: 9,
        enabled: true,
        initial_velocity: None,
        duration_ticks: 60,
    })
    .unwrap();
    let mesh = b.build().unwrap();
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Three(Vec3::new(2.0, 0.0, 5.0)),
        NavPoint::Three(Vec3::new(2.0, 4.0, 5.0)),
        FilterId::INVALID,
        NavExtent { horizontal: 0.5, up: 0.5, down: 0.5 },
    );
    let p = run_stepped(&mesh, q, NavFilter::all(), 1);
    assert_eq!(p.outcome, PathOutcome::Complete);
    assert_eq!(p.actions().len(), 1);
    assert_eq!(p.actions()[0].kind, ActionKind::Ladder);
    assert_eq!(p.points().first().unwrap().position, NavPoint::Three(Vec3::new(2.0, 0.0, 5.0)));
    assert_eq!(p.points().last().unwrap().position, NavPoint::Three(Vec3::new(2.0, 4.0, 5.0)));
}

#[test]
fn overflow_link_cost_is_rejected_cleanly() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let a = b.add_waypoint(NavPoint::Two(Vec2::ZERO), 0).unwrap();
    let c = b.add_waypoint(NavPoint::Two(Vec2::new(10.0, 0.0)), 0).unwrap();
    b.connect(
        a,
        c,
        TransitionSpec::Link {
            kind: ActionKind::Custom,
            takeoff: NavPoint::Two(Vec2::ZERO),
            landing: NavPoint::Two(Vec2::new(10.0, 0.0)),
            area: 0,
            traversal_cost: u64::MAX - 1,
            required_capabilities: 0,
            link_id: 1,
            initial_velocity: None,
            duration_ticks: 0,
            user_tag: 0,
            enabled: true,
        },
    )
    .unwrap();
    // Add one extra edge so a cost addition overflows u64.
    let d = b.add_waypoint(NavPoint::Two(Vec2::new(20.0, 0.0)), 0).unwrap();
    b.connect(c, d, TransitionSpec::waypoint_edge()).unwrap();
    let mesh = b.build().unwrap();
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::ZERO),
        NavPoint::Two(Vec2::new(20.0, 0.0)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    let mut path = NavPath::with_capacity(16, 16, 4);
    assert_eq!(
        find_path_blocking(mesh.snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(32, 32).unwrap(), &mut path).unwrap_err(),
        NavError::Limit
    );
}
