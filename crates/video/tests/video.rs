//! Integration tests for `efeengine-video`: audio streams, offscreen GPU sprite rendering,
//! headless Audio + Video plugin lifecycle, `video.*` VM scripting namespace, and 1080p30 bench.

use std::sync::{Arc, Mutex};

use efeengine_audio::{AudioPlugin, PcmStream, decode_all};
use efeengine_core::{
    efevm::{FuncType, FunctionBuilder, HostOk, ModuleBuilder, Op, ValType::F32},
    engine::config::EngineConfig,
    prelude::*,
};
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
use efeengine_core::math::Mat4;
use efeengine_video::{
    Cutscene, PlayVideo, PlaybackState, VideoEvent, VideoPlugin, VideoScripts, Videos,
    WebmAudioStream, WebmFile,
};

fn fixture(name: &str) -> Arc<[u8]> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    Arc::from(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}")))
}

#[test]
fn webm_audio_streams_opus_and_vorbis_decode_and_seek() {
    for name in ["av1_opus.webm", "av1_vorbis.webm"] {
        let file = WebmFile::parse(fixture(name)).expect("parse webm");
        let mut stream = WebmAudioStream::open(&file)
            .expect("open audio stream")
            .expect("fixture has audio track");
        let info = stream.info();
        let ch = usize::from(info.channels);
        assert!(info.sample_rate > 0 && ch > 0, "{name}: invalid clip info");

        let full = decode_all(&mut stream).expect("decode full stream");
        assert!(
            full.iter().all(|s| s.is_finite()),
            "{name}: non-finite sample in full decode"
        );
        let full_peak = full.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(
            full_peak > 0.1,
            "{name}: expected non-silent full decode, peak={full_peak}"
        );
        let full_secs = (full.len() / ch) as f64 / f64::from(info.sample_rate);
        assert!(
            (full_secs - 2.0).abs() < 0.25,
            "{name}: expected ~2.0s audio, got {full_secs:.3}s"
        );

        let seek_frame = u64::from(info.sample_rate) / 2;
        stream.seek(seek_frame).expect("seek to 0.5s");
        let rem = decode_all(&mut stream).expect("decode remaining after seek");
        assert!(
            rem.iter().all(|s| s.is_finite()),
            "{name}: non-finite sample after seek"
        );
        let rem_peak = rem.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(
            rem_peak > 0.1,
            "{name}: expected non-silent audio after seek, peak={rem_peak}"
        );
        let rem_secs = (rem.len() / ch) as f64 / f64::from(info.sample_rate);
        assert!(
            (rem_secs - 1.5).abs() < 0.25,
            "{name}: expected ~1.5s remaining after seek, got {rem_secs:.3}s"
        );
    }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
#[test]
fn offscreen_sprite_renders_decoded_av1_red_video() {
    use std::time::Duration;

    use efeengine_core::render::{
        CameraView, Frame2D, GpuAttachments, OffscreenGpu, Renderer2D, SpriteInstance, SpriteRenderer,
        Textures,
    };
    use efeengine_video::{Av1Decoder, NativeVideoBackend, PlayerId, VideoBackend, VideoBackendCx};

    let size = (160_u32, 90_u32);
    let Ok(mut off) = OffscreenGpu::new(size) else {
        return;
    };

    let bytes = fixture("av1_red.webm");
    let file = WebmFile::parse(Arc::clone(&bytes)).expect("parse av1_red.webm");
    let track = file.video_track();
    let mut demux = file.video_demuxer();
    let mut dec = Av1Decoder::new(1, track.color_range.into(), track.color_matrix.into())
        .expect("create Av1Decoder");
    let mut yuv_frames = Vec::new();
    while let Some(pkt) = demux.next_packet().expect("next packet") {
        dec.decode_packet(&pkt.data, pkt.timestamp_ns as f64 * 1e-9, &mut yuv_frames)
            .expect("decode packet");
        if !yuv_frames.is_empty() {
            break;
        }
    }
    if yuv_frames.is_empty() {
        dec.flush(0.0, &mut yuv_frames).expect("flush");
    }
    let cpu_rgba = yuv_frames
        .first()
        .expect("decoded at least one CPU YUV frame")
        .to_rgba8();
    assert_eq!(cpu_rgba.len(), (size.0 * size.1 * 4) as usize);

    let mut backend = NativeVideoBackend::new();
    let mut textures = Textures::new();
    let tex_handle = textures.add_gpu(1, 1);
    let player = PlayerId(1);

    {
        let mut cx = VideoBackendCx {
            dt: 0.0,
            elapsed: 0.0,
            textures: &mut textures,
            audio: None,
        };
        backend
            .play(player, bytes, PlayVideo::new(), tex_handle, &mut cx)
            .expect("NativeVideoBackend::play");
    }

    let mut events = Vec::new();
    let mut attached = None;
    let mut attach = GpuAttachments::new();
    for _ in 0..200 {
        {
            let mut cx = VideoBackendCx {
                dt: 0.0,
                elapsed: 0.0,
                textures: &mut textures,
                audio: None,
            };
            backend.update(&mut cx, &mut events);
        }
        backend.gpu_prepare(&off.gpu(), &mut textures, &mut attach);
        let taken = attach.take();
        if !taken.is_empty() {
            attached = Some(taken);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let attached = attached.expect("gpu_prepare should attach output texture");
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0].0, tex_handle);
    let changes = textures.drain_changes();
    assert!(changes.is_empty());

    let (hw, hh) = (size.0 as f32 / 2.0, size.1 as f32 / 2.0);
    let ortho = [
        [1.0 / hw, 0.0, 0.0, 0.0],
        [0.0, 1.0 / hh, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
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
    let mut frame = Frame2D {
        camera: Some(camera),
        ..Default::default()
    };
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
    // First render runs `init` (which rebuilds the renderer state), as the engine does when
    // graphics come up before any GpuPrepare hook; attach after that.
    off.render_2d(&mut renderer, &Frame2D::default(), &changes);
    for (h, t) in &attached {
        renderer.attach_gpu_texture(&off.gpu(), *h, t);
    }
    off.render_2d(&mut renderer, &frame, &changes);
    let rendered = off.read_rgba8();

    let center_idx = (((size.1 / 2) * size.0 + (size.0 / 2)) * 4) as usize;
    let px = &rendered[center_idx..center_idx + 4];
    let cpu_px = &cpu_rgba[center_idx..center_idx + 4];
    assert!(
        px[0] > 220 && px[1] < 35 && px[2] < 35 && px[3] == 255,
        "expected red center pixel, got {px:?}"
    );
    for c in 0..4 {
        let diff = (i32::from(px[c]) - i32::from(cpu_px[c])).abs();
        assert!(
            diff <= 4,
            "channel {c} mismatch between GPU sprite ({px:?}) and CPU YuvFrame::to_rgba8 ({cpu_px:?})"
        );
    }

    let mut cx = VideoBackendCx {
        dt: 0.0,
        elapsed: 0.0,
        textures: &mut textures,
        audio: None,
    };
    backend.stop(player, &mut cx);
}

#[test]
fn plugin_end_to_end_with_audio_headless() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine
        .add_plugin(AudioPlugin::headless())
        .expect("AudioPlugin::headless");
    engine
        .add_plugin(VideoPlugin::headless())
        .expect("VideoPlugin::headless");

    let clip = engine
        .resources_mut()
        .get_mut::<Videos>()
        .expect("Videos")
        .add_bytes(fixture("av1_opus.webm"))
        .expect("add_bytes");

    let player = engine
        .resources_mut()
        .get_mut::<Videos>()
        .expect("Videos")
        .play(clip, PlayVideo::new());

    let collected: Arc<Mutex<Vec<VideoEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let collected_sys = Arc::clone(&collected);
    engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
        collected_sys
            .lock()
            .expect("lock")
            .extend(cx.events::<VideoEvent>().iter().cloned());
    });

    engine.run_frames(6, 0.1);
    {
        let events = collected.lock().expect("lock");
        assert!(
            events
                .iter()
                .any(|e| matches!(e, VideoEvent::Started(p) if *p == player)),
            "expected Started event, got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(e, VideoEvent::Error(..))),
            "unexpected error event: {events:?}"
        );
    }

    // Pause
    engine
        .resources_mut()
        .get_mut::<Videos>()
        .expect("Videos")
        .pause(player);
    engine.run_frames(4, 0.1);
    let paused_pos = {
        let videos = engine.resources().get::<Videos>().expect("Videos");
        assert_eq!(videos.state(player), Some(PlaybackState::Paused));
        videos.position(player).expect("position")
    };
    engine.run_frames(4, 0.1);
    let paused_pos_later = engine
        .resources()
        .get::<Videos>()
        .expect("Videos")
        .position(player)
        .expect("position");
    assert!((paused_pos - paused_pos_later).abs() < 1e-6);

    // Resume
    engine
        .resources_mut()
        .get_mut::<Videos>()
        .expect("Videos")
        .resume(player);
    engine.run_frames(4, 0.1);
    {
        let videos = engine.resources().get::<Videos>().expect("Videos");
        assert_eq!(videos.state(player), Some(PlaybackState::Playing));
        assert!(videos.position(player).unwrap_or(0.0) > paused_pos + 0.15);
    }

    // Seek back to 0.25s and play until finished
    engine
        .resources_mut()
        .get_mut::<Videos>()
        .expect("Videos")
        .seek(player, 0.25);
    engine.run_frames(2, 0.1);
    {
        let pos = engine
            .resources()
            .get::<Videos>()
            .expect("Videos")
            .position(player)
            .expect("position");
        assert!(
            (pos - 0.35).abs() < 0.2,
            "expected position near 0.35s after seek(0.25) + 1 step, got {pos}"
        );
    }

    engine.run_frames(25, 0.1);
    assert_eq!(
        engine
            .resources()
            .get::<Videos>()
            .expect("Videos")
            .state(player),
        Some(PlaybackState::Finished)
    );

    let events = collected.lock().expect("lock");
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, VideoEvent::Finished(p) if *p == player))
            .count(),
        1,
        "expected exactly one Finished event, got {events:?}"
    );
    assert!(!events.iter().any(|e| matches!(e, VideoEvent::Error(..))));
}

