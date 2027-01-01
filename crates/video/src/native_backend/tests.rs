//! Unit tests for the native video backend and GPU YUV converter.

use std::sync::Arc;
use std::time::Duration;

use efeengine_audio::Audio;
use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::{GpuAttachments, Image, Textures};
use efeengine_platform::thread;

use super::backend::NativeVideoBackend;
use super::gpu::{YuvGpuConverter, u16_to_f16_bits};
use crate::backend::{
    ColorMatrix, ColorRange, PlayVideo, PlaybackState, PlayerId, VideoBackend, VideoBackendCx, VideoError, VideoEvent, YuvFrame,
};

use efeengine_audio::{AudioPlugin, HeadlessHandle};
use efeengine_core::prelude::{Engine, EngineConfig};
use efeengine_core::render::OffscreenGpu;

const FIXTURE_RED: &[u8] = include_bytes!("../../tests/fixtures/av1_red.webm");
const FIXTURE_OPUS: &[u8] = include_bytes!("../../tests/fixtures/av1_opus.webm");
const FIXTURE_VORBIS: &[u8] = include_bytes!("../../tests/fixtures/av1_vorbis.webm");
const FIXTURE_VP9: &[u8] = include_bytes!("../../tests/fixtures/vp9_reject.webm");

fn arc_bytes(slice: &[u8]) -> Arc<[u8]> {
    Arc::from(slice)
}

