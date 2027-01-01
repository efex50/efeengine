//! Blocked-endpoint, Dijkstra oracle, link switch and funnel-skip tests for obstacles.
use super::support::*;

use efeengine_core::math::Vec2;
use efeengine_navigation::geometry::predicates::{point_in_convex_ccw_plane, segments_intersect_closed_i64};
use efeengine_navigation::graph::overlay::{effective_area_cost_q8, effective_transition_cost};
use efeengine_navigation::{
    ActionKind, AgentProfile, FilterId, NavConfig, NavExtent, NavFilter, NavGraphBuilder, NavMesh, NavMode, NavOverlay, NavPath, NavPoint,
    NavSearch, Navigation, NearestQuery, Obstacle, ObstacleEffect, ObstacleShape, PartialReason, PathQuery, PathValidity, Quantizer,
    RegionId, RegionKind, RequestStatus, SearchProgress, SearchScratch, TransitionKind, TransitionSpec, WorkBudget,
};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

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
