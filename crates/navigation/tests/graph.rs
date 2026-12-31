//! Graph construction, generational handles, topology validation, stacked floors and BVH tests.

#[path = "fixtures/graph/mod.rs"]
mod fixtures;

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    ActionKind, AgentProfile, BakeId, FilterId, LinkDirection, LinkSpec, MapId, NavConfig, NavError, NavExtent, NavFilter, NavGraphBuilder,
    NavMode, NavPoint, NearestQuery, ObstacleId, Quantizer, RequestId, SearchScratch, TransitionSpec, WorkBudget, nearest_point,
    validate_mesh,
};

#[test]
fn generational_ids_never_wrap_and_reject_zero() {
    assert_eq!(MapId::from_parts(0, 0), None);
    assert!(!MapId::INVALID.is_valid());
    let m = MapId::from_parts(3, 1).unwrap();
    assert!(m.is_valid());
    assert_eq!(m.slot(), 3);
    assert_eq!(m.generation(), 1);
    let m2 = m.next_generation().unwrap();
    assert_eq!(m2.generation(), 2);
    assert_ne!(m, m2);

    let max = RequestId::from_parts(7, u32::MAX).unwrap();
    assert_eq!(max.next_generation(), None);
    assert!(BakeId::from_parts(1, 5).is_some());
    assert!(ObstacleId::from_parts(2, 9).is_some());
    assert!(FilterId::from_parts(0, 1).is_some());
}

#[test]
fn profile_and_config_validation() {
    assert!(AgentProfile::ground_default().validate(NavMode::Ground3D).is_ok());
    assert!(AgentProfile::top_down(0.5).validate(NavMode::TopDown2D).is_ok());
    assert!(AgentProfile::platformer(0.2, 1.0, 4.0).validate(NavMode::Platform2D).is_ok());

    let mut bad = AgentProfile::ground_default();
    bad.height = 0.5; // < 2 * radius (0.7)
    assert_eq!(bad.validate(NavMode::Ground3D), Err(NavError::InvalidArgument));

    bad = AgentProfile::ground_default();
    bad.max_slope_radians = std::f32::consts::FRAC_PI_2;
    assert_eq!(bad.validate(NavMode::Ground3D), Err(NavError::InvalidArgument));

    bad = AgentProfile::ground_default();
    bad.radius = 0.0;
    assert_eq!(bad.validate(NavMode::TopDown2D), Err(NavError::InvalidArgument));

    assert!(NavConfig::default().validate().is_ok());
    let mut cfg = NavConfig::default();
    cfg.max_work_per_frame = cfg.work_per_tick - 1;
    assert_eq!(cfg.validate(), Err(NavError::InvalidArgument));
}

