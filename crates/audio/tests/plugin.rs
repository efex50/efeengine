//! Engine integration through the headless backend: no device, deterministic output.
// The fixtures are Ogg Opus and Ogg Vorbis; the codec-free paths are covered by tests/mixer.rs.
#![cfg(all(feature = "opus", feature = "vorbis", not(target_arch = "wasm32")))]

use std::{cell::RefCell, rc::Rc, sync::Arc};

use efeengine_audio::{
    Audio, AudioBackend, AudioBackendCx, AudioError, AudioEvent, AudioOutput, AudioPlugin, Bus, ClipHandle, ClipInfo,
    ClipMode, Clips, DecodeError, HeadlessHandle, MixDrive, OutputFormat, PcmDecoder, PlayParams, PreparedClip,
    VoiceId, builtin_decoders, decode_all,
};
use efeengine_core::ecs::WindowActivity;
use efeengine_core::input::{InputEvent, InputEventKind, WindowEvent, WindowId};
use efeengine_core::prelude::*;

const OPUS: &[u8] = include_bytes!("fixtures/sine440_stereo.opus");
const VORBIS: &[u8] = include_bytes!("fixtures/sine440_mono_44k.ogg");

type Log = Rc<RefCell<Vec<AudioEvent>>>;

struct Rig {
    engine: Engine,
    events: Log,
}

fn rig_with(plugin: AudioPlugin) -> Rig {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    engine.add_plugin(plugin).unwrap();
    let events: Log = Rc::default();
    let log = events.clone();
    engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| log.borrow_mut().extend(cx.events::<AudioEvent>().iter().cloned()));
    Rig { engine, events }
}

fn rig() -> Rig {
    rig_with(AudioPlugin::headless())
}

impl Rig {
    fn add(&mut self, bytes: &'static [u8], mode: ClipMode) -> ClipHandle {
        self.engine.resources_mut().get_mut::<Clips>().unwrap().add_bytes_with(bytes, mode).unwrap()
    }
    fn play(&self, clip: ClipHandle, params: PlayParams) -> VoiceId {
        self.engine.resources().get::<Audio>().unwrap().play(clip, params)
    }
    fn audio<R>(&self, f: impl FnOnce(&Audio) -> R) -> R {
        f(&self.engine.resources().get::<Audio>().unwrap())
    }
    fn handle(&self) -> HeadlessHandle {
        self.engine.resources().get::<HeadlessHandle>().unwrap().clone()
    }
    fn step(&mut self, n: usize) {
        self.engine.run_frames(n, 1.0 / 60.0);
    }
    fn window(&mut self, w: WindowEvent) {
        self.engine.inject(InputEvent::with_time(InputEventKind::Window(w), 0, WindowId::MAIN));
    }
    fn events(&self) -> Vec<AudioEvent> {
        self.events.borrow().clone()
    }
}

fn reference(bytes: &'static [u8]) -> (Vec<f32>, ClipInfo) {
    let decoders = builtin_decoders();
    let d = decoders.iter().find(|d| d.probe(bytes)).unwrap();
    let prepared = d.prepare(Arc::from(bytes)).unwrap();
    let mut stream = prepared.open().unwrap();
    (decode_all(&mut *stream).unwrap(), prepared.info())
}

#[test]
fn opus_clip_is_passed_through_exactly() {
    let mut r = rig();
    let clip = r.add(OPUS, ClipMode::Stream);
    let (expected, info) = reference(OPUS);
    assert_eq!((info.sample_rate, info.channels), (48_000, 2));
    r.play(clip, PlayParams::new().volume(1.0).pan(0.0).bus(Bus::SFX));
    r.step(1);
    let frames = expected.len() / 2;
    let out = r.handle().render(frames);
    assert_eq!(out.len(), expected.len());
    assert_eq!(out, expected);
    assert_eq!(r.handle().take_recorded(), expected);
}

