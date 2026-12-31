//! Headless debug extraction, live-search inspection, limits, invalid handles and optional
//! 2D/3D render bridge tests for `efeengine-navigation` (WP13).

#[path = "fixtures/graph/mod.rs"]
mod fixtures;

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::debug::{
    COLOR_BLOCKED, COLOR_CLOSED, COLOR_CORRIDOR, COLOR_DROP, COLOR_FRONTIER, COLOR_JUMP, COLOR_LADDER, COLOR_OTHER_LINK, COLOR_OUTLINE,
    COLOR_PARTIAL, COLOR_PATH, COLOR_PORTAL, COLOR_SELECTED, COLOR_WAYPOINT_EDGE, area_color,
};
use efeengine_navigation::{
    ActionKind, AgentProfile, DEFAULT_DEBUG_MAX_SEGMENTS, FilterId, LinkDirection, LinkSpec, MapId, NavBounds, NavConfig, NavDebugBuffer,
    NavDebugLayers, NavDebugLine, NavDebugOptions, NavDebugSink, NavError, NavExtent, NavFilter, NavGraphBuilder, NavMesh, NavMode,
    NavPoint, NavSearch, Navigation, PathOutcome, PathQuery, Quantizer, RegionId, RequestId, SearchProgress, SearchScratch, TransitionSpec,
    WorkBudget, debug_draw_mesh, debug_draw_path, debug_draw_search, linear_rgba_to_srgb, linear_to_srgb,
};

struct CountingSink {
    calls: usize,
}

impl NavDebugSink for CountingSink {
    fn line(&mut self, _line: NavDebugLine) {
        self.calls += 1;
    }
}

fn p2(x: f32, y: f32) -> NavPoint {
    NavPoint::Two(Vec2::new(x, y))
}

fn p3(x: f32, y: f32, z: f32) -> NavPoint {
    NavPoint::Three(Vec3::new(x, y, z))
}

/// Two quads meeting along a *partial* shared edge at `x = 4`, with distinct areas (0 and 1):
/// - Region 0: `[0, 4] x [0, 4]` (area 0)
/// - Region 1: `[4, 8] x [1, 3]` (area 1)
///
/// Edge `x = 4` of region 0 is covered only on `[1, 3]`, leaving `[0, 1]` and `[3, 4]` blocked!
fn two_quads_partial_portal() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5)).with_quantizer(Quantizer::meters());
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 4.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(4.0, 1.0, 8.0, 3.0), 1).unwrap();
    b.connect_shared_edges().unwrap();
    b.build().unwrap()
}

fn two_quads_3d() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default()).with_quantizer(Quantizer::meters());
    b.add_polygon(&fixtures::rect_3d(0.0, 0.0, 4.0, 4.0, 1.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_3d(4.0, 0.0, 8.0, 4.0, 1.0), 0).unwrap();
    b.connect_shared_edges().unwrap();
    b.build().unwrap()
}

fn platformer_with_links() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Platform2D, AgentProfile::platformer(0.4, 1.8, 4.0)).with_quantizer(Quantizer::meters());
    let floor = b.add_surface(Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), 1, 0).unwrap();
    let ledge = b.add_surface(Vec2::new(4.0, 3.0), Vec2::new(9.0, 3.0), 2, 1).unwrap();
    let far = b.add_surface(Vec2::new(12.0, 2.0), Vec2::new(16.0, 2.0), 3, 0).unwrap();
    b.connect(
        floor,
        ledge,
        TransitionSpec::Link {
            kind: ActionKind::Ladder,
            takeoff: p2(5.0, 0.0),
            landing: p2(5.0, 3.0),
            area: 0,
            traversal_cost: 100,
            required_capabilities: 0,
            link_id: 1,
            initial_velocity: None,
            duration_ticks: 30,
            user_tag: 0,
            enabled: true,
        },
    )
    .unwrap();
    b.connect(
        ledge,
        floor,
        TransitionSpec::Link {
            kind: ActionKind::DropThrough,
            takeoff: p2(7.0, 3.0),
            landing: p2(7.0, 0.0),
            area: 0,
            traversal_cost: 50,
            required_capabilities: 0,
            link_id: 2,
            initial_velocity: None,
            duration_ticks: 20,
            user_tag: 0,
            enabled: true,
        },
    )
    .unwrap();
    b.add_link(LinkSpec {
        from: p2(9.0, 3.0),
        to: p2(12.0, 2.0),
        direction: LinkDirection::Forward,
        kind: ActionKind::Jump,
        area: 0,
        traversal_cost: 150,
        required_capabilities: 0,
        id: 3,
        initial_velocity: Some(p2(3.0, 5.0)),
        duration_ticks: 30,
        user_tag: 0,
        snap_extent: NavExtent::uniform(0.5),
        enabled: true,
    })
    .unwrap();
    b.connect(
        far,
        floor,
        TransitionSpec::Link {
            kind: ActionKind::Door,
            takeoff: p2(12.0, 2.0),
            landing: p2(10.0, 0.0),
            area: 0,
            traversal_cost: 100,
            required_capabilities: 0,
            link_id: 4,
            initial_velocity: None,
            duration_ticks: 10,
            user_tag: 0,
            enabled: true,
        },
    )
    .unwrap();
    b.build().unwrap()
}