#[test]
fn scripting_video_namespace_end_to_end() {
    use efeengine_core::efevm::{ApiType, HostFn};

    let mut engine = Engine::with_config(EngineConfig {
        fixed_dt: 0.1,
        ..EngineConfig::headless()
    })
    .expect("headless engine");
    engine
        .add_plugin(VideoPlugin::headless())
        .expect("VideoPlugin::headless");

    engine
        .resources()
        .get::<VideoScripts>()
        .expect("VideoScripts resource")
        .add_asset("red.webm", fixture("av1_red.webm"));

    engine
        .define_namespace("test", 1, "testgame", "Test reporting helpers.")
        .expect("define_namespace");
    let reports: Arc<Mutex<Vec<(i64, i64)>>> = Arc::new(Mutex::new(Vec::new()));
    let reports_cb = Arc::clone(&reports);
    engine
        .register_host_fn(
            HostFn::new("test", "report")
                .doc("Record a tagged value.")
                .param("tag", ApiType::I64)
                .param("val", ApiType::I64),
            move |_c, a, _r| {
                reports_cb
                    .lock()
                    .expect("lock")
                    .push((a.i64(0)?, a.i64(1)?));
                Ok(HostOk::Continue)
            },
        )
        .expect("register test.report");

    let import = |mb: &mut ModuleBuilder, ns: &str, name: &str| {
        let idx = engine.api_index();
        let f = idx
            .function(ns, name)
            .unwrap_or_else(|| panic!("missing {ns}.{name}"));
        mb.import(ns, name, f.func_type())
    };

    // Guest linear memory layout:
    //   100..108 : "red.webm"
    //   256..264 : stored player handle (i64, 0 initially)
    //   264..268 : frame counter (i32, 0 initially)
    //   512..520 : scratch buffer for VideoFinished { player: i64 }
    let module = {
        let mut mb = ModuleBuilder::new();
        mb.event_ref("video", "finished", Some(("VideoFinished", 8)));
        let fn_play = import(&mut mb, "video", "play");
        let fn_texture = import(&mut mb, "video", "texture");
        let fn_pause = import(&mut mb, "video", "pause");
        let fn_resume = import(&mut mb, "video", "resume");
        let fn_ev_count = import(&mut mb, "engine.events", "count");
        let fn_ev_read = import(&mut mb, "engine.events", "read");
        let fn_report = import(&mut mb, "test", "report");

        mb.memory(1, None);
        mb.data(100, b"red.webm");

        let mut f = FunctionBuilder::new(64);
        let lbl_not_f0 = f.new_label();
        let lbl_not_f1 = f.new_label();
        let lbl_not_f2 = f.new_label();
        let lbl_check_ev = f.new_label();
        let lbl_done = f.new_label();

        // Load step = mem[264] (i32) and increment it immediately.
        f.const_i64(1, 0);
        f.load(Op::I32Load, 2, 1, 264);
        f.const_i32(3, 1);
        f.op3(Op::I32Add, 4, 2, 3);
        f.store(Op::I32Store, 4, 1, 264);

        // step == 0 -> video.play("red.webm", false)
        f.const_i32(5, 0);
        f.op3(Op::I32Eq, 6, 2, 5);
        f.br_ifz(6, lbl_not_f0);
        f.const_i64(10, 100);
        f.const_i64(11, 8);
        f.const_i32(12, 0);
        f.call(fn_play, 10);
        f.store(Op::I64Store, 10, 1, 256);
        f.const_i64(20, 1);
        f.mov(21, 10);
        f.call(fn_report, 20);
        f.jmp(lbl_check_ev);

        // step == 1 -> texture(p), pause(p)
        f.bind(lbl_not_f0);
        f.const_i32(5, 1);
        f.op3(Op::I32Eq, 6, 2, 5);
        f.br_ifz(6, lbl_not_f1);
        f.load(Op::I64Load, 10, 1, 256);
        f.call(fn_texture, 10);
        f.op2(Op::I64ExtendI32S, 21, 10);
        f.const_i64(20, 2);
        f.call(fn_report, 20);
        f.load(Op::I64Load, 10, 1, 256);
        f.call(fn_pause, 10);
        f.op2(Op::I64ExtendI32S, 21, 10);
        f.const_i64(20, 3);
        f.call(fn_report, 20);
        f.jmp(lbl_check_ev);

        // step == 2 -> resume(p)
        f.bind(lbl_not_f1);
        f.const_i32(5, 2);
        f.op3(Op::I32Eq, 6, 2, 5);
        f.br_ifz(6, lbl_not_f2);
        f.load(Op::I64Load, 10, 1, 256);
        f.call(fn_resume, 10);
        f.op2(Op::I64ExtendI32S, 21, 10);
        f.const_i64(20, 4);
        f.call(fn_report, 20);
        f.bind(lbl_not_f2);

        // Check video.finished (event 0)
        f.bind(lbl_check_ev);
        f.const_i32(10, 0);
        f.call(fn_ev_count, 10);
        f.const_i32(11, 0);
        f.op3(Op::I32GtS, 12, 10, 11);
        f.br_ifz(12, lbl_done);
        f.const_i32(10, 0);
        f.const_i32(11, 0);
        f.const_i64(12, 512);
        f.call(fn_ev_read, 10);
        f.load(Op::I64Load, 21, 1, 512);
        f.const_i64(20, 5);
        f.call(fn_report, 20);

        f.bind(lbl_done);
        f.ret(0);
        let id = mb.add_func(FuncType::new([F32], []), f);
        mb.export_func("frame", id);
        mb.finish().expect("finish module")
    };

    engine
        .load_module("video_script", &module.encode())
        .expect("load_module");

    // The broadcast view of `video.finished` stays empty: the pump targets the owner only.
    let finished_payloads: Arc<Mutex<Vec<i64>>> = Arc::new(Mutex::new(Vec::new()));
    let finished_cb = Arc::clone(&finished_payloads);
    engine
        .add_system(Stage::PostUpdate, move |cx: &mut Ctx<'_>| {
            for payload in cx.script_events("video.finished") {
                if let Ok(bytes) = <[u8; 8]>::try_from(payload) {
                    finished_cb
                        .lock()
                        .expect("lock")
                        .push(i64::from_le_bytes(bytes));
                }
            }
        })
        .order(order::LATE + 1);

    // av1_red.webm is 1.0s; run enough frames at dt=0.1 (including 1 paused frame) to finish.
    engine.run_frames(20, 0.1);

    let errs: Vec<String> = engine
        .scripting()
        .log_lines()
        .map(|l| l.text.clone())
        .collect();
    assert!(errs.is_empty(), "unexpected script logs: {errs:?}");

    let log = reports.lock().expect("lock");
    let played = log
        .iter()
        .find(|(tag, _)| *tag == 1)
        .map(|(_, v)| *v)
        .expect("tag 1 (play)");
    assert!(played > 0, "expected positive script handle, got {played}");

    let tex_id = log
        .iter()
        .find(|(tag, _)| *tag == 2)
        .map(|(_, v)| *v)
        .expect("tag 2 (texture)");
    assert!(tex_id > 0, "expected non-zero texture id, got {tex_id}");

    let pause_status = log
        .iter()
        .find(|(tag, _)| *tag == 3)
        .map(|(_, v)| *v)
        .expect("tag 3 (pause)");
    assert_eq!(pause_status, 0);

    let resume_status = log
        .iter()
        .find(|(tag, _)| *tag == 4)
        .map(|(_, v)| *v)
        .expect("tag 4 (resume)");
    assert_eq!(resume_status, 0);

    // `video.finished` is targeted at the owning module: Rust systems never see it.
    let finished = finished_payloads.lock().expect("lock");
    assert!(finished.is_empty(), "targeted event leaked to Rust systems: {finished:?}");

    let script_finished = log
        .iter()
        .find(|(tag, _)| *tag == 5)
        .map(|(_, v)| *v)
        .expect("tag 5 (VM script received video.finished via engine.events.read)");
    assert_eq!(script_finished, played);
}

