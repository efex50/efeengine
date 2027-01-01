//! Tests for WP12 part 1: dynamic obstacles, link switches, immutable overlay snapshots,
//! baseline work-count/hash invariance, A* vs Dijkstra oracle, smoothing safety and path validity.

#[path = "fixtures/graph/mod.rs"]
mod fixtures;

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use efeengine_core::math::{Quat, Vec2, Vec3};
use efeengine_navigation::geometry::predicates::{point_in_convex_ccw_plane, segments_intersect_closed_i64};
use efeengine_navigation::graph::overlay::{effective_area_cost_q8, effective_transition_cost};
use efeengine_navigation::{
    AREA_COST_ONE_Q8, ActionKind, AgentProfile, FilterId, LinkDirection, LinkSpec, MapId, NavConfig, NavExtent, NavFilter, NavGraphBuilder,
    NavMesh, NavMode, NavOverlay, NavPath, NavPoint, NavSearch, Navigation, NearestQuery, Obstacle, ObstacleEffect, ObstacleShape,
    PartialReason, PathQuery, PathValidity, PublishBatch, PublishOp, PublishTarget, Quantizer, RegionId, RegionKind, RequestStatus,
    SearchProgress, SearchScratch, TransitionKind, TransitionSpec, WorkBudget,
};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn usize(&mut self, max_excl: usize) -> usize {
        (self.next() as usize) % max_excl
    }
    fn bool(&mut self, num: u64, den: u64) -> bool {
        (self.next() % den) < num
    }
}

fn path_fingerprint(mesh: NavMesh, start: NavPoint, goal: NavPoint, extent: NavExtent) -> (u64, u64, String) {
    let q = PathQuery::new(MapId::INVALID, start, goal, FilterId::INVALID, extent);
    let mut search = NavSearch::begin(mesh.snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(512, 256).unwrap()).unwrap();
    let mut budget = WorkBudget::unlimited();
    loop {
        if search.advance(&mut budget).unwrap() == SearchProgress::Done {
            break;
        }
    }
    let spent = budget.spent();
    let mut path = NavPath::with_capacity(256, 256, 64);
    let _ = search.finish_into(&mut path).unwrap();
    let mut h = blake3::Hasher::new();
    h.update(&path.graph_cost.to_le_bytes());
    h.update(&(path.points().len() as u64).to_le_bytes());
    for p in path.points() {
        match p.position {
            NavPoint::Two(v) => {
                h.update(&v.x.to_bits().to_le_bytes());
                h.update(&v.y.to_bits().to_le_bytes());
            }
            NavPoint::Three(v) => {
                h.update(&v.x.to_bits().to_le_bytes());
                h.update(&v.y.to_bits().to_le_bytes());
                h.update(&v.z.to_bits().to_le_bytes());
            }
        }
        h.update(&[p.area]);
    }
    for r in path.corridor() {
        h.update(&r.region.to_le_bytes());
    }
    (spent, path.graph_cost, h.finalize().to_hex().to_string())
}

fn run_nav_to_done(nav: &mut Navigation, req: efeengine_navigation::RequestId) -> RequestStatus {
    for _ in 0..500 {
        nav.advance_tick();
        let st = nav.status(req).unwrap();
        if st.is_terminal() {
            return st;
        }
    }
    panic!("request did not finish in 500 ticks");
}

fn make_two_lane_2d() -> NavMesh {
    // Two parallel corridors joining start (region 0) and goal (region 5):
    // north lane: 0 -> 1 -> 2 -> 5
    // south lane: 0 -> 3 -> 4 -> 5
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.4)).with_quantizer(Quantizer::meters());
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 12.0), 0).unwrap(); // 0: west
    b.add_polygon(&fixtures::rect_2d(4.0, 8.0, 10.0, 12.0), 0).unwrap(); // 1: north-a
    b.add_polygon(&fixtures::rect_2d(10.0, 8.0, 16.0, 12.0), 0).unwrap(); // 2: north-b
    b.add_polygon(&fixtures::rect_2d(4.0, 0.0, 10.0, 4.0), 0).unwrap(); // 3: south-a
    b.add_polygon(&fixtures::rect_2d(10.0, 0.0, 16.0, 4.0), 0).unwrap(); // 4: south-b
    b.add_polygon(&fixtures::rect_2d(16.0, 0.0, 20.0, 12.0), 0).unwrap(); // 5: east
    b.connect_shared_edges().unwrap();
    b.build().unwrap()
}

fn make_stacked_3d() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default()).with_quantizer(Quantizer::meters());
    b.add_polygon(&fixtures::rect_3d(0.0, 0.0, 10.0, 10.0, 0.0), 0).unwrap(); // 0: floor y=0
    b.add_polygon(&fixtures::rect_3d(0.0, 0.0, 10.0, 10.0, 4.0), 0).unwrap(); // 1: floor y=4
    b.add_link(LinkSpec {
        id: 100,
        from: NavPoint::Three(Vec3::new(9.0, 0.0, 5.0)),
        to: NavPoint::Three(Vec3::new(9.0, 4.0, 5.0)),
        snap_extent: NavExtent::uniform(0.5),
        direction: LinkDirection::Both,
        kind: ActionKind::Ladder,
        required_capabilities: 0,
        area: 0,
        traversal_cost: 500,
        user_tag: 1,
        enabled: true,
        initial_velocity: None,
        duration_ticks: 20,
    })
    .unwrap();
    b.build().unwrap()
}

