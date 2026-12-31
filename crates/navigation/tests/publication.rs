//! WP8 publication tests: atomic swaps between ticks, in-flight searches finishing on old
//! snapshots, stale source-revision discarding, scene unload cancellation and full plugin flow.

use std::time::{Duration, Instant};

use efeengine_core::ecs::SceneUnloaded;
use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_navigation::{
    AgentProfile, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakeRequest, BakeSchedulerConfig, BuildStatus,
    FilterId, NavBuilds, NavConfig, NavExtent, NavGraphBuilder, NavMode, NavPoint, Navigation, NavigationPlugin, PathQuery, PathValidity,
    Polygon2, PublishBatch, PublishDiscardReason, PublishOp, PublishOutcome, PublishTarget, RequestStatus, TopDownBakeConfig, TopDownInput,
    TransitionSpec,
};

fn build_chain(len: usize, y_offset: f32) -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.4));
    let ids: Vec<_> = (0..len).map(|i| b.add_waypoint(NavPoint::Two(Vec2::new(i as f32 * 2.0, y_offset)), 0).unwrap()).collect();
    for w in ids.windows(2) {
        b.connect_both(w[0], w[1], TransitionSpec::waypoint_edge()).unwrap();
    }
    b.build().unwrap()
}

fn bake_room(radius: f32) -> efeengine_navigation::BakedMap {
    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 12.0, 12.0, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(radius).with_top_down(TopDownBakeConfig::new(radius).with_cell_sizes(0.5, 4.0));
    let mut job = BakeJob::new(BakeInput::TopDown2D(input), cfg, BakeLimits::default()).unwrap();
    loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited()).unwrap() {
            return map;
        }
    }
}

#[test]
fn replacing_while_searching_lets_old_request_finish_and_marks_path_stale() {
    let cfg = NavConfig { work_per_tick: 1, work_per_request_turn: 1, concurrent_searches: 2, ..Default::default() };
    let mut nav = Navigation::new(cfg);
    let map = nav.insert_map("arena", build_chain(12, 0.0)).unwrap();

    let old_req = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(0.0, 0.0)),
            NavPoint::Two(Vec2::new(22.0, 0.0)),
            FilterId::INVALID,
            NavExtent::top_down(0.5),
        ))
        .unwrap();
    nav.advance_tick();
    assert_eq!(nav.status(old_req).unwrap(), RequestStatus::Running);

    // Stage a replacement with a different geometry (shifted to y = 5.0).
    let (op, mut receipt) = PublishOp::with_receipt(PublishTarget::ReplaceMap { map, expected_scene_id: None }, build_chain(12, 5.0), 2);
    nav.queue_publish(op);
    // Not visible before the publication boundary.
    assert_eq!(nav.map_revision(map).unwrap(), 1);
    assert!(receipt.try_take().is_none());

    // Advance tick: `publish_pending` swaps the map atomically at the boundary while `old_req` keeps its old snapshot.
    nav.advance_tick();
    assert_eq!(nav.map_revision(map).unwrap(), 2);
    assert_eq!(receipt.try_take().unwrap().unwrap(), PublishOutcome::Published { map, revision: 2 });

    let new_req = nav
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(0.0, 5.0)),
            NavPoint::Two(Vec2::new(22.0, 5.0)),
            FilterId::INVALID,
            NavExtent::top_down(0.5),
        ))
        .unwrap();

    for _ in 0..200 {
        nav.advance_tick();
        if nav.status(old_req).unwrap().is_terminal() && nav.status(new_req).unwrap().is_terminal() {
            break;
        }
    }
    assert_eq!(nav.status(old_req).unwrap(), RequestStatus::Complete);
    assert_eq!(nav.status(new_req).unwrap(), RequestStatus::Complete);

    let old_path = nav.path(old_req).unwrap();
    let new_path = nav.path(new_req).unwrap();
    assert!((old_path.points()[0].position.as_two().unwrap().y - 0.0).abs() < 1e-3);
    assert!((new_path.points()[0].position.as_two().unwrap().y - 5.0).abs() < 1e-3);
    assert_eq!(nav.validate_path(old_path, 0), PathValidity::Stale);
    assert_eq!(nav.validate_path(new_path, 0), PathValidity::Valid);
}