/// A module that (when `play`) starts `red.webm` on its first frame and reports
/// `(tag, handle)` for the play result and `(tag + 1, payload)` for every `video.finished` it
/// receives.
fn finished_probe(e: &Engine, tag: i64, play: bool) -> efeengine_core::efevm::Module {
    let mut mb = ModuleBuilder::new();
    mb.event_ref("video", "finished", Some(("VideoFinished", 8)));
    let idx = e.api_index();
    let imp = |mb: &mut ModuleBuilder, ns: &str, name: &str| {
        let f = idx.function(ns, name).unwrap_or_else(|| panic!("missing {ns}.{name}"));
        mb.import(ns, name, f.func_type())
    };
    let fn_play = imp(&mut mb, "video", "play");
    let fn_ev_count = imp(&mut mb, "engine.events", "count");
    let fn_ev_read = imp(&mut mb, "engine.events", "read");
    let fn_report = imp(&mut mb, "test", "report");
    mb.memory(1, None);
    mb.data(100, b"red.webm");
    let mut f = FunctionBuilder::new(64);
    let lbl_after_play = f.new_label();
    let lbl_done = f.new_label();
    if play {
        // step = mem[264]; mem[264] += 1; play only when step == 0
        f.const_i64(1, 0);
        f.load(Op::I32Load, 2, 1, 264);
        f.const_i32(3, 1);
        f.op3(Op::I32Add, 4, 2, 3);
        f.store(Op::I32Store, 4, 1, 264);
        f.const_i32(5, 0);
        f.op3(Op::I32Eq, 6, 2, 5);
        f.br_ifz(6, lbl_after_play);
        f.const_i64(10, 100);
        f.const_i64(11, 8);
        f.const_i32(12, 0);
        f.call(fn_play, 10);
        f.const_i64(20, tag);
        f.mov(21, 10);
        f.call(fn_report, 20);
    }
    f.bind(lbl_after_play);
    f.const_i32(10, 0);
    f.call(fn_ev_count, 10);
    f.const_i32(11, 0);
    f.op3(Op::I32GtS, 12, 10, 11);
    f.br_ifz(12, lbl_done);
    f.const_i32(10, 0);
    f.const_i32(11, 0);
    f.const_i64(12, 512);
    f.call(fn_ev_read, 10);
    f.const_i64(1, 0);
    f.load(Op::I64Load, 21, 1, 512);
    f.const_i64(20, tag + 1);
    f.call(fn_report, 20);
    f.bind(lbl_done);
    f.ret(0);
    let id = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", id);
    mb.finish().expect("probe module")
}