#[test]
fn no_obstacle_work_counts_and_hashes_match_baseline() {
    let hole2 = path_fingerprint(
        fixtures::build_room_with_hole_2d(),
        NavPoint::Two(Vec2::new(2.0, 2.0)),
        NavPoint::Two(Vec2::new(18.0, 18.0)),
        NavExtent::top_down(1.0),
    );
    let dust2 = path_fingerprint(
        fixtures::build_dust2(),
        NavPoint::Three(Vec3::from_array(fixtures::DUST2_WAYPOINTS[3])),
        NavPoint::Three(Vec3::from_array(fixtures::DUST2_WAYPOINTS[9])),
        NavExtent::uniform(0.25),
    );
    let assault = path_fingerprint(
        fixtures::build_assault(),
        NavPoint::Three(Vec3::from_array(fixtures::ASSAULT_WAYPOINTS[0])),
        NavPoint::Three(Vec3::from_array(fixtures::ASSAULT_WAYPOINTS[fixtures::ASSAULT_WAYPOINTS.len() - 1])),
        NavExtent::uniform(0.25),
    );
    // Exact values captured before WP12 part 1 changes.
    assert_eq!(hole2, (57, 13_399_040, "791b402f9e584666418a54057db7d78a5c11688d47ea8293771c380f10e7b779".into()));
    assert_eq!(dust2, (61, 29_273_600, "11bd533f62f1133f1a36a72ee5aed05409bdc92dc8be290f4ac4c8b9dcfecd74".into()));
    assert_eq!(assault, (52, 21_146_368, "2a0e5ddc07281b34c01bad813492939797ee5d419edd478bb21471713d939d5a".into()));
}

#[test]
fn validation_rejects_bad_shapes_effects_dimensions_and_limits() {
    let mut nav = Navigation::new(NavConfig { max_obstacles: 2, ..Default::default() });
    let m2 = nav.insert_map("m2", make_two_lane_2d()).unwrap();
    let m3 = nav.insert_map("m3", make_stacked_3d()).unwrap();

    // Dimension mismatches
    let d3 = Obstacle {
        shape: ObstacleShape::Cylinder3 { base: Vec3::ZERO, radius: 1.0, height: 1.0 },
        clearance: 0.0,
        effect: ObstacleEffect::Block,
        owner: 1,
        carve: false,
    };
    let d2 = Obstacle {
        shape: ObstacleShape::Disc2 { center: Vec2::ZERO, radius: 1.0 },
        clearance: 0.0,
        effect: ObstacleEffect::Block,
        owner: 1,
        carve: false,
    };
    assert_eq!(nav.add_obstacle(m2, d3), Err(efeengine_navigation::NavError::WrongDimension));
    assert_eq!(nav.add_obstacle(m3, d2), Err(efeengine_navigation::NavError::WrongDimension));

    // NaN / Inf / negative sizes / bad clearance / zero quat / CostQ8 < 256
    for bad in [
        Obstacle {
            shape: ObstacleShape::Disc2 { center: Vec2::new(f32::NAN, 0.0), radius: 1.0 },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 0,
            carve: false,
        },
        Obstacle {
            shape: ObstacleShape::Disc2 { center: Vec2::ZERO, radius: -0.1 },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 0,
            carve: false,
        },
        Obstacle {
            shape: ObstacleShape::Box2 { center: Vec2::ZERO, half: Vec2::new(1.0, -1.0), angle: 0.0 },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 0,
            carve: false,
        },
        Obstacle {
            shape: ObstacleShape::Box2 { center: Vec2::ZERO, half: Vec2::ONE, angle: f32::INFINITY },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 0,
            carve: false,
        },
        Obstacle {
            shape: ObstacleShape::Disc2 { center: Vec2::ZERO, radius: 1.0 },
            clearance: -0.01,
            effect: ObstacleEffect::Block,
            owner: 0,
            carve: false,
        },
        Obstacle {
            shape: ObstacleShape::Disc2 { center: Vec2::ZERO, radius: 1.0 },
            clearance: f32::NAN,
            effect: ObstacleEffect::Block,
            owner: 0,
            carve: false,
        },
        Obstacle {
            shape: ObstacleShape::Disc2 { center: Vec2::ZERO, radius: 1.0 },
            clearance: 0.0,
            effect: ObstacleEffect::CostQ8(255),
            owner: 0,
            carve: false,
        },
    ] {
        assert_eq!(nav.add_obstacle(m2, bad), Err(efeengine_navigation::NavError::InvalidArgument));
    }
    for bad3 in [
        Obstacle {
            shape: ObstacleShape::Cylinder3 { base: Vec3::ZERO, radius: 1.0, height: -1.0 },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 0,
            carve: false,
        },
        Obstacle {
            shape: ObstacleShape::Box3 { center: Vec3::ZERO, half: Vec3::ONE, rotation: Quat::from_xyzw(0.0, 0.0, 0.0, 0.0) },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 0,
            carve: false,
        },
    ] {
        assert_eq!(nav.add_obstacle(m3, bad3), Err(efeengine_navigation::NavError::InvalidArgument));
    }

    // CostQ8(256) is valid, and touching nothing is valid.
    let o1 = nav
        .add_obstacle(
            m2,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(500.0, 500.0), radius: 1.0 },
                clearance: 0.0,
                effect: ObstacleEffect::CostQ8(AREA_COST_ONE_Q8),
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    let o2 = nav.add_obstacle(m2, d2).unwrap();
    assert_eq!(nav.obstacle_count(), 2);
    assert_eq!(nav.add_obstacle(m2, d2), Err(efeengine_navigation::NavError::Limit));

    // Removal frees slot and bumps generation so old handle returns InvalidHandle.
    nav.remove_obstacle(o1).unwrap();
    assert_eq!(nav.remove_obstacle(o1), Err(efeengine_navigation::NavError::InvalidHandle));
    assert_eq!(nav.obstacle(o1), Err(efeengine_navigation::NavError::InvalidHandle));
    let o3 = nav.add_obstacle(m2, d2).unwrap();
    assert_ne!(o1, o3);
    assert_eq!(nav.obstacle(o1), Err(efeengine_navigation::NavError::InvalidHandle));
    assert!(nav.obstacle(o2).is_ok());
    assert!(nav.obstacle(o3).is_ok());
}

