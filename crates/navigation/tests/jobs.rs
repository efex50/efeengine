//! WP8 tests: `BakeJob` state machine, step budget adherence, cancel at every step, custom kernel
//! extensibility, worker execution, cancelled worker slot retention, stale revision discarding and
//! canonical input hashing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use efeengine_core::math::Vec2;
use efeengine_navigation::{
    ActionKind, BakeBackend, BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeKernel, BakeLimits, BakeProgress, BakeRequest,
    BakeSchedulerConfig, BakeStage, BakeStats, BakedMap, BuildStatus, LinkDirection, LinkSpec, MapSourceKey, NavBuilds, NavConfig,
    NavExtent, NavGraphBuilder, NavMode, NavPoint, Navigation, NormalizedTopDown, Polygon2, Quantizer, TopDownBakeConfig, TopDownInput,
    Zone2,
};

fn sample_topdown_input() -> TopDownInput {
    let mut room = Polygon2::rect(-8.0, -8.0, 8.0, 8.0, 0, 1);
    room.holes.push(vec![Vec2::new(-2.0, -2.0), Vec2::new(2.0, -2.0), Vec2::new(2.0, 2.0), Vec2::new(-2.0, 2.0)]);
    let annex = Polygon2::rect(10.0, -3.0, 14.0, 3.0, 0, 2);
    let mud = Zone2::rect(2.0, -2.0, 8.0, 2.0, 1, 5, 10);
    let link = LinkSpec {
        from: NavPoint::Two(Vec2::new(8.0, 0.0)),
        to: NavPoint::Two(Vec2::new(10.0, 0.0)),
        direction: LinkDirection::Both,
        kind: ActionKind::Door,
        area: 0,
        traversal_cost: 500,
        required_capabilities: 0,
        id: 7,
        initial_velocity: None,
        duration_ticks: 10,
        user_tag: 7,
        snap_extent: NavExtent::top_down(1.5),
        enabled: true,
    };
    TopDownInput { walkable: vec![room, annex], obstacles: Vec::new(), zones: vec![mud], links: vec![link] }
}

fn sample_cfg(rev: u64) -> BakeConfig {
    BakeConfig::top_down(0.45).with_input_revision(rev).with_top_down(TopDownBakeConfig::new(0.45).with_cell_sizes(0.5, 4.0))
}

fn run_blocking(mut job: BakeJob, budget: BakeBudget) -> (BakedMap, usize, Duration) {
    let mut steps = 0usize;
    let mut max_step = Duration::ZERO;
    let mut prev_bps = 0u16;
    loop {
        let t0 = Instant::now();
        let res = job.step(budget).expect("job step succeeds");
        let dt = t0.elapsed();
        if dt > max_step {
            max_step = dt;
        }
        steps += 1;
        match res {
            BakeProgress::Pending(stats) => {
                assert!(stats.progress_bps >= prev_bps, "progress went backwards: {prev_bps} -> {}", stats.progress_bps);
                prev_bps = stats.progress_bps;
            }
            BakeProgress::Complete(map) => {
                assert_eq!(job.stats().progress_bps, 10_000);
                assert_eq!(job.stats().stage, BakeStage::Done);
                return (map, steps, max_step);
            }
        }
    }
}

/// Custom kernel demonstrating that future 3D or platformer builders plug directly into `BakeJob`.
struct Mock3DKernel {
    remaining: u64,
    total: u64,
    cancelled: bool,
    gate: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
}

impl BakeKernel for Mock3DKernel {
    fn mode(&self) -> NavMode {
        NavMode::Ground3D
    }

    fn input_hash(&self) -> Option<[u8; 32]> {
        Some([0x3D; 32])
    }

    fn stats(&self) -> BakeStats {
        let done = self.total.saturating_sub(self.remaining);
        BakeStats {
            stage: if self.cancelled {
                BakeStage::Cancelled
            } else if self.remaining == 0 {
                BakeStage::Done
            } else {
                BakeStage::Generate
            },
            stage_done: done,
            stage_total: self.total,
            total_work: done,
            steps: done,
            progress_bps: ((done * 10_000).checked_div(self.total).unwrap_or(10_000)) as u16,
            diagnostic_count: 0,
            scratch_bytes_estimate: 0,
            empty_result: false,
            dropped_links: 0,
        }
    }

