//! Steady-frame allocation test for `Quads2D`, `quads_extract` and `layer_steps`.
//! Lives in its own integration test binary so the counting global allocator stays isolated.
#![cfg(feature = "client")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::engine::window::WindowDesc;
use efeengine_core::prelude::*;
use efeengine_core::render::{Blend, LayerStep, Quad2D, QuadStyle, Quads2D, RenderFrame, layer_steps};

struct CountingAlloc;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: forwards directly to `System` without altering layouts or pointers.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCS.with(|c| c.set(c.get() + 1));
        }
        // SAFETY: forwarded to `System::alloc` with the same layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded to `System::dealloc` with the same pointer and layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

#[test]
fn steady_frame_quads_extract_and_layer_steps_do_not_allocate() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.create_window(WindowDesc::new("second")).expect("secondary window");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));

    let measure = Arc::new(AtomicBool::new(false));
    let m_start = Arc::clone(&measure);
    let m_end = Arc::clone(&measure);
    let mut steps: Vec<LayerStep> = Vec::with_capacity(64);
    let mut total_measured_allocs = 0usize;

    engine
        .add_system(Stage::RenderExtract, move |cx| {
            let quads = cx.resources.get_mut::<Quads2D>().expect("Quads2D");
            if m_start.load(Ordering::Relaxed) {
                ALLOCS.with(|c| c.set(0));
                COUNTING.with(|c| c.set(true));
            }
            // Push 40 unsorted batches (> 20 so merge sort runs multiple passes).
            for i in 0..40u32 {
                let layer = (39 - i as i32) % 7 - 3;
                let rank = ((i * 13) % 30) as u8;
                quads.push(
                    Entity::DANGLING,
                    QuadStyle { layer, rank, texture: TextureHandle { id: i % 3 }, blend: Blend::Alpha, filter: None },
                    [Quad2D {
                        center: [i as f32, 0.0],
                        axis_x: [4.0, 0.0],
                        axis_y: [0.0, 4.0],
                        uv_min: [0.0, 0.0],
                        uv_max: [1.0, 1.0],
                        color: [1.0; 4],
                    }],
                );
            }
        })
        .order(order::USER + 1);

    let alloc_log = Arc::new(std::sync::Mutex::new(Vec::<usize>::new()));
    let log_end = Arc::clone(&alloc_log);
    engine
        .add_system(Stage::RenderExtract, move |cx| {
            let frame = cx.resources.get::<RenderFrame>().expect("RenderFrame");
            layer_steps(&frame.d2.sprites, &frame.d2.quads.batches, &[0, 2], &mut steps);
            if m_end.load(Ordering::Relaxed) {
                COUNTING.with(|c| c.set(false));
                let n = ALLOCS.with(Cell::get);
                log_end.lock().unwrap().push(n);
            }
            assert_eq!(frame.d2.quads.quads.len(), 40);
            assert_eq!(frame.d2.quads.batches.len(), 40);
            assert!(!steps.is_empty());
        })
        .order(order::LATE + 1);

    // Warm up the ping-pong `Arc<QuadList>` buffers, `sort_scratch`, and `steps`.
    for _ in 0..4 {
        engine.tick();
    }

    measure.store(true, Ordering::Relaxed);
    for _ in 0..6 {
        engine.tick();
    }
    let recorded = alloc_log.lock().unwrap().clone();
    assert_eq!(recorded.len(), 6);
    for n in recorded {
        total_measured_allocs += n;
    }
    assert_eq!(total_measured_allocs, 0, "steady frames allocated inside push/quads_extract/layer_steps");
}