#[test]
fn all_four_shapes_edge_touch_overlap_move_and_3d_vertical_interval() {
    let mut nav = Navigation::new(NavConfig::default());
    let m2 = nav.insert_map("m2", make_two_lane_2d()).unwrap();
    let m3 = nav.insert_map("m3", make_stacked_3d()).unwrap();

    // Disc2 exact tangent touch at x = 4.0 (region 1 starts at x=4.0, y in [8, 12]): center (2, 10), r=2 -> touches!
    let disc = nav
        .add_obstacle(
            m2,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(2.0, 10.0), radius: 2.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    nav.publish_pending();
    let snap = nav.snapshot(m2).unwrap();
    let ov = snap.overlay().unwrap();
    assert!(ov.is_region_blocked(1), "exact tangent disc must touch region 1");
    assert!(!ov.is_region_blocked(3), "south region 3 stays open");

    // Move disc 1 quantum west (2/1024 away from region 1's left edge x=4.0): must stop touching region 1.
    nav.move_obstacle(disc, ObstacleShape::Disc2 { center: Vec2::new(2.0 - 2.0 / 1024.0, 10.0), radius: 2.0 }).unwrap();
    nav.publish_pending();
    assert!(!nav.snapshot(m2).unwrap().overlay().unwrap().is_region_blocked(1));

    // Overlap two blocking obstacles on region 3; removing one keeps it blocked; removing both frees it.
    let box_a = nav
        .add_obstacle(
            m2,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(7.0, 2.0), half: Vec2::new(1.0, 1.0), angle: 0.4 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    let box_b = nav
        .add_obstacle(
            m2,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(7.0, 2.0), half: Vec2::new(0.5, 0.5), angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    nav.publish_pending();
    assert!(nav.snapshot(m2).unwrap().overlay().unwrap().is_region_blocked(3));
    nav.remove_obstacle(box_a).unwrap();
    nav.publish_pending();
    assert!(nav.snapshot(m2).unwrap().overlay().unwrap().is_region_blocked(3));
    nav.remove_obstacle(box_b).unwrap();
    nav.publish_pending();
    assert!(!nav.snapshot(m2).unwrap().overlay().unwrap().is_region_blocked(3));

    // Overlap two CostQ8 obstacles on region 4 (512 and 768); remove 768 -> drops to 512; remove 512 -> 256.
    let c1 = nav
        .add_obstacle(
            m2,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(13.0, 2.0), radius: 0.5 },
                clearance: 0.0,
                effect: ObstacleEffect::CostQ8(512),
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    let c2 = nav
        .add_obstacle(
            m2,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(13.0, 2.0), radius: 0.5 },
                clearance: 0.0,
                effect: ObstacleEffect::CostQ8(768),
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    nav.publish_pending();
    assert_eq!(nav.snapshot(m2).unwrap().overlay().unwrap().region_cost_q8(4), 768);
    nav.remove_obstacle(c2).unwrap();
    nav.publish_pending();
    assert_eq!(nav.snapshot(m2).unwrap().overlay().unwrap().region_cost_q8(4), 512);
    nav.remove_obstacle(c1).unwrap();
    nav.publish_pending();
    assert_eq!(nav.snapshot(m2).unwrap().overlay().unwrap().region_cost_q8(4), 256);

    // Cylinder3 on lower floor (y = 0..2) blocks region 0 only, NOT region 1 at y = 4.
    let cyl = nav
        .add_obstacle(
            m3,
            Obstacle {
                shape: ObstacleShape::Cylinder3 { base: Vec3::new(3.0, 0.0, 5.0), radius: 1.0, height: 2.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 2,
                carve: false,
            },
        )
        .unwrap();
    nav.publish_pending();
    let ov3 = nav.snapshot(m3).unwrap().overlay().unwrap().clone();
    assert!(ov3.is_region_blocked(0));
    assert!(!ov3.is_region_blocked(1));

    // Box3 floating above lower floor headroom (y = 2.5..3.5, agent height = 1.8) blocks neither floor!
    let beam = nav
        .add_obstacle(
            m3,
            Obstacle {
                shape: ObstacleShape::Box3 {
                    center: Vec3::new(3.0, 3.0, 5.0),
                    half: Vec3::new(1.0, 0.5, 1.0),
                    rotation: Quat::from_rotation_y(0.5),
                },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 2,
                carve: false,
            },
        )
        .unwrap();
    nav.remove_obstacle(cyl).unwrap();
    nav.publish_pending();
    assert!(nav.snapshot(m3).unwrap().overlay().is_none());

    // Lower the rotated Box3 onto floor 1 (y = 4.5).
    nav.move_obstacle(
        beam,
        ObstacleShape::Box3 { center: Vec3::new(3.0, 4.5, 5.0), half: Vec3::new(1.0, 0.5, 1.0), rotation: Quat::from_rotation_y(0.5) },
    )
    .unwrap();
    nav.publish_pending();
    let ov3 = nav.snapshot(m3).unwrap().overlay().unwrap().clone();
    assert!(!ov3.is_region_blocked(0));
    assert!(ov3.is_region_blocked(1));
}

#[test]
fn link_crossing_map_replace_map_remove_and_scene_unload() {
    let build_linked = |enabled: bool| {
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.4)).with_quantizer(Quantizer::meters());
        let l = b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 4.0), 0).unwrap();
        let r = b.add_polygon(&fixtures::rect_2d(10.0, 0.0, 14.0, 4.0), 0).unwrap();
        b.connect_both(
            l,
            r,
            TransitionSpec::Link {
                kind: ActionKind::Door,
                takeoff: NavPoint::Two(Vec2::new(4.0, 2.0)),
                landing: NavPoint::Two(Vec2::new(10.0, 2.0)),
                area: 0,
                traversal_cost: 500,
                required_capabilities: 0,
                link_id: 42,
                initial_velocity: None,
                duration_ticks: 10,
                user_tag: 7,
                enabled,
            },
        )
        .unwrap();
        b.build().unwrap()
    };

    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map_for_scene("door_room", build_linked(false), 9).unwrap();

    // link_id == 0 and unknown link_id return errors.
    assert_eq!(nav.set_link_enabled(map, 0, true), Err(efeengine_navigation::NavError::InvalidArgument));
    assert_eq!(nav.set_link_enabled(map, 999, true), Err(efeengine_navigation::NavError::InvalidArgument));

    // Baked disabled -> enable via switch returns 2 (bidirectional).
    assert_eq!(nav.set_link_enabled(map, 42, true), Ok(2));
    nav.publish_pending();
    let req = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(2.0, 2.0)),
            NavPoint::Two(Vec2::new(12.0, 2.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ))
        .unwrap();
    assert_eq!(run_nav_to_done(&mut nav, req), RequestStatus::Complete);
    nav.release(req).unwrap();

    // Drop obstacle right in the middle of the gap (x=7, y=2): touches neither polygon, only the link line!
    let mid_obs = nav
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(7.0, 2.0), radius: 0.5 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    nav.publish_pending();
    let req2 = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(2.0, 2.0)),
            NavPoint::Two(Vec2::new(12.0, 2.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ))
        .unwrap();
    assert_eq!(run_nav_to_done(&mut nav, req2), RequestStatus::NoPath);
    nav.release(req2).unwrap();

    // Replace map (immediate, queue_replace_map, and PublishBatch): obstacle and switch MUST persist!
    nav.replace_map(map, build_linked(false)).unwrap();
    let ov = nav.snapshot(map).unwrap().overlay().unwrap().clone();
    assert!(ov.is_transition_blocked(0) && ov.is_transition_blocked(1));

    nav.queue_replace_map(map, build_linked(false)).unwrap();
    nav.publish_pending();
    let ov = nav.snapshot(map).unwrap().overlay().unwrap().clone();
    assert!(ov.is_transition_blocked(0) && ov.is_transition_blocked(1));

    let mut batch = PublishBatch::new();
    batch.push(PublishOp::new(PublishTarget::ReplaceMap { map, expected_scene_id: Some(9) }, build_linked(false), 2));
    nav.queue_publish_batch(batch);
    nav.publish_pending();
    let ov = nav.snapshot(map).unwrap().overlay().unwrap().clone();
    assert!(ov.is_transition_blocked(0) && ov.is_transition_blocked(1));

    // Remove obstacle -> switch 42=true persists across replacements so path works again!
    nav.remove_obstacle(mid_obs).unwrap();
    nav.publish_pending();
    let req3 = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(2.0, 2.0)),
            NavPoint::Two(Vec2::new(12.0, 2.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ))
        .unwrap();
    assert_eq!(run_nav_to_done(&mut nav, req3), RequestStatus::Complete);
    nav.release(req3).unwrap();

    // Add obstacle and unload scene -> obstacle handle becomes invalid.
    let scene_obs = nav
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(7.0, 2.0), radius: 0.5 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    nav.handle_scene_unloaded(9);
    assert_eq!(nav.obstacle_count(), 0);
    assert_eq!(nav.obstacle(scene_obs), Err(efeengine_navigation::NavError::InvalidHandle));
    assert_eq!(nav.remove_obstacle(scene_obs), Err(efeengine_navigation::NavError::InvalidHandle));
}

