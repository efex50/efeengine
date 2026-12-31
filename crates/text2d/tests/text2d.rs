//! Integration tests for `efeengine-text2d`: placement, motion smoothness, continuous zoom
//! hysteresis, atlas overflow recovery, batching, multi-window cameras, hostile inputs, SDL and
//! wgpu pixel checks, and scene capture.

#![cfg(not(target_arch = "wasm32"))]

use efeengine_core::engine::plugin::PluginError;
use efeengine_core::prelude::*;
use efeengine_core::render::{
    Blend, Filter, Frame2D, LayerStep, OffscreenGpu, SdlDraw2D, SdlSpriteRenderer, SpriteRenderer, TextureChanges, WindowFrame,
    layer_steps, write_png,
};
use efeengine_text2d::{MAX_TEXT_CHARS, TEXT_QUAD_RANK, Text2DPlugin, TextAlign, WorldText, WorldTextCache};

const DT: f64 = 1.0 / 60.0;

fn headless(size: (u32, u32)) -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, size, ..EngineConfig::headless() }).expect("headless engine");
    e.add_plugin(Text2DPlugin).expect("text2d");
    e
}

fn collect_frame(e: &mut Engine, frames: u32) -> (Frame2D, TextureChanges) {
    let mut changes = TextureChanges::default();
    for _ in 0..frames {
        e.run_frames(1, DT);
        let f = e.render_frame();
        changes.merge(f.textures.clone());
    }
    (e.render_frame().d2.clone(), changes)
}

#[test]
fn empty_removed_invisible_and_hostile_inputs_are_harmless() {
    let mut e = headless((640, 480));
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let empty = e.world_mut().spawn((Transform::default(), WorldText::new("", 16.0)));
    let nan_size = e.world_mut().spawn((Transform::default(), WorldText::new("nope", f32::NAN)));
    let neg_size = e.world_mut().spawn((Transform::default(), WorldText::new("nope", -8.0)));
    let zero_size = e.world_mut().spawn((Transform::default(), WorldText::new("nope", 0.0)));
    let invisible = e.world_mut().spawn((Transform::default(), Visibility { visible: 0 }, WorldText::new("hidden", 16.0)));
    let huge = e.world_mut().spawn((
        Transform::default(),
        WorldText::new(format!("OK\0\x07\r\n{}", "ş".repeat(MAX_TEXT_CHARS + 200)), 1e9).with_anchor(Vec2::new(f32::NAN, 0.5)),
    ));
    e.run_frames(2, DT);
    let rf = e.render_frame();
    // Only `huge` should emit quads (clamped to 128 px raster size and 1,024 chars).
    assert_eq!(rf.d2.quads.batches.len(), 1);
    assert_eq!(rf.d2.quads.batches[0].entity, huge.id());
    assert!(rf.d2.quads.quads.iter().all(|q| q.is_finite()));
    assert!(rf.d2.quads.quads.len() <= MAX_TEXT_CHARS);

    for bad in [empty, nan_size, neg_size, zero_size, invisible] {
        assert!(rf.d2.quads.batches.iter().all(|b| b.entity != bad.id()));
    }
    drop(rf);

    // Remove `huge` -> quads disappear and its cache entry is freed (`empty` remains until despawned).
    e.world_mut().despawn(huge).unwrap();
    e.run_frames(2, DT);
    assert!(e.render_frame().d2.quads.is_empty());
    assert_eq!(e.resources().get::<WorldTextCache>().unwrap().entry_count(), 1);
    e.world_mut().despawn(empty).unwrap();
    e.run_frames(1, DT);
    assert_eq!(e.resources().get::<WorldTextCache>().unwrap().entry_count(), 0);
}

#[test]
fn smooth_motion_does_not_snap_to_screen_pixel_grid() {
    let mut e = headless((640, 480));
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let ent = e.world_mut().spawn((Transform::from_position(Vec2::new(0.0, 0.0)), WorldText::new("HI", 16.0)));
    e.run_frames(2, DT);
    let q0 = e.render_frame().d2.quads.quads.clone();
    assert!(!q0.is_empty());

    let dx = 0.13f32;
    let dy = 0.29f32;
    e.world_mut().get::<&mut Transform>(ent).unwrap().position = Vec2::new(dx, dy);
    e.run_frames(2, DT);
    let q1 = e.render_frame().d2.quads.quads.clone();
    assert_eq!(q0.len(), q1.len());
    for (a, b) in q0.iter().zip(&q1) {
        assert!(((b.center[0] - a.center[0]) - dx).abs() < 1e-4, "x snapped: {} -> {}", a.center[0], b.center[0]);
        assert!(((b.center[1] - a.center[1]) - dy).abs() < 1e-4, "y snapped: {} -> {}", a.center[1], b.center[1]);
        // Glyph spacing relative to each other must be untouched.
        assert_eq!(a.axis_x, b.axis_x);
        assert_eq!(a.axis_y, b.axis_y);
    }
}