#[test]
fn atomic_batch_and_stale_source_revision_discarding() {
    let mut nav = Navigation::new(NavConfig::default());
    let mut batch = PublishBatch::new();
    let (op_a, mut rec_a) =
        PublishOp::with_receipt(PublishTarget::UpsertByName { name: "a".to_owned(), scene_id: None }, bake_room(0.4).mesh, 5);
    let (op_b, mut rec_b) =
        PublishOp::with_receipt(PublishTarget::UpsertByName { name: "b".to_owned(), scene_id: None }, bake_room(0.4).mesh, 1);
    batch.push(op_a);
    batch.push(op_b);
    nav.queue_publish_batch(batch);
    assert!(nav.map("a").is_none() && nav.map("b").is_none());

    nav.publish_pending();
    let map_a = nav.map("a").unwrap();
    let map_b = nav.map("b").unwrap();
    assert_eq!(nav.map_source_revision(map_a).unwrap(), 5);
    assert_eq!(nav.map_source_revision(map_b).unwrap(), 1);
    assert!(matches!(rec_a.try_take(), Some(Ok(PublishOutcome::Published { .. }))));
    assert!(matches!(rec_b.try_take(), Some(Ok(PublishOutcome::Published { .. }))));

    // Older source revision 3 for map "a" (already at 5) must be discarded cleanly.
    let (stale_op, mut stale_rec) =
        PublishOp::with_receipt(PublishTarget::ReplaceMap { map: map_a, expected_scene_id: None }, bake_room(0.8).mesh, 3);
    nav.queue_publish(stale_op);
    nav.publish_pending();
    assert_eq!(stale_rec.try_take().unwrap().unwrap(), PublishOutcome::Discarded { reason: PublishDiscardReason::StaleRevision });
    assert_eq!(nav.map_revision(map_a).unwrap(), 1);
    assert_eq!(nav.map_source_revision(map_a).unwrap(), 5);

    // Scene mismatch also discards cleanly.
    let (mismatch_op, mut mismatch_rec) =
        PublishOp::with_receipt(PublishTarget::ReplaceMap { map: map_a, expected_scene_id: Some(99) }, bake_room(0.8).mesh, 9);
    nav.queue_publish(mismatch_op);
    nav.publish_pending();
    assert_eq!(mismatch_rec.try_take().unwrap().unwrap(), PublishOutcome::Discarded { reason: PublishDiscardReason::SceneMismatch });
    assert_eq!(nav.map_revision(map_a).unwrap(), 1);
}

#[test]
fn scene_unload_cancels_queued_publication_before_publish_tick() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine
        .add_plugin(NavigationPlugin::new().with_build_config(BakeSchedulerConfig {
            use_workers: false,
            cooperative_budget: BakeBudget::work(10_000),
            ..Default::default()
        }))
        .expect("nav plugin");

    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 10.0, 10.0, 0, 1)], ..Default::default() };
    let req = BakeRequest::for_map(
        "ephemeral",
        BakeInput::TopDown2D(input),
        BakeConfig::top_down(0.4).with_top_down(TopDownBakeConfig::new(0.4).with_cell_sizes(0.5, 4.0)),
        BakeLimits::default(),
    )
    .unwrap()
    .with_scene(42);
    let id = engine.resources_mut().get_mut::<NavBuilds>().unwrap().request_bake(req).unwrap();

    // Advance one zero-step frame so Update finishes the job and stages publication without running FixedUpdate.
    engine.frame(0.0);
    engine.frame(0.001);
    assert!(matches!(engine.resources().get::<NavBuilds>().unwrap().status(id).unwrap(), BuildStatus::ReadyToPublish { .. }));
    assert!(engine.resources().get::<Navigation>().unwrap().map("ephemeral").is_none());

    // Queue SceneUnloaded(42) before the next FixedUpdate publish.
    let mut sent = false;
    engine.add_system(Stage::Update, move |cx| {
        if !sent {
            sent = true;
            cx.send(SceneUnloaded { seq: 1, id: 42, name: "tmp".into() });
        }
    });
    engine.frame(0.002);
    engine.frame(0.025);

    assert_eq!(engine.resources().get::<NavBuilds>().unwrap().status(id).unwrap(), BuildStatus::Cancelled);
    assert!(
        engine.resources().get::<Navigation>().unwrap().map("ephemeral").is_none(),
        "abandoned publish must not resurrect unloaded scene map"
    );
}

#[test]
fn plugin_end_to_end_bake_and_query_works_and_empty_builds_are_idle() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine
        .add_plugin(NavigationPlugin::new().with_build_config(BakeSchedulerConfig { use_workers: true, ..Default::default() }))
        .expect("nav plugin");

    // Empty run does nothing.
    engine.run_frames(5, 1.0 / 60.0);
    assert!(engine.resources().get::<NavBuilds>().unwrap().is_empty());
    assert_eq!(engine.resources().get::<Navigation>().unwrap().stats().maps, 0);

    let input = TopDownInput { walkable: vec![Polygon2::rect(-6.0, -6.0, 6.0, 6.0, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.4).with_top_down(TopDownBakeConfig::new(0.4).with_cell_sizes(0.5, 4.0));
    let id = engine
        .resources_mut()
        .get_mut::<NavBuilds>()
        .unwrap()
        .request_bake(BakeRequest::for_map("baked", BakeInput::TopDown2D(input), cfg, BakeLimits::default()).unwrap())
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        engine.run_frames(1, 1.0 / 60.0);
        if matches!(engine.resources().get::<NavBuilds>().unwrap().status(id).unwrap(), BuildStatus::Published { .. }) {
            break;
        }
        assert!(Instant::now() < deadline, "plugin bake did not publish");
        std::thread::sleep(Duration::from_millis(1));
    }

    let map = engine.resources().get::<Navigation>().unwrap().map("baked").expect("published map handle");
    let req = engine
        .resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .request_path(PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(-4.0, -4.0)),
            NavPoint::Two(Vec2::new(4.0, 4.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ))
        .unwrap();
    engine.run_frames(10, 1.0 / 60.0);
    let nav = engine.resources().get::<Navigation>().unwrap();
    assert_eq!(nav.status(req).unwrap(), RequestStatus::Complete);
    assert!(nav.path(req).unwrap().points().len() >= 2);
}