#[test]
fn inflight_search_sees_start_snapshot_and_path_validity_reports_blocked() {
    let mut nav = Navigation::new(NavConfig { work_per_tick: 2, work_per_request_turn: 2, concurrent_searches: 2, ..Default::default() });
    let map = nav.insert_map("lanes", make_two_lane_2d()).unwrap();

    // Start a slow search from west (2, 10) to east (18, 10) — prefers north lane (regions 0 -> 1 -> 2 -> 5).
    let req = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(2.0, 10.0)),
            NavPoint::Two(Vec2::new(18.0, 10.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ))
        .unwrap();
    nav.advance_tick();
    assert_eq!(nav.status(req).unwrap(), RequestStatus::Running);

    // Drop a blocking box onto north-a (region 1) WHILE the search is running!
    let obs = nav
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(7.0, 10.0), radius: 1.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    // Finish the search; it MUST still reflect its start snapshot (taking north region 1).
    let st = run_nav_to_done(&mut nav, req);
    assert_eq!(st, RequestStatus::Complete);
    let path = nav.path(req).unwrap().clone();
    assert!(path.corridor().iter().any(|r| r.region == 1), "in-flight search must see its start snapshot");
    // PathValidity must report Blocked (NOT Stale!) once overlay published.
    assert_eq!(nav.validate_path(&path, 0), PathValidity::Blocked);
    assert_ne!(nav.validate_path(&path, 0), PathValidity::Stale);

    // Obstacle behind cursor does NOT invalidate rest of path!
    nav.remove_obstacle(obs).unwrap();
    nav.publish_pending();
    assert_eq!(nav.validate_path(&path, 0), PathValidity::Valid);

    // Block region 0 (behind the agent when cursor is past region 0).
    let behind_obs = nav
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(2.0, 10.0), radius: 0.5 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    nav.publish_pending();
    let last_cursor = path.points().len() - 1;
    // At cursor 0 the agent stands in region 0 and may leave it, exactly as a new search would.
    assert_eq!(nav.validate_path(&path, 0), PathValidity::Valid);
    assert_eq!(nav.validate_path(&path, last_cursor), PathValidity::Valid);
    nav.remove_obstacle(behind_obs).unwrap();
    nav.publish_pending();
    assert_eq!(nav.validate_path(&path, 0), PathValidity::Valid);

    // New search while north lane is blocked routes via south lane (3, 4).
    let _north_block = nav
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(7.0, 10.0), radius: 1.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    nav.publish_pending();
    let req2 = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(2.0, 10.0)),
            NavPoint::Two(Vec2::new(18.0, 10.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ))
        .unwrap();
    assert_eq!(run_nav_to_done(&mut nav, req2), RequestStatus::Complete);
    let path2 = nav.path(req2).unwrap();
    assert!(path2.corridor().iter().all(|r| r.region != 1));
    assert!(path2.corridor().iter().any(|r| r.region == 3));
}