fn seg(a: NavPoint, b: NavPoint, color: [f32; 4]) -> NavDebugLine {
    NavDebugLine { start: a, end: b, color }
}

#[test]
fn exact_lines_top_down_partial_portal_and_area_boundary() {
    let mesh = two_quads_partial_portal();
    let mut buf = NavDebugBuffer::new();
    let stats = debug_draw_mesh(&mesh, &NavDebugOptions::default(), &mut buf);

    let expected = vec![
        // Region 0 outline (4 edges, CCW)
        seg(p2(0.0, 0.0), p2(4.0, 0.0), COLOR_OUTLINE),
        seg(p2(4.0, 0.0), p2(4.0, 4.0), COLOR_OUTLINE),
        seg(p2(4.0, 4.0), p2(0.0, 4.0), COLOR_OUTLINE),
        seg(p2(0.0, 4.0), p2(0.0, 0.0), COLOR_OUTLINE),
        // Region 0 blocked boundaries (edge 1 splits cleanly around portal [1, 3])
        seg(p2(0.0, 0.0), p2(4.0, 0.0), COLOR_BLOCKED),
        seg(p2(4.0, 0.0), p2(4.0, 1.0), COLOR_BLOCKED),
        seg(p2(4.0, 3.0), p2(4.0, 4.0), COLOR_BLOCKED),
        seg(p2(4.0, 4.0), p2(0.0, 4.0), COLOR_BLOCKED),
        seg(p2(0.0, 4.0), p2(0.0, 0.0), COLOR_BLOCKED),
        // Region 1 outline (4 edges, CCW)
        seg(p2(4.0, 1.0), p2(8.0, 1.0), COLOR_OUTLINE),
        seg(p2(8.0, 1.0), p2(8.0, 3.0), COLOR_OUTLINE),
        seg(p2(8.0, 3.0), p2(4.0, 3.0), COLOR_OUTLINE),
        seg(p2(4.0, 3.0), p2(4.0, 1.0), COLOR_OUTLINE),
        // Region 1 blocked boundaries (left edge fully covered by portal)
        seg(p2(4.0, 1.0), p2(8.0, 1.0), COLOR_BLOCKED),
        seg(p2(8.0, 1.0), p2(8.0, 3.0), COLOR_BLOCKED),
        seg(p2(8.0, 3.0), p2(4.0, 3.0), COLOR_BLOCKED),
        // Shared portal (once, after all outlines so that none covers it) + area boundary (area 1 color)
        seg(p2(4.0, 1.0), p2(4.0, 3.0), COLOR_PORTAL),
        seg(p2(4.0, 1.0), p2(4.0, 3.0), area_color(1)),
    ];

    assert_eq!(buf.lines, expected);
    assert_eq!(stats.emitted, expected.len());
    assert_eq!(stats.omitted, 0);
    assert!(!stats.truncated);
    assert_eq!(stats.regions_visited, 2);
    assert_eq!(stats.transitions_visited, 2);
}