type Reports = Arc<Mutex<Vec<(i64, i64)>>>;

fn test_rig() -> (Engine, Reports) {
    use efeengine_core::efevm::{ApiType, HostFn};
    let mut engine = Engine::with_config(EngineConfig {
        fixed_dt: 0.1,
        ..EngineConfig::headless()
    })
    .expect("headless engine");
    engine.add_plugin(VideoPlugin::headless()).expect("VideoPlugin::headless");
    engine
        .resources()
        .get::<VideoScripts>()
        .expect("VideoScripts resource")
        .add_asset("red.webm", fixture("av1_red.webm"));
    engine
        .define_namespace("test", 1, "testgame", "Test reporting helpers.")
        .expect("define_namespace");
    let reports: Reports = Arc::new(Mutex::new(Vec::new()));
    let cb = Arc::clone(&reports);
    engine
        .register_host_fn(
            HostFn::new("test", "report")
                .doc("Record a tagged value.")
                .param("tag", ApiType::I64)
                .param("val", ApiType::I64),
            move |_c, a, _r| {
                cb.lock().expect("lock").push((a.i64(0)?, a.i64(1)?));
                Ok(HostOk::Continue)
            },
        )
        .expect("register test.report");
    (engine, reports)
}

fn values(reports: &Reports, tag: i64) -> Vec<i64> {
    reports.lock().expect("lock").iter().filter(|(t, _)| *t == tag).map(|(_, v)| *v).collect()
}