#[test]
fn blocked_start_goal_nearest_and_funnel_does_not_cut_blocked_region() {
    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map("lanes", make_two_lane_2d()).unwrap();
    // Block region 1 (north-a).
    nav.add_obstacle(
        map,
        Obstacle {
            shape: ObstacleShape::Disc2 { center: Vec2::new(7.0, 10.0), radius: 0.5 },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 1,
            carve: false,
        },
    )
    .unwrap();
    nav.publish_pending();

    // `nearest` skips blocked region 1 by default, returns it with include_blocked(true).
    let p_in_blocked = NavPoint::Two(Vec2::new(7.0, 10.0));
    let skipped = nav.nearest(map, p_in_blocked, NavExtent::top_down(1.0), FilterId::INVALID, &mut WorkBudget::unlimited()).unwrap();
    assert!(skipped.is_none());
    let included = nav
        .nearest_query(
            map,
            NearestQuery::new(p_in_blocked, NavExtent::top_down(1.0)).with_include_blocked(true),
            FilterId::INVALID,
            &mut WorkBudget::unlimited(),
        )
        .unwrap();
    assert_eq!(included.unwrap().region.region, 1);

    // Agent starting inside blocked region 1 MAY leave it!
    let leave_req = nav
        .request_path(PathQuery::new(map, p_in_blocked, NavPoint::Two(Vec2::new(18.0, 10.0)), FilterId::INVALID, NavExtent::top_down(1.0)))
        .unwrap();
    assert_eq!(run_nav_to_done(&mut nav, leave_req), RequestStatus::Complete);
    let leave_path = nav.path(leave_req).unwrap();
    assert_eq!(leave_path.corridor()[0].region, 1);
    assert!(leave_path.corridor()[1..].iter().all(|r| r.region != 1));

    // Goal inside blocked region 1: NoPath when allow_partial=false, Partial(Unreachable) when true!
    let mut g_blocked = PathQuery::new(map, NavPoint::Two(Vec2::new(2.0, 2.0)), p_in_blocked, FilterId::INVALID, NavExtent::top_down(1.0));
    let r_no = nav.request_path(g_blocked).unwrap();
    assert_eq!(run_nav_to_done(&mut nav, r_no), RequestStatus::NoPath);
    g_blocked.allow_partial = true;
    let r_part = nav.request_path(g_blocked).unwrap();
    assert_eq!(run_nav_to_done(&mut nav, r_part), RequestStatus::Partial(PartialReason::Unreachable));

    // Funnel smoothing must never cut through blocked region 1 on a 2D mesh.
    let mesh = nav.snapshot(map).unwrap().mesh().clone();
    let r1_verts = mesh.region_vertices(&mesh.regions()[1]);
    let q = mesh.quantizer();
    let q_req = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(2.0, 10.0)),
            NavPoint::Two(Vec2::new(18.0, 10.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ))
        .unwrap();
    assert_eq!(run_nav_to_done(&mut nav, q_req), RequestStatus::Complete);
    let pts = nav.path(q_req).unwrap().points();
    for seg in pts.windows(2) {
        let a = q.quantize_point(NavMode::TopDown2D, seg[0].position).unwrap();
        let b = q.quantize_point(NavMode::TopDown2D, seg[1].position).unwrap();
        assert!(!point_in_convex_ccw_plane(NavMode::TopDown2D, r1_verts, a) || seg[0].position == NavPoint::Two(Vec2::new(2.0, 10.0)));
        assert!(!point_in_convex_ccw_plane(NavMode::TopDown2D, r1_verts, b));
        let ap = a.plane(NavMode::TopDown2D);
        let bp = b.plane(NavMode::TopDown2D);
        for i in 0..r1_verts.len() {
            let v0 = r1_verts[i].plane(NavMode::TopDown2D);
            let v1 = r1_verts[(i + 1) % r1_verts.len()].plane(NavMode::TopDown2D);
            assert!(
                !segments_intersect_closed_i64(
                    (ap.0 as i64, ap.1 as i64),
                    (bp.0 as i64, bp.1 as i64),
                    (v0.0 as i64, v0.1 as i64),
                    (v1.0 as i64, v1.1 as i64)
                ),
                "smoothed segment {a:?}->{b:?} intersected blocked region edge {v0:?}->{v1:?}"
            );
        }
    }
}

