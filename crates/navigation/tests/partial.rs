//! Partial path outcome tests: Unreachable, GoalOutside, SearchLimit and zero-progress rules.

#[path = "fixtures/graph/mod.rs"]
mod fixtures;

use efeengine_core::math::Vec2;
use efeengine_navigation::{
    AgentProfile, FilterId, MapId, NavError, NavExtent, NavFilter, NavGraphBuilder, NavMode, NavPath, NavPoint, PartialReason, PathOutcome,
    PathQuery, SearchScratch, TransitionSpec, find_path_blocking,
};

#[test]
fn q04_disconnected_rooms_partial_stops_on_reachable_boundary() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 10.0, 10.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(20.0, 0.0, 30.0, 10.0), 0).unwrap();
    let mesh = b.build().unwrap();
    let snap = mesh.snapshot();

    let mut q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(2.0, 5.0)),
        NavPoint::Two(Vec2::new(25.0, 5.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    let scratch = SearchScratch::with_capacity(64, 64).unwrap();
    let mut path = NavPath::with_capacity(64, 64, 8);

    // Without partial -> NoPath.
    let err = find_path_blocking(snap.clone(), q, NavFilter::all(), scratch.clone(), &mut path).unwrap_err();
    assert_eq!(err, NavError::NoPath);

    // With partial -> boundary (10, 5), never requested goal (25, 5).
    q.allow_partial = true;
    find_path_blocking(snap.clone(), q, NavFilter::all(), scratch.clone(), &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Partial(PartialReason::Unreachable));
    assert_eq!(path.requested_goal, NavPoint::Two(Vec2::new(25.0, 5.0)));
    assert_eq!(path.reached_goal, NavPoint::Two(Vec2::new(10.0, 5.0)));
    assert_eq!(path.points().last().unwrap().position, NavPoint::Two(Vec2::new(10.0, 5.0)));
}

#[test]
fn goal_outside_returns_error_or_partial_goal_outside() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 10.0, 10.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(10.0, 0.0, 20.0, 10.0), 0).unwrap();
    b.connect_shared_edges().unwrap();
    let snap = b.build().unwrap().snapshot();

    let mut q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(2.0, 5.0)),
        NavPoint::Two(Vec2::new(50.0, 5.0)),
        FilterId::INVALID,
        NavExtent::top_down(1.0),
    );
    let scratch = SearchScratch::with_capacity(64, 64).unwrap();
    let mut path = NavPath::with_capacity(64, 64, 8);

    assert_eq!(find_path_blocking(snap.clone(), q, NavFilter::all(), scratch.clone(), &mut path).unwrap_err(), NavError::GoalOutside);

    q.allow_partial = true;
    find_path_blocking(snap, q, NavFilter::all(), scratch, &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Partial(PartialReason::GoalOutside));
    assert_eq!(path.reached_goal, NavPoint::Two(Vec2::new(20.0, 5.0)));
    assert_ne!(path.reached_goal, path.requested_goal);
}

#[test]
fn search_limit_partial_terminates_on_reachable_region() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let mut prev = b.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
    for i in 1..20 {
        let cur = b.add_waypoint(NavPoint::Two(Vec2::new(i as f32 * 2.0, 0.0)), 0).unwrap();
        b.connect(prev, cur, TransitionSpec::waypoint_edge()).unwrap();
        prev = cur;
    }
    let snap = b.build().unwrap().snapshot();

    let mut q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(0.0, 0.0)),
        NavPoint::Two(Vec2::new(38.0, 0.0)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    q.max_states = 4;
    let scratch = SearchScratch::with_capacity(64, 64).unwrap();
    let mut path = NavPath::with_capacity(64, 64, 8);

    assert_eq!(find_path_blocking(snap.clone(), q, NavFilter::all(), scratch.clone(), &mut path).unwrap_err(), NavError::SearchLimit);

    q.allow_partial = true;
    find_path_blocking(snap, q, NavFilter::all(), scratch, &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Partial(PartialReason::SearchLimit));
    assert!(path.points().len() >= 2);
    assert_ne!(path.reached_goal, q.goal);
}

#[test]
fn zero_progress_partial_requires_explicit_flag() {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    b.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
    b.add_waypoint(NavPoint::Two(Vec2::new(10.0, 0.0)), 0).unwrap();
    let snap = b.build().unwrap().snapshot();

    let mut q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(0.0, 0.0)),
        NavPoint::Two(Vec2::new(10.0, 0.0)),
        FilterId::INVALID,
        NavExtent::top_down(0.5),
    );
    q.allow_partial = true;
    let scratch = SearchScratch::with_capacity(32, 32).unwrap();
    let mut path = NavPath::with_capacity(32, 32, 4);

    assert_eq!(find_path_blocking(snap.clone(), q, NavFilter::all(), scratch.clone(), &mut path).unwrap_err(), NavError::NoPath);

    q.allow_zero_progress_partial = true;
    find_path_blocking(snap, q, NavFilter::all(), scratch, &mut path).unwrap();
    assert_eq!(path.outcome, PathOutcome::Partial(PartialReason::Unreachable));
    assert_eq!(path.points().len(), 1);
    assert_eq!(path.reached_goal, NavPoint::Two(Vec2::new(0.0, 0.0)));
}
