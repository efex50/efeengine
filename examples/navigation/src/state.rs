//! Headless state and fixed-tick simulation logic for `examples/navigation`.
//!
//! Works without a window, renderer or GPU so automated tests can drive scene switching, layer
//! toggles, start/goal updates, request bursts and fixed-tick scheduling directly.

use efeengine_core::math::{Vec2, Vec3};
use efeengine_core::prelude::*;
use efeengine_navigation::{
    AREA_COST_ONE_Q8, AssetLoadRequest, BakeBudget, BakeId, BakeSchedulerConfig, BuildStatus, CarveConfig, CarveStatus, FilterId, MapId,
    NavBuilds, NavCarving, NavConfig, NavDebugLayers, NavDebugStats, NavFilter, NavMode, NavPoint, Navigation, NavigationPlugin,
    ObstacleId, PathQuery, RequestId, RequestPriority, RequestStatus,
};
use efeengine_platform::Bytes;
use efeengine_platform::fs::{AssetStore, Key, MemoryAssets};

use crate::controls::Controls;
use crate::maps::DemoScene;

/// Cycle order for interactive `work_per_tick` tuning (`B` key).
pub const BUDGET_PRESETS: [u64; 4] = [4, 16, 64, 256];

/// Layer toggle slots mapped to `F1..=F8` (`F9` restores all).
pub const LAYER_GROUPS: [(&str, NavDebugLayers); 8] = [
    ("Out", NavDebugLayers::OUTLINES),
    ("Prt", NavDebugLayers::PORTALS.or(NavDebugLayers::WAYPOINT_EDGES)),
    ("Blk", NavDebugLayers::BLOCKED_BOUNDARIES),
    ("Area", NavDebugLayers::AREA_BOUNDARIES),
    ("Srch", NavDebugLayers::SEARCH),
    ("Cor", NavDebugLayers::CORRIDOR),
    ("Path", NavDebugLayers::PATH.or(NavDebugLayers::PARTIAL_ENDPOINT)),
    ("Lnk", NavDebugLayers::LINKS),
];

/// Demo state resource shared by headless tests, input handling, debug bridges and the HUD.
pub struct DemoState {
    /// Active demonstration scene.
    pub scene: DemoScene,
    /// Map handles inserted into [`Navigation`], indexed by `DemoScene::index`.
    pub maps: [MapId; DemoScene::ALL.len()],
    /// Secondary top-down map loaded asynchronously from `assets/navigation/topdown-room.efnav` (`M`).
    pub topdown_baked_map: MapId,
    /// Pending asset load job for [`Self::topdown_baked_map`], if still loading.
    pub topdown_baked_load: Option<BakeId>,
    /// Verified canonical input hash reported after loading `topdown-room.efnav`.
    pub topdown_baked_hash: Option<[u8; 32]>,
    /// Load error message if `topdown-room.efnav` failed verification.
    pub topdown_baked_error: Option<String>,
    /// When `true` and on [`DemoScene::TopDown2DRoom`], use the `.efnav` map once loaded.
    pub topdown_use_baked: bool,
    /// Region count of the `.efnav` `TopDown2D` map (shown in HUD).
    pub topdown_baked_regions: usize,
    /// Conservative clearance-loss upper bound of the `.efnav` `TopDown2D` map.
    pub topdown_baked_loss: f32,
    /// Weighted filter making area 1 cost 3× as much as area 0.
    pub filter: FilterId,
    /// Enabled debug draw layers.
    pub layers: NavDebugLayers,
    /// Active scheduler work budget per fixed tick.
    pub work_per_tick: u64,
    /// Current query start point.
    pub start: NavPoint,
    /// Current query goal point.
    pub goal: NavPoint,
    /// Active preset route index for the current scene.
    pub preset_index: usize,
    /// Highlighted request drawn with live frontier/closed states or final path/corridor.
    pub active_request: Option<RequestId>,
    /// Extra burst requests so waiting and running queues can be observed live.
    pub burst_requests: Vec<RequestId>,
    /// Latest status of `active_request`.
    pub last_status: RequestStatus,
    /// Point count of the latest completed/partial path.
    pub last_points: usize,
    /// Graph cost of the latest completed/partial path.
    pub last_cost: u64,
    /// Geometric length of the latest completed/partial path.
    pub last_length: f32,
    /// Action count of the latest completed/partial path.
    pub last_actions: usize,
    /// Debug extraction counts from the most recent rendered frame.
    pub debug_stats: NavDebugStats,
    /// Number of complete or partial paths found per scene.
    pub paths_found_per_scene: [u64; DemoScene::ALL.len()],
    /// Current FPS estimate (updated by the window loop).
    pub fps: f32,
    /// Active droppable box obstacle in `TopDown2DRoom` (`O` key).
    pub demo_obstacle: Option<ObstacleId>,
    /// Whether the door link (`link_id = 10`) in `TopDown2DRoom` is open (`E` key).
    pub topdown_door_open: bool,
    /// Re-submit the primary demo path once this map's overlay revision advances past the recorded value.
    pub pending_overlay_replan: Option<(MapId, u64)>,
    /// Last seen topology revision of `TopDown2DColliders` (re-paths automatically after a carve publish).
    pub colliders_map_rev: u64,
    /// Latest carving status of `TopDown2DColliders` for HUD display.
    pub colliders_carve_status: CarveStatus,
    /// Whether autoplay cycles presets, modes and request bursts automatically.
    pub autoplay: bool,
    autoplay_timer: f32,
    autoplay_step: usize,
    next_owner: u64,
}