fn dijkstra_cost(mesh: &NavMesh, overlay: Option<&NavOverlay>, filter: &NavFilter, start_r: u32, goal_r: u32) -> Option<u64> {
    use efeengine_navigation::geometry::distance::dist_ceil_doubled;
    let mode = mesh.mode();
    let start_pos = mesh.region_vertices(&mesh.regions()[start_r as usize])[0].to_doubled();
    let goal_pos = mesh.region_vertices(&mesh.regions()[goal_r as usize])[0].to_doubled();
    if overlay.is_some_and(|ov| ov.is_region_blocked(goal_r)) {
        return None;
    }
    let start_key = mesh.transition_count();
    let goal_key = mesh.transition_count() + 1;
    let mut dist = vec![u64::MAX; mesh.transition_count() + 2];
    let mut heap: BinaryHeap<Reverse<(u64, usize, u32, efeengine_navigation::Q2Point)>> = BinaryHeap::new();
    dist[start_key] = 0;
    heap.push(Reverse((0, start_key, start_r, start_pos)));
    while let Some(Reverse((g, key, rid, entry))) = heap.pop() {
        if g != dist[key] {
            continue;
        }
        if key == goal_key {
            return Some(g);
        }
        let r = &mesh.regions()[rid as usize];
        let eff_w = effective_area_cost_q8(filter.area_cost(r.area), overlay.map_or(256, |ov| ov.region_cost_q8(rid))).unwrap();
        if rid == goal_r {
            let step = if entry == goal_pos { 0 } else { dist_ceil_doubled(mode, entry, goal_pos).unwrap() * eff_w };
            let ng = g + step;
            if ng < dist[goal_key] {
                dist[goal_key] = ng;
                heap.push(Reverse((ng, goal_key, rid, goal_pos)));
            }
        }
        for t in mesh.region_transitions(r) {
            let to_area = mesh.regions()[t.to as usize].area;
            if !filter.allows_transition_with_overlay(t, to_area, overlay) {
                continue;
            }
            let inside = if entry == t.exit_point { 0 } else { dist_ceil_doubled(mode, entry, t.exit_point).unwrap() * eff_w };
            let t_cost = effective_transition_cost(t.traversal_cost, overlay.map_or(256, |ov| ov.transition_cost_q8(t.id))).unwrap();
            let ng = g + inside + t_cost;
            let nk = t.id as usize;
            if ng < dist[nk] {
                dist[nk] = ng;
                heap.push(Reverse((ng, nk, t.to, t.arrival_point)));
            }
        }
    }
    None
}

