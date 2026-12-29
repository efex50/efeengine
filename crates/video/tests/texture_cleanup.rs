//! Tests for bug 004: stopping or skipping a video must release its texture and player state.

#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use efeengine_core::{
    engine::config::EngineConfig,
    math::Mat4,
    prelude::*,
    render::{CameraView, Frame2D, GpuAttachments, OffscreenGpu, Renderer2D, SpriteInstance, SpriteRenderer, Textures},
};
use efeengine_video::{
    NativeVideoBackend, PlayVideo, PlaybackState, PlayerId, VideoBackend, VideoBackendCx, VideoEvent, VideoPlugin, Videos,
};

fn fixture(name: &str) -> Arc<[u8]> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    Arc::from(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}")))
}

fn native_cpu_engine() -> (Engine, efeengine_video::VideoHandle, Arc<Mutex<Vec<VideoEvent>>>) {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    let mut backend = NativeVideoBackend::new();
    backend.set_cpu_mode(true);
    engine.add_plugin(VideoPlugin::with_backend(backend)).expect("VideoPlugin");

    let clip = engine.resources_mut().get_mut::<Videos>().expect("Videos").add_bytes(fixture("av1_red.webm")).expect("add_bytes");
    let events = Arc::new(Mutex::new(Vec::new()));
    let ev_sink = Arc::clone(&events);
    engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
        ev_sink.lock().expect("lock").extend(cx.events::<VideoEvent>().iter().cloned());
    });
    (engine, clip, events)
}