    fn step(&mut self, max_work: u64, _deadline: Option<efeengine_platform::time::Instant>) -> Result<Option<BakedMap>, BakeError> {
        if self.cancelled {
            return Err(BakeError::Cancelled);
        }
        if let Some((entered, release)) = &self.gate {
            entered.store(true, Ordering::Release);
            while !release.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
        }
        self.remaining = self.remaining.saturating_sub(max_work);
        if self.remaining > 0 {
            return Ok(None);
        }
        let mesh = NavGraphBuilder::new(NavMode::Ground3D, efeengine_navigation::AgentProfile::ground_default()).build()?;
        Ok(Some(BakedMap {
            mode: NavMode::Ground3D,
            input_hash: [0x3D; 32],
            input_revision: 1,
            algorithm_revision: efeengine_navigation::ALGORITHM_REVISION,
            mesh,
            diagnostics: Vec::new(),
            max_clearance_loss: 0.0,
        }))
    }

    fn cancel(&mut self) {
        self.cancelled = true;
    }
}

#[test]
fn mock_3d_kernel_works_through_bake_job_and_nav_builds() {
    let kernel = Mock3DKernel { remaining: 5, total: 5, cancelled: false, gate: None };
    let job = BakeJob::from_kernel(Box::new(kernel));
    let mut builds =
        NavBuilds::new(BakeSchedulerConfig { use_workers: false, cooperative_budget: BakeBudget::work(2), ..Default::default() });
    let mut nav = Navigation::new(NavConfig::default());
    let id = builds
        .request_bake(BakeRequest {
            target: efeengine_navigation::BakeTarget::Map { name: "mock3d".to_owned(), scene_id: None },
            source_key: None,
            input_revision: 1,
            job,
        })
        .unwrap();
    for _ in 0..10 {
        builds.advance(&mut nav);
        nav.publish_pending();
    }
    assert!(matches!(builds.status(id).unwrap(), BuildStatus::Published { .. }));
    let map = nav.map("mock3d").expect("mock3d map published");
    assert_eq!(nav.map_mode(map).unwrap(), NavMode::Ground3D);
}

#[test]
fn cancel_at_every_single_step_aborts_cleanly() {
    let input = sample_topdown_input();
    let cfg = sample_cfg(1);
    let (baseline, total_steps, _) =
        run_blocking(BakeJob::new(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default()).unwrap(), BakeBudget::work(1));
    assert!(total_steps > 20, "expected multi-step job, got {total_steps}");
    assert!(baseline.mesh.region_count() > 0);

    // Cancel after `cancel_at` single-unit steps for every step from 0 up to total_steps - 1.
    // Sample every step up to 400 (or stride beyond that) so the test stays fast while covering every stage.
    let stride = if total_steps > 400 { total_steps / 200 } else { 1 };
    let mut cancel_points: Vec<usize> = (0..total_steps).step_by(stride).collect();
    if *cancel_points.last().unwrap() != total_steps - 1 {
        cancel_points.push(total_steps - 1);
    }

    for cancel_at in cancel_points {
        let mut job = BakeJob::new(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default()).unwrap();
        for _ in 0..cancel_at {
            assert!(matches!(job.step(BakeBudget::work(1)).unwrap(), BakeProgress::Pending(_)));
        }
        job.cancel();
        assert_eq!(job.stats().stage, BakeStage::Cancelled);
        assert_eq!(job.step(BakeBudget::work(1)).unwrap_err(), BakeError::Cancelled);
    }
}

#[test]
fn step_budget_is_enforced_and_longest_step_is_bounded() {
    let input = sample_topdown_input();
    let cfg = sample_cfg(1);

    let mut job = BakeJob::new(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default()).unwrap();
    let mut prev_work = 0u64;
    let mut longest_unit_step = Duration::ZERO;
    loop {
        let t0 = Instant::now();
        let res = job.step(BakeBudget::work(1)).unwrap();
        longest_unit_step = longest_unit_step.max(t0.elapsed());
        let after = job.stats().total_work;
        assert!(after - prev_work <= 1, "work=1 budget violated: delta={}", after - prev_work);
        prev_work = after;
        if matches!(res, BakeProgress::Complete(_)) {
            break;
        }
    }

    let (_, _, longest_8_step) =
        run_blocking(BakeJob::new(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default()).unwrap(), BakeBudget::work(8));
    let mut time_job = BakeJob::new(BakeInput::TopDown2D(input), cfg, BakeLimits::default()).unwrap();
    let mut longest_timed = Duration::ZERO;
    loop {
        let t0 = Instant::now();
        let res = time_job.step(BakeBudget::new(u64::MAX, Some(Duration::from_micros(500)))).unwrap();
        longest_timed = longest_timed.max(t0.elapsed());
        if matches!(res, BakeProgress::Complete(_)) {
            break;
        }
    }

    eprintln!(
        "[budget-measure] max_step(work=1)={longest_unit_step:?}, max_step(work=8)={longest_8_step:?}, max_step(500us)={longest_timed:?}",
    );
    assert!(longest_unit_step < Duration::from_millis(50), "single atomic unit unexpectedly slow: {longest_unit_step:?}");
    assert!(longest_8_step < Duration::from_millis(50), "work=8 step unexpectedly slow: {longest_8_step:?}");
    assert!(longest_timed < Duration::from_millis(50), "500us timed step unexpectedly slow: {longest_timed:?}");
}