#[test]
fn vorbis_clip_is_resampled_to_a_mono_mix() {
    let mut r = rig();
    let clip = r.add(VORBIS, ClipMode::Stream);
    let (decoded, info) = reference(VORBIS);
    assert_eq!((info.sample_rate, info.channels), (44_100, 1));
    r.play(clip, PlayParams::new());
    r.step(1);
    let expected_frames = (decoded.len() as f64 * 48_000.0 / 44_100.0) as i64;
    let out = r.handle().render(expected_frames as usize + 2000);
    // Count the frames until the voice ends: the tail is silence.
    let last = out.chunks(2).rposition(|f| f[0] != 0.0).unwrap() as i64 + 1;
    assert!((last - expected_frames).abs() <= 2, "{last} vs {expected_frames}");
    assert!(out.chunks(2).any(|f| f[0].abs() > 0.1));
    assert!(out.chunks(2).all(|f| f[0] == f[1]), "centre pan of a mono clip gives L == R");
}

#[test]
fn ready_and_finished_events() {
    let mut r = rig();
    let clip = r.add(OPUS, ClipMode::Stream);
    r.step(1);
    assert_eq!(r.events(), vec![AudioEvent::Ready(clip)]);
    let v = r.play(clip, PlayParams::new());
    r.step(1);
    assert!(!r.events().contains(&AudioEvent::Finished(v)));
    let (samples, _) = reference(OPUS);
    r.handle().render(samples.len() / 2 + 512);
    r.step(1);
    assert!(r.events().contains(&AudioEvent::Finished(v)));
}

#[test]
fn unknown_clip_and_garbage_bytes() {
    let mut r = rig();
    let err = r.engine.resources_mut().get_mut::<Clips>().unwrap().add_bytes(vec![1u8, 2, 3, 4]).unwrap_err();
    assert!(matches!(err, AudioError::UnknownFormat));
    r.play(ClipHandle(999), PlayParams::new());
    r.step(1);
    r.handle().render(512);
    r.step(1);
    let events = r.events();
    assert!(events.iter().any(|e| matches!(e, AudioEvent::Error(..))), "{events:?}");
}

#[test]
fn bus_mute_gives_silence() {
    let mut r = rig();
    let clip = r.add(OPUS, ClipMode::Stream);
    r.play(clip, PlayParams::new().bus(Bus::MUSIC).looping(true));
    r.step(1);
    let loud = r.handle().render(2000);
    assert!(loud.iter().any(|x| x.abs() > 0.1));
    r.audio(|a| a.set_bus_mute(Bus::MUSIC, true));
    r.step(1);
    // The mute ramps over one block.
    r.handle().render(512);
    let quiet = r.handle().render(2000);
    assert!(quiet.iter().all(|&x| x == 0.0));
    r.audio(|a| a.set_bus_mute(Bus::MUSIC, false));
    r.handle().render(512);
    assert!(r.handle().render(2000).iter().any(|x| x.abs() > 0.1));
}

#[test]
fn position_progresses() {
    let mut r = rig();
    let clip = r.add(OPUS, ClipMode::Stream);
    let v = r.play(clip, PlayParams::new().looping(true));
    r.step(1);
    r.handle().render(4800);
    let a = r.audio(|a| a.position(v)).unwrap();
    r.handle().render(4800);
    let b = r.audio(|a| a.position(v)).unwrap();
    assert!(b > a, "{a} -> {b}");
    assert!((b - a - 0.1).abs() < 0.02, "{a} -> {b}");
    r.audio(|a| a.stop(v));
    r.handle().render(2000);
    assert_eq!(r.audio(|a| a.position(v)), None);
}

#[test]
fn preload_and_stream_give_the_same_samples() {
    for bytes in [OPUS, VORBIS] {
        let mut outs = Vec::new();
        for mode in [ClipMode::Stream, ClipMode::Preload] {
            let mut r = rig();
            let clip = r.add(bytes, mode);
            r.play(clip, PlayParams::new());
            r.step(1);
            outs.push(r.handle().render(48_000 / 4));
        }
        assert_eq!(outs[0], outs[1]);
    }
}

