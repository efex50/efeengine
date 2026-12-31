//! WP5 asynchronous and cooperative `.efnav` loading tests: chunked `WouldBlock` streams,
//! large single-chunk offset stepping, worker vs cooperative parity, loading while searching,
//! `expected_hash` mismatch refusal, cancellation across all phases, scene unload cancellation,
//! repeated replacement, stale revision rejection and full `NavigationPlugin` integration.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use efeengine_core::ecs::SceneUnloaded;
use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ALGORITHM_REVISION, AgentProfile, AssetLimits, AssetLoadJob, AssetLoadRequest, BakeBudget, BakeError, BakeKernel, BakeSchedulerConfig,
    BakeStage, BakedMap, BuildStatus, FilterId, NavBuilds, NavConfig, NavError, NavExtent, NavGraphBuilder, NavMode, NavPoint, Navigation,
    NavigationPlugin, PathQuery, PathValidity, RequestStatus, TransitionSpec, encode_navmesh,
};
use efeengine_platform::fs::{AssetStore, ByteStream, Entry, Key, MemoryAssets};
use efeengine_platform::{Bytes, Error, ErrorKind, Request, Result as PlatResult};

fn build_chain_asset(len: usize, y_offset: f32, input_hash: [u8; 32]) -> (BakedMap, Bytes) {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.4));
    let ids: Vec<_> = (0..len).map(|i| b.add_waypoint(NavPoint::Two(Vec2::new(i as f32 * 2.0, y_offset)), 0).unwrap()).collect();
    for w in ids.windows(2) {
        b.connect_both(w[0], w[1], TransitionSpec::waypoint_edge()).unwrap();
    }
    let mesh = b.build().unwrap();
    let map = BakedMap {
        mode: mesh.mode(),
        input_hash,
        input_revision: 1,
        algorithm_revision: ALGORITHM_REVISION,
        mesh,
        diagnostics: Vec::new(),
        max_clearance_loss: 0.0,
    };
    let bytes: Bytes = encode_navmesh(&map, &AssetLimits::default()).unwrap().into();
    (map, bytes)
}

/// Fake async browser-style stream interleaving `WouldBlock` before every chunk.
struct SlowChunkStore {
    data: Bytes,
    chunk_size: usize,
    cancelled: Arc<AtomicBool>,
}

struct SlowChunkStream {
    chunks: VecDeque<Bytes>,
    yield_next: bool,
    cancelled: Arc<AtomicBool>,
}

impl ByteStream for SlowChunkStream {
    fn try_next(&mut self) -> PlatResult<Option<Bytes>> {
        if self.cancelled.load(Ordering::Acquire) {
            return Ok(None);
        }
        if self.yield_next {
            self.yield_next = false;
            return Err(Error::new(ErrorKind::WouldBlock, "test.stream", "waiting for chunk"));
        }
        self.yield_next = true;
        Ok(self.chunks.pop_front())
    }

    fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.chunks.clear();
    }
}

impl AssetStore for SlowChunkStore {
    fn get_bytes(&self, _key: &Key) -> PlatResult<Bytes> {
        Err(Error::new(ErrorKind::NotReady, "test.get", "streaming only"))
    }
    fn get_str(&self, _key: &Key) -> PlatResult<Arc<str>> {
        Err(Error::new(ErrorKind::NotReady, "test.get_str", "streaming only"))
    }
    fn list(&self, _prefix: Option<&Key>) -> PlatResult<Vec<Entry>> {
        Ok(Vec::new())
    }
    fn fetch(&self, _key: &Key) -> PlatResult<Request<Bytes>> {
        Ok(Request::ready(Ok(self.data.clone())))
    }
    fn stream(&self, _key: &Key) -> PlatResult<Box<dyn ByteStream>> {
        let mut chunks = VecDeque::new();
        for piece in self.data.chunks(self.chunk_size.max(1)) {
            chunks.push_back(Bytes::from(piece));
        }
        Ok(Box::new(SlowChunkStream { chunks, yield_next: true, cancelled: self.cancelled.clone() }))
    }
}

