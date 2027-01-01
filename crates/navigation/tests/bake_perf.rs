//! Ignored release bake performance benchmarks covering scenes 4, 5 and 7 of 19.2,
//! table 19.1 cooperative bake targets, the first step of a large carved bake, and the
//! 256 x 256 m offline Ground3D target.
//!
//! Run individual benchmarks in release:
//! `cargo test --offline -p efeengine-navigation --release --test bake_perf -- --ignored --nocapture <name>`

#[path = "fixtures/perf/alloc.rs"]
mod alloc_count;
#[path = "fixtures/perf/mod.rs"]
mod scenes;

use std::time::Instant;

use efeengine_core::math::Vec3;
use efeengine_core::prelude::*;
use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakeSchedulerConfig, BakeStage, CarveConfig, Ground3DJob,
    NavBuilds, NavCarving, NavConfig, Navigation, NavigationPlugin, NormalizedGround3D, Obstacle, ObstacleEffect, ObstacleShape,
};
use scenes::Dist;

fn run_cooperative_bench(label: &str, input: BakeInput, cfg: BakeConfig, limits: BakeLimits, budget: BakeBudget) {
    let mut times = Vec::with_capacity(if budget.max_work == 1 { 2_000_000 } else { 32_768 });
    let ((map, stage_max, capture_us, gen_us, val_us, pub_us), allocs) = alloc_count::measure(|| {
        let t_new = Instant::now();
        let mut job = BakeJob::new(input, cfg, limits).expect("create bake job");
        let capture_us = t_new.elapsed().as_nanos() as f64 / 1000.0;
        let mut gen_ns = 0u64;
        let mut val_ns = 0u64;
        let mut max_stage = (0u64, BakeStage::Normalize);
        let map = loop {
            let st_before = job.stats().stage;
            let t0 = Instant::now();
            let res = job.step(budget).expect("step");
            let dt = t0.elapsed().as_nanos() as u64;
            times.push(dt);
            if dt > max_stage.0 {
                max_stage = (dt, st_before);
            }
            if st_before == BakeStage::Validate {
                val_ns += dt;
            } else {
                gen_ns += dt;
            }
            if let BakeProgress::Complete(m) = res {
                break m;
            }
        };
        let t_pub = Instant::now();
        let mut nav = Navigation::new(NavConfig::default());
        let _ = nav.insert_map("bench", map.mesh.clone()).expect("insert");
        nav.publish_pending();
        let pub_us = t_pub.elapsed().as_nanos() as f64 / 1000.0;
        (map, max_stage, capture_us, gen_ns as f64 / 1000.0, val_ns as f64 / 1000.0, pub_us)
    });
    let d = Dist::from_nanos(times);
    println!(
        "{} max_stage={:?} capture={capture_us:.1}us gen={gen_us:.1}us val={val_us:.1}us pub={pub_us:.1}us peak_heap={:.2}MiB allocs={} regions={} transitions={}",
        d.fmt_line(label),
        stage_max.1,
        allocs.peak_live as f64 / (1024.0 * 1024.0),
        allocs.allocs,
        map.mesh.region_count(),
        map.mesh.transition_count()
    );
}

#[test]
#[ignore = "release bake benchmark: scene 4 stacked warehouse (5 floors, ramps, stairs, mezzanines, low ceilings)"]
fn bake_perf_scene4_stacked_warehouse() {
    let (input, cfg) = scenes::stacked_warehouse_input();
    let limits = BakeLimits { max_scratch_bytes: 256 << 20, ..BakeLimits::default() };

    let t0 = Instant::now();
    let norm = NormalizedGround3D::new(&input, cfg.quantizer, limits).expect("normalize");
    println!("scene4_normalize_blocking={:.2}ms tris={}", t0.elapsed().as_secs_f64() * 1000.0, norm.triangles().len());

    run_cooperative_bench(
        "scene4_warehouse_coop_default",
        BakeInput::Ground3D(input.clone()),
        cfg,
        limits,
        BakeBudget::cooperative_default(),
    );
    run_cooperative_bench("scene4_warehouse_work1", BakeInput::Ground3D(input), cfg, limits, BakeBudget::work(1));
}

#[test]
#[ignore = "release bake benchmark: scene 5 platform tower (500 intervals, 100 ladders)"]
fn bake_perf_scene5_platform_tower() {
    let (input, cfg) = scenes::platform_tower_input();
    let limits = BakeLimits::default();
    run_cooperative_bench(
        "scene5_platform_coop_default",
        BakeInput::Platform2D(input.clone()),
        cfg,
        limits,
        BakeBudget::cooperative_default(),
    );
    run_cooperative_bench("scene5_platform_work1", BakeInput::Platform2D(input), cfg, limits, BakeBudget::work(1));
}

#[test]
#[ignore = "release bake benchmark: scene 7 pathological bake (huge tri, overlaps, narrow spans, long rings)"]
fn bake_perf_scene7_pathological() {
    let (g_in, g_cfg) = scenes::pathological_ground_input();
    let g_limits = BakeLimits { max_scratch_bytes: 512 << 20, ..BakeLimits::default() };
    let mut g_job = BakeJob::new(BakeInput::Ground3D(g_in.clone()), g_cfg, g_limits).expect("job");
    let rejected = loop {
        match g_job.step(BakeBudget::unlimited()) {
            Ok(BakeProgress::Pending(_)) => {}
            Ok(BakeProgress::Complete(_)) => break None,
            Err(e) => break Some(e.to_string()),
        }
    };
    println!("scene7_ground3d_default_limit: result={rejected:?}");
    let g_limits_open = BakeLimits { max_cells: 4_000_000, max_scratch_bytes: 512 << 20, ..BakeLimits::default() };
    run_cooperative_bench("scene7_ground3d_open_coop", BakeInput::Ground3D(g_in), g_cfg, g_limits_open, BakeBudget::cooperative_default());

    let (t_in, t_cfg) = scenes::pathological_topdown_input();
    let t_limits = BakeLimits { max_cells: 1_000_000, max_scratch_bytes: 256 << 20, ..BakeLimits::default() };
    run_cooperative_bench("scene7_topdown_work1", BakeInput::TopDown2D(t_in), t_cfg, t_limits, BakeBudget::work(1));
}