#[test]
fn exact_lines_ground_3d_with_and_without_surface_offset() {
    let mesh = two_quads_3d();
    let opts_zero = NavDebugOptions::default().with_layers(NavDebugLayers::PORTALS);
    let mut buf0 = NavDebugBuffer::new();
    debug_draw_mesh(&mesh, &opts_zero, &mut buf0);
    assert_eq!(buf0.lines.len(), 1);
    assert_eq!(buf0.lines[0], seg(p3(4.0, 1.0, 4.0), p3(4.0, 1.0, 0.0), COLOR_PORTAL));

    let opts_lift = NavDebugOptions::default().with_layers(NavDebugLayers::PORTALS).with_surface_offset(0.05);
    let mut buf1 = NavDebugBuffer::new();
    debug_draw_mesh(&mesh, &opts_lift, &mut buf1);
    assert_eq!(buf1.lines.len(), 1);
    assert_eq!(buf1.lines[0], seg(p3(4.0, 1.05, 4.0), p3(4.0, 1.05, 0.0), COLOR_PORTAL));
}

#[test]
fn exact_lines_platformer_intervals_and_links() {
    let mesh = platformer_with_links();
    let mut buf = NavDebugBuffer::new();
    let stats = debug_draw_mesh(&mesh, &NavDebugOptions::default(), &mut buf);

    assert_eq!(stats.regions_visited, 3);
    assert_eq!(stats.transitions_visited, 4);
    assert_eq!(buf.lines.iter().filter(|l| l.color == COLOR_OUTLINE).count(), 3);
    // Ledge has area 1 so AREA_BOUNDARIES emits it with area_color(1).
    assert_eq!(buf.lines.iter().filter(|l| l.color == area_color(1)).count(), 1);
    // Ladder (1), DropThrough (1), Jump arc (8), Door (1).
    let ladders: Vec<_> = buf.lines.iter().filter(|l| l.color == COLOR_LADDER).collect();
    assert_eq!(ladders, vec![&seg(p2(5.0, 0.0), p2(5.0, 3.0), COLOR_LADDER)]);
    let drops: Vec<_> = buf.lines.iter().filter(|l| l.color == COLOR_DROP).collect();
    assert_eq!(drops, vec![&seg(p2(7.0, 3.0), p2(7.0, 0.0), COLOR_DROP)]);
    let other: Vec<_> = buf.lines.iter().filter(|l| l.color == COLOR_OTHER_LINK).collect();
    assert_eq!(other, vec![&seg(p2(12.0, 2.0), p2(10.0, 0.0), COLOR_OTHER_LINK)]);
    let jump: Vec<_> = buf.lines.iter().filter(|l| l.color == COLOR_JUMP).collect();
    assert_eq!(jump.len(), 8);
    assert_eq!(jump[0].start, p2(9.0, 3.0));
    assert_eq!(jump[7].end, p2(12.0, 2.0));
    // Midpoint of jump arc lifts upward (+Y).
    assert!(jump[3].end.as_two().unwrap().y > 3.0);
}

#[test]
fn adana_waypoint_graphs_deduplicate_bidirectional_edges() {
    let dust2 = fixtures::build_dust2();
    let mut buf = NavDebugBuffer::new();
    let opts = NavDebugOptions::default().with_layers(NavDebugLayers::OUTLINES.or(NavDebugLayers::WAYPOINT_EDGES));
    debug_draw_mesh(&dust2, &opts, &mut buf);
    assert_eq!(buf.lines.iter().filter(|l| l.color == COLOR_OUTLINE).count(), fixtures::DUST2_WAYPOINTS.len() * 2);
    assert_eq!(buf.lines.iter().filter(|l| l.color == COLOR_WAYPOINT_EDGE).count(), fixtures::DUST2_EDGES.len());

    buf.clear();
    let assault = fixtures::build_assault();
    debug_draw_mesh(&assault, &opts, &mut buf);
    assert_eq!(buf.lines.iter().filter(|l| l.color == COLOR_OUTLINE).count(), fixtures::ASSAULT_WAYPOINTS.len() * 2);
    assert_eq!(buf.lines.iter().filter(|l| l.color == COLOR_WAYPOINT_EDGE).count(), fixtures::ASSAULT_EDGES.len());
}

