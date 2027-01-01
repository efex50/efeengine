//! Tests for WP12 part 1: dynamic obstacles, link switches, immutable overlay snapshots,
//! baseline work-count/hash invariance, A* vs Dijkstra oracle, smoothing safety and path validity.
#[path = "obstacles/dijkstra_and_links.rs"]
mod dijkstra_and_links;
#[path = "obstacles/support.rs"]
mod support;
use support::*;

use efeengine_core::math::{Quat, Vec2, Vec3};
use efeengine_navigation::{
    AREA_COST_ONE_Q8, ActionKind, AgentProfile, FilterId, NavConfig, NavExtent, NavGraphBuilder, NavMode, NavPoint, Navigation, Obstacle,
    ObstacleEffect, ObstacleShape, PathQuery, PathValidity, PublishBatch, PublishOp, PublishTarget, Quantizer, RequestStatus,
    TransitionSpec,
};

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