#[test]
fn add_pcm_plays_and_reports_info() {
    let mut r = rig();
    let clip = r.engine.resources_mut().get_mut::<Clips>().unwrap().add_pcm(vec![0.25_f32; 480], 48_000, 1);
    let info = r.engine.resources().get::<Clips>().unwrap().info(clip).unwrap();
    assert_eq!((info.sample_rate, info.channels, info.len_frames), (48_000, 1, Some(480)));
    r.play(clip, PlayParams::new());
    r.step(1);
    let out = r.handle().render(480);
    assert!(out.iter().all(|&x| x > 0.0 && x <= 0.25 + 1e-6));
    assert!(r.engine.resources_mut().get_mut::<Clips>().unwrap().remove(clip));
    assert!(r.engine.resources().get::<Clips>().unwrap().info(clip).is_none());
}

struct MagicDecoder;
struct MagicClip(Vec<f32>);

impl PcmDecoder for MagicDecoder {
    fn name(&self) -> &str {
        "magic"
    }
    fn probe(&self, bytes: &[u8]) -> bool {
        bytes.starts_with(b"MAGIC")
    }
    fn prepare(&self, bytes: Arc<[u8]>) -> Result<Arc<dyn PreparedClip>, DecodeError> {
        // One mono sample per byte after the header.
        Ok(Arc::new(MagicClip(bytes[5..].iter().map(|&b| b as f32 / 255.0).collect())))
    }
}

impl PreparedClip for MagicClip {
    fn info(&self) -> ClipInfo {
        ClipInfo { sample_rate: 48_000, channels: 1, len_frames: Some(self.0.len() as u64) }
    }
    fn open(&self) -> Result<Box<dyn efeengine_audio::PcmStream>, DecodeError> {
        Ok(Box::new(efeengine_audio::MemoryStream::new(self.0.clone().into(), 48_000, 1)))
    }
}

#[test]
fn custom_decoder_is_probed_first() {
    let mut r = rig();
    let mut bytes = b"MAGIC".to_vec();
    bytes.extend([255u8; 100]);
    let clips = &mut r.engine.resources_mut().get_mut::<Clips>().unwrap();
    clips.add_decoder(Arc::new(MagicDecoder));
    let clip = clips.add_bytes(bytes).unwrap();
    assert_eq!(clips.info(clip).unwrap().len_frames, Some(100));
    r.play(clip, PlayParams::new());
    r.step(1);
    assert!(r.handle().render(100).iter().any(|&x| x > 0.5));
}

#[derive(Default)]
struct Calls {
    init: u32,
    attach: u32,
    update: u32,
    shutdown: u32,
}

struct Spy {
    calls: Rc<RefCell<Calls>>,
    output: Rc<RefCell<Option<AudioOutput>>>,
}

impl AudioBackend for Spy {
    fn name(&self) -> &str {
        "spy"
    }
    fn init(&mut self, _cx: &mut AudioBackendCx) -> Result<OutputFormat, AudioError> {
        self.calls.borrow_mut().init += 1;
        Ok(OutputFormat { sample_rate: 48_000, channels: 2, drive: MixDrive::Manual })
    }
    fn attach(&mut self, output: AudioOutput) {
        self.calls.borrow_mut().attach += 1;
        *self.output.borrow_mut() = Some(output);
    }
    fn update(&mut self, _cx: &mut AudioBackendCx) {
        self.calls.borrow_mut().update += 1;
    }
    fn shutdown(&mut self) {
        self.calls.borrow_mut().shutdown += 1;
    }
}

#[test]
fn custom_backend_sees_the_lifecycle() {
    let calls = Rc::new(RefCell::new(Calls::default()));
    let output = Rc::new(RefCell::new(None));
    let mut r = rig_with(AudioPlugin::with_backend(Spy { calls: calls.clone(), output: output.clone() }));
    assert_eq!((calls.borrow().init, calls.borrow().attach), (1, 1));
    assert!(r.engine.resources().get::<HeadlessHandle>().is_none());
    r.step(3);
    assert_eq!(calls.borrow().update, 3);
    // The spy drives the mixer itself through the ManualMixer it was given.
    let clip = r.add(OPUS, ClipMode::Stream);
    r.play(clip, PlayParams::new());
    r.step(1);
    let mut out = output.borrow_mut();
    let out = out.as_mut().unwrap();
    assert_eq!(out.manual.as_ref().unwrap().render(256), 256);
    let mut buf = vec![0.0; 512];
    assert_eq!(out.ring.read(&mut buf), 512);
    assert!(buf.iter().any(|x| x.abs() > 0.0));
    drop(r);
    assert_eq!(calls.borrow().shutdown, 1);
}

