//! Shared helpers and source builders for the carving integration tests.

use efeengine_core::math::{Vec2, Vec3};
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ALGORITHM_REVISION, AgentProfile, AssetLimits, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress,
    BakeSchedulerConfig, BakedMap, CarveConfig, CarveStatus, GroundBakeSettings, GroundInput, NavBuilds, NavCarving, NavConfig, NavError,
    NavExtent, NavFilter, NavPath, NavSnapshot, Navigation, NavigationPlugin, PathQuery, PlatformBakeConfig, PlatformInput,
    PlatformProfile, PlatformSolid, PlatformSurfaceInput, Polygon2, SearchScratch, TopDownBakeConfig, TopDownInput, Triangle3,
    encode_navmesh, find_path_blocking,
};

pub(super) fn search_once(snap: &NavSnapshot, mut q: PathQuery, cap: usize) -> Result<NavPath, NavError> {
    let mut path = NavPath::with_capacity(1024, 1024, 64);
    q.max_states = cap as u32;
    let scratch = SearchScratch::with_capacity(cap, cap)?;
    find_path_blocking(snap.clone(), q, NavFilter::all(), scratch, &mut path)?;
    Ok(path)
}

pub(super) fn ground_ext(h: f32) -> NavExtent {
    NavExtent { horizontal: h, up: 1.0, down: 1.0 }
}

pub(super) const DT: f64 = 1.0 / 60.0;

pub(super) fn mesh_hash(mesh: &efeengine_navigation::NavMesh) -> [u8; 32] {
    let baked = BakedMap {
        mode: mesh.mode(),
        input_hash: [0; 32],
        input_revision: 1,
        algorithm_revision: ALGORITHM_REVISION,
        mesh: mesh.clone(),
        diagnostics: Vec::new(),
        max_clearance_loss: 0.0,
    };
    let bytes = encode_navmesh(&baked, &AssetLimits::default()).expect("encode_navmesh");
    *blake3::hash(&bytes).as_bytes()
}

pub(super) fn bake_blocking(input: BakeInput, cfg: BakeConfig, limits: BakeLimits) -> efeengine_navigation::NavMesh {
    let mut job = BakeJob::new(input, cfg, limits).expect("bake job");
    loop {
        match job.step(BakeBudget::unlimited()).expect("bake step") {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(m) => return m.mesh,
        }
    }
}

pub(super) fn topdown_floor_source(size: f32) -> (TopDownInput, BakeConfig, BakeLimits) {
    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, size, size, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.35).with_top_down(TopDownBakeConfig::new(0.35).with_cell_sizes(0.25, 4.0));
    (input, cfg, BakeLimits::default())
}

pub(super) fn platform_floor_source(width: f32) -> (PlatformInput, BakeConfig, BakeLimits) {
    let profile = PlatformProfile { jump_height: 0.0, ..PlatformProfile::default_meters() };
    let mut input = PlatformInput::default();
    input.surfaces.push(PlatformSurfaceInput::solid(Vec2::new(0.0, 0.0), Vec2::new(width, 0.0), 0, 1));
    input.solids.push(PlatformSolid::rect(0.0, -1.0, width, 0.0, 0, 1));
    let cfg = BakeConfig::platformer(PlatformBakeConfig::new(profile));
    (input, cfg, BakeLimits::default())
}

pub(super) fn ground_floor_source(size: f32) -> (GroundInput, BakeConfig, BakeLimits) {
    let a = Vec3::new(0.0, 0.0, 0.0);
    let b = Vec3::new(0.0, 0.0, size);
    let c = Vec3::new(size, 0.0, size);
    let d = Vec3::new(size, 0.0, 0.0);
    let settings = GroundBakeSettings::new(AgentProfile::ground_default()).with_cell_sizes(0.25, 0.0625).with_tile_cells(64);
    let input = GroundInput::new(vec![Triangle3::new(a, b, c, 0, 1), Triangle3::new(a, c, d, 0, 1)], settings);
    let cfg = BakeConfig::top_down(0.35);
    (input, cfg, BakeLimits::default())
}

pub(super) fn make_engine(carve: CarveConfig, use_workers: bool, coop_work: u64) -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    let build_cfg = BakeSchedulerConfig { use_workers, cooperative_budget: BakeBudget::work(coop_work), ..Default::default() };
    e.add_plugin(NavigationPlugin::with_config(NavConfig::default()).with_agents().with_build_config(build_cfg).with_carving(carve))
        .expect("nav plugin");
    e
}

pub(super) fn point_to_segment_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq <= 1.0e-12 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

pub(super) fn seg_dist_to_point(a: Vec2, b: Vec2, p: Vec2) -> f32 {
    point_to_segment_dist(p, a, b)
}

/// Exact distance in 2D between segment `[a, b]` and oriented box `(center, half, angle)`.
pub(super) fn seg_dist_to_box2(a: Vec2, b: Vec2, center: Vec2, half: Vec2, angle: f32) -> f32 {
    let (s, c) = libm::sincos(-f64::from(angle));
    let to_local = |p: Vec2| {
        let d = p - center;
        let dx = f64::from(d.x);
        let dy = f64::from(d.y);
        Vec2::new((dx * c - dy * s) as f32, (dx * s + dy * c) as f32)
    };
    let la = to_local(a);
    let lb = to_local(b);
    let mut min_d = f32::INFINITY;
    for i in 0..=64 {
        let t = (i as f32) / 64.0;
        let p = la.lerp(lb, t);
        let dx = (p.x.abs() - half.x).max(0.0);
        let dy = (p.y.abs() - half.y).max(0.0);
        min_d = min_d.min((dx * dx + dy * dy).sqrt());
    }
    min_d
}

pub(super) fn step_tick(e: &mut Engine) {
    let before = e.resources().get::<Navigation>().unwrap().stats().current_tick;
    for _ in 0..8 {
        e.run_frames(1, DT);
        if e.resources().get::<Navigation>().unwrap().stats().current_tick > before {
            return;
        }
    }
    panic!("Engine did not advance a fixed tick");
}

pub(super) fn run_until_idle(e: &mut Engine, map: efeengine_navigation::MapId, max_frames: usize) -> bool {
    // Advance at least one real fixed tick so staged ops publish and `nav_carve` observes them.
    step_tick(e);
    for _ in 0..max_frames {
        let status = e.resources().get::<NavCarving>().unwrap().status(map);
        let pending_empty = e.resources().get::<NavBuilds>().unwrap().is_empty();
        if status == CarveStatus::Idle && pending_empty {
            return true;
        }
        e.run_frames(1, DT);
    }
    false
}