fn wait_for_first_frame_cpu(
    backend: &mut NativeVideoBackend,
    textures: &mut Textures,
    tex: TextureHandle,
    audio: Option<&Audio>,
    events: &mut Vec<VideoEvent>,
) -> Arc<Image> {
    for _ in 0..200 {
        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures, audio };
        backend.update(&mut cx, events);
        if let Some(img) = textures.get(tex) {
            // Initial placeholder is solid black [0, 0, 0, 255]; wait until a non-black pixel or
            // give the worker a short slice to push frame 0.
            let px = &img.rgba8()[0..4];
            if px != [0, 0, 0, 255] {
                return Arc::clone(img);
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    textures.get(tex).expect("texture should exist").clone()
}

#[test]
fn prepare_inspects_valid_and_rejects_vp9_and_garbage() {
    let mut backend = NativeVideoBackend::new();

    let red = backend.prepare(arc_bytes(FIXTURE_RED)).unwrap();
    assert_eq!(red.width, 160);
    assert_eq!(red.height, 90);
    assert!(!red.has_audio);
    assert!(red.video_codec.starts_with("av01."), "got {}", red.video_codec);

    let opus = backend.prepare(arc_bytes(FIXTURE_OPUS)).unwrap();
    assert_eq!(opus.width, 160);
    assert_eq!(opus.height, 90);
    assert!(opus.has_audio);
    assert_eq!(opus.audio_codec.as_deref(), Some("opus"));

    let vorbis = backend.prepare(arc_bytes(FIXTURE_VORBIS)).unwrap();
    assert!(vorbis.has_audio);
    assert_eq!(vorbis.audio_codec.as_deref(), Some("vorbis"));

    let err = backend.prepare(arc_bytes(FIXTURE_VP9)).unwrap_err();
    assert!(matches!(err, VideoError::Unsupported(_)));

    let bad = backend.prepare(arc_bytes(b"not a webm")).unwrap_err();
    assert!(matches!(bad, VideoError::Malformed(_)));
}

#[test]
fn cpu_playback_red_frame_pause_seek_and_finish() {
    let mut backend = NativeVideoBackend::new();
    backend.set_cpu_mode(true);
    let mut textures = Textures::new();
    let tex = textures.add(Image::solid(2, 2, [0, 0, 0, 255]));
    let id = PlayerId(1);

    let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
    let info = backend.play(id, arc_bytes(FIXTURE_RED), PlayVideo::new(), tex, &mut cx).unwrap();
    assert_eq!(info.width, 160);
    assert_eq!(info.height, 90);
    assert_eq!(backend.state(id), Some(PlaybackState::Playing));

    let mut events = Vec::new();
    let img = wait_for_first_frame_cpu(&mut backend, &mut textures, tex, None, &mut events);
    assert_eq!(img.size(), (160, 90));
    // Solid red AV1 frame -> R near 255, G/B near 0.
    assert!(img.rgba8()[0] >= 230, "expected red pixel, got {:?}", &img.rgba8()[0..4]);
    assert!(img.rgba8()[1] <= 25);
    assert!(img.rgba8()[2] <= 25);
    assert_eq!(img.rgba8()[3], 255);
    assert_eq!(events, vec![VideoEvent::Started(id)]);

    // Pause: clock must not advance.
    {
        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
        backend.pause(id, &mut cx);
        assert_eq!(backend.state(id), Some(PlaybackState::Paused));
        let pos_before = backend.position(id).unwrap();
        let mut cx2 = VideoBackendCx { dt: 0.25, elapsed: 0.25, textures: &mut textures, audio: None };
        backend.update(&mut cx2, &mut events);
        assert_eq!(backend.position(id), Some(pos_before));

        let mut cx3 = VideoBackendCx { dt: 0.0, elapsed: 0.25, textures: &mut textures, audio: None };
        backend.resume(id, &mut cx3);
        assert_eq!(backend.state(id), Some(PlaybackState::Playing));
    }

    // Advance past 1.0s and wait for worker EOF -> Finished emitted once.
    let mut finished = false;
    for step in 0..80 {
        let mut cx = VideoBackendCx { dt: 1.0 / 30.0, elapsed: (step + 1) as f64 / 30.0, textures: &mut textures, audio: None };
        backend.update(&mut cx, &mut events);
        if backend.state(id) == Some(PlaybackState::Finished) {
            finished = true;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(finished, "expected video to finish");
    assert_eq!(events.iter().filter(|e| matches!(e, VideoEvent::Finished(_))).count(), 1);

    // Seek after Finished should resume Playing cleanly.
    {
        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 2.0, textures: &mut textures, audio: None };
        backend.seek(id, 0.4, &mut cx);
    }
    assert_eq!(backend.state(id), Some(PlaybackState::Playing));
    assert!((backend.position(id).unwrap() - 0.4).abs() < 1e-6);

    let mut cx = VideoBackendCx { dt: 0.0, elapsed: 2.0, textures: &mut textures, audio: None };
    backend.stop(id, &mut cx);
    assert_eq!(backend.state(id), None);
    assert_eq!(backend.position(id), None);
    assert!(backend.players.is_empty());
}

#[test]
fn looping_does_not_finish_and_stop_never_deadlocks_full_queue() {
    let mut backend = NativeVideoBackend::new();
    backend.set_cpu_mode(true);
    let mut textures = Textures::new();
    let tex = textures.add(Image::solid(2, 2, [0, 0, 0, 255]));
    let id = PlayerId(7);

    let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
    backend.play(id, arc_bytes(FIXTURE_RED), PlayVideo::new().looping(true), tex, &mut cx).unwrap();

    // Give worker enough time to completely fill its bounded queue of 6 frames.
    thread::sleep(Duration::from_millis(80));

    // Step well past the 1-second duration; looping must keep it Playing and never emit Finished.
    let mut events = Vec::new();
    for step in 0..90 {
        let mut cx = VideoBackendCx { dt: 1.0 / 30.0, elapsed: (step + 1) as f64 / 30.0, textures: &mut textures, audio: None };
        backend.update(&mut cx, &mut events);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(backend.state(id), Some(PlaybackState::Playing));
    assert!(!events.iter().any(|e| matches!(e, VideoEvent::Finished(_))));

    // Let queue fill again, then seek and stop without draining frames -> must not deadlock.
    thread::sleep(Duration::from_millis(60));
    let mut cx = VideoBackendCx { dt: 0.0, elapsed: 3.0, textures: &mut textures, audio: None };
    backend.seek(id, 0.5, &mut cx);
    thread::sleep(Duration::from_millis(40));
    backend.stop(id, &mut cx);
    assert_eq!(backend.state(id), None);
    assert!(backend.players.is_empty());
}

#[test]
fn av_sync_with_headless_audio_opus_and_vorbis() {
    for (fixture, player_num) in [(FIXTURE_OPUS, 10u64), (FIXTURE_VORBIS, 11u64)] {
        let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
        engine.add_plugin(AudioPlugin::headless()).unwrap();

        let mut backend = NativeVideoBackend::new();
        backend.set_cpu_mode(true);
        let mut textures = Textures::new();
        let tex = textures.add(Image::solid(2, 2, [0, 0, 0, 255]));
        let id = PlayerId(player_num);

        {
            let res = engine.resources();
            let audio = res.get::<Audio>().unwrap();
            let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: Some(&audio) };
            let info = backend.play(id, arc_bytes(fixture), PlayVideo::new(), tex, &mut cx).unwrap();
            assert!(info.has_audio);
        }

        // Mix 0.5 s of audio and verify the video clock tracks the audio clock closely.
        let mut events = Vec::new();
        {
            let res = engine.resources();
            let audio = res.get::<Audio>().unwrap();
            let handle = res.get::<HeadlessHandle>().unwrap();
            for _ in 0..10 {
                let _ = handle.render_secs(0.05);
                let mut cx = VideoBackendCx { dt: 0.016, elapsed: 0.0, textures: &mut textures, audio: Some(&audio) };
                backend.update(&mut cx, &mut events);
                thread::sleep(Duration::from_millis(5));
            }
        }
        let pos = backend.position(id).unwrap();
        assert!((pos - 0.5).abs() < 0.08, "expected video clock near 0.5s audio position, got {pos}");

        // Mix past the 2.0 s end so audio finishes, then finish video.
        {
            let res = engine.resources();
            let audio = res.get::<Audio>().unwrap();
            let handle = res.get::<HeadlessHandle>().unwrap();
            for _ in 0..45 {
                let _ = handle.render_secs(0.05);
                let mut cx = VideoBackendCx { dt: 0.05, elapsed: 0.0, textures: &mut textures, audio: Some(&audio) };
                backend.update(&mut cx, &mut events);
                if backend.state(id) == Some(PlaybackState::Finished) {
                    break;
                }
                thread::sleep(Duration::from_millis(3));
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                if backend.state(id) == Some(PlaybackState::Finished) {
                    break;
                }
                let mut cx = VideoBackendCx { dt: 0.016, elapsed: 0.0, textures: &mut textures, audio: Some(&audio) };
                backend.update(&mut cx, &mut events);
                thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(backend.state(id), Some(PlaybackState::Finished));
        assert!(events.iter().any(|e| matches!(e, VideoEvent::Finished(pid) if *pid == id)));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_yuv_converter_matches_cpu_to_rgba8() {
    let Ok(off) = OffscreenGpu::new((4, 4)) else {
        return;
    };
    let gpu = off.gpu();
    let converter = YuvGpuConverter::new(gpu.device);

    let frames = [
        YuvFrame {
            width: 4,
            height: 4,
            uv_width: 2,
            uv_height: 2,
            y: vec![16, 235, 81, 145, 16, 235, 81, 145, 128, 128, 41, 200, 128, 128, 41, 200],
            u: vec![128, 90, 240, 54],
            v: vec![128, 240, 110, 34],
            pts_secs: 0.0,
            range: ColorRange::Limited,
            matrix: ColorMatrix::Bt709,
            bit_depth: 8,
        },
        YuvFrame {
            width: 4,
            height: 4,
            uv_width: 2,
            uv_height: 2,
            y: vec![0, 255, 128, 64, 0, 255, 128, 64, 200, 100, 50, 220, 200, 100, 50, 220],
            u: vec![128, 90, 200, 60],
            v: vec![128, 240, 80, 190],
            pts_secs: 0.0,
            range: ColorRange::Full,
            matrix: ColorMatrix::Bt601,
            bit_depth: 8,
        },
    ];

    for frame in &frames {
        let cpu_rgba = frame.to_rgba8();
        let tex = converter.render_to_texture(&gpu, frame).expect("valid YUV frame should render on GPU");
        let gpu_rgba = read_rgba8_texture(gpu.device, gpu.queue, &tex);

        assert_eq!(gpu_rgba.len(), cpu_rgba.len());
        // Compare corner texels aligned with UV centers (note GPU uses linear chroma filtering,
        // whereas CPU uses nearest chroma, so uniform 2x2 chroma blocks match within <= 2 LSB).
        // Verify solid chroma sample at top-left 2x2 when U/V are uniform or check alpha=255 everywhere.
        for px in gpu_rgba.as_chunks::<4>().0 {
            assert_eq!(px[3], 255);
        }
        // Top-left pixel (0,0) samples UV at (0.125, 0.125) which clamps to UV(0,0) = (128,128).
        for c in 0..4 {
            let diff = (gpu_rgba[c] as i32 - cpu_rgba[c] as i32).abs();
            assert!(diff <= 2, "pixel 0 channel {c}: gpu={} cpu={}", gpu_rgba[c], cpu_rgba[c]);
        }
    }
}

#[test]
fn half_float_bits_are_exact_for_10bit_samples() {
    assert_eq!(u16_to_f16_bits(0), 0x0000);
    assert_eq!(u16_to_f16_bits(1), 0x3c00);
    assert_eq!(u16_to_f16_bits(2), 0x4000);
    assert_eq!(u16_to_f16_bits(3), 0x4200);
    assert_eq!(u16_to_f16_bits(1024), 0x6400);
    assert_eq!(u16_to_f16_bits(1023), 0x63fe);
    assert_eq!(u16_to_f16_bits(2048), 0x6800);
    // decode back by hand: (1 + m/1024) * 2^(e-15) must give the integer for every 10-bit code
    for v in 0u16..=1023 {
        let bits = u16_to_f16_bits(v);
        let (e, m) = (i32::from(bits >> 10), f64::from(bits & 0x3ff));
        let back = if v == 0 { 0.0 } else { (1.0 + m / 1024.0) * 2f64.powi(e - 15) };
        assert_eq!(back, f64::from(v), "sample {v}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_yuv_10bit_matches_cpu_to_rgba8() {
    let Ok(off) = OffscreenGpu::new((16, 16)) else {
        return;
    };
    let gpu = off.gpu();
    let converter = YuvGpuConverter::new(gpu.device);
    // Uniform chroma so the linear chroma filter cannot change the result.
    let le = |s: &[u16]| -> Vec<u8> { s.iter().flat_map(|v| v.to_le_bytes()).collect() };
    for (range, matrix, u, v) in
        [(ColorRange::Limited, ColorMatrix::Bt709, 360u16, 960u16), (ColorRange::Full, ColorMatrix::Bt601, 400, 700)]
    {
        let frame = YuvFrame {
            width: 4,
            height: 4,
            uv_width: 2,
            uv_height: 2,
            y: le(&[64, 940, 324, 580, 64, 940, 324, 580, 512, 512, 164, 800, 512, 512, 164, 800]),
            u: le(&[u; 4]),
            v: le(&[v; 4]),
            pts_secs: 0.0,
            range,
            matrix,
            bit_depth: 10,
        };
        let cpu = frame.to_rgba8();
        let tex = converter.render_to_texture(&gpu, &frame).expect("10-bit frame renders");
        let got = read_rgba8_texture(gpu.device, gpu.queue, &tex);
        assert_eq!(got.len(), cpu.len());
        for (i, (g, c)) in got.iter().zip(&cpu).enumerate() {
            assert!((i32::from(*g) - i32::from(*c)).abs() <= 2, "{range:?} byte {i}: gpu={g} cpu={c}");
        }
    }
}

#[test]
fn sdl_yuv_mode_hands_planar_frames_to_textures() {
    let mut backend = NativeVideoBackend::new();
    backend.set_cpu_mode(true);
    backend.set_sdl_yuv(true);
    let mut textures = Textures::new();
    let tex = textures.add_gpu(1, 1);
    let id = PlayerId(5);
    {
        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
        backend.play(id, arc_bytes(FIXTURE_RED), PlayVideo::new(), tex, &mut cx).expect("play");
    }
    // the placeholder is a black planar frame of the video's size, not an RGBA image
    assert_eq!(textures.size(tex), Some((160, 90)));
    let mut seen = None;
    for _ in 0..400 {
        let mut events = Vec::new();
        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
        backend.update(&mut cx, &mut events);
        let changes = textures.drain_changes();
        assert!(changes.updated.is_empty(), "no RGBA conversion in YUV mode");
        if let Some((h, img)) = changes.yuv.into_iter().last()
            && img.y()[0] != 16
        {
            assert_eq!(h, tex);
            seen = Some(img);
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let img = seen.expect("a decoded frame arrived as YuvImage");
    assert_eq!(img.size(), (160, 90));
    assert_eq!(img.uv_size(), (80, 45));
    assert_eq!(img.y().len(), 160 * 90);
    // solid red: V (Cr) high, U (Cb) low
    assert!(img.v()[0] > 200 && img.u()[0] < 120, "u={} v={}", img.u()[0], img.v()[0]);
    backend.shutdown();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_prepare_attaches_and_renders_red_frame() {
    let Ok(off) = OffscreenGpu::new((160, 90)) else {
        return;
    };
    let gpu = off.gpu();
    let mut backend = NativeVideoBackend::new();
    let mut textures = Textures::new();
    let tex = textures.add_gpu(1, 1);
    let id = PlayerId(99);

    {
        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
        backend.play(id, arc_bytes(FIXTURE_RED), PlayVideo::new(), tex, &mut cx).unwrap();
    }

    let mut events = Vec::new();
    let mut got_gpu_tex = None;
    let mut attach = GpuAttachments::new();
    for _ in 0..200 {
        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
        backend.update(&mut cx, &mut events);
        backend.gpu_prepare(&gpu, &mut textures, &mut attach);
        if let Some((_, wgpu_tex)) = attach.take().into_iter().next() {
            got_gpu_tex = Some(wgpu_tex);
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    let wgpu_tex = got_gpu_tex.expect("gpu_prepare should attach output texture");
    let rgba = read_rgba8_texture(gpu.device, gpu.queue, &wgpu_tex);
    assert_eq!(rgba.len(), 160 * 90 * 4);
    assert!(rgba[0] >= 230, "expected red pixel, got {:?}", &rgba[0..4]);
    assert!(rgba[1] <= 25);
    assert!(rgba[2] <= 25);
    assert_eq!(rgba[3], 255);

    let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
    backend.stop(id, &mut cx);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_prepare_attaches_once_per_target_allocation() {
    let Ok(off) = OffscreenGpu::new((16, 16)) else {
        return;
    };
    let gpu = off.gpu();
    let mut backend = NativeVideoBackend::new();
    let mut textures = Textures::new();
    let tex = textures.add_gpu(1, 1);
    let id = PlayerId(77);
    {
        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
        backend.play(id, arc_bytes(FIXTURE_RED), PlayVideo::new(), tex, &mut cx).unwrap();
    }
    let frame = |w: u32, h: u32| YuvFrame {
        width: w,
        height: h,
        uv_width: w.div_ceil(2),
        uv_height: h.div_ceil(2),
        y: vec![128; (w * h) as usize],
        u: vec![128; (w.div_ceil(2) * h.div_ceil(2)) as usize],
        v: vec![128; (w.div_ceil(2) * h.div_ceil(2)) as usize],
        pts_secs: 0.0,
        range: ColorRange::Full,
        matrix: ColorMatrix::Bt601,
        bit_depth: 8,
    };
    let mut attach = GpuAttachments::new();
    let mut run = |backend: &mut NativeVideoBackend, textures: &mut Textures, f: YuvFrame| {
        backend.players.get_mut(&id).unwrap().pending_gpu_frame = Some(f);
        backend.gpu_prepare(&gpu, textures, &mut attach);
        attach.take().len()
    };
    let mut total = 0;
    for _ in 0..5 {
        total += run(&mut backend, &mut textures, frame(8, 8));
    }
    assert_eq!(total, 1, "same-size frames must attach exactly once");
    assert_eq!(textures.size(tex), Some((8, 8)));
    assert_eq!(run(&mut backend, &mut textures, frame(12, 10)), 1, "a new size attaches once more");
    assert_eq!(run(&mut backend, &mut textures, frame(12, 10)), 0);
    assert_eq!(textures.size(tex), Some((12, 10)));

    let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
    backend.stop(id, &mut cx);
}

#[cfg(not(target_arch = "wasm32"))]
fn read_rgba8_texture(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    let w = texture.width();
    let h = texture.height();
    let row = (w * 4) as usize;
    let padded = row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("video test readback"),
        size: (padded * h as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("video test readback") });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded as u32), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit(std::iter::once(encoder.finish()));
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map readback"));
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range().expect("mapped range");
    let mut out = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        let start = y * padded;
        out.extend_from_slice(&data[start..start + row]);
    }
    drop(data);
    buffer.unmap();
    out
}