#[test]
fn commands_are_applied_each_frame_without_rendering() {
    let mut r = rig();
    let clip = r.add(OPUS, ClipMode::Stream);
    for _ in 0..100 {
        r.play(clip, PlayParams::new());
    }
    r.step(2);
    assert_eq!(r.engine.resources().get::<Audio>().unwrap().underruns(), 0);
}

#[test]
fn render_longer_than_the_ring() {
    let r = rig();
    assert_eq!(r.handle().render(30_000).len(), 60_000);
    assert_eq!(r.handle().render_secs(0.5).len(), 48_000);
    assert_eq!(r.handle().take_recorded().len(), 60_000 + 48_000);
}

#[cfg(feature = "sdl")]
#[test]
#[ignore = "opens the real audio device; run manually"]
fn sdl_device_smoke() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    // `headless()` would pick the headless backend; the SDL one is chosen explicitly.
    engine.add_plugin(AudioPlugin::with_backend(efeengine_audio::SdlBackend::new())).unwrap();
    let clip = engine.resources_mut().get_mut::<Clips>().unwrap().add_bytes(OPUS).unwrap();
    let v = engine.resources().get::<Audio>().unwrap().play(clip, PlayParams::new().volume(0.2));
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(500) {
        engine.run_frames(1, 1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    let pos = engine.resources().get::<Audio>().unwrap().position(v);
    println!("position after 0.5 s: {pos:?}");
    assert!(pos.is_some_and(|p| p > 0.1));
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, v| v.abs().max(m))
}

#[test]
fn focus_and_minimize_follow_the_background_policy() {
    let mut r = rig();
    let clip = r.add(OPUS, ClipMode::Stream);
    let (reference, _) = reference(OPUS);
    let p = peak(&reference);
    r.play(clip, PlayParams::new().bus(Bus::MUSIC).volume(0.5).looping(true));
    r.play(clip, PlayParams::new().bus(Bus::NOTIFY).volume(0.5).looping(true));
    r.step(1);
    assert_eq!(r.audio(|a| a.activity()), WindowActivity::Focused);
    r.handle().render(2000);
    let both = peak(&r.handle().render(4000));
    assert!(both > 0.8 * p * 0.5 * 1.5, "{both} {p}");

    // Unfocused: the music is muted by the default, the notification stays at its level.
    r.window(WindowEvent::Focused(false));
    r.step(1);
    assert_eq!(r.audio(|a| a.activity()), WindowActivity::Unfocused);
    r.handle().render(6000);
    let unfocused = peak(&r.handle().render(4000));
    assert!(unfocused > 0.9 * p * 0.5 && unfocused <= p * 0.5 + 1e-3, "{unfocused} {p}");

    // Hidden: the music is muted, the notification stays at its level.
    r.window(WindowEvent::Hidden(true));
    r.step(1);
    assert_eq!(r.audio(|a| a.activity()), WindowActivity::Hidden);
    r.handle().render(6000);
    let alone = peak(&r.handle().render(4000));
    assert!(alone > 0.9 * p * 0.5 && alone <= p * 0.5 + 1e-3, "{alone} {p}");

    // Back: everything is restored.
    r.window(WindowEvent::Hidden(false));
    r.window(WindowEvent::Focused(true));
    r.step(1);
    assert_eq!(r.audio(|a| a.activity()), WindowActivity::Focused);
    r.handle().render(6000);
    assert!(peak(&r.handle().render(4000)) > alone * 1.2);
}