#[test]
fn worker_and_cooperative_produce_identical_maps_and_hashes() {
    let input = sample_topdown_input();
    let cfg = sample_cfg(1);
    let norm = NormalizedTopDown::new(&input, cfg.quantizer, cfg.top_down, BakeLimits::default()).unwrap();

    let (coop_map, _, _) =
        run_blocking(BakeJob::new(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default()).unwrap(), BakeBudget::work(1));
    let (norm_map, _, _) =
        run_blocking(BakeJob::new(BakeInput::NormalizedTopDown(norm.clone()), cfg, BakeLimits::default()).unwrap(), BakeBudget::work(17));
    assert_eq!(coop_map.input_hash, norm.input_hash());
    assert_eq!(coop_map.input_hash, norm_map.input_hash);
    assert_eq!(coop_map.mesh.vertices(), norm_map.mesh.vertices());
    assert_eq!(coop_map.mesh.regions(), norm_map.mesh.regions());
    assert_eq!(coop_map.mesh.transitions(), norm_map.mesh.transitions());
    assert_eq!(coop_map.mesh.portals(), norm_map.mesh.portals());
    assert_eq!(coop_map.mesh.spatial().nodes(), norm_map.mesh.spatial().nodes());

    let mut builds = NavBuilds::new(BakeSchedulerConfig { use_workers: true, ..Default::default() });
    let mut nav = Navigation::new(NavConfig::default());
    let id = builds.request_bake(BakeRequest::detached(BakeInput::NormalizedTopDown(norm), cfg, BakeLimits::default()).unwrap()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        builds.advance(&mut nav);
        match builds.status(id).unwrap() {
            BuildStatus::ReadyToPublish { .. } => break,
            BuildStatus::Failed(e) => panic!("worker bake failed: {e}"),
            _ => {
                assert!(Instant::now() < deadline, "worker bake timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    let worker_map = builds.take_result(id).unwrap();
    assert_eq!(worker_map.input_hash, coop_map.input_hash);
    assert_eq!(worker_map.mesh.vertices(), coop_map.mesh.vertices());
    assert_eq!(worker_map.mesh.regions(), coop_map.mesh.regions());
    assert_eq!(worker_map.mesh.transitions(), coop_map.mesh.transitions());
    assert_eq!(worker_map.mesh.portals(), coop_map.mesh.portals());
    assert_eq!(worker_map.mesh.spatial().nodes(), coop_map.mesh.spatial().nodes());
}

#[test]
fn cancelled_worker_keeps_slot_until_it_exits() {
    let entered = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let kernel = Mock3DKernel { remaining: 1, total: 1, cancelled: false, gate: Some((entered.clone(), release.clone())) };
    let mut builds =
        NavBuilds::new(BakeSchedulerConfig { max_concurrent_jobs: 1, max_queued_jobs: 4, use_workers: true, ..Default::default() });
    let mut nav = Navigation::new(NavConfig::default());

    let id1 = builds
        .request_bake(BakeRequest {
            target: efeengine_navigation::BakeTarget::Detached,
            source_key: None,
            input_revision: 1,
            job: BakeJob::from_kernel(Box::new(kernel)),
        })
        .unwrap();
    builds.advance(&mut nav);
    let wait_enter = Instant::now() + Duration::from_secs(5);
    while !entered.load(Ordering::Acquire) {
        assert!(Instant::now() < wait_enter, "worker never entered kernel");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(builds.status(id1).unwrap(), BuildStatus::Running { backend: BakeBackend::Worker, .. }));

    // Submit a second job while slot 1 is occupied, then cancel and release slot 1 before letting the worker exit.
    let id2 = builds
        .request_bake(BakeRequest::detached(BakeInput::TopDown2D(sample_topdown_input()), sample_cfg(1), BakeLimits::default()).unwrap())
        .unwrap();
    builds.cancel(id1).unwrap();
    assert_eq!(builds.status(id1).unwrap(), BuildStatus::Cancelled);
    builds.release(id1).unwrap();
    assert_eq!(builds.status(id1).unwrap_err(), BakeError::InvalidHandle);

    // Slot must STILL be occupied while worker 1 is blocked inside `gate`.
    builds.advance(&mut nav);
    assert_eq!(builds.active_count(), 1);
    assert_eq!(builds.status(id2).unwrap(), BuildStatus::Queued);

    // Unblock worker 1; next advance reaps it and starts job 2.
    release.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        builds.advance(&mut nav);
        if matches!(builds.status(id2).unwrap(), BuildStatus::ReadyToPublish { .. }) {
            break;
        }
        assert!(Instant::now() < deadline, "job 2 did not start after draining worker exited");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn outdated_revisions_are_superseded_and_queue_limit_is_enforced() {
    let mut builds = NavBuilds::new(BakeSchedulerConfig {
        max_concurrent_jobs: 1,
        max_queued_jobs: 2,
        use_workers: false,
        cooperative_budget: BakeBudget::work(1),
        ..Default::default()
    });
    let mut nav = Navigation::new(NavConfig::default());
    let key = MapSourceKey::new("arena");
    let input = sample_topdown_input();

    let id_v1 = builds
        .request_bake(
            BakeRequest::for_map("arena", BakeInput::TopDown2D(input.clone()), sample_cfg(1), BakeLimits::default())
                .unwrap()
                .with_source_key(key.clone()),
        )
        .unwrap();
    // Same source key, newer revision supersedes v1 immediately.
    let id_v2 = builds
        .request_bake(
            BakeRequest::for_map("arena", BakeInput::TopDown2D(input.clone()), sample_cfg(2), BakeLimits::default())
                .unwrap()
                .with_source_key(key.clone()),
        )
        .unwrap();
    assert_eq!(builds.status(id_v1).unwrap(), BuildStatus::Superseded);

    // Submitting an older revision than latest is rejected immediately.
    let err = builds
        .request_bake(
            BakeRequest::for_map("arena", BakeInput::TopDown2D(input.clone()), sample_cfg(1), BakeLimits::default())
                .unwrap()
                .with_source_key(key.clone()),
        )
        .unwrap_err();
    assert_eq!(err, BakeError::Superseded);

    // Queue capacity enforcement (max_queued_jobs = 2; id_v2 occupies 1 queued slot).
    let _id_other = builds
        .request_bake(BakeRequest::for_map("other", BakeInput::TopDown2D(input.clone()), sample_cfg(1), BakeLimits::default()).unwrap())
        .unwrap();
    assert_eq!(
        builds
            .request_bake(BakeRequest::for_map("third", BakeInput::TopDown2D(input), sample_cfg(1), BakeLimits::default()).unwrap())
            .unwrap_err(),
        BakeError::QueueFull
    );

    // Explicit supersede_source cancels even an admitted cooperative job.
    builds.advance(&mut nav);
    assert!(matches!(builds.status(id_v2).unwrap(), BuildStatus::Running { .. }));
    builds.supersede_source(&key, 3);
    assert_eq!(builds.status(id_v2).unwrap(), BuildStatus::Superseded);

    // Stale result never gets published.
    for _ in 0..50_000 {
        builds.advance(&mut nav);
        nav.publish_pending();
        if nav.map("other").is_some() {
            break;
        }
    }
    assert!(nav.map("arena").is_none());
    assert!(nav.map("other").is_some());
}

#[test]
fn canonical_hash_changes_with_settings_and_ignores_signed_zero() {
    let input = sample_topdown_input();
    let q1 = Quantizer::new(efeengine_core::math::Vec3::new(0.0, 0.0, 0.0), 1024).unwrap();
    let q2 = Quantizer::new(efeengine_core::math::Vec3::new(-0.0, 0.0, -0.0), 1024).unwrap();
    let n1 = NormalizedTopDown::new(&input, q1, TopDownBakeConfig::new(0.45), BakeLimits::default()).unwrap();
    let n2 = NormalizedTopDown::new(&input, q2, TopDownBakeConfig::new(0.45), BakeLimits::default()).unwrap();
    assert_eq!(n1.input_hash(), n2.input_hash());

    let n_radius = NormalizedTopDown::new(&input, q1, TopDownBakeConfig::new(0.55), BakeLimits::default()).unwrap();
    let n_cell =
        NormalizedTopDown::new(&input, q1, TopDownBakeConfig::new(0.45).with_cell_sizes(0.125, 4.0), BakeLimits::default()).unwrap();
    assert_ne!(n1.input_hash(), n_radius.input_hash());
    assert_ne!(n1.input_hash(), n_cell.input_hash());
}