#[test]
fn layer_flags_selected_region_and_bounds_filter() {
    let mesh = two_quads_partial_portal();
    let mut buf = NavDebugBuffer::new();

    // NONE emits nothing.
    let s_none = debug_draw_mesh(&mesh, &NavDebugOptions::default().with_layers(NavDebugLayers::NONE), &mut buf);
    assert!(buf.is_empty());
    assert_eq!(s_none.emitted, 0);

    // Selected region only.
    let mut opts = NavDebugOptions::default().with_layers(NavDebugLayers::SELECTED_REGION);
    opts.selected_region = Some(RegionId(1));
    debug_draw_mesh(&mesh, &opts, &mut buf);
    assert_eq!(buf.lines.len(), 4);
    assert!(buf.lines.iter().all(|l| l.color == COLOR_SELECTED));

    // Bounds filter covering only region 0.
    buf.clear();
    let mut b_opts = NavDebugOptions::default().with_layers(NavDebugLayers::OUTLINES);
    b_opts.bounds = Some(NavBounds { min: p2(-1.0, -1.0), max: p2(2.0, 2.0) });
    let s_bounds = debug_draw_mesh(&mesh, &b_opts, &mut buf);
    assert_eq!(s_bounds.regions_visited, 1);
    assert_eq!(buf.lines.len(), 2); // Only the 2 edges intersecting [-1, 2] x [-1, 2].
}

#[test]
fn segment_limit_and_default_10k_cap_report_omitted_count() {
    let mesh = two_quads_partial_portal();
    let mut full = NavDebugBuffer::new();
    let total = debug_draw_mesh(&mesh, &NavDebugOptions::default(), &mut full).emitted;
    assert_eq!(total, 18);

    // Limit = 0.
    let mut sink0 = CountingSink { calls: 0 };
    let st0 = debug_draw_mesh(&mesh, &NavDebugOptions::default().with_max_segments(0), &mut sink0);
    assert_eq!(sink0.calls, 0);
    assert_eq!(st0.emitted, 0);
    assert_eq!(st0.omitted, total);
    assert!(st0.truncated);

    // Limit = 3.
    let mut buf3 = NavDebugBuffer::new();
    let st3 = debug_draw_mesh(&mesh, &NavDebugOptions::default().with_max_segments(3), &mut buf3);
    assert_eq!(buf3.len(), 3);
    assert_eq!(st3.emitted, 3);
    assert_eq!(st3.omitted, total - 3);
    assert!(st3.truncated);

    // Default limit is 10,000 segments.
    assert_eq!(NavDebugOptions::default().max_segments, DEFAULT_DEBUG_MAX_SEGMENTS);
    assert_eq!(DEFAULT_DEBUG_MAX_SEGMENTS, 10_000);

    // Build a mesh producing > 10,000 outline + blocked segments (1,300 isolated quads = 10,400 segments).
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5)).with_quantizer(Quantizer::meters());
    for i in 0..1_300u32 {
        let x0 = (i * 4) as f32;
        b.add_polygon(&fixtures::rect_2d(x0, 0.0, x0 + 2.0, 2.0), 0).unwrap();
    }
    let big = b.build().unwrap();
    let mut sink_big = CountingSink { calls: 0 };
    let st_big = debug_draw_mesh(&big, &NavDebugOptions::default(), &mut sink_big);
    assert_eq!(sink_big.calls, 10_000);
    assert_eq!(st_big.emitted, 10_000);
    assert_eq!(st_big.omitted, 1_300 * 8 - 10_000);
    assert!(st_big.truncated);
}

