//! Funnel smoothing, hole avoidance, area-cost boundary preservation, action splits and degenerate portals.

#[path = "fixtures/graph/mod.rs"]
mod fixtures;

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::geometry::predicates::segment_crosses_portal_closed;
use efeengine_navigation::{
    ActionKind, AgentProfile, FilterId, LinkDirection, LinkSpec, MapId, NavExtent, NavFilter, NavGraphBuilder, NavMode, NavPath, NavPoint,
    PathOutcome, PathQuery, Quantizer, SearchScratch, TransitionSpec, find_path_blocking,
};

#[test]
fn funnel_avoids_hole_and_hugs_corner() {
    let mesh = fixtures::build_room_with_hole_2d();
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(2.0, 2.0)),
        NavPoint::Two(Vec2::new(18.0, 18.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    let mut path = NavPath::with_capacity(64, 64, 8);
    find_path_blocking(mesh.snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(128, 64).unwrap(), &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    // Verify no segment enters the interior of the hole (8,8)-(12,12).
    for seg in path.points().windows(2) {
        let (NavPoint::Two(a), NavPoint::Two(b)) = (seg[0].position, seg[1].position) else { panic!("expected 2D") };
        for i in 1..20 {
            let t = i as f32 / 20.0;
            let p = a.lerp(b, t);
            assert!(!(p.x > 8.001 && p.x < 11.999 && p.y > 8.001 && p.y < 11.999), "segment {a:?} -> {b:?} entered hole at {p:?}");
        }
    }
    // Shortest path goes through one of the outer corners (12,8) or (8,12).
    assert!(path.points().len() <= 4, "expected tight funnel path, got {:?}", path.points());
    assert!(path.length < 24.5, "unexpectedly long path: {}", path.length);
}

#[test]
fn funnel_navigates_u_shaped_room() {
    let mesh = fixtures::build_u_room_2d();
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(2.0, 11.0)),
        NavPoint::Two(Vec2::new(14.0, 11.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    let mut path = NavPath::with_capacity(64, 64, 8);
    find_path_blocking(mesh.snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(128, 64).unwrap(), &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    let pts: Vec<Vec2> = path.points().iter().map(|p| p.position.as_two().unwrap()).collect();
    assert_eq!(pts, vec![Vec2::new(2.0, 11.0), Vec2::new(4.0, 4.0), Vec2::new(12.0, 4.0), Vec2::new(14.0, 11.0)]);
}

#[test]
fn funnel_preserves_area_cost_boundary() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 5.0, 6.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(5.0, 0.0, 10.0, 6.0), 1).unwrap();
    b.add_polygon(&fixtures::rect_2d(10.0, 0.0, 15.0, 6.0), 0).unwrap();
    b.connect_shared_edges().unwrap();
    let mesh = b.build().unwrap();
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(1.0, 3.0)),
        NavPoint::Two(Vec2::new(14.0, 3.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    let mut path = NavPath::with_capacity(32, 32, 4);
    find_path_blocking(mesh.snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(64, 32).unwrap(), &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    let areas: Vec<u8> = path.points().iter().map(|p| p.area).collect();
    assert_eq!(areas, vec![0, 1, 0, 0]);
    assert_eq!(path.points()[1].position, NavPoint::Two(Vec2::new(5.0, 3.0)));
    assert_eq!(path.points()[2].position, NavPoint::Two(Vec2::new(10.0, 3.0)));
}

#[test]
fn funnel_restores_3d_height_across_slope_transition() {
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default());
    // Flat floor at y=0, z in [0, 4], connected along z=0 to a ramp rising to y=2 at z=-4.
    b.add_polygon(&fixtures::rect_3d(0.0, 0.0, 6.0, 4.0, 0.0), 0).unwrap();
    let ramp = [
        NavPoint::Three(Vec3::new(0.0, 0.0, 0.0)),
        NavPoint::Three(Vec3::new(6.0, 0.0, 0.0)),
        NavPoint::Three(Vec3::new(6.0, 2.0, -4.0)),
        NavPoint::Three(Vec3::new(0.0, 2.0, -4.0)),
    ];
    b.add_polygon(&ramp, 0).unwrap();
    b.connect_shared_edges().unwrap();
    let mesh = b.build().unwrap();
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Three(Vec3::new(1.0, 0.0, 3.0)),
        NavPoint::Three(Vec3::new(5.0, 2.0, -4.0)),
        FilterId::INVALID,
        NavExtent::uniform(1.0),
    );
    let mut path = NavPath::with_capacity(32, 32, 4);
    find_path_blocking(mesh.snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(64, 32).unwrap(), &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    // Should include a height-transition point on the z=0 seam at y=0.
    assert!(
        path.points().iter().any(|pt| {
            let v = pt.position.as_three().unwrap();
            v.z.abs() < 0.01 && v.y.abs() < 0.01
        }),
        "expected seam break in {:?}",
        path.points()
    );
}

#[test]
fn funnel_splits_at_action_links() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let r0 = b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 6.0, 6.0), 0).unwrap();
    let r1 = b.add_polygon(&fixtures::rect_2d(8.0, 0.0, 14.0, 6.0), 0).unwrap();
    let r2 = b.add_polygon(&fixtures::rect_2d(14.0, 0.0, 20.0, 6.0), 0).unwrap();
    b.connect_both(r1, r2, TransitionSpec::shared_edge()).unwrap();
    b.connect(
        r0,
        r1,
        TransitionSpec::Link {
            kind: ActionKind::Jump,
            takeoff: NavPoint::Two(Vec2::new(5.5, 4.0)),
            landing: NavPoint::Two(Vec2::new(8.5, 4.0)),
            area: 0,
            traversal_cost: 1000,
            required_capabilities: 0,
            link_id: 55,
            initial_velocity: None,
            duration_ticks: 20,
            user_tag: 3,
            enabled: true,
        },
    )
    .unwrap();
    let mesh = b.build().unwrap();
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(1.0, 1.0)),
        NavPoint::Two(Vec2::new(19.0, 1.0)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    let mut path = NavPath::with_capacity(32, 32, 4);
    find_path_blocking(mesh.snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(64, 32).unwrap(), &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    assert_eq!(path.actions().len(), 1);
    let pts: Vec<(Vec2, Option<u32>)> = path.points().iter().map(|p| (p.position.as_two().unwrap(), p.action)).collect();
    assert_eq!(
        pts,
        vec![(Vec2::new(1.0, 1.0), None), (Vec2::new(5.5, 4.0), Some(0)), (Vec2::new(8.5, 4.0), None), (Vec2::new(19.0, 1.0), None),]
    );
}

/// The path went to the takeoff, back to the middle of the last portal and to the takeoff again.
#[test]
fn a_link_after_a_portal_is_reached_without_turning_back() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35));
    // Two rooms with a wide shared edge, and a door from the corner of the second one.
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 12.0, 3.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(0.0, 3.0, 12.0, 6.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(13.0, 3.0, 24.0, 6.0), 0).unwrap();
    b.connect_shared_edges().unwrap();
    b.add_link(LinkSpec {
        id: 1,
        from: NavPoint::Two(Vec2::new(11.0, 4.5)),
        to: NavPoint::Two(Vec2::new(14.0, 4.5)),
        snap_extent: NavExtent::top_down(0.1),
        direction: LinkDirection::Both,
        kind: ActionKind::Door,
        required_capabilities: 0,
        area: 0,
        traversal_cost: 2000,
        user_tag: 0,
        enabled: true,
        initial_velocity: None,
        duration_ticks: 0,
    })
    .unwrap();
    let mesh = b.build().unwrap();
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(9.0, 1.0)),
        NavPoint::Two(Vec2::new(20.0, 4.5)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    let mut path = NavPath::with_capacity(32, 32, 4);
    find_path_blocking(mesh.snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(64, 32).unwrap(), &mut path).unwrap();
    let points: Vec<_> = path.points().iter().map(|p| (p.position.as_two().unwrap(), p.action.is_some())).collect();
    let expected = [(9.0, 1.0, false), (11.0, 4.5, true), (14.0, 4.5, false), (20.0, 4.5, false)];
    assert_eq!(points, expected.map(|(x, y, action)| (Vec2::new(x, y), action)));
}