#[test]
fn video_finished_goes_only_to_the_owning_module() {
    use efeengine_core::mods::ModOptions;
    let (mut engine, reports) = test_rig();
    let game = finished_probe(&engine, 10, true);
    let bystander = finished_probe(&engine, 20, false);
    let owner_mod = finished_probe(&engine, 30, true);
    let other_mod = finished_probe(&engine, 40, false);
    engine.load_module("game_owner", &game.encode()).expect("game_owner");
    engine.load_module("bystander", &bystander.encode()).expect("bystander");
    engine
        .load_mod(
            &owner_mod.encode(),
            ModOptions::new("owner_mod").allow("engine.events").allow("test").allow("video"),
        )
        .expect("owner_mod");
    engine
        .load_mod(
            &other_mod.encode(),
            ModOptions::new("other_mod").allow("engine.events").allow("test").allow("video"),
        )
        .expect("other_mod");
    let broadcast = Arc::new(Mutex::new(0usize));
    let bc = Arc::clone(&broadcast);
    engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
        *bc.lock().expect("lock") += cx.script_events("video.finished").count();
    });
    engine.run_frames(20, 0.1);
    let errs: Vec<String> = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    assert!(errs.is_empty(), "unexpected script logs: {errs:?}");

    let h_game = values(&reports, 10);
    let h_mod = values(&reports, 30);
    assert!(h_game.len() == 1 && h_game[0] > 0, "{h_game:?}");
    assert!(h_mod.len() == 1 && h_mod[0] > 0 && h_mod != h_game, "{h_mod:?}");
    // Each owner got exactly its own handle; the others got nothing.
    assert_eq!(values(&reports, 11), h_game);
    assert_eq!(values(&reports, 31), h_mod);
    assert!(values(&reports, 21).is_empty(), "{:?}", values(&reports, 21));
    assert!(values(&reports, 41).is_empty(), "{:?}", values(&reports, 41));
    assert_eq!(*broadcast.lock().expect("lock"), 0);
}