#[test]
fn hidden_mutes_music_completely() {
    let mut r = rig();
    let clip = r.add(OPUS, ClipMode::Stream);
    r.play(clip, PlayParams::new().bus(Bus::MUSIC).looping(true));
    r.step(1);
    assert!(peak(&r.handle().render(2000)) > 0.1);
    r.window(WindowEvent::Hidden(true));
    r.step(1);
    r.handle().render(6000);
    assert!(r.handle().render(2000).iter().all(|&x| x == 0.0));
    r.window(WindowEvent::Hidden(false));
    r.step(1);
    assert_eq!(r.audio(|a| a.activity()), WindowActivity::Focused);
    r.handle().render(6000);
    assert!(peak(&r.handle().render(2000)) > 0.1);
}

// Async preload through the plugin: a decoder whose clips decode asynchronously (like Opus on the web).

struct AsyncDecoder;
struct AsyncMagic(Vec<f32>);
struct AsyncMagicStream {
    pcm: Vec<f32>,
    pos: usize,
    pending: usize,
}

impl PcmDecoder for AsyncDecoder {
    fn name(&self) -> &str {
        "async-magic"
    }
    fn probe(&self, bytes: &[u8]) -> bool {
        bytes.starts_with(b"ASYNC")
    }
    fn prepare(&self, bytes: Arc<[u8]>) -> Result<Arc<dyn PreparedClip>, DecodeError> {
        Ok(Arc::new(AsyncMagic(bytes[5..].iter().map(|&b| b as f32 / 255.0).collect())))
    }
}

impl PreparedClip for AsyncMagic {
    fn info(&self) -> ClipInfo {
        ClipInfo { sample_rate: 48_000, channels: 1, len_frames: Some(self.0.len() as u64) }
    }
    fn open(&self) -> Result<Box<dyn efeengine_audio::PcmStream>, DecodeError> {
        Ok(Box::new(AsyncMagicStream { pcm: self.0.clone(), pos: 0, pending: 3 }))
    }
    fn decodes_async(&self) -> bool {
        true
    }
}

impl efeengine_audio::PcmStream for AsyncMagicStream {
    fn info(&self) -> ClipInfo {
        ClipInfo { sample_rate: 48_000, channels: 1, len_frames: Some(self.pcm.len() as u64) }
    }
    fn read(&mut self, out: &mut [f32]) -> Result<efeengine_audio::ReadStatus, DecodeError> {
        use efeengine_audio::ReadStatus;
        if self.pending > 0 {
            self.pending -= 1;
            return Ok(ReadStatus::Pending);
        }
        let n = out.len().min(self.pcm.len() - self.pos);
        if n == 0 {
            return Ok(ReadStatus::End);
        }
        out[..n].copy_from_slice(&self.pcm[self.pos..self.pos + n]);
        self.pos += n;
        Ok(ReadStatus::Frames(n))
    }
    fn seek(&mut self, frame: u64) -> Result<(), DecodeError> {
        self.pos = (frame as usize).min(self.pcm.len());
        Ok(())
    }
}

fn ready_count(r: &Rig, clip: ClipHandle) -> usize {
    r.events().iter().filter(|e| **e == AudioEvent::Ready(clip)).count()
}

#[test]
fn async_preload_yields_exactly_one_ready_from_the_mixer() {
    let mut r = rig();
    let mut bytes = b"ASYNC".to_vec();
    bytes.extend([255u8; 100]);
    let clips = &mut r.engine.resources_mut().get_mut::<Clips>().unwrap();
    clips.add_decoder(Arc::new(AsyncDecoder));
    let clip = clips.add_bytes_with(bytes, ClipMode::Preload).unwrap();
    assert_eq!(clips.info(clip).unwrap().len_frames, Some(100));
    // Not ready on the first frame: the decoder is still pending.
    r.step(1);
    assert_eq!(ready_count(&r, clip), 0);
    r.step(10);
    assert_eq!(ready_count(&r, clip), 1);
    r.step(5);
    assert_eq!(ready_count(&r, clip), 1, "exactly one Ready");
    r.play(clip, PlayParams::new());
    r.step(1);
    assert!(r.handle().render(100).iter().any(|&x| x > 0.5));
}

#[test]
fn sync_preload_still_yields_exactly_one_ready() {
    let mut r = rig();
    let clip = r.add(OPUS, ClipMode::Preload);
    r.step(5);
    assert_eq!(ready_count(&r, clip), 1);
}