#[test]
fn invalid_handles_and_mismatched_map_request() {
    let mut nav = Navigation::new(NavConfig::default());
    let mut buf = NavDebugBuffer::new();

    assert_eq!(nav.debug_draw(MapId::INVALID, &NavDebugOptions::default(), &mut buf), Err(NavError::InvalidHandle));
    assert_eq!(nav.debug_draw_request(RequestId::INVALID, &NavDebugOptions::default(), &mut buf), Err(NavError::InvalidHandle));

    let m1 = nav.insert_map("m1", two_quads_partial_portal()).unwrap();
    let m2 = nav.insert_map("m2", two_quads_partial_portal()).unwrap();
    let req1 = nav.request_path(PathQuery::new(m1, p2(1.0, 2.0), p2(7.0, 2.0), FilterId::INVALID, NavExtent::top_down(1.0))).unwrap();

    // Request from m1 passed to m2 fails explicitly.
    let opts = NavDebugOptions { request: Some(req1), ..Default::default() };
    assert_eq!(nav.debug_draw(m2, &opts, &mut buf), Err(NavError::InvalidArgument));

    // Released request fails.
    nav.release(req1).unwrap();
    assert_eq!(nav.debug_draw_request(req1, &NavDebugOptions::default(), &mut buf), Err(NavError::InvalidHandle));
    assert_eq!(nav.debug_draw(m1, &opts, &mut buf), Err(NavError::InvalidHandle));

    // Removed map fails.
    nav.remove_map(m1).unwrap();
    assert_eq!(nav.debug_draw(m1, &NavDebugOptions::default(), &mut buf), Err(NavError::InvalidHandle));
    // Re-inserting reuses the slot with a higher generation; old handle stays rejected.
    let _m1_new = nav.insert_map("m1", two_quads_partial_portal()).unwrap();
    assert_eq!(nav.debug_draw(m1, &NavDebugOptions::default(), &mut buf), Err(NavError::InvalidHandle));
}

#[test]
fn live_search_emits_frontier_and_closed_states_without_changing_result() {
    let mesh = fixtures::build_room_with_hole_2d();
    let snap = mesh.clone().snapshot();
    let query = PathQuery::new(MapId::INVALID, p2(2.0, 2.0), p2(18.0, 18.0), FilterId::INVALID, NavExtent::top_down(1.0));
    let filter = NavFilter::all();

    // Unobserved reference run.
    let mut ref_search = NavSearch::begin(snap.clone(), query, filter, SearchScratch::with_capacity(128, 128).unwrap()).unwrap();
    let ref_path = loop {
        let mut b = WorkBudget::new(1);
        if ref_search.advance(&mut b).unwrap() == SearchProgress::Done {
            break ref_search.finish().unwrap().0;
        }
    };

    // Observed run drawing at every single work unit.
    let mut obs_search = NavSearch::begin(snap, query, filter, SearchScratch::with_capacity(128, 128).unwrap()).unwrap();
    let mut saw_frontier = false;
    let mut saw_closed = false;
    let mut buf = NavDebugBuffer::new();
    let opts = NavDebugOptions::default().with_layers(NavDebugLayers::SEARCH);
    let obs_path = loop {
        let mut b = WorkBudget::new(1);
        let progress = obs_search.advance(&mut b).unwrap();
        buf.clear();
        let st = debug_draw_search(&obs_search, &opts, &mut buf);
        if st.frontier_states > 0 {
            assert!(buf.lines.iter().any(|l| l.color == COLOR_FRONTIER));
            saw_frontier = true;
        }
        if st.closed_states > 0 {
            assert!(buf.lines.iter().any(|l| l.color == COLOR_CLOSED));
            saw_closed = true;
        }
        if progress == SearchProgress::Done {
            break obs_search.finish().unwrap().0;
        }
    };

    assert!(saw_frontier, "live search must expose open frontier states");
    assert!(saw_closed, "live search must expose closed states");
    assert_eq!(obs_path.points(), ref_path.points());
    assert_eq!(obs_path.graph_cost, ref_path.graph_cost);

    // Completed path and corridor extraction.
    buf.clear();
    let p_opts = NavDebugOptions::default().with_layers(NavDebugLayers::CORRIDOR.or(NavDebugLayers::PATH));
    let p_st = debug_draw_path(&obs_path, NavMode::TopDown2D, Some(&mesh), &p_opts, &mut buf);
    assert_eq!(p_st.path_points, obs_path.points().len());
    assert!(buf.lines.iter().any(|l| l.color == COLOR_CORRIDOR));
    assert!(buf.lines.iter().any(|l| l.color == COLOR_PATH));
}