#[test]
fn random_200_graphs_with_obstacles_match_plain_dijkstra() {
    let mut rng = Rng(0x2027_0101_BEEF_CAFE);
    let mut compared = 0usize;
    let mut reachable = 0usize;

    for seed in 0..220 {
        let n = 6 + rng.usize(10);
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.3)).with_quantizer(Quantizer::meters());
        let mut coords = Vec::with_capacity(n);
        for i in 0..n {
            let x = (i as f32) * 3.0 + (rng.usize(2) as f32);
            let y = (rng.usize(12) as f32) * 2.0;
            coords.push(Vec2::new(x, y));
            let area = (rng.usize(3)) as u8;
            b.add_waypoint(NavPoint::Two(Vec2::new(x, y)), area).unwrap();
        }
        let mut next_link_id = 1u64;
        for i in 0..n {
            for j in (i + 1)..n {
                if rng.bool(1, 3) {
                    if rng.bool(1, 4) {
                        let lid = next_link_id;
                        next_link_id += 1;
                        b.connect_both(
                            RegionId(i as u32),
                            RegionId(j as u32),
                            TransitionSpec::Link {
                                kind: ActionKind::Door,
                                takeoff: NavPoint::Two(coords[i]),
                                landing: NavPoint::Two(coords[j]),
                                area: 0,
                                traversal_cost: (rng.usize(2000) as u64) * 100,
                                required_capabilities: 0,
                                link_id: lid,
                                initial_velocity: None,
                                duration_ticks: 10,
                                user_tag: 0,
                                enabled: rng.bool(3, 4),
                            },
                        )
                        .unwrap();
                    } else {
                        b.connect_both(RegionId(i as u32), RegionId(j as u32), TransitionSpec::waypoint_edge()).unwrap();
                    }
                }
            }
        }
        let mesh = b.build().unwrap();
        let mut nav = Navigation::new(NavConfig::default());
        let map = nav.insert_map("g", mesh).unwrap();

        let obs_count = 1 + rng.usize(6);
        for _ in 0..obs_count {
            let target = rng.usize(n);
            let effect = if rng.bool(1, 2) { ObstacleEffect::Block } else { ObstacleEffect::CostQ8(256 + (rng.usize(4) as u16) * 128) };
            let _ = nav.add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Disc2 { center: coords[target], radius: 0.4 },
                    clearance: 0.0,
                    effect,
                    owner: 1,
                    carve: false,
                },
            );
        }
        if next_link_id > 1 {
            let lid = 1 + rng.usize((next_link_id - 1) as usize) as u64;
            let _ = nav.set_link_enabled(map, lid, rng.bool(1, 2));
        }
        nav.publish_pending();

        let snap = nav.snapshot(map).unwrap();
        let start_r = rng.usize(n) as u32;
        let goal_r = ((start_r as usize + 1 + rng.usize(n - 1)) % n) as u32;
        let filter = NavFilter::all();
        let oracle = dijkstra_cost(snap.mesh(), snap.overlay(), &filter, start_r, goal_r);

        let q = PathQuery::new(
            map,
            NavPoint::Two(coords[start_r as usize]),
            NavPoint::Two(coords[goal_r as usize]),
            FilterId::INVALID,
            NavExtent::top_down(0.1),
        );
        let mut search = NavSearch::begin(snap.clone(), q, filter, SearchScratch::with_capacity(512, 256).unwrap()).unwrap();
        let mut budget = WorkBudget::unlimited();
        let astar_res = loop {
            match search.advance(&mut budget) {
                Ok(SearchProgress::Done) => {
                    let mut path = NavPath::with_capacity(256, 256, 64);
                    let _ = search.finish_into(&mut path).unwrap();
                    break Some(path.graph_cost);
                }
                Ok(SearchProgress::Pending) => {}
                Err(_) => break None,
            }
        };
        assert_eq!(astar_res, oracle, "seed {seed}: A* cost {astar_res:?} != Dijkstra oracle {oracle:?}");
        if oracle.is_some() {
            reachable += 1;
        }
        compared += 1;
    }
    assert!(compared >= 200 && reachable > 20, "compared={compared} reachable={reachable}");
}