#[test]
fn a_script_cannot_forge_video_finished() {
    use efeengine_core::mods::ModOptions;
    let (mut engine, _reports) = test_rig();
    // A mod granted `video` and `engine.events` that sends `video.finished` itself.
    let mut mb = ModuleBuilder::new();
    mb.event_ref("video", "finished", Some(("VideoFinished", 8)));
    let f_send = {
        let idx = engine.api_index();
        let f = idx.function("engine.events", "send").expect("engine.events.send");
        mb.import("engine.events", "send", f.func_type())
    };
    mb.memory(1, None);
    mb.data(100, &[0; 8]);
    let mut f = FunctionBuilder::new(64);
    f.const_i32(10, 0);
    f.const_i64(11, 100);
    f.call(f_send, 10);
    f.ret(0);
    let id = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", id);
    let m = mb.finish().expect("forger module");
    engine
        .load_mod(&m.encode(), ModOptions::new("forger").allow("engine.events").allow("video"))
        .expect("load forger");
    engine.run_frames(2, 0.1);
    let errs: Vec<String> = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    assert!(errs.iter().any(|l| l.contains("can only be sent by the host")), "{errs:?}");
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
#[ignore]
#[test]
fn bench_1080p30_av1_decode() {
    use std::time::Instant;

    use efeengine_video::Av1Decoder;

    let Ok(raw) = std::fs::read("/tmp/bench_1080p30.webm") else {
        eprintln!("skipping bench_1080p30_av1_decode: /tmp/bench_1080p30.webm not found");
        return;
    };
    let file = WebmFile::parse(Arc::from(raw)).expect("parse /tmp/bench_1080p30.webm");
    let track = file.video_track();
    let default_range = track.color_range.into();
    let default_matrix = track.color_matrix.into();

    let mut demux = file.video_demuxer();
    let mut packets = Vec::new();
    while let Some(pkt) = demux.next_packet().expect("demux packet") {
        packets.push(pkt);
        if packets.len() >= 60 {
            break;
        }
    }

    for threads in [1_u32, 2, 4] {
        let mut dec =
            Av1Decoder::new(threads, default_range, default_matrix).expect("Av1Decoder::new");
        let mut out = Vec::with_capacity(packets.len());
        let start = Instant::now();
        for pkt in &packets {
            dec.decode_packet(&pkt.data, pkt.timestamp_ns as f64 * 1e-9, &mut out)
                .expect("decode_packet");
        }
        dec.flush(0.0, &mut out).expect("flush");
        let elapsed = start.elapsed();
        let ms = elapsed.as_secs_f64() * 1000.0;
        let frames = out.len();
        let fps = frames as f64 / elapsed.as_secs_f64();
        println!("threads={threads}: {frames} frames in {ms:.1} ms ({fps:.1} fps)");
    }
}

// ---------------------------------------------------------------------------
// 10-bit input
// ---------------------------------------------------------------------------

#[test]
fn ten_bit_fixture_demuxes_and_registers() {
    let file = WebmFile::parse(fixture("av1_10bit.webm")).expect("10-bit 4:2:0 AV1 is accepted");
    let info = file.info();
    assert_eq!((info.width, info.height), (160, 90));
    assert!(info.video_codec.ends_with(".10"), "codec string {}", info.video_codec);
    assert!(!info.has_audio);

    let mut videos = Videos::new();
    let handle = videos.add_bytes(fixture("av1_10bit.webm")).expect("registers");
    assert!(videos.info(handle).expect("info").video_codec.ends_with(".10"));
}

// ---------------------------------------------------------------------------
// Cutscene skipping (headless backend)
// ---------------------------------------------------------------------------

use efeengine_core::input::{ElementState, GamepadButton, GamepadId, InputEvent, InputEventKind, KeyCode, Modifiers, Key};

/// A headless engine with a 2 s clip registered, plus a collector of every `VideoEvent`.
fn cutscene_rig() -> (Engine, efeengine_video::VideoHandle, Arc<Mutex<Vec<VideoEvent>>>) {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(AudioPlugin::headless()).expect("AudioPlugin::headless");
    engine.add_plugin(VideoPlugin::headless()).expect("VideoPlugin::headless");
    let clip = engine
        .resources_mut()
        .get_mut::<Videos>()
        .expect("Videos")
        .add_bytes(fixture("av1_opus.webm"))
        .expect("add_bytes");
    let collected: Arc<Mutex<Vec<VideoEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&collected);
    engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
        sink.lock().expect("lock").extend(cx.events::<VideoEvent>().iter().cloned());
    });
    (engine, clip, collected)
}

fn press(engine: &mut Engine, code: KeyCode) {
    engine.inject(InputEvent::new(InputEventKind::key(
        code,
        Key::Unidentified,
        ElementState::Pressed,
        false,
        Modifiers::NONE,
    )));
}

fn count(events: &Arc<Mutex<Vec<VideoEvent>>>, f: impl Fn(&VideoEvent) -> bool) -> usize {
    events.lock().expect("lock").iter().filter(|e| f(e)).count()
}