impl DemoState {
    /// Return the live [`MapId`] of the current scene.
    pub fn active_map(&self) -> MapId {
        if self.scene == DemoScene::TopDown2DRoom && self.topdown_use_baked && self.topdown_baked_map.is_valid() {
            self.topdown_baked_map
        } else {
            self.maps[self.scene.index()]
        }
    }

    /// Toggle the `TopDown2DRoom` scene between its authored mesh and outline-generated mesh (`M`).
    pub fn toggle_topdown_source(&mut self, nav: &mut Navigation) {
        self.topdown_use_baked = !self.topdown_use_baked;
        if self.scene == DemoScene::TopDown2DRoom {
            self.clear_burst(nav);
            self.last_points = 0;
            self.last_cost = 0;
            self.last_length = 0.0;
            self.last_actions = 0;
            self.submit_primary(nav);
        }
    }

    /// Submit a fresh highlighted path request for `(self.start, self.goal)` on `self.scene`.
    pub fn submit_primary(&mut self, nav: &mut Navigation) -> Option<RequestId> {
        if let Some(old) = self.active_request.take() {
            let _ = nav.release(old);
        }
        let mut q = PathQuery::new(self.active_map(), self.start, self.goal, self.filter, self.scene.extent());
        q.allow_partial = true;
        q.priority = RequestPriority::High;
        q.owner = 1;
        match nav.request_path(q) {
            Ok(id) => {
                self.active_request = Some(id);
                self.last_status = RequestStatus::Queued;
                Some(id)
            }
            Err(err) => {
                self.last_status = RequestStatus::Failed(err);
                None
            }
        }
    }

    /// Enqueue a burst of requests across presets so waiting/running counts climb visibly.
    pub fn submit_burst(&mut self, nav: &mut Navigation, count: usize) {
        let presets = self.scene.presets();
        for i in 0..count {
            let (s, g) = presets[i % presets.len()];
            self.next_owner += 1;
            let mut q = PathQuery::new(self.active_map(), s, g, self.filter, self.scene.extent());
            q.allow_partial = true;
            q.priority = if i % 4 == 0 { RequestPriority::Urgent } else { RequestPriority::Normal };
            q.owner = self.next_owner;
            if let Ok(id) = nav.request_path(q) {
                self.burst_requests.push(id);
            }
        }
        self.submit_primary(nav);
    }

    /// Switch to `scene`, reset start/goal to its first preset and submit a primary request.
    pub fn switch_scene(&mut self, nav: &mut Navigation, scene: DemoScene) {
        self.clear_burst(nav);
        self.scene = scene;
        self.preset_index = 0;
        let (s, g) = scene.presets()[0];
        self.start = s;
        self.goal = g;
        self.last_points = 0;
        self.last_cost = 0;
        self.last_length = 0.0;
        self.last_actions = 0;
        self.submit_primary(nav);
    }

    /// Advance to the next preset start/goal pair for the current scene.
    pub fn next_preset(&mut self, nav: &mut Navigation) {
        let presets = self.scene.presets();
        self.preset_index = (self.preset_index + 1) % presets.len();
        let (s, g) = presets[self.preset_index];
        self.start = s;
        self.goal = g;
        self.submit_primary(nav);
    }