fn drive_builds_until_done(
    builds: &mut NavBuilds,
    nav: &mut Navigation,
    id: efeengine_navigation::BakeId,
    stop_when_ready: bool,
) -> BuildStatus {
    let start = Instant::now();
    loop {
        builds.advance(nav);
        nav.publish_pending();
        let st = builds.status(id).unwrap();
        let done = match st {
            BuildStatus::Queued | BuildStatus::Running { .. } => false,
            BuildStatus::ReadyToPublish { .. } => stop_when_ready,
            _ => true,
        };
        if done {
            return st;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "asset load did not finish: {st:?}");
        std::thread::yield_now();
    }
}

#[test]
fn cooperative_and_worker_streaming_decode_produce_identical_maps() {
    let hash = [0x3C; 32];
    let (_, bytes) = build_chain_asset(16, 0.0, hash);
    let key = Key::parse("navigation/chain.efnav").unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let slow_store: Arc<dyn AssetStore> = Arc::new(SlowChunkStore { data: bytes.clone(), chunk_size: 47, cancelled });
    let mem_store: Arc<dyn AssetStore> = Arc::new(MemoryAssets::new([(key.clone(), bytes)]));

    let coop_cfg = BakeSchedulerConfig { use_workers: false, cooperative_budget: BakeBudget::work(4), ..Default::default() };
    let mut nav_coop = Navigation::new(NavConfig::default());
    let mut builds_coop = NavBuilds::new(coop_cfg);
    let id_coop = builds_coop.request_asset(AssetLoadRequest::detached(slow_store, key.clone(), Some(hash)).with_chunk_bytes(19)).unwrap();
    let st_coop = drive_builds_until_done(&mut builds_coop, &mut nav_coop, id_coop, true);
    assert!(matches!(st_coop, BuildStatus::ReadyToPublish { input_hash, .. } if input_hash == hash), "got {st_coop:?}");
    let coop_map = builds_coop.take_result(id_coop).unwrap();
    assert_eq!(coop_map.mesh.region_count(), 16);

    let worker_cfg = BakeSchedulerConfig { use_workers: true, worker_step_work: 4, ..Default::default() };
    let mut nav_work = Navigation::new(NavConfig::default());
    let mut builds_work = NavBuilds::new(worker_cfg);
    let id_work = builds_work.request_asset(AssetLoadRequest::detached(mem_store, key, Some(hash)).with_chunk_bytes(19)).unwrap();
    let st_work = drive_builds_until_done(&mut builds_work, &mut nav_work, id_work, true);
    assert!(matches!(st_work, BuildStatus::ReadyToPublish { input_hash, .. } if input_hash == hash), "got {st_work:?}");
    let work_map = builds_work.take_result(id_work).unwrap();

    assert_eq!(coop_map.mesh.regions(), work_map.mesh.regions());
    assert_eq!(coop_map.mesh.vertices(), work_map.mesh.vertices());
    assert_eq!(coop_map.mesh.transitions(), work_map.mesh.transitions());
    assert_eq!(coop_map.mesh.spatial().nodes(), work_map.mesh.spatial().nodes());
}

#[test]
fn memory_assets_single_chunk_steps_in_bounded_portions() {
    let hash = [0x91; 32];
    let (_, bytes) = build_chain_asset(20, 0.0, hash);
    let mut job = AssetLoadJob::from_bytes(bytes, Some(hash), 5, AssetLimits::default(), 32);
    let mut steps = 0usize;
    let map = loop {
        steps += 1;
        if let Some(m) = job.step(1, None).unwrap() {
            break m;
        }
        assert!(steps < 5000, "job did not converge within step bound");
    };
    assert!(steps > 50, "single large chunk must advance in bounded steps, took only {steps}");
    assert_eq!(map.input_hash, hash);
    assert_eq!(map.input_revision, 5);
}