#[test]
fn anchor_positions_box_relative_to_entity_and_wrap_produces_multiple_lines() {
    let mut e = headless((640, 480));
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let bl = e.world_mut().spawn((Transform::default(), WorldText::new("Word", 16.0).with_anchor(Vec2::new(0.0, 0.0))));
    let tr = e.world_mut().spawn((Transform::default(), WorldText::new("Word", 16.0).with_anchor(Vec2::new(1.0, 1.0))));
    let wrapped = e.world_mut().spawn((
        Transform::from_position(Vec2::new(0.0, 0.0)),
        WorldText::new("one two three four five six", 16.0).with_wrap_width(60.0).with_align(TextAlign::Center),
    ));
    e.run_frames(2, DT);
    let ql = &e.render_frame().d2.quads;
    let quads_of = |ent: Entity| {
        let b = ql.batches.iter().find(|b| b.entity == ent.id()).expect("batch");
        &ql.quads[b.range.start as usize..b.range.end as usize]
    };
    let q_bl = quads_of(bl);
    let q_tr = quads_of(tr);
    assert!(q_bl.iter().all(|q| q.center[0] >= -1.0 && q.center[1] >= -1.0), "bottom-left anchor sits in +x,+y quadrant");
    assert!(q_tr.iter().all(|q| q.center[0] <= 1.0 && q.center[1] <= 1.0), "top-right anchor sits in -x,-y quadrant");

    let q_wrap = quads_of(wrapped);
    let min_y = q_wrap.iter().map(|q| q.center[1]).fold(f32::INFINITY, f32::min);
    let max_y = q_wrap.iter().map(|q| q.center[1]).fold(f32::NEG_INFINITY, f32::max);
    assert!(max_y - min_y > 24.0, "wrapped text should span multiple lines (span {})", max_y - min_y);
}

#[test]
fn continuous_zoom_sweep_does_not_clear_atlas_every_frame_and_settles_after_8_frames() {
    let mut e = headless((800, 600));
    let cam = e.world_mut().spawn((Camera { zoom: 0.25, ..Camera::new_2d() }, Transform::default()));
    e.world_mut().spawn((Transform::default(), WorldText::new("Zoom check 0123", 16.0)));
    e.run_frames(2, DT);

    let mut zoom = 0.25f32;
    let mut frames = 0u64;
    while zoom < 8.0 {
        zoom = (zoom * 1.08).min(8.0);
        e.world_mut().get::<&mut Camera>(cam).unwrap().zoom = zoom;
        e.run_frames(1, DT);
        frames += 1;
    }
    while zoom > 0.25 {
        zoom = (zoom / 1.08).max(0.25);
        e.world_mut().get::<&mut Camera>(cam).unwrap().zoom = zoom;
        e.run_frames(1, DT);
        frames += 1;
    }
    let stats = e.resources().get::<WorldTextCache>().unwrap().stats();
    assert!(stats.atlas_clears < frames / 4, "zoom sweep cleared atlas too often: {} clears in {frames} frames", stats.atlas_clears);
    assert!(stats.rasterized < frames, "25% hysteresis should skip most frames: {} rasterisations in {frames} frames", stats.rasterized);

    // Hold a 10% zoom change for 7 frames (no rebuild), then frame 8 settles once.
    e.world_mut().get::<&mut Camera>(cam).unwrap().zoom = 1.0;
    e.run_frames(10, DT);
    let settled = e.resources().get::<WorldTextCache>().unwrap().stats();
    e.world_mut().get::<&mut Camera>(cam).unwrap().zoom = 1.10;
    e.run_frames(7, DT);
    let during = e.resources().get::<WorldTextCache>().unwrap().stats();
    assert_eq!(during.rasterized, settled.rasterized, "10% zoom held for 7 frames must not re-rasterise");
    e.run_frames(2, DT);
    let after = e.resources().get::<WorldTextCache>().unwrap().stats();
    assert_eq!(after.rasterized, settled.rasterized + 1, "8th stable frame must settle once");
}