#[test]
fn narrow_slit_and_tight_corner_portals_stay_inside_corridor() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.1)).with_quantizer(Quantizer::meters());
    // Three rectangles connected through a 1-quantum-wide portal slit and a tiny offset portal.
    let r0 = b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 4.0), 0).unwrap();
    let r1 = b.add_polygon(&fixtures::rect_2d(4.0, 0.0, 8.0, 4.0), 0).unwrap();
    let r2 = b.add_polygon(&fixtures::rect_2d(8.0, 0.0, 12.0, 4.0), 0).unwrap();
    let q_eps = 1.0 / 1024.0;
    b.connect(
        r0,
        r1,
        TransitionSpec::Portal {
            right: NavPoint::Two(Vec2::new(4.0, 3.0)),
            left: NavPoint::Two(Vec2::new(4.0, 3.0 + q_eps)),
            traversal_cost: 0,
            required_capabilities: 0,
            link_id: 0,
        },
    )
    .unwrap();
    b.connect(
        r1,
        r2,
        TransitionSpec::Portal {
            right: NavPoint::Two(Vec2::new(8.0, 1.0)),
            left: NavPoint::Two(Vec2::new(8.0, 1.0 + q_eps)),
            traversal_cost: 0,
            required_capabilities: 0,
            link_id: 0,
        },
    )
    .unwrap();
    let mesh = b.build().unwrap();
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(0.5, 0.5)),
        NavPoint::Two(Vec2::new(11.5, 3.5)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    let mut path = NavPath::with_capacity(32, 32, 4);
    find_path_blocking(mesh.clone().snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(64, 32).unwrap(), &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
    // Every portal must be crossed by at least one smoothed segment.
    let quant = mesh.quantizer();
    for portal in mesh.portals() {
        let crossed = path.points().windows(2).any(|w| {
            let a = quant.quantize_point(NavMode::TopDown2D, w[0].position).unwrap();
            let b = quant.quantize_point(NavMode::TopDown2D, w[1].position).unwrap();
            segment_crosses_portal_closed(NavMode::TopDown2D, a, b, portal.right, portal.left)
        });
        assert!(crossed, "portal {portal:?} was bypassed by smoothed path {:?}", path.points());
    }
}