#[test]
fn runtime_debug_draw_does_not_mutate_stats_and_draws_partial_endpoint() {
    let cfg = NavConfig { work_per_tick: 2, ..Default::default() };
    let mut nav = Navigation::new(cfg);

    // Build two disconnected quads for a partial path.
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5)).with_quantizer(Quantizer::meters());
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 4.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(10.0, 0.0, 14.0, 4.0), 0).unwrap();
    let map = nav.insert_map("islands", b.build().unwrap()).unwrap();

    let mut q = PathQuery::new(map, p2(1.0, 2.0), p2(12.0, 2.0), FilterId::INVALID, NavExtent::top_down(1.0));
    q.allow_partial = true;
    q.owner = 7;
    let req = nav.request_path(q).unwrap();

    let mut buf = NavDebugBuffer::new();
    // Run until done, checking that debug_draw never alters stats.
    let mut finished = false;
    for _ in 0..40 {
        nav.advance_tick();
        let before = *nav.stats();
        let opts = NavDebugOptions { request: Some(req), ..Default::default() };
        let _ = nav.debug_draw(map, &opts, &mut buf).unwrap();
        let _ = nav.debug_draw_request(req, &opts, &mut buf).unwrap();
        assert_eq!(*nav.stats(), before);
        if nav.status(req).unwrap().is_terminal() {
            finished = true;
            break;
        }
    }
    assert!(finished);
    let path = nav.path(req).unwrap();
    assert!(matches!(path.outcome, PathOutcome::Partial(_)));

    buf.clear();
    nav.debug_draw_request(req, &NavDebugOptions::default().with_layers(NavDebugLayers::PARTIAL_ENDPOINT), &mut buf).unwrap();
    assert_eq!(buf.lines.len(), 2);
    assert!(buf.lines.iter().all(|l| l.color == COLOR_PARTIAL));

    // Owner filter hides non-matching request lines without error.
    buf.clear();
    let mut other_owner = NavDebugOptions::default().with_layers(NavDebugLayers::PARTIAL_ENDPOINT);
    other_owner.owner = Some(99);
    nav.debug_draw_request(req, &other_owner, &mut buf).unwrap();
    assert!(buf.is_empty());

    // Combined map + running request shares a single max_segments budget.
    let req2 = nav.request_path(q).unwrap();
    nav.advance_tick();
    assert!(nav.status(req2).unwrap().is_pending());
    buf.clear();
    let mut cap_opts = NavDebugOptions::default().with_max_segments(5);
    cap_opts.request = Some(req2);
    let st_cap = nav.debug_draw(map, &cap_opts, &mut buf).unwrap();
    assert_eq!(st_cap.emitted, 5);
    assert_eq!(buf.len(), 5);
    assert!(st_cap.truncated);
    assert!(st_cap.omitted > 0);
}

#[test]
fn linear_to_srgb_matches_standard_curve() {
    assert_eq!(linear_to_srgb(0.0), 0.0);
    assert_eq!(linear_to_srgb(1.0), 1.0);
    assert!((linear_to_srgb(0.214_041_14) - 0.5).abs() < 1e-4);
    let srgb = linear_rgba_to_srgb([0.0, 0.214_041_14, 1.0, 0.35]);
    assert_eq!(srgb[0], 0.0);
    assert!((srgb[1] - 0.5).abs() < 1e-4);
    assert_eq!(srgb[2], 1.0);
    assert_eq!(srgb[3], 0.35);
}