#[test]
fn hundred_labels_on_one_layer_merge_into_one_draw_call() {
    let mut e = headless((1280, 720));
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    for i in 0..100 {
        let x = ((i % 10) as f32 - 4.5) * 90.0;
        let y = ((i / 10) as f32 - 4.5) * 45.0;
        e.world_mut().spawn((Transform::from_position(Vec2::new(x, y)), WorldText::new(format!("L{i}"), 12.0).with_layer(5)));
    }
    e.run_frames(2, DT);
    let rf = e.render_frame();
    assert_eq!(rf.d2.quads.batches.len(), 100);
    let style0 = rf.d2.quads.batches[0].style;
    assert_eq!(style0.layer, 5);
    assert_eq!(style0.rank, TEXT_QUAD_RANK);
    assert_eq!(style0.blend, Blend::Alpha);
    assert_eq!(style0.filter, Some(Filter::Linear));
    assert!(
        rf.d2.quads.batches.iter().all(|b| b.style == style0),
        "all 100 batches must share exact QuadStyle to coalesce into 1 draw call"
    );

    let mut steps = Vec::new();
    layer_steps(&rf.d2.sprites, &rf.d2.quads.batches, &[], &mut steps);
    assert_eq!(steps, vec![LayerStep::Quads(0..100)], "layer_steps must keep all 100 labels in one quad step");
    drop(rf);

    // Verify steady frame does not re-shape or re-upload.
    let before = e.resources().get::<WorldTextCache>().unwrap().stats();
    e.run_frames(3, DT);
    let after = e.resources().get::<WorldTextCache>().unwrap().stats();
    assert_eq!(after.shaped, before.shaped);
    assert_eq!(after.rasterized, before.rasterized);
    assert_eq!(after.uploads, before.uploads);
}

#[test]
fn multi_window_culling_and_largest_zoom_drive_raster_size() {
    let mut e = headless((400, 300));
    e.world_mut().spawn((Camera { zoom: 1.0, ..Camera::new_2d() }, Transform::default()));
    let near = e.world_mut().spawn((Transform::default(), WorldText::new("NEAR", 12.0)));
    let far = e.world_mut().spawn((Transform::from_position(Vec2::new(600.0, 0.0)), WorldText::new("FAR", 12.0)));
    e.run_frames(2, DT);
    assert_eq!(e.render_frame().d2.quads.batches.len(), 1, "far label culled for main camera");
    assert_eq!(e.render_frame().d2.quads.batches[0].entity, near.id());

    // Add a secondary window camera covering x=600 at 3x zoom -> both visible and rasterised larger.
    let mut rf = e.render_frame().clone();
    let mut sec = rf.d2.camera.clone().unwrap();
    sec.position = Vec2::new(600.0, 0.0);
    sec.zoom = 3.0;
    sec.target = 1;
    let mut wf = WindowFrame { window: 1, ..Default::default() };
    wf.d2.camera = Some(sec);
    rf.windows.push(wf);
    let mut quads = efeengine_core::render::Quads2D::default();
    let mut cache = e.resources_mut().remove::<WorldTextCache>().unwrap();
    let mut textures = e.resources_mut().remove::<efeengine_core::render::Textures>().unwrap();
    let before_glyphs = cache.stats().cached_glyphs;
    cache.extract(e.world(), &mut rf, Some(&mut textures), &mut quads);
    let q_list = quads.len();
    assert!(q_list > 0);
    assert!(cache.stats().visible_labels == 2, "both main and secondary camera labels must be visible");
    assert!(cache.stats().cached_glyphs > before_glyphs, "3x secondary zoom must rasterise larger glyphs");
    e.resources_mut().insert(textures);
    e.resources_mut().insert(cache);
    let _ = far;
}