#[test]
fn loading_while_searching_swaps_atomically_and_marks_old_path_stale() {
    let cfg = NavConfig { work_per_tick: 1, work_per_request_turn: 1, concurrent_searches: 2, ..Default::default() };
    let mut nav = Navigation::new(cfg);
    let (old_map, _) = build_chain_asset(12, 0.0, [0x10; 32]);
    let map_id = nav.insert_map("arena", old_map.mesh).unwrap();

    let old_req = nav
        .request_path(PathQuery::new(
            map_id,
            NavPoint::Two(Vec2::new(0.0, 0.0)),
            NavPoint::Two(Vec2::new(22.0, 0.0)),
            FilterId::INVALID,
            NavExtent::top_down(0.5),
        ))
        .unwrap();
    nav.advance_tick();
    assert!(nav.status(old_req).unwrap().is_pending());

    let new_hash = [0x20; 32];
    let (_, new_bytes) = build_chain_asset(12, 3.0, new_hash);
    let key = Key::parse("arena.efnav").unwrap();
    let store: Arc<dyn AssetStore> = Arc::new(MemoryAssets::new([(key.clone(), new_bytes)]));
    let mut builds =
        NavBuilds::new(BakeSchedulerConfig { use_workers: false, cooperative_budget: BakeBudget::work(8), ..Default::default() });
    let load_id = builds
        .request_asset(AssetLoadRequest::replace_map(map_id, None, store, key, Some(new_hash)).with_input_revision(2).with_chunk_bytes(64))
        .unwrap();

    // Advance loading and searching concurrently.
    let mut published = false;
    for _ in 0..200 {
        builds.advance(&mut nav);
        nav.publish_pending();
        nav.advance_tick();
        if matches!(builds.status(load_id).unwrap(), BuildStatus::Published { .. }) {
            published = true;
            break;
        }
    }
    assert!(published, "replacement asset should have published while searching");
    assert!(nav.map_revision(map_id).unwrap() >= 2);
    assert_eq!(nav.map_source_revision(map_id).unwrap(), 2);

    // Wait for the old in-flight search to finish safely against its retained old snapshot.
    for _ in 0..200 {
        if nav.status(old_req).unwrap().is_terminal() {
            break;
        }
        nav.advance_tick();
    }
    assert_eq!(nav.status(old_req).unwrap(), RequestStatus::Complete);
    let old_path = nav.path(old_req).unwrap();
    assert_eq!(nav.validate_path(old_path, 0), PathValidity::Stale);
}

#[test]
fn hash_mismatch_is_reported_and_never_replaces_live_map() {
    let mut nav = Navigation::new(NavConfig::default());
    let (old_map, _) = build_chain_asset(4, 0.0, [0x01; 32]);
    let map_id = nav.insert_map("level", old_map.mesh).unwrap();

    let (_, bytes) = build_chain_asset(4, 5.0, [0xAA; 32]);
    let key = Key::parse("level.efnav").unwrap();
    let store: Arc<dyn AssetStore> = Arc::new(MemoryAssets::new([(key.clone(), bytes)]));
    let mut builds =
        NavBuilds::new(BakeSchedulerConfig { use_workers: false, cooperative_budget: BakeBudget::work(64), ..Default::default() });
    let id =
        builds.request_asset(AssetLoadRequest::replace_map(map_id, None, store, key, Some([0xBB; 32])).with_input_revision(2)).unwrap();

    let st = drive_builds_until_done(&mut builds, &mut nav, id, false);
    assert!(
        matches!(st, BuildStatus::Failed(BakeError::Asset { code: NavError::InputHashMismatch, .. })),
        "expected InputHashMismatch, got {st:?}"
    );
    assert_eq!(nav.map_revision(map_id).unwrap(), 1);
}

#[test]
fn cancel_at_every_stage_stops_cleanly_and_cancels_stream() {
    let hash = [0x66; 32];
    let (_, bytes) = build_chain_asset(8, 0.0, hash);
    let key = Key::parse("cancel.efnav").unwrap();

    // Test cancelling during ReadStream, Decode, Validate and SpatialIndex.
    for target_stage in [BakeStage::Normalize, BakeStage::Generate, BakeStage::Validate, BakeStage::SpatialIndex] {
        let cancelled = Arc::new(AtomicBool::new(false));
        let store: Arc<dyn AssetStore> = Arc::new(SlowChunkStore { data: bytes.clone(), chunk_size: 40, cancelled: cancelled.clone() });
        let mut job = AssetLoadJob::from_store(store, key.clone(), Some(hash), 1, AssetLimits::default(), 20);
        let mut hit = false;
        for _ in 0..500 {
            if job.step(1, None).unwrap().is_some() {
                break;
            }
            if job.stats().stage == target_stage {
                job.cancel();
                hit = true;
                assert_eq!(job.stats().stage, BakeStage::Cancelled);
                assert_eq!(job.step(1, None).unwrap_err(), BakeError::Cancelled);
                break;
            }
        }
        assert!(hit, "did not reach stage {target_stage:?}");
        if target_stage == BakeStage::Normalize {
            assert!(cancelled.load(Ordering::Acquire), "stream.cancel() must be called when cancelled while reading");
        }
    }
}