#[test]
fn unused_links_and_waypoint_edges_checked() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.4)).with_quantizer(Quantizer::meters());
    let w0 = b.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
    let w1 = b.add_waypoint(NavPoint::Two(Vec2::new(10.0, 0.0)), 0).unwrap();
    b.connect_both(w0, w1, TransitionSpec::waypoint_edge()).unwrap();
    let mesh = b.build().unwrap();
    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map("wp", mesh).unwrap();
    // Place obstacle between w0 and w1 crossing the straight edge.
    nav.add_obstacle(
        map,
        Obstacle {
            shape: ObstacleShape::Disc2 { center: Vec2::new(5.0, 0.0), radius: 0.5 },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 0,
            carve: false,
        },
    )
    .unwrap();
    nav.publish_pending();
    let req = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(0.0, 0.0)),
            NavPoint::Two(Vec2::new(10.0, 0.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ))
        .unwrap();
    assert_eq!(run_nav_to_done(&mut nav, req), RequestStatus::NoPath);
}

#[test]
fn link_transition_check_sanity() {
    let mesh = make_stacked_3d();
    assert!(mesh.transitions().iter().any(|t| t.kind == TransitionKind::Link));
    assert!(mesh.regions().iter().any(|r| r.kind == RegionKind::ConvexPolygon));
}

#[test]
fn link_switch_validity_ahead_vs_behind_and_queue_remove_map_and_box2_edge() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    let l = b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 4.0), 0).unwrap();
    let r = b.add_polygon(&fixtures::rect_2d(6.0, 0.0, 10.0, 4.0), 0).unwrap();
    b.connect_both(
        l,
        r,
        TransitionSpec::Link {
            kind: ActionKind::Door,
            takeoff: NavPoint::Two(Vec2::new(4.0, 2.0)),
            landing: NavPoint::Two(Vec2::new(6.0, 2.0)),
            area: 0,
            traversal_cost: 500,
            required_capabilities: 0,
            link_id: 7,
            initial_velocity: None,
            duration_ticks: 10,
            user_tag: 0,
            enabled: true,
        },
    )
    .unwrap();
    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map("door", b.build().unwrap()).unwrap();
    let req = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(1.0, 2.0)),
            NavPoint::Two(Vec2::new(9.0, 2.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ))
        .unwrap();
    assert_eq!(run_nav_to_done(&mut nav, req), RequestStatus::Complete);
    let path = nav.path(req).unwrap().clone();
    // Disable link 7 -> Blocked ahead of cursor 0/1, Valid after the door action (cursor >= 2).
    assert_eq!(nav.set_link_enabled(map, 7, false), Ok(2));
    nav.publish_pending();
    assert_eq!(nav.validate_path(&path, 0), PathValidity::Blocked);
    let action_pt_idx = path.points().iter().position(|pt| pt.action.is_some()).unwrap();
    assert_eq!(nav.validate_path(&path, action_pt_idx), PathValidity::Blocked);
    assert_eq!(nav.validate_path(&path, action_pt_idx + 1), PathValidity::Valid);

    // Box2 exact touch at x = 4.0 vs 2 quanta away.
    let bx = nav
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(5.0, 2.0), half: Vec2::new(1.0, 0.5), angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    nav.publish_pending();
    assert!(nav.snapshot(map).unwrap().overlay().unwrap().is_region_blocked(0));
    nav.move_obstacle(bx, ObstacleShape::Box2 { center: Vec2::new(5.0 + 2.0 / 1024.0, 2.0), half: Vec2::new(1.0, 0.5), angle: 0.0 })
        .unwrap();
    nav.publish_pending();
    assert!(!nav.snapshot(map).unwrap().overlay().unwrap().is_region_blocked(0));

    // queue_remove_map invalidates handles once publish_pending runs.
    nav.queue_remove_map(map).unwrap();
    nav.publish_pending();
    assert_eq!(nav.obstacle(bx), Err(efeengine_navigation::NavError::InvalidHandle));
}

#[test]
fn funnel_skipped_middle_region_blocked_reports_blocked_in_validate_path() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 10.0, 4.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(10.0, 0.0, 20.0, 4.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(20.0, 0.0, 30.0, 4.0), 0).unwrap();
    b.connect_shared_edges().unwrap();
    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map("corr", b.build().unwrap()).unwrap();
    let req = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(2.0, 2.0)),
            NavPoint::Two(Vec2::new(28.0, 2.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ))
        .unwrap();
    assert_eq!(run_nav_to_done(&mut nav, req), RequestStatus::Complete);
    let path = nav.path(req).unwrap().clone();
    assert_eq!(path.points().len(), 2, "straight corridor should funnel to 2 points");
    assert_eq!(path.corridor().len(), 3);
    nav.add_obstacle(
        map,
        Obstacle {
            shape: ObstacleShape::Disc2 { center: Vec2::new(15.0, 2.0), radius: 0.5 },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 1,
            carve: false,
        },
    )
    .unwrap();
    nav.publish_pending();
    assert_eq!(nav.validate_path(&path, 1), PathValidity::Blocked);
}