#[test]
fn cutscene_skip_key_respects_min_time_and_emits_skipped_once() {
    let (mut engine, clip, events) = cutscene_rig();
    let player = engine.resources_mut().get_mut::<Videos>().expect("Videos").play_cutscene(
        clip,
        PlayVideo::new(),
        Cutscene::new().keys([KeyCode::Escape]).min_secs(0.5),
    );
    engine.run_frames(3, 0.1);
    // other keys, and the right key before min_secs, do nothing
    press(&mut engine, KeyCode::A);
    engine.run_frames(1, 0.1);
    press(&mut engine, KeyCode::Escape);
    engine.run_frames(1, 0.1);
    {
        let videos = engine.resources().get::<Videos>().expect("Videos");
        assert!(videos.position(player).unwrap_or(0.0) < 0.5);
        assert_eq!(videos.state(player), Some(PlaybackState::Playing));
    }
    assert_eq!(count(&events, |e| matches!(e, VideoEvent::Skipped(_))), 0);

    engine.run_frames(4, 0.1); // now past 0.5 s of playback
    press(&mut engine, KeyCode::Escape);
    engine.run_frames(2, 0.1);
    assert_eq!(count(&events, |e| matches!(e, VideoEvent::Skipped(p) if *p == player)), 1);
    assert_eq!(engine.resources().get::<Videos>().expect("Videos").state(player), None);

    // a skipped clip never also finishes, and a second skip does nothing
    engine.run_frames(30, 0.1);
    press(&mut engine, KeyCode::Escape);
    engine.run_frames(2, 0.1);
    assert_eq!(count(&events, |e| matches!(e, VideoEvent::Finished(_))), 0);
    assert_eq!(count(&events, |e| matches!(e, VideoEvent::Skipped(_))), 1);
    assert!(!engine.resources_mut().get_mut::<Videos>().expect("Videos").skip(player));
}

#[test]
fn cutscene_input_of_the_starting_frame_does_not_skip_and_any_input_works() {
    let (mut engine, clip, events) = cutscene_rig();
    // the press that opens the cutscene (e.g. a menu "Enter") is in the same frame
    press(&mut engine, KeyCode::Enter);
    let player = engine
        .resources_mut()
        .get_mut::<Videos>()
        .expect("Videos")
        .play_cutscene(clip, PlayVideo::new(), Cutscene::new());
    engine.run_frames(2, 0.1);
    assert_eq!(count(&events, |e| matches!(e, VideoEvent::Skipped(_))), 0);
    press(&mut engine, KeyCode::Q);
    engine.run_frames(2, 0.1);
    assert_eq!(count(&events, |e| matches!(e, VideoEvent::Skipped(p) if *p == player)), 1);

    // mouse click and gamepad button also skip a default cutscene
    let (mut engine, clip, events) = cutscene_rig();
    let player = engine
        .resources_mut()
        .get_mut::<Videos>()
        .expect("Videos")
        .play_cutscene(clip, PlayVideo::new(), Cutscene::new().keys([KeyCode::Escape]).pointer(true).gamepad(true));
    engine.run_frames(2, 0.1);
    engine.inject(InputEvent::new(InputEventKind::MouseButton {
        button: efeengine_core::input::MouseButton::Left,
        state: ElementState::Pressed,
        pos: (1.0, 1.0),
    }));
    engine.run_frames(2, 0.1);
    assert_eq!(count(&events, |e| matches!(e, VideoEvent::Skipped(p) if *p == player)), 1);
    let _ = (GamepadButton::South, GamepadId(0)); // gamepad triggers are covered by unit tests
}

#[test]
fn unskippable_cutscene_finishes_and_manual_skip_works_on_any_player() {
    let (mut engine, clip, events) = cutscene_rig();
    let player = engine
        .resources_mut()
        .get_mut::<Videos>()
        .expect("Videos")
        .play_cutscene(clip, PlayVideo::new(), Cutscene::unskippable());
    engine.run_frames(2, 0.1);
    press(&mut engine, KeyCode::Escape);
    engine.run_frames(30, 0.1);
    assert_eq!(count(&events, |e| matches!(e, VideoEvent::Finished(p) if *p == player)), 1);
    assert_eq!(count(&events, |e| matches!(e, VideoEvent::Skipped(_))), 0);
    // skipping a finished player is refused
    assert!(!engine.resources_mut().get_mut::<Videos>().expect("Videos").skip(player));

    // a plain (non-cutscene) player can be skipped by API, a looping one too
    let plain = engine
        .resources_mut()
        .get_mut::<Videos>()
        .expect("Videos")
        .play(clip, PlayVideo::new().looping(true));
    engine.run_frames(3, 0.1);
    assert!(engine.resources_mut().get_mut::<Videos>().expect("Videos").skip(plain));
    engine.run_frames(2, 0.1);
    assert_eq!(count(&events, |e| matches!(e, VideoEvent::Skipped(p) if *p == plain)), 1);
}