fn wait_for_red_frame(engine: &mut Engine, tex: TextureHandle) {
    for _ in 0..200 {
        engine.run_frames(1, 0.0);
        let ready = engine.resources().get::<Textures>().is_some_and(|t| {
            t.get(tex).is_some_and(|img| img.size() == (160, 90) && img.rgba8()[0] >= 230 && img.rgba8()[1] <= 25 && img.rgba8()[2] <= 25)
        });
        if ready {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for decoded red frame on {tex:?}");
}

fn texture_count(engine: &Engine) -> usize {
    engine.resources().get::<Textures>().expect("Textures").len()
}

#[test]
fn native_stop_and_skip_release_textures_across_rounds() {
    let (mut engine, clip, events) = native_cpu_engine();
    let baseline = texture_count(&engine);
    assert!(baseline > 0, "expected pre-allocated video texture pool");

    let mut seen_players = Vec::new();
    let mut seen_textures = Vec::new();

    for round in 0..5 {
        let player = engine.resources_mut().get_mut::<Videos>().expect("Videos").play(clip, PlayVideo::new());
        let tex = engine.resources().get::<Videos>().expect("Videos").texture(player);
        assert_ne!(tex, TextureHandle::NONE);
        assert!(!seen_players.contains(&player), "player handle reused on round {round}");
        assert!(!seen_textures.contains(&tex), "texture handle reused on round {round}");
        seen_players.push(player);
        seen_textures.push(tex);

        wait_for_red_frame(&mut engine, tex);

        if round % 2 == 0 {
            engine.resources_mut().get_mut::<Videos>().expect("Videos").stop(player);
        } else {
            assert!(engine.resources_mut().get_mut::<Videos>().expect("Videos").skip(player));
        }
        engine.run_frames(1, 0.016);

        let videos = engine.resources().get::<Videos>().expect("Videos");
        assert_eq!(videos.state(player), None, "round {round}: player state still present");
        assert_eq!(videos.texture(player), TextureHandle::NONE, "round {round}: player texture still mapped");
        let textures = engine.resources().get::<Textures>().expect("Textures");
        assert_eq!(textures.size(tex), None, "round {round}: stopped/skipped video texture leaked");
        assert_eq!(textures.len(), baseline, "round {round}: texture count grew past pool baseline");
    }

    let ev = events.lock().expect("lock");
    for (round, &player) in seen_players.iter().enumerate() {
        let skipped = ev.iter().filter(|e| matches!(e, VideoEvent::Skipped(p) if *p == player)).count();
        let finished = ev.iter().filter(|e| matches!(e, VideoEvent::Finished(p) if *p == player)).count();
        assert_eq!(skipped, usize::from(round % 2 == 1), "round {round}: unexpected Skipped count");
        assert_eq!(finished, 0, "round {round}: stopped/skipped player must not emit Finished");
    }
}

#[test]
fn native_backend_stop_drops_player_state_and_allows_id_reuse() {
    let mut backend = NativeVideoBackend::new();
    backend.set_cpu_mode(true);
    let mut textures = Textures::new();
    let id = PlayerId(1);
    let bytes = fixture("av1_red.webm");

    for round in 0..3 {
        let tex = textures.add_gpu(1, 1);
        {
            let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
            backend.play(id, Arc::clone(&bytes), PlayVideo::new(), tex, &mut cx).expect("play");
        }
        assert_eq!(backend.state(id), Some(PlaybackState::Playing));

        {
            let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
            backend.stop(id, &mut cx);
        }
        assert_eq!(backend.state(id), None, "round {round}: NativeVideoBackend kept stopped PlayerState");
        assert_eq!(backend.position(id), None, "round {round}: NativeVideoBackend kept stopped position");
    }
}

#[test]
fn paused_and_finished_video_keeps_last_frame_until_stop() {
    let (mut engine, clip, _events) = native_cpu_engine();
    let baseline = texture_count(&engine);

    let player = engine.resources_mut().get_mut::<Videos>().expect("Videos").play(clip, PlayVideo::new());
    let tex = engine.resources().get::<Videos>().expect("Videos").texture(player);
    wait_for_red_frame(&mut engine, tex);

    engine.resources_mut().get_mut::<Videos>().expect("Videos").pause(player);
    engine.run_frames(5, 0.1);
    {
        let videos = engine.resources().get::<Videos>().expect("Videos");
        assert_eq!(videos.state(player), Some(PlaybackState::Paused));
        assert_eq!(videos.texture(player), tex);
        let textures = engine.resources().get::<Textures>().expect("Textures");
        let img = textures.get(tex).expect("paused frame kept");
        assert!(img.rgba8()[0] >= 230 && img.rgba8()[1] <= 25 && img.rgba8()[2] <= 25);
    }

    engine.resources_mut().get_mut::<Videos>().expect("Videos").resume(player);
    let mut finished = false;
    for _ in 0..120 {
        engine.run_frames(1, 0.05);
        if engine.resources().get::<Videos>().expect("Videos").state(player) == Some(PlaybackState::Finished) {
            finished = true;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(finished, "expected video to finish");
    engine.run_frames(5, 0.1);
    {
        let videos = engine.resources().get::<Videos>().expect("Videos");
        assert_eq!(videos.state(player), Some(PlaybackState::Finished));
        assert_eq!(videos.texture(player), tex);
        let textures = engine.resources().get::<Textures>().expect("Textures");
        let img = textures.get(tex).expect("finished frame kept");
        assert!(img.rgba8()[0] >= 230 && img.rgba8()[1] <= 25 && img.rgba8()[2] <= 25);
    }

    engine.resources_mut().get_mut::<Videos>().expect("Videos").stop(player);
    engine.run_frames(1, 0.016);
    assert_eq!(engine.resources().get::<Videos>().expect("Videos").state(player), None);
    assert_eq!(engine.resources().get::<Textures>().expect("Textures").size(tex), None);
    assert_eq!(texture_count(&engine), baseline);
}

#[test]
fn sprite_showing_stopped_video_texture_does_not_crash_or_warn() {
    let (mut engine, clip, _events) = native_cpu_engine();
    let player = engine.resources_mut().get_mut::<Videos>().expect("Videos").play(clip, PlayVideo::new());
    let tex = engine.resources().get::<Videos>().expect("Videos").texture(player);
    wait_for_red_frame(&mut engine, tex);

    engine.world_mut().spawn((Transform::default(), Camera::orthographic_2d()));
    engine.world_mut().spawn((Transform::default(), Sprite::new(tex).with_size(Vec2::new(160.0, 90.0))));
    engine.world_mut().spawn((Transform::default(), Sprite::new(tex)));

    engine.resources_mut().get_mut::<Videos>().expect("Videos").stop(player);
    engine.run_frames(10, 0.016);

    assert_eq!(engine.resources().get::<Textures>().expect("Textures").size(tex), None);
    let warns: Vec<String> =
        engine.scripting().log_lines().filter(|l| l.level == efeengine_core::scripting::LogLevel::Warn).map(|l| l.text.clone()).collect();
    assert!(warns.is_empty(), "unexpected warnings while drawing stopped video sprite: {warns:?}");
}

#[test]
fn offscreen_sprite_renders_cleanly_after_stopped_video_texture_is_removed() {
    let size = (160_u32, 90_u32);
    let Ok(mut off) = OffscreenGpu::new(size) else {
        return;
    };

    let mut backend = NativeVideoBackend::new();
    let mut textures = Textures::new();
    let tex_handle = textures.add_gpu(1, 1);
    let player = PlayerId(1);
    {
        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
        backend.play(player, fixture("av1_red.webm"), PlayVideo::new(), tex_handle, &mut cx).expect("play");
    }

    let mut events = Vec::new();
    let mut attached = None;
    let mut attach = GpuAttachments::new();
    for _ in 0..200 {
        {
            let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
            backend.update(&mut cx, &mut events);
        }
        backend.gpu_prepare(&off.gpu(), &mut textures, &mut attach);
        let taken = attach.take();
        if !taken.is_empty() {
            attached = Some(taken);
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let attached = attached.expect("gpu_prepare should attach output texture");
    let changes = textures.drain_changes();

    let (hw, hh) = (size.0 as f32 / 2.0, size.1 as f32 / 2.0);
    let ortho = [[1.0 / hw, 0.0, 0.0, 0.0], [0.0, 1.0 / hh, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
    let camera = CameraView {
        entity: Entity::DANGLING,
        position: Vec2::ZERO,
        rotation: 0.0,
        zoom: 1.0,
        kind: 0,
        target: 0,
        near: -1.0,
        far: 1.0,
        fov_y: 0.0,
        clear_color: [0.0, 0.0, 0.0, 1.0],
        viewport: size,
        view: Mat4::IDENTITY.to_cols_array_2d(),
        projection: ortho,
        view_projection: ortho,
    };
    let mut frame = Frame2D { camera: Some(camera), ..Default::default() };
    frame.sprites.push(SpriteInstance {
        entity: Entity::DANGLING,
        world: Mat4::IDENTITY.to_cols_array_2d(),
        size: [size.0 as f32, size.1 as f32],
        uv_min: [0.0, 0.0],
        uv_max: [1.0, 1.0],
        color: [1.0, 1.0, 1.0, 1.0],
        texture: tex_handle,
        layer: 0,
        flip: 0,
    });

    let mut renderer = SpriteRenderer::new();
    off.render_2d(&mut renderer, &Frame2D::default(), &changes);
    for (h, t) in &attached {
        renderer.attach_gpu_texture(&off.gpu(), *h, t);
    }
    off.render_2d(&mut renderer, &frame, &changes);

    // Simulate `player.rs` stopping the player and removing the texture.
    {
        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
        backend.stop(player, &mut cx);
    }
    assert!(textures.remove(tex_handle));
    let removed = textures.drain_changes();
    assert_eq!(removed.removed, vec![tex_handle]);

    // Sprite still references the removed texture: must render cleanly without panicking.
    off.render_2d(&mut renderer, &frame, &removed);
    let empty_changes = textures.drain_changes();
    for _ in 0..4 {
        off.render_2d(&mut renderer, &frame, &empty_changes);
    }
}