#[test]
fn malformed_topology_is_rejected_by_builder() {
    // Bow-tie (T06).
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let bow = [
        NavPoint::Two(Vec2::new(0.0, 0.0)),
        NavPoint::Two(Vec2::new(4.0, 4.0)),
        NavPoint::Two(Vec2::new(4.0, 0.0)),
        NavPoint::Two(Vec2::new(0.0, 4.0)),
    ];
    assert_eq!(b.add_polygon(&bow, 0), Err(NavError::UnsupportedGeometry));

    // CW polygon rejected.
    let cw = [
        NavPoint::Two(Vec2::new(0.0, 0.0)),
        NavPoint::Two(Vec2::new(0.0, 4.0)),
        NavPoint::Two(Vec2::new(4.0, 4.0)),
        NavPoint::Two(Vec2::new(4.0, 0.0)),
    ];
    assert_eq!(b.add_polygon(&cw, 0), Err(NavError::UnsupportedGeometry));

    // Invalid area >= 32.
    assert_eq!(b.add_waypoint(NavPoint::Two(Vec2::ZERO), 32), Err(NavError::InvalidArgument));

    // Degenerate zero-width portal.
    let r0 = b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 4.0), 0).unwrap();
    let r1 = b.add_polygon(&fixtures::rect_2d(4.0, 0.0, 8.0, 4.0), 0).unwrap();
    assert_eq!(
        b.connect(
            r0,
            r1,
            TransitionSpec::Portal {
                right: NavPoint::Two(Vec2::new(4.0, 2.0)),
                left: NavPoint::Two(Vec2::new(4.0, 2.0)),
                traversal_cost: 0,
                required_capabilities: 0,
                link_id: 0,
            }
        ),
        Err(NavError::UnsupportedGeometry)
    );

    // Swapped portal winding (`right`/`left` inverted).
    assert_eq!(
        b.connect(
            r0,
            r1,
            TransitionSpec::Portal {
                right: NavPoint::Two(Vec2::new(4.0, 4.0)),
                left: NavPoint::Two(Vec2::new(4.0, 0.0)),
                traversal_cost: 0,
                required_capabilities: 0,
                link_id: 0,
            }
        ),
        Err(NavError::InvalidArgument)
    );

    // Self-loop portal rejected.
    assert_eq!(b.connect(r0, r0, TransitionSpec::shared_edge()), Err(NavError::InvalidArgument));

    // Duplicate persistent link ID rejected.
    let link = LinkSpec {
        id: 77,
        from: NavPoint::Two(Vec2::new(1.0, 1.0)),
        to: NavPoint::Two(Vec2::new(6.0, 1.0)),
        snap_extent: NavExtent::top_down(1.0),
        direction: LinkDirection::Both,
        kind: ActionKind::Teleport,
        required_capabilities: 0,
        area: 0,
        traversal_cost: 10,
        user_tag: 1,
        enabled: true,
        initial_velocity: None,
        duration_ticks: 0,
    };
    b.add_link(link).unwrap();
    assert_eq!(b.add_link(link), Err(NavError::InvalidArgument));

    // Single LinkDirection::Both builds cleanly.
    let mesh = b.build().unwrap();
    assert!(validate_mesh(&mesh).is_ok());

    // Wrong dimension and degenerate platformer surface.
    let mut bp = NavGraphBuilder::new(NavMode::Platform2D, AgentProfile::platformer(0.2, 1.0, 4.0));
    assert_eq!(bp.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 4.0), 0), Err(NavError::WrongDimension));
    assert_eq!(bp.add_surface(Vec2::new(2.0, 0.0), Vec2::new(2.0, 1.0), 1, 0), Err(NavError::UnsupportedGeometry));
    assert_eq!(bp.add_waypoint(NavPoint::Three(Vec3::ZERO), 0), Err(NavError::WrongDimension));

    // Self-loop waypoint edge rejected.
    let mut bw = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default());
    let w0 = bw.add_waypoint(NavPoint::Three(Vec3::ZERO), 0).unwrap();
    assert_eq!(bw.connect(w0, w0, TransitionSpec::waypoint_edge()), Err(NavError::InvalidArgument));
    assert_eq!(bw.add_surface(Vec2::ZERO, Vec2::X, 1, 0), Err(NavError::WrongDimension));
}

#[test]
fn single_vertex_touch_stays_disconnected() {
    // T05: two squares touching at (4,4) only.
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 4.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(4.0, 4.0, 8.0, 8.0), 0).unwrap();
    assert_eq!(b.connect_shared_edges().unwrap(), 0);
    let mesh = b.build().unwrap();
    assert_eq!(mesh.transition_count(), 0);
}