#[test]
#[ignore = "release bake benchmark: first step alone of a carved bake of a large Ground3D source"]
fn bake_perf_large_carve_first_step() {
    let (input, cfg) = scenes::terrain_ground_input(64, 1.0);
    let limits = BakeLimits { max_scratch_bytes: 256 << 20, ..BakeLimits::default() };
    let norm = NormalizedGround3D::new(&input, cfg.quantizer, limits).expect("normalize");
    let tri_count = norm.triangles().len();
    let mesh = {
        let mut job = BakeJob::from_kernel(Box::new(Ground3DJob::from_normalized(norm.clone(), 1, limits).expect("job")));
        loop {
            if let BakeProgress::Complete(m) = job.step(BakeBudget::unlimited()).expect("step") {
                break m.mesh;
            }
        }
    };

    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::new().with_carving(CarveConfig { settle_ticks: 1, max_obstacles_per_map: 64 })).expect("plugin");
    e.insert_resource(NavBuilds::new(BakeSchedulerConfig {
        use_workers: false,
        cooperative_budget: BakeBudget::work(1),
        ..BakeSchedulerConfig::default()
    }));
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("terrain", mesh).unwrap();
    let mut nav = e.resources_mut().remove::<Navigation>().unwrap();
    e.resources_mut()
        .get_mut::<NavCarving>()
        .unwrap()
        .register_source(&nav, map, BakeInput::NormalizedGround3D(norm), cfg, limits)
        .unwrap();
    nav.add_obstacle(
        map,
        Obstacle {
            shape: ObstacleShape::Box3 {
                center: Vec3::new(32.0, 0.5, 32.0),
                half: Vec3::new(1.0, 1.0, 1.0),
                rotation: efeengine_core::math::Quat::IDENTITY,
            },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 0,
            carve: true,
        },
    )
    .unwrap();
    e.resources_mut().insert(nav);
    // Tick 1 publishes the obstacle; tick 2 starts settling (settle_ticks = 1);
    // tick 3 queues the carved bake and runs step 1 cooperatively (CarveBakeKernel Prepare).
    e.run_frames(1, 1.0 / 60.0);
    e.run_frames(1, 1.0 / 60.0);
    let ((), first_step_allocs) = alloc_count::measure(|| {
        let t0 = Instant::now();
        e.run_frames(1, 1.0 / 60.0);
        let first_us = t0.elapsed().as_nanos() as f64 / 1000.0;
        let active = e.resources().get::<NavBuilds>().unwrap().active_count();
        let queued = e.resources().get::<NavBuilds>().unwrap().queued_count();
        println!(
            "large_carve_first_step_tick: tris={tri_count} step1_time={first_us:.2}us ({:.3}ms) active={active} queued={queued}",
            first_us / 1000.0
        );
    });
    println!(
        "large_carve_first_step_allocs: allocs={} bytes={} peak_heap={:.2}MiB",
        first_step_allocs.allocs,
        first_step_allocs.bytes,
        first_step_allocs.peak_live as f64 / (1024.0 * 1024.0)
    );
}

#[test]
#[ignore = "release bake benchmark: 256 x 256 m Ground3D at 0.25 m resolution offline target"]
fn bake_perf_256m_ground_target() {
    let (input, cfg) = scenes::terrain_ground_input(256, 2.0);
    let limits = BakeLimits {
        max_input_points: 200_000,
        max_regions: 500_000,
        max_vertices: 2_000_000,
        max_transitions: 2_000_000,
        max_cells: 2_000_000,
        max_scratch_bytes: 512 << 20,
        ..BakeLimits::default()
    };
    let ((res, elapsed_ms), allocs) = alloc_count::measure(|| {
        let t0 = Instant::now();
        let mut job = BakeJob::new(BakeInput::Ground3D(input), cfg, limits).expect("job");
        let out = loop {
            match job.step(BakeBudget::unlimited()) {
                Ok(BakeProgress::Complete(m)) => break Ok(m),
                Ok(BakeProgress::Pending(_)) => {}
                Err(e) => break Err(e),
            }
        };
        (out, t0.elapsed().as_secs_f64() * 1000.0)
    });
    match res {
        Ok(m) => println!(
            "ground3d_256m_0.25m: elapsed={elapsed_ms:.1}ms peak_heap={:.2}MiB allocs={} regions={} transitions={}",
            allocs.peak_live as f64 / (1024.0 * 1024.0),
            allocs.allocs,
            m.mesh.region_count(),
            m.mesh.transition_count()
        ),
        Err(e) => println!(
            "ground3d_256m_0.25m: ERR={e} elapsed={elapsed_ms:.1}ms peak_heap={:.2}MiB",
            allocs.peak_live as f64 / (1024.0 * 1024.0)
        ),
    }
}