    /// Update either `start` or `goal` (matching the current scene's dimension) and requery.
    pub fn set_endpoint(&mut self, nav: &mut Navigation, is_start: bool, point: NavPoint) {
        if !point.matches_mode(self.scene.mode()) {
            return;
        }
        if is_start {
            self.start = point;
        } else {
            self.goal = point;
        }
        self.submit_primary(nav);
    }

    /// Nudge either `start` or `goal` in the active navigation plane and requery.
    pub fn nudge_endpoint(&mut self, nav: &mut Navigation, is_start: bool, dx: f32, dy: f32) {
        let target = if is_start { &mut self.start } else { &mut self.goal };
        match (self.scene.mode(), target) {
            (NavMode::Ground3D, NavPoint::Three(v)) => {
                v.x += dx;
                v.z -= dy; // Match screen/top-down up (-Z).
            }
            (NavMode::TopDown2D | NavMode::Platform2D, NavPoint::Two(v)) => {
                v.x += dx;
                v.y += dy;
            }
            _ => return,
        }
        self.submit_primary(nav);
    }

    /// Toggle layer group `idx` (`0..LAYER_GROUPS.len()`).
    pub fn toggle_layer_group(&mut self, idx: usize) {
        if let Some(&(_, bits)) = LAYER_GROUPS.get(idx) {
            self.layers = self.layers.toggle(bits);
        }
    }

    /// Restore all debug layers.
    pub fn reset_layers(&mut self) {
        self.layers = NavDebugLayers::ALL;
    }

    /// Release all finished burst requests.
    fn clear_burst(&mut self, nav: &mut Navigation) {
        for id in self.burst_requests.drain(..) {
            let _ = nav.release(id);
        }
    }

