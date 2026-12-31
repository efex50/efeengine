//! Performance and steady-state zero-allocation check for 10,000 live 2D particles.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use efeengine_core::glam::Vec2;
use efeengine_core::prelude::*;
use efeengine_particles::{ParticleEmitter2D, Particles2D, Particles2DPlugin};

struct CountingAlloc;

static COUNTING: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

// SAFETY: forwards all allocations unchanged to `System` and only bumps atomics.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: caller upholds `GlobalAlloc::alloc` contract for `System::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: caller upholds `GlobalAlloc::dealloc` contract for `System::dealloc`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: caller upholds `GlobalAlloc::realloc` contract for `System::realloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[test]
fn ten_thousand_particles_step_and_extract_without_steady_allocations() {
    let dt = 1.0 / 60.0;
    let mut e = Engine::with_config(EngineConfig { fixed_dt: dt, size: (1920, 1080), ..EngineConfig::headless() }).unwrap();
    e.add_plugin(Particles2DPlugin).unwrap();
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));

    // Two emitters of 5,000 live particles each = 10,000 total (under per-emitter 8,192 cap).
    let mut emitters = Vec::new();
    for i in 0..2 {
        let em = e.world_mut().spawn((
            Transform::from_position(Vec2::new(if i == 0 { -100.0 } else { 100.0 }, 0.0)),
            ParticleEmitter2D {
                max_particles: 5_000,
                rate: 0.0,
                lifetime: Vec2::splat(100.0),
                speed: Vec2::new(5.0, 20.0),
                spread: std::f32::consts::PI,
                gravity: Vec2::new(0.0, -5.0),
                drag: 0.0,
                size: Vec2::new(4.0, 4.0),
                spin: Vec2::new(-1.0, 1.0),
                color_start: [1.0, 0.8, 0.4, 1.0],
                color_end: [1.0, 0.2, 0.1, 0.5],
                seed: i as u32 + 1,
                ..ParticleEmitter2D::default()
            },
        ));
        emitters.push(em);
    }

    {
        let p = e.resources_mut().get_mut::<Particles2D>().unwrap();
        for &em in &emitters {
            p.burst(em, 5_000);
        }
    }

    // Instrument step and extract around the plugin's exact schedule points (without allocating).
    let step_ns = Arc::new(AtomicU64::new(0));
    let extract_ns = Arc::new(AtomicU64::new(0));
    let step_allocs_sys = Arc::new(AtomicUsize::new(0));
    let extract_allocs_sys = Arc::new(AtomicUsize::new(0));
    let step_t0 = Arc::new(std::sync::Mutex::new(Instant::now()));
    let extract_t0 = Arc::new(std::sync::Mutex::new(Instant::now()));
    let measure_allocs = Arc::new(AtomicBool::new(false));

    let st0 = Arc::clone(&step_t0);
    let ma = Arc::clone(&measure_allocs);
    e.add_system(Stage::PostUpdate, move |_| {
        if ma.load(Ordering::Relaxed) {
            ALLOCS.store(0, Ordering::SeqCst);
            COUNTING.store(true, Ordering::SeqCst);
        }
        *st0.lock().unwrap() = Instant::now();
    })
    .order(order::TRANSFORM + 9);
    let st0 = Arc::clone(&step_t0);
    let sns = Arc::clone(&step_ns);
    let ma = Arc::clone(&measure_allocs);
    let sa = Arc::clone(&step_allocs_sys);
    e.add_system(Stage::PostUpdate, move |_| {
        sns.fetch_add(st0.lock().unwrap().elapsed().as_nanos() as u64, Ordering::Relaxed);
        if ma.load(Ordering::Relaxed) {
            COUNTING.store(false, Ordering::SeqCst);
            sa.fetch_add(ALLOCS.load(Ordering::SeqCst), Ordering::Relaxed);
        }
    })
    .order(order::TRANSFORM + 11);

    let et0 = Arc::clone(&extract_t0);
    let ma = Arc::clone(&measure_allocs);
    e.add_system(Stage::RenderExtract, move |_| {
        if ma.load(Ordering::Relaxed) {
            ALLOCS.store(0, Ordering::SeqCst);
            COUNTING.store(true, Ordering::SeqCst);
        }
        *et0.lock().unwrap() = Instant::now();
    })
    .order(order::USER + 49);
    let et0 = Arc::clone(&extract_t0);
    let ens = Arc::clone(&extract_ns);
    let ma = Arc::clone(&measure_allocs);
    let ea = Arc::clone(&extract_allocs_sys);
    e.add_system(Stage::RenderExtract, move |_| {
        ens.fetch_add(et0.lock().unwrap().elapsed().as_nanos() as u64, Ordering::Relaxed);
        if ma.load(Ordering::Relaxed) {
            COUNTING.store(false, Ordering::SeqCst);
            ea.fetch_add(ALLOCS.load(Ordering::SeqCst), Ordering::Relaxed);
        }
    })
    .order(order::USER + 51);

    // Warm up pools, Quads2D buffers and RenderFrame allocations.
    e.run_frames(5, dt);
    assert_eq!(e.resources().get::<Particles2D>().unwrap().total_live(), 10_000);
    assert_eq!(e.render_frame().d2.quads.quads.len(), 10_000);

    // Measure 50 steady frames (time + allocations inside step and extract).
    step_ns.store(0, Ordering::Relaxed);
    extract_ns.store(0, Ordering::Relaxed);
    step_allocs_sys.store(0, Ordering::Relaxed);
    extract_allocs_sys.store(0, Ordering::Relaxed);
    measure_allocs.store(true, Ordering::SeqCst);
    let frames = 50usize;
    let t_full = Instant::now();
    for _ in 0..frames {
        e.run_frames(1, dt);
    }
    let full_ms = t_full.elapsed().as_secs_f64() * 1000.0 / frames as f64;
    measure_allocs.store(false, Ordering::SeqCst);
    let step_ms = step_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0 / frames as f64;
    let extract_ms = extract_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0 / frames as f64;
    let step_allocs = step_allocs_sys.load(Ordering::Relaxed);
    let extract_allocs = extract_allocs_sys.load(Ordering::Relaxed);

    assert_eq!(step_allocs, 0, "expected 0 allocations during steady step, got {step_allocs}");
    assert_eq!(extract_allocs, 0, "expected 0 allocations during steady extract, got {extract_allocs}");
    eprintln!(
        "[perf] 10,000 live particles: step={step_ms:.4} ms, extract={extract_ms:.4} ms, full_frame={full_ms:.4} ms, step_allocs={step_allocs}, extract_allocs={extract_allocs}"
    );
}