#[test]
fn atlas_overflow_shrinks_instead_of_flickering_and_recovers_after_removal() {
    let mut e = headless((2048, 2048));
    let cam = e.world_mut().spawn((Camera { zoom: 2.0, ..Camera::new_2d() }, Transform::default()));
    let mut spawned = Vec::new();
    // Many distinct sizes and Turkish/Latin letters force the 1024x1024 atlas past capacity.
    let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789ŞĞÜÖÇİıiğüşöç";
    for i in 0..42 {
        let size = 24.0 + (i as f32) * 1.1;
        let y = (i as f32 - 20.5) * 44.0;
        spawned.push(e.world_mut().spawn((Transform::from_position(Vec2::new(0.0, y)), WorldText::new(alphabet, size))));
    }
    e.run_frames(2, DT);
    let after_overflow = e.resources().get::<WorldTextCache>().unwrap().stats();
    let scale = e.resources().get::<WorldTextCache>().unwrap().overflow_scale();
    assert!(after_overflow.atlas_clears > 0, "expected atlas clear on overflow: {after_overflow:?}");
    assert!(after_overflow.overflow_reductions > 0, "expected overflow_scale reduction: {after_overflow:?}");
    assert!(scale < 1.0, "expected reduced overflow_scale < 1.0, got {scale}");
    assert_eq!(after_overflow.visible_labels, 42, "all visible labels must be rebuilt in the same frame");
    assert!(e.render_frame().d2.quads.quads.iter().all(|q| q.is_finite() && q.uv_max[0] <= 1.0 && q.uv_max[1] <= 1.0));

    // Steady frames after overflow must NOT flicker or re-clear!
    e.run_frames(15, DT);
    let steady = e.resources().get::<WorldTextCache>().unwrap().stats();
    assert_eq!(steady.atlas_clears, after_overflow.atlas_clears, "must not flicker/re-clear on steady frames");
    assert_eq!(steady.overflow_reductions, after_overflow.overflow_reductions);
    assert_eq!(steady.rasterized, after_overflow.rasterized);

    // Looking elsewhere is enough: one label in view is sharp again, and back at the crowd the
    // text shrinks once more without flicker.
    let lone = e.world_mut().spawn((Transform::from_position(Vec2::new(90_000.0, 0.0)), WorldText::new("Lone sign", 32.0)));
    e.world_mut().get::<&mut Transform>(cam).unwrap().position = Vec2::new(90_000.0, 0.0);
    e.run_frames(3, DT);
    assert_eq!(e.resources().get::<WorldTextCache>().unwrap().overflow_scale(), 1.0);
    e.world_mut().get::<&mut Transform>(cam).unwrap().position = Vec2::ZERO;
    e.run_frames(12, DT);
    let back = e.resources().get::<WorldTextCache>().unwrap().stats();
    assert!(e.resources().get::<WorldTextCache>().unwrap().overflow_scale() < 1.0);
    e.run_frames(15, DT);
    assert_eq!(e.resources().get::<WorldTextCache>().unwrap().stats().atlas_clears, back.atlas_clears);
    e.world_mut().despawn(lone).unwrap();

    // Removing almost all labels lets overflow_scale recover back to 1.0.
    for ent in spawned.into_iter().skip(1) {
        e.world_mut().despawn(ent).unwrap();
    }
    e.run_frames(2, DT);
    assert_eq!(e.resources().get::<WorldTextCache>().unwrap().overflow_scale(), 1.0);
}

#[test]
fn api_closed_refuses_plugin_without_panicking() {
    let mut e = Engine::with_config(EngineConfig::headless()).unwrap();
    e.run_frames(1, DT);
    assert!(!e.api_open());
    let Err(err) = e.add_plugin(Text2DPlugin) else { panic!("expected PluginError::Closed") };
    assert!(matches!(err, PluginError::Closed(_)), "unexpected error: {err:?}");
    assert!(e.api_index().namespaces.iter().all(|n| n.name != "engine.text2d"));
}

fn white_stem_scene() -> (Frame2D, TextureChanges) {
    let mut e = headless((160, 120));
    e.world_mut().spawn((Camera::new_2d().clear_color([0.0, 0.0, 0.0, 1.0]), Transform::default()));
    // Large bold 'I' centred on the canvas so its solid interior stem covers the centre pixel.
    e.world_mut().spawn((Transform::default(), WorldText::new("I", 96.0).with_bold(true).with_color([1.0, 1.0, 1.0, 1.0])));
    collect_frame(&mut e, 2)
}

fn showcase_scene() -> (Frame2D, TextureChanges) {
    let mut e = headless((640, 360));
    e.world_mut().spawn((Camera::new_2d().clear_color([0.06, 0.08, 0.12, 1.0]), Transform::default()));
    // Background sprite on layer 0 behind layer-1 text.
    e.world_mut().spawn((
        Transform::from_position(Vec2::new(-120.0, 60.0)),
        Sprite { color: [0.15, 0.35, 0.75, 1.0], layer: 0, ..Sprite::default() }.with_size(Vec2::new(280.0, 80.0)),
    ));
    // Layer-1 wrapped & centred Turkish/Latin text over layer 0 sprite.
    e.world_mut().spawn((
        Transform::from_position(Vec2::new(-120.0, 60.0)),
        WorldText::new("Wrapped layer 1:\nŞĞÜÖÇİ ıiğüşöç", 22.0)
            .with_color([1.0, 1.0, 1.0, 1.0])
            .with_align(TextAlign::Center)
            .with_wrap_width(240.0)
            .with_layer(1),
    ));
    // Rotated text on layer 1.
    e.world_mut().spawn((
        Transform { position: Vec2::new(160.0, 55.0), rotation: 0.28, ..Transform::default() },
        WorldText::new("Rotated +16°", 28.0).with_color([1.0, 0.85, 0.25, 1.0]).with_bold(true).with_layer(1),
    ));
    // Non-uniformly scaled text on layer 1.
    e.world_mut().spawn((
        Transform { position: Vec2::new(-80.0, -70.0), scale: Vec2::new(1.8, 0.7), ..Transform::default() },
        WorldText::new("Scaled 1.8x0.7", 28.0).with_color([0.4, 1.0, 0.55, 1.0]).with_layer(1),
    ));
    // Layer-1 text partially covered by a layer-2 opaque red sprite.
    e.world_mut().spawn((
        Transform::from_position(Vec2::new(150.0, -75.0)),
        WorldText::new("OCCLUDED", 32.0).with_color([1.0, 1.0, 1.0, 1.0]).with_bold(true).with_layer(1),
    ));
    e.world_mut().spawn((
        Transform::from_position(Vec2::new(150.0, -75.0)),
        Sprite { color: [0.85, 0.12, 0.15, 1.0], layer: 2, ..Sprite::default() }.with_size(Vec2::new(72.0, 64.0)),
    ));
    collect_frame(&mut e, 2)
}