#[cfg(feature = "draw2d")]
#[test]
fn bridge_2d_converts_linear_to_srgb_and_keeps_y_up() {
    use efeengine_core::ecs::Entity;
    use efeengine_core::render::{CameraView, DebugDraw2D, DrawList};
    use efeengine_navigation::emit_debug_2d;

    let mut nav = Navigation::new(NavConfig::default());
    let mut b2 = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5)).with_quantizer(Quantizer::meters());
    b2.add_polygon(&fixtures::rect_2d(0.0, 0.0, 2.0, 4.0), 0).unwrap();
    let map = nav.insert_map("m2d", b2.build().unwrap()).unwrap();

    let mut dd = DebugDraw2D::new();
    let st = emit_debug_2d(&nav, map, &NavDebugOptions::default().with_layers(NavDebugLayers::OUTLINES), &mut dd).unwrap();
    assert_eq!(st.emitted, 4);
    assert_eq!(dd.len(), 4);

    // Flush through an orthographic Y-up camera to verify sRGB color and Y-up orientation.
    let (hw, hh) = (10.0_f32, 10.0_f32);
    let m = [[1.0 / hw, 0.0, 0.0, 0.0], [0.0, 1.0 / hh, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
    let cam = CameraView {
        entity: Entity::DANGLING,
        position: Vec2::ZERO,
        rotation: 0.0,
        zoom: 10.0,
        kind: 0,
        target: 0,
        near: -1.0,
        far: 1.0,
        fov_y: 1.0,
        clear_color: [0.0; 4],
        viewport: (200, 200),
        view: m,
        projection: m,
        view_projection: m,
    };
    let mut list = DrawList::default();
    dd.flush_into(Some(&cam), &mut list);
    let expected = linear_rgba_to_srgb(COLOR_OUTLINE);
    assert!(!list.vertices().is_empty());
    for v in list.vertices() {
        for (i, &exp) in expected.iter().enumerate() {
            assert!((v.color[i] - exp).abs() < 1e-4, "channel {i}: {} vs {exp}", v.color[i]);
        }
    }
    // World y=4 must map higher on screen (smaller pixel y) than world y=0.
    let min_py = list.vertices().iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min);
    let max_py = list.vertices().iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max);
    assert!(min_py < max_py);
    assert!((min_py - 60.0).abs() < 1.5, "y=4 should project near px 60, got {min_py}");
    assert!((max_py - 100.0).abs() < 1.5, "y=0 should project near px 100, got {max_py}");
}

#[cfg(feature = "draw3d")]
#[test]
fn bridge_3d_forwards_segments_without_changing_on_top() {
    use efeengine_navigation::emit_debug_3d;
    use efeengine_render3d::DebugLines3D;

    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map("m3d", two_quads_3d()).unwrap();
    let opts = NavDebugOptions::for_3d().with_layers(NavDebugLayers::OUTLINES.or(NavDebugLayers::PORTALS));

    let mut lines_false = DebugLines3D::new();
    assert!(!lines_false.on_top);
    let st = emit_debug_3d(&nav, map, &opts, &mut lines_false).unwrap();
    assert_eq!(lines_false.len(), st.emitted);
    assert_eq!(st.emitted, 9);
    assert!(!lines_false.on_top, "bridge must not enable on_top");

    let mut lines_true = DebugLines3D::new();
    lines_true.on_top = true;
    emit_debug_3d(&nav, map, &opts, &mut lines_true).unwrap();
    assert_eq!(lines_true.len(), 9);
    assert!(lines_true.on_top, "bridge must not disable on_top");
}

/// A two-way edge is drawn once, by the region with the lower id. With a view filter it must still
/// be drawn when only the other end is in view, or when neither end is and the edge crosses it.
#[test]
fn bounds_filter_keeps_edges_whose_owner_is_out_of_view() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5)).with_quantizer(Quantizer::meters());
    let left = b.add_waypoint(p2(0.0, 0.0), 0).unwrap();
    let right = b.add_waypoint(p2(10.0, 0.0), 0).unwrap();
    b.connect_both(left, right, TransitionSpec::waypoint_edge()).unwrap();
    let mesh = b.build().unwrap();
    let edge = seg(p2(0.0, 0.0), p2(10.0, 0.0), COLOR_WAYPOINT_EDGE);
    for (x0, x1, visible) in [(9.0, 11.0, 1), (4.0, 6.0, 0), (-1.0, 1.0, 1)] {
        let mut opts = NavDebugOptions::default().with_layers(NavDebugLayers::WAYPOINT_EDGES);
        opts.bounds = Some(NavBounds { min: p2(x0, -1.0), max: p2(x1, 1.0) });
        let mut buf = NavDebugBuffer::new();
        let stats = debug_draw_mesh(&mesh, &opts, &mut buf);
        assert_eq!(buf.lines, [edge], "view {x0}..{x1}");
        assert_eq!(stats.regions_visited, visible, "view {x0}..{x1}");
    }
}