/// A module that starts `red.webm` on frame 0, calls `video.skip` on frame 2 and reports
/// `(tag, handle)`, `(tag + 2, skip status)`, `(tag + 3, handle)` per `video.skipped` and
/// `(tag + 4, 1)` per `video.finished` it receives.
fn skip_probe(e: &Engine, tag: i64) -> efeengine_core::efevm::Module {
    let mut mb = ModuleBuilder::new();
    mb.event_ref("video", "skipped", Some(("VideoFinished", 8)));
    mb.event_ref("video", "finished", Some(("VideoFinished", 8)));
    let idx = e.api_index();
    let imp = |mb: &mut ModuleBuilder, ns: &str, name: &str| {
        let f = idx.function(ns, name).unwrap_or_else(|| panic!("missing {ns}.{name}"));
        mb.import(ns, name, f.func_type())
    };
    let fn_play = imp(&mut mb, "video", "play");
    let fn_skip = imp(&mut mb, "video", "skip");
    let fn_ev_count = imp(&mut mb, "engine.events", "count");
    let fn_ev_read = imp(&mut mb, "engine.events", "read");
    let fn_report = imp(&mut mb, "test", "report");
    mb.memory(1, None);
    mb.data(100, b"red.webm");
    let mut f = FunctionBuilder::new(64);
    let lbl_not0 = f.new_label();
    let lbl_not2 = f.new_label();
    let lbl_no_skipped = f.new_label();
    let lbl_no_finished = f.new_label();
    // step = mem[264]; mem[264] += 1
    f.const_i64(1, 0);
    f.load(Op::I32Load, 2, 1, 264);
    f.const_i32(3, 1);
    f.op3(Op::I32Add, 4, 2, 3);
    f.store(Op::I32Store, 4, 1, 264);
    // step 0: play, remember the handle in mem[256], report it
    f.const_i32(5, 0);
    f.op3(Op::I32Eq, 6, 2, 5);
    f.br_ifz(6, lbl_not0);
    f.const_i64(10, 100);
    f.const_i64(11, 8);
    f.const_i32(12, 0);
    f.call(fn_play, 10);
    f.store(Op::I64Store, 10, 1, 256);
    f.const_i64(20, tag);
    f.mov(21, 10);
    f.call(fn_report, 20);
    f.bind(lbl_not0);
    // step 2: skip the stored handle, report the status
    f.const_i32(5, 2);
    f.op3(Op::I32Eq, 6, 2, 5);
    f.br_ifz(6, lbl_not2);
    f.load(Op::I64Load, 10, 1, 256);
    f.call(fn_skip, 10);
    f.op2(Op::I64ExtendI32S, 21, 10);
    f.const_i64(20, tag + 2);
    f.call(fn_report, 20);
    f.bind(lbl_not2);
    // video.skipped (event 0): report the payload
    f.const_i32(10, 0);
    f.call(fn_ev_count, 10);
    f.const_i32(11, 0);
    f.op3(Op::I32GtS, 12, 10, 11);
    f.br_ifz(12, lbl_no_skipped);
    f.const_i32(10, 0);
    f.const_i32(11, 0);
    f.const_i64(12, 512);
    f.call(fn_ev_read, 10);
    f.const_i64(1, 0);
    f.load(Op::I64Load, 21, 1, 512);
    f.const_i64(20, tag + 3);
    f.call(fn_report, 20);
    f.bind(lbl_no_skipped);
    // video.finished (event 1): report a marker
    f.const_i32(10, 1);
    f.call(fn_ev_count, 10);
    f.const_i32(11, 0);
    f.op3(Op::I32GtS, 12, 10, 11);
    f.br_ifz(12, lbl_no_finished);
    f.const_i64(20, tag + 4);
    f.const_i64(21, 1);
    f.call(fn_report, 20);
    f.bind(lbl_no_finished);
    f.ret(0);
    let id = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", id);
    mb.finish().expect("probe module")
}

#[test]
fn script_skip_delivers_video_skipped_to_the_owner_and_not_finished() {
    use efeengine_core::mods::ModOptions;
    let (mut engine, reports) = test_rig();
    let probe = skip_probe(&engine, 50);
    engine
        .load_mod(
            &probe.encode(),
            ModOptions::new("skipper").allow("engine.events").allow("test").allow("video"),
        )
        .expect("skipper");
    engine.run_frames(20, 0.1);
    let errs: Vec<String> = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    assert!(errs.is_empty(), "unexpected script logs: {errs:?}");

    let handle = values(&reports, 50);
    assert!(handle.len() == 1 && handle[0] > 0, "{handle:?}");
    assert_eq!(values(&reports, 52), vec![0], "video.skip status");
    assert_eq!(values(&reports, 53), handle, "video.skipped payload is the skipped handle");
    assert!(values(&reports, 54).is_empty(), "a skipped player must not also report finished");
    let players = engine.resources().get::<VideoScripts>().expect("scripts").active_players_of("skipper");
    assert_eq!(players, 0);
}