#[test]
fn stacked_3d_floors_stay_separate_and_disambiguate_nearest() {
    // G08: floor at Y=0 and bridge at Y=4.
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default());
    let lower = b.add_polygon(&fixtures::rect_3d(0.0, 0.0, 10.0, 10.0, 0.0), 0).unwrap();
    let upper = b.add_polygon(&fixtures::rect_3d(0.0, 0.0, 10.0, 10.0, 4.0), 0).unwrap();
    assert_eq!(b.connect_shared_edges().unwrap(), 0);
    let mesh = b.build().unwrap();
    assert_eq!(mesh.transition_count(), 0);

    let mut scratch = SearchScratch::with_capacity(64, 64).unwrap();
    let filter = NavFilter::all();

    // Standing at Y=0.2 with tight vertical extent finds only lower floor.
    let loc_low = nearest_point(
        &mesh,
        &NearestQuery::new(NavPoint::Three(Vec3::new(5.0, 0.2, 5.0)), NavExtent { horizontal: 2.0, up: 1.0, down: 1.0 }),
        &filter,
        &mut scratch,
        &mut WorkBudget::unlimited(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(loc_low.region.region, lower.0);

    // Standing at Y=4.1 finds only upper bridge.
    let loc_high = nearest_point(
        &mesh,
        &NearestQuery::new(NavPoint::Three(Vec3::new(5.0, 4.1, 5.0)), NavExtent { horizontal: 2.0, up: 1.0, down: 1.0 }),
        &filter,
        &mut scratch,
        &mut WorkBudget::unlimited(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(loc_high.region.region, upper.0);

    // Midpoint Y=2.0 is equidistant to both floors; hint selects upper.
    let loc_hint = nearest_point(
        &mesh,
        &NearestQuery::new(NavPoint::Three(Vec3::new(5.0, 2.0, 5.0)), NavExtent::uniform(3.0)).with_hint(upper),
        &filter,
        &mut scratch,
        &mut WorkBudget::unlimited(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(loc_hint.region.region, upper.0);

    // Without hint, lowest region_id breaks the tie.
    let loc_tie = nearest_point(
        &mesh,
        &NearestQuery::new(NavPoint::Three(Vec3::new(5.0, 2.0, 5.0)), NavExtent::uniform(3.0)),
        &filter,
        &mut scratch,
        &mut WorkBudget::unlimited(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(loc_tie.region.region, lower.0);
}

#[test]
fn bvh_nearest_matches_bruteforce_over_grid_of_regions() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5)).with_quantizer(Quantizer::meters());
    for y in 0..8 {
        for x in 0..8 {
            let x0 = x as f32 * 4.0;
            let y0 = y as f32 * 4.0;
            let area = ((x + y) % 3) as u8;
            b.add_polygon(&fixtures::rect_2d(x0, y0, x0 + 3.0, y0 + 3.0), area).unwrap();
        }
    }
    let mesh = b.build().unwrap();
    let mut scratch = SearchScratch::with_capacity(128, 64).unwrap();
    // Exclude area 2.
    let mut filter = NavFilter::all();
    filter.allowed_areas = !(1u32 << 2);

    for py in -2..34 {
        for px in -2..34 {
            let pt = NavPoint::Two(Vec2::new(px as f32, py as f32));
            let ext = NavExtent::top_down(2.5);
            let q = mesh.quantizer().quantize_point(NavMode::TopDown2D, pt).unwrap();
            let h_ext = mesh.quantizer().quantize_extent_ceil(ext.horizontal).unwrap();
            let got = nearest_point(&mesh, &NearestQuery::new(pt, ext), &filter, &mut scratch, &mut WorkBudget::unlimited()).unwrap();

            // Brute-force reference.
            let mut best: Option<(u128, u32)> = None;
            for r in mesh.regions() {
                if !filter.allows_area(r.area) {
                    continue;
                }
                let verts = mesh.region_vertices(r);
                let c = efeengine_navigation::geometry::projection::closest_point_on_convex_2d(NavMode::TopDown2D, verts, q).unwrap();
                let d2 = efeengine_navigation::geometry::distance::dist_sq_qpoint(NavMode::TopDown2D, c, q);
                if d2 <= (h_ext as u128) * (h_ext as u128) {
                    let better = match best {
                        None => true,
                        Some((bd2, br)) => d2 < bd2 || (d2 == bd2 && r.id < br),
                    };
                    if better {
                        best = Some((d2, r.id));
                    }
                }
            }
            assert_eq!(got.map(|l| l.region.region), best.map(|(_, r)| r), "mismatch at ({px}, {py})");
        }
    }
}

#[test]
fn adana_fixtures_validate_with_expected_counts() {
    let dust2 = fixtures::build_dust2();
    assert_eq!(dust2.region_count(), 23);
    assert_eq!(dust2.transition_count(), 27 * 2);
    assert!(validate_mesh(&dust2).is_ok());

    let assault = fixtures::build_assault();
    assert_eq!(assault.region_count(), 19);
    assert_eq!(assault.transition_count(), 26 * 2);
    assert!(validate_mesh(&assault).is_ok());
}
