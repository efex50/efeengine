//! Steady-frame allocation test for `WorldTextCache` and `Text2DPlugin`.
//! Lives in its own integration test binary so the counting global allocator stays isolated.

#![cfg(not(target_arch = "wasm32"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use efeengine_core::prelude::*;
use efeengine_core::render::RenderFrame;
use efeengine_text2d::{Text2DPlugin, TextAlign, WorldText, WorldTextCache};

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
fn steady_frame_text2d_extract_does_not_allocate_shape_or_upload() {
    let mut engine = Engine::with_config(EngineConfig { size: (800, 600), ..EngineConfig::headless() }).expect("headless engine");
    engine.add_plugin(Text2DPlugin).expect("text2d");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    for i in 0..16 {
        let y = (i as f32 - 7.5) * 28.0;
        engine.world_mut().spawn((
            Transform::from_position(Vec2::new(0.0, y)),
            WorldText::new(format!("Label #{i}: Merhaba ŞĞÜÖÇİ"), 14.0).with_align(TextAlign::Center).with_wrap_width(220.0).with_layer(1),
        ));
    }

    let measure = Arc::new(AtomicBool::new(false));
    let m_start = Arc::clone(&measure);
    let m_end = Arc::clone(&measure);
    let log = Arc::new(std::sync::Mutex::new(Vec::<usize>::new()));
    let log_end = Arc::clone(&log);

    engine
        .add_system(Stage::RenderExtract, move |_| {
            if m_start.load(Ordering::Relaxed) {
                ALLOCS.with(|c| c.set(0));
                COUNTING.with(|c| c.set(true));
            }
        })
        .order(order::USER + 55);

    engine
        .add_system(Stage::RenderExtract, move |cx| {
            if m_end.load(Ordering::Relaxed) {
                COUNTING.with(|c| c.set(false));
                log_end.lock().unwrap().push(ALLOCS.with(Cell::get));
            }
            let rf = cx.resources.get::<RenderFrame>().expect("RenderFrame");
            assert_eq!(rf.d2.quads.batches.len(), 16);
        })
        .order(order::LATE + 1);

    // Warm up shaping, atlas upload, ping-pong quad lists, and scratch buffers.
    for _ in 0..4 {
        engine.tick();
    }
    let before = engine.resources().get::<WorldTextCache>().expect("cache").stats();
    assert!(before.shaped > 0 && before.uploads > 0 && before.visible_labels == 16);

    measure.store(true, Ordering::Relaxed);
    for _ in 0..6 {
        engine.tick();
    }
    let after = engine.resources().get::<WorldTextCache>().expect("cache").stats();
    assert_eq!(after.shaped, before.shaped, "steady frames must not re-shape");
    assert_eq!(after.rasterized, before.rasterized, "steady frames must not re-rasterise");
    assert_eq!(after.uploads, before.uploads, "steady frames must not re-upload atlas");
    assert_eq!(after.atlas_clears, before.atlas_clears, "steady frames must not clear atlas");

    let recorded = log.lock().unwrap().clone();
    assert_eq!(recorded.len(), 6);
    assert_eq!(recorded.into_iter().sum::<usize>(), 0, "steady frames allocated inside text2d_extract/quads_extract");
}