fn assert_white_center(px: &[u8], w: usize, h: usize) {
    let mid = &px[((h / 2) * w + (w / 2)) * 4..((h / 2) * w + (w / 2)) * 4 + 4];
    assert_eq!(mid, &[255, 255, 255, 255], "middle of thick white bold 'I' must be exact white");
}

fn assert_layer_occlusion(px: &[u8], w: usize, h: usize) {
    // At (150, -75) relative to (320, 180) with y up -> pixel (470, 255) is inside the layer-2 red sprite.
    let occ = &px[(255 * w + 470) * 4..(255 * w + 470) * 4 + 4];
    assert!(occ[0] > 200 && occ[1] < 110 && occ[2] < 120, "layer-2 red sprite must cover layer-1 text, got {occ:?}");
    let _ = h;
}

#[test]
fn pixels_sdl_white_center_layers_and_capture() {
    let (white_frame, white_changes) = white_stem_scene();
    let mut d = SdlDraw2D::offscreen((160, 120)).expect("SDL software renderer");
    d.sync(&white_changes);
    SdlSpriteRenderer::new().render(&mut d, &white_frame);
    let white_px = d.read_rgba8().expect("rgba8");
    assert_white_center(&white_px, 160, 120);

    let (frame, changes) = showcase_scene();
    let mut d2 = SdlDraw2D::offscreen((640, 360)).expect("SDL software renderer");
    d2.sync(&changes);
    SdlSpriteRenderer::new().render(&mut d2, &frame);
    let px = d2.read_rgba8().expect("rgba8");
    assert_layer_occlusion(&px, 640, 360);
    if let Some(out) = std::env::var_os("EFE_TEXT2D_CAPTURE") {
        let p = std::path::PathBuf::from(out);
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        write_png(&p, 640, 360, &px).expect("write capture png");
    }
}

#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn pixels_wgpu_white_center_layers_and_capture() {
    let (white_frame, white_changes) = white_stem_scene();
    let mut off = OffscreenGpu::new((160, 120)).expect("wgpu adapter");
    let mut r = SpriteRenderer::new();
    off.render_2d(&mut r, &white_frame, &white_changes);
    let white_px = off.read_rgba8();
    assert_white_center(&white_px, 160, 120);

    let (frame, changes) = showcase_scene();
    let mut off2 = OffscreenGpu::new((640, 360)).expect("wgpu adapter");
    let mut r2 = SpriteRenderer::new();
    off2.render_2d(&mut r2, &frame, &changes);
    let px = off2.read_rgba8();
    assert_layer_occlusion(&px, 640, 360);
    if let Some(out) = std::env::var_os("EFE_TEXT2D_CAPTURE_WGPU") {
        let p = std::path::PathBuf::from(out);
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        write_png(&p, 640, 360, &px).expect("write wgpu capture png");
    }
}

#[test]
fn zoomed_out_text_is_rasterised_at_the_size_it_has_on_the_screen() {
    let usage = |zoom: f32| {
        let mut e = headless((800, 600));
        e.world_mut().spawn((Camera { zoom, ..Camera::new_2d() }, Transform::default()));
        e.world_mut().spawn((Transform::default(), WorldText::new("Zoom", 100.0)));
        e.run_frames(2, DT);
        e.resources().get::<WorldTextCache>().unwrap().atlas_usage()
    };
    assert!(usage(0.25) < usage(1.0) * 0.5, "glyphs at zoom 0.25 must be smaller than at zoom 1");
}