    /// Poll active/burst requests and record completed path counts.
    pub fn sync_from_nav(&mut self, nav: &mut Navigation) {
        if let Some((map, prev_rev)) = self.pending_overlay_replan
            && nav.overlay_revision(map) != prev_rev
        {
            self.pending_overlay_replan = None;
            if self.active_map() == map {
                self.submit_primary(nav);
            }
        }
        let colliders_map = self.maps[DemoScene::TopDown2DColliders.index()];
        if let Ok(rev) = nav.map_revision(colliders_map)
            && rev != self.colliders_map_rev
        {
            self.colliders_map_rev = rev;
            if self.scene == DemoScene::TopDown2DColliders {
                self.submit_primary(nav);
            }
        }
        if let Some(req) = self.active_request
            && let Ok(status) = nav.status(req)
        {
            let became_done = self.last_status.is_pending() && status.is_terminal();
            self.last_status = status;
            if let Ok(path) = nav.path(req) {
                self.last_points = path.points().len();
                self.last_cost = path.graph_cost;
                self.last_length = path.length;
                self.last_actions = path.actions().len();
                if became_done && matches!(status, RequestStatus::Complete | RequestStatus::Partial(_)) {
                    self.paths_found_per_scene[self.scene.index()] += 1;
                }
            }
        }
        let mut i = 0;
        while i < self.burst_requests.len() {
            let id = self.burst_requests[i];
            if nav.status(id).is_ok_and(|s| s.is_terminal()) {
                let _ = nav.release(id);
                self.burst_requests.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }
}

/// Build the weighted area filter (area 0 = 1×, area 1 = 3× cost).
pub fn weighted_filter() -> NavFilter {
    let mut f = NavFilter::all();
    f.area_cost_q8[1] = AREA_COST_ONE_Q8 * 3;
    f
}

/// Construct a [`Navigation`] resource preloaded with all 5 authored demo maps.
pub fn build_navigation(work_per_tick: u64) -> (Navigation, [MapId; DemoScene::ALL.len()], FilterId) {
    let cfg = NavConfig {
        work_per_tick: work_per_tick.max(1),
        concurrent_searches: 4,
        work_per_request_turn: 8,
        max_requests: 64,
        max_requests_per_owner: 16,
        ..Default::default()
    };
    let mut nav = Navigation::new(cfg);
    let maps = DemoScene::ALL.map(|scene| nav.insert_map(scene.slug(), scene.build_mesh()).expect("insert demo map"));
    let filter = nav.register_filter("weighted", weighted_filter()).expect("register filter");
    (nav, maps, filter)
}

/// Queue asynchronous loading of `assets/navigation/topdown-room.efnav` with expected source hash.
fn request_topdown_asset(builds: &mut NavBuilds) -> BakeId {
    let key = Key::parse(crate::maps::TOPDOWN_BAKED_ASSET_KEY).expect("valid asset key");
    let bytes: Bytes = crate::maps::TOPDOWN_BAKED_EFNAV.into();
    let store: std::sync::Arc<dyn AssetStore> = std::sync::Arc::new(MemoryAssets::new([(key.clone(), bytes)]));
    let expected_hash = crate::maps::topdown_room_expected_hash();
    let req = AssetLoadRequest::for_map("topdown2d_baked", store, key, Some(expected_hash)).with_input_revision(1);
    builds.request_asset(req).expect("queue topdown .efnav asset load")
}

/// Replace the active [`Navigation`] resource with a new `work_per_tick` budget and re-submit.
pub fn cycle_budget(cx: &mut Ctx<'_>) {
    let old_baked_mesh = cx
        .resources
        .get::<DemoState>()
        .and_then(|s| s.topdown_baked_map.is_valid().then_some(s.topdown_baked_map))
        .and_then(|id| cx.resources.get::<Navigation>().and_then(|n| n.snapshot(id).ok()))
        .map(|snap| snap.mesh().clone());
    let Some(mut state) = cx.resources.remove::<DemoState>() else { return };
    let next_idx = BUDGET_PRESETS.iter().position(|&b| b == state.work_per_tick).map_or(0, |i| (i + 1) % BUDGET_PRESETS.len());
    let next_budget = BUDGET_PRESETS[next_idx];
    let (mut nav, maps, filter) = build_navigation(next_budget);
    state.work_per_tick = next_budget;
    state.maps = maps;
    state.topdown_baked_map = match old_baked_mesh {
        Some(mesh) => nav.insert_map("topdown2d_baked", mesh).expect("re-insert loaded .efnav map"),
        None => MapId::INVALID,
    };
    state.filter = filter;
    state.active_request = None;
    state.burst_requests.clear();
    state.demo_obstacle = None;
    state.topdown_door_open = true;
    state.colliders_map_rev = nav.map_revision(maps[DemoScene::TopDown2DColliders.index()]).unwrap_or(1);
    if let Some(carving) = cx.resources.get_mut::<NavCarving>() {
        register_colliders_source(carving, &nav, maps[DemoScene::TopDown2DColliders.index()]);
    }
    state.submit_primary(&mut nav);
    cx.resources.insert(state);
    cx.resources.insert(nav);
}

fn register_colliders_source(carving: &mut NavCarving, nav: &Navigation, map: MapId) {
    if let Ok((input, cfg, limits)) = crate::collider_room::source()
        && let Err(err) = carving.register_source(nav, map, input, cfg, limits)
    {
        global_error(&format!("[navigation_demo] register colliders2d source: {err}"));
    }
}

/// Install the headless navigation runtime, all 5 authored maps, async `.efnav` load and `DemoState`.
pub fn setup_headless(engine: &mut Engine, controls: &Controls) {
    let (mut nav, maps, filter) = build_navigation(controls.work_per_tick);
    if !engine.has_plugin("efeengine-navigation") {
        let cfg = *nav.config();
        let build_cfg = BakeSchedulerConfig { use_workers: false, cooperative_budget: BakeBudget::work(2048), ..Default::default() };
        engine
            .add_plugin(NavigationPlugin::with_config(cfg).with_agents().with_build_config(build_cfg).with_carving(CarveConfig::default()))
            .expect("navigation plugin");
    }
    let colliders_map = maps[DemoScene::TopDown2DColliders.index()];
    if let Some(carving) = engine.resources_mut().get_mut::<NavCarving>() {
        register_colliders_source(carving, &nav, colliders_map);
    }
    let load_id = engine.resources_mut().get_mut::<NavBuilds>().map(request_topdown_asset);
    let scene = controls.scene;
    let (start, goal) = scene.presets()[0];
    let mut state = DemoState {
        scene,
        maps,
        topdown_baked_map: MapId::INVALID,
        topdown_baked_load: load_id,
        topdown_baked_hash: None,
        topdown_baked_error: None,
        topdown_use_baked: controls.baked,
        topdown_baked_regions: 0,
        topdown_baked_loss: 0.0,
        filter,
        layers: NavDebugLayers::ALL,
        work_per_tick: controls.work_per_tick.max(1),
        start,
        goal,
        preset_index: 0,
        active_request: None,
        burst_requests: Vec::new(),
        last_status: RequestStatus::Queued,
        last_points: 0,
        last_cost: 0,
        last_length: 0.0,
        last_actions: 0,
        debug_stats: NavDebugStats::default(),
        paths_found_per_scene: [0; DemoScene::ALL.len()],
        fps: 0.0,
        demo_obstacle: None,
        topdown_door_open: true,
        pending_overlay_replan: None,
        colliders_map_rev: nav.map_revision(colliders_map).unwrap_or(1),
        colliders_carve_status: CarveStatus::Idle,
        autoplay: controls.autoplay,
        autoplay_timer: 0.0,
        autoplay_step: 0,
        next_owner: 10,
    };
    state.submit_primary(&mut nav);
    let agent_map = maps[DemoScene::Platform2DAgent.index()];
    let building_map = maps[DemoScene::Ground3DBuilding.index()];
    engine.insert_resource(nav);
    engine.insert_resource(state);
    crate::agent_demo::EcsPlatformerDemo::install(engine, agent_map);
    crate::building_agent::BuildingAgent::install(engine, building_map);

    engine
        .add_system(Stage::Update, |cx| {
            let dt = cx.time.delta();
            if dt > 0.0
                && let Some(state) = cx.resources.get_mut::<DemoState>()
            {
                let inst = 1.0 / dt;
                state.fps = if state.fps == 0.0 { inst } else { state.fps * 0.9 + inst * 0.1 };
            }

            let mut fire_autoplay = false;
            if let Some(state) = cx.resources.get_mut::<DemoState>()
                && state.autoplay
            {
                state.autoplay_timer += dt;
                if state.autoplay_timer >= 1.5 {
                    state.autoplay_timer = 0.0;
                    state.autoplay_step += 1;
                    fire_autoplay = true;
                }
            }

            let Some(mut state) = cx.resources.remove::<DemoState>() else { return };
            let colliders_map = state.maps[DemoScene::TopDown2DColliders.index()];
            if let Some(carving) = cx.resources.get::<NavCarving>() {
                state.colliders_carve_status = carving.status(colliders_map);
            }
            let load_status = state.topdown_baked_load.and_then(|id| cx.resources.get::<NavBuilds>().and_then(|b| b.status(id).ok()));
            if let Some(nav) = cx.resources.get_mut::<Navigation>() {
                if let Some(st) = load_status {
                    match st {
                        BuildStatus::Published { map, input_hash, max_clearance_loss, .. } => {
                            state.topdown_baked_map = map;
                            state.topdown_baked_regions = nav.snapshot(map).map_or(0, |s| s.mesh().region_count());
                            state.topdown_baked_loss = max_clearance_loss;
                            state.topdown_baked_hash = Some(input_hash);
                            state.topdown_baked_load = None;
                            if state.topdown_use_baked && state.scene == DemoScene::TopDown2DRoom {
                                state.submit_primary(nav);
                            }
                        }
                        BuildStatus::Failed(err) => {
                            state.topdown_baked_error = Some(err.to_string());
                            state.topdown_baked_load = None;
                        }
                        BuildStatus::Cancelled | BuildStatus::Superseded => {
                            state.topdown_baked_load = None;
                        }
                        BuildStatus::Queued | BuildStatus::Running { .. } | BuildStatus::ReadyToPublish { .. } => {}
                    }
                }
                if fire_autoplay {
                    match state.autoplay_step % 3 {
                        1 => state.next_preset(nav),
                        2 => state.submit_burst(nav, 8),
                        _ => state.switch_scene(nav, state.scene.next()),
                    }
                }
                state.sync_from_nav(nav);
            }
            cx.resources.insert(state);
        })
        .name("nav_demo_state");
}

/// Helper converting a `Vec2` or `Vec3` ray hit into a clamped 3D point on the active scene.
pub fn ray_hit_ground(origin: Vec3, dir: Vec3, plane_y: f32) -> Option<Vec3> {
    if dir.y.abs() < 1e-4 {
        return None;
    }
    let t = (plane_y - origin.y) / dir.y;
    if t < 0.0 {
        return None;
    }
    Some(origin + dir * t)
}

/// Convert a 2D point directly into [`NavPoint::Two`].
pub fn point_2d(v: Vec2) -> NavPoint {
    NavPoint::Two(v)
}