#[test]
fn plugin_scene_unload_repeated_replace_and_stale_revision_discard() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine
        .add_plugin(NavigationPlugin::new().with_build_config(BakeSchedulerConfig {
            use_workers: false,
            cooperative_budget: BakeBudget::work(128),
            ..Default::default()
        }))
        .expect("plugin");

    let key = Key::parse("scene_map.efnav").unwrap();
    let (_, bytes_v1) = build_chain_asset(6, 0.0, [0x01; 32]);
    let (_, bytes_v2) = build_chain_asset(8, 2.0, [0x02; 32]);
    let (_, bytes_scene) = build_chain_asset(5, 4.0, [0x03; 32]);
    let store: Arc<dyn AssetStore> = Arc::new(MemoryAssets::new([
        (Key::parse("v1.efnav").unwrap(), bytes_v1),
        (Key::parse("v2.efnav").unwrap(), bytes_v2),
        (key.clone(), bytes_scene),
    ]));

    // 1. Scene unload cancels pending load before it publishes.
    let scene_load = {
        let builds = engine.resources_mut().get_mut::<NavBuilds>().unwrap();
        builds.request_asset(AssetLoadRequest::for_map("ephemeral", store.clone(), key, None).with_scene(99)).unwrap()
    };
    let sent = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sent_c = sent.clone();
    engine
        .add_system(Stage::PreUpdate, move |cx| {
            if !sent_c.swap(true, std::sync::atomic::Ordering::AcqRel) {
                cx.send(SceneUnloaded { id: 99, name: "tmp".into(), seq: 1 });
            }
        })
        .order(order::INPUT)
        .name("test_scene_unload");
    engine.run_frames(5, 1.0 / 60.0);
    assert_eq!(engine.resources().get::<NavBuilds>().unwrap().status(scene_load).unwrap(), BuildStatus::Cancelled);
    assert!(engine.resources().get::<Navigation>().unwrap().map("ephemeral").is_none());

    // 2. Repeated replacement with newer revision succeeds and older revision is rejected.
    let id1 = {
        let builds = engine.resources_mut().get_mut::<NavBuilds>().unwrap();
        builds
            .request_asset(
                AssetLoadRequest::for_map("world", store.clone(), Key::parse("v1.efnav").unwrap(), Some([0x01; 32])).with_input_revision(1),
            )
            .unwrap()
    };
    engine.run_frames(20, 1.0 / 60.0);
    assert!(matches!(engine.resources().get::<NavBuilds>().unwrap().status(id1).unwrap(), BuildStatus::Published { revision: 1, .. }));

    let id2 = {
        let builds = engine.resources_mut().get_mut::<NavBuilds>().unwrap();
        builds
            .request_asset(
                AssetLoadRequest::for_map("world", store.clone(), Key::parse("v2.efnav").unwrap(), Some([0x02; 32])).with_input_revision(3),
            )
            .unwrap()
    };
    engine.run_frames(20, 1.0 / 60.0);
    assert!(matches!(engine.resources().get::<NavBuilds>().unwrap().status(id2).unwrap(), BuildStatus::Published { revision: 2, .. }));

    let stale = {
        let builds = engine.resources_mut().get_mut::<NavBuilds>().unwrap();
        builds.request_asset(
            AssetLoadRequest::for_map("world", store, Key::parse("v1.efnav").unwrap(), Some([0x01; 32])).with_input_revision(2),
        )
    };
    assert_eq!(stale.unwrap_err(), BakeError::Superseded);
}
