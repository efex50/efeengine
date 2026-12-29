//! [`AudioPlugin`]: wires the backend, ring, command queue and mixer into the engine.
//!
//! Frame order: `PreUpdate`, `order::INPUT + 20` (`audio_events`) runs `backend.update`, applies
//! pending commands when the drive is [`MixDrive::Manual`] (with [`MixDrive::External`] the backend
//! owns the [`MixerHost`] and runs it, for example on a Web Worker), and makes `AudioEvent`s readable for
//! the rest of the frame (`Ready` from [`Clips`], the mixer's events, `Underrun` from the ring's
//! counter). `Shutdown` stops the mixer thread, then closes the backend.
//!
//! Backend choice of [`AudioPlugin::new`]: headless when the engine is headless; SDL3 on native
//! with the `sdl` feature (a device that fails to open falls back to [`NullBackend`], which
//! consumes audio at real time so voices still finish); on wasm with the `web` feature the
//! [`WebBackend`](crate::WebBackend) (AudioWorklet; a shared ring with the mixer on a worker, or
//! a main-thread post fallback), headless on wasm without it. The mixer runs at the backend's `sample_rate` and the ring grows with it.
//!
//! Positional audio: `audio_spatial` (`PostUpdate`, `order::TRANSFORM + 10`) feeds the 2D
//! `AudioListener` (else the active 2D camera) and `AudioEmitter` entities, and independently feeds
//! the 3D `AudioListener3D` (else the active 3D camera) and `AudioEmitter3D` entities, into
//! [`Audio`], which sends ramped spatial pan / gain / occlusion updates (`spatial.rs`,
//! `spatial3d.rs`). When a scene has both 2D and 3D cameras, 2D voices follow the 2D listener and
//! 3D voices follow the 3D listener. `Finished` voices are forgotten by `audio_events`.
//!
//! Focus: the same system reads `cx.windows.activity()` each frame and, when it changes, sends
//! `AudioCommand::SetActivity` (the mixer applies each voice's background policy). The device stays
//! open while unfocused or hidden, so `suspend`/`resume` stay unused; they are an optional future
//! optimisation for when nothing could be heard (on the web the AudioContext keeps running anyway).

use std::{cell::RefCell, rc::Rc};

use efeengine_core::prelude::*;

use crate::{
    audio::Audio,
    backend::{AudioBackend, AudioBackendCx, AudioOutput, ManualMixer, MixDrive},
    clip::Clips,
    headless::{HeadlessBackend, HeadlessHandle},
    host::MixerHost,
    mixer::{Mixer, MixerConfig},
    ring::{self, RingStats},
    spatial::{AudioEmitter, AudioListener},
    spatial3d::{AudioEmitter3D, AudioListener3D, ListenerPose3D},
    types::AudioEvent,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::{headless::NullBackend, host::MixerThread};

/// Ring size in frames at 48 kHz and below (170 ms): room for the largest `ahead_frames` (4096)
/// plus a block.
const RING_FRAMES: usize = 8192;

/// Ring frames for an output rate: 8192 up to 48 kHz, 16384 at 96 kHz (a power of two).
fn ring_frames(rate: u32) -> usize {
    (RING_FRAMES * rate.max(1).div_ceil(48_000) as usize).next_power_of_two()
}

enum Choice {
    Auto,
    Headless,
    Custom,
}

pub struct AudioPlugin {
    backend: RefCell<Option<Box<dyn AudioBackend>>>,
    choice: Choice,
    max_voices: usize,
}

impl Default for AudioPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPlugin {
    /// Auto: headless backend when `engine.config()` is `headless` or `offscreen`; SDL3 on native with the `sdl`
    /// feature; `WebBackend` on wasm with the `web` feature (headless without it). If the SDL device fails to open: warn and use
    /// [`NullBackend`].
    pub fn new() -> Self {
        Self { backend: RefCell::new(None), choice: Choice::Auto, max_voices: MixerConfig::default().max_voices }
    }

    /// A custom or test backend. If its `init` fails the plugin logs an error and uses [`NullBackend`].
    pub fn with_backend(backend: impl AudioBackend) -> Self {
        Self { backend: RefCell::new(Some(Box::new(backend))), choice: Choice::Custom, ..Self::new() }
    }

    /// Always the headless backend (and its [`HeadlessHandle`] resource).
    pub fn headless() -> Self {
        Self { choice: Choice::Headless, ..Self::new() }
    }

    pub fn max_voices(mut self, n: usize) -> Self {
        self.max_voices = n;
        self
    }
}

/// What the systems share: the backend and everything that must be stopped in order.
struct Runtime {
    backend: Box<dyn AudioBackend>,
    #[cfg(not(target_arch = "wasm32"))]
    thread: Option<MixerThread>,
    manual: Option<ManualMixer>,
    events: flume::Receiver<AudioEvent>,
    stats: RingStats,
    bcx: AudioBackendCx,
    seen_underruns: u64,
    last_warn: f64,
    closed: bool,
}

impl Runtime {
    /// Stops the mixer thread, then closes the device. Idempotent; also runs on drop, so an engine
    /// dropped without `Shutdown` leaks no thread.
    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(mut t) = self.thread.take() {
            t.stop();
        }
        self.backend.shutdown();
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.close();
    }
}

/// The backend used when the chosen one cannot open a device.
fn fallback_backend() -> (Box<dyn AudioBackend>, Option<HeadlessHandle>) {
    #[cfg(not(target_arch = "wasm32"))]
    return (Box::new(NullBackend::new()), None);
    #[cfg(target_arch = "wasm32")]
    {
        let (b, h) = HeadlessBackend::new();
        (Box::new(b), Some(h))
    }
}

impl Plugin for AudioPlugin {
    fn name(&self) -> &str {
        "efeengine-audio"
    }

    fn build(&self, engine: &mut Engine) {
        let headless_engine = engine.config().headless;
        let mut handle = None;
        #[allow(unused_mut)]
        let mut is_default_device = false;
        let mut backend: Box<dyn AudioBackend> = match (self.backend.borrow_mut().take(), &self.choice) {
            (Some(b), _) => b,
            (None, Choice::Headless) => headless(&mut handle),
            (None, _) if headless_engine || engine.config().offscreen => headless(&mut handle),
            #[cfg(all(feature = "sdl", not(target_arch = "wasm32")))]
            (None, _) => {
                is_default_device = true;
                Box::new(crate::sdl_backend::SdlBackend::new())
            }
            #[cfg(all(target_arch = "wasm32", feature = "web"))]
            (None, _) => {
                is_default_device = true;
                Box::new(crate::web_backend::WebBackend::new())
            }
            #[cfg(all(target_arch = "wasm32", not(feature = "web")))]
            (None, _) => {
                global_info("[efeengine-audio] built without the `web` feature: using the headless backend");
                headless(&mut handle)
            }
            #[cfg(all(not(feature = "sdl"), not(target_arch = "wasm32")))]
            (None, _) => {
                global_warn("[efeengine-audio] built without the `sdl` feature: no audio device, sound is discarded");
                Box::new(NullBackend::new())
            }
        };
        let mut bcx = AudioBackendCx::new(headless_engine);
        let format = match backend.init(&mut bcx) {
            Ok(f) => f,
            Err(e) => {
                let msg = format!("[efeengine-audio] backend `{}` failed to open: {e}; sound is discarded", backend.name());
                if is_default_device {
                    global_warn(&msg);
                } else {
                    global_error(&msg);
                }
                backend.shutdown();
                let (mut fb, h) = fallback_backend();
                handle = h;
                let format = fb.init(&mut bcx).expect("the fallback backend always opens");
                backend = fb;
                format
            }
        };
        global_info(&format!("[efeengine-audio] backend: {} ({:?})", backend.name(), format.drive));
        global_info(&format!("[efeengine-audio] mixing at {} Hz", format.sample_rate));
        if format.channels != 2 {
            global_warn(&format!(
                "[efeengine-audio] backend `{}` reports {} channels: the mixer makes stereo and the backend must convert",
                backend.name(),
                format.channels
            ));
        }

        let ring_frames = ring_frames(format.sample_rate);
        let (writer, reader) = ring::channel(ring_frames, 2);
        let stats = reader.stats();
        let (cmd_tx, cmd_rx) = flume::unbounded();
        let (event_tx, event_rx) = flume::unbounded();
        let mixer =
            Mixer::new(MixerConfig { sample_rate: format.sample_rate, max_voices: self.max_voices, ..MixerConfig::default() }, event_tx);
        let positions = mixer.positions();
        let host = MixerHost::new(mixer, cmd_rx, writer);

        #[cfg(not(target_arch = "wasm32"))]
        let mut thread = None;
        #[cfg_attr(not(target_arch = "wasm32"), allow(unused_mut))]
        let mut drive = format.drive;
        // No threads on wasm: a `Thread` request becomes `Manual` (only `External` runs the mixer there).
        #[cfg(target_arch = "wasm32")]
        if matches!(drive, MixDrive::Thread { .. }) {
            global_warn("[efeengine-audio] no mixer thread on wasm: using the manual drive");
            drive = MixDrive::Manual;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let clamp_ahead =
            |ahead_frames: u32| (ahead_frames as usize).clamp(crate::host::BLOCK_FRAMES, ring_frames - crate::host::BLOCK_FRAMES);
        let mut external = None;
        let manual = match drive {
            #[cfg(not(target_arch = "wasm32"))]
            MixDrive::Thread { ahead_frames } => {
                match MixerThread::spawn(host, clamp_ahead(ahead_frames)) {
                    Ok(t) => thread = Some(t),
                    Err(e) => global_error(&format!("[efeengine-audio] cannot start the mixer thread: {e}")),
                }
                None
            }
            #[cfg(target_arch = "wasm32")]
            MixDrive::Thread { .. } => unreachable!("replaced by Manual above"),
            MixDrive::Manual => Some(ManualMixer::new(host)),
            // The backend runs the host itself and keeps its own `ahead_frames` (it knows the ring size).
            MixDrive::External { .. } => {
                external = Some(host);
                None
            }
        };
        backend.attach(AudioOutput {
            ring: reader,
            stats: stats.clone(),
            manual: manual.clone(),
            host: external,
            commands: cmd_tx.clone(),
        });

        engine.insert_resource(Audio::new(cmd_tx.clone(), positions, stats.clone(), format.sample_rate));
        engine.insert_resource(Clips::new(cmd_tx));
        if let Some(h) = handle {
            // An offscreen capture records the mix through this (docs/CAPTURE.md).
            #[cfg(not(target_arch = "wasm32"))]
            if engine.config().offscreen {
                let h = h.clone();
                engine.insert_resource(efeengine_core::capture::AudioTap {
                    sample_rate: format.sample_rate,
                    pull: std::sync::Arc::new(move |frames| {
                        let out = h.render(frames);
                        h.take_recorded();
                        out
                    }),
                });
            }
            engine.insert_resource(h);
        }
        engine.add_event::<AudioEvent>();
        // Script and mod access (`audio` namespace); skipped, with a warning, once the API is closed.
        let scripts = crate::scripting::register(engine);
        if let Some(s) = &scripts
            && let Err(e) = crate::scripting_3d::register(engine, s)
        {
            global_warn(&format!("[audio] 3D scripting API not registered: {e}"));
        }

        let rt = Rc::new(RefCell::new(Runtime {
            backend,
            #[cfg(not(target_arch = "wasm32"))]
            thread,
            manual,
            events: event_rx,
            stats,
            bcx,
            seen_underruns: 0,
            last_warn: f64::NEG_INFINITY,
            closed: false,
        }));

        let r = rt.clone();
        engine
            .add_system(Stage::PreUpdate, move |cx: &mut Ctx<'_>| {
                let mut r = r.borrow_mut();
                let r = &mut *r;
                let activity = cx.windows.activity();
                if let Some(audio) = cx.resources.get::<Audio>()
                    && audio.follow_activity(activity)
                {
                    global_info(&format!("[efeengine-audio] activity: {activity:?}"));
                }
                r.backend.update(&mut r.bcx);
                if let Some(m) = &r.manual {
                    m.drain_commands();
                }
                let mut events: Vec<AudioEvent> = Vec::new();
                if let Some(clips) = cx.resources.get_mut::<Clips>() {
                    events.extend(clips.take_ready().into_iter().map(AudioEvent::Ready));
                }
                events.extend(r.events.try_iter());
                let total = r.stats.underruns();
                if total > r.seen_underruns {
                    events.push(AudioEvent::Underrun(total - r.seen_underruns));
                    r.seen_underruns = total;
                    let now = cx.time.elapsed();
                    if now - r.last_warn >= 1.0 {
                        r.last_warn = now;
                        global_warn(&format!("[efeengine-audio] output underrun ({total} so far)"));
                    }
                }
                if let Some(audio) = cx.resources.get::<Audio>() {
                    for e in &events {
                        if let AudioEvent::Finished(v) = e {
                            audio.forget_voice(*v);
                        }
                    }
                }
                if !events.is_empty() {
                    cx.send_batch_now(events);
                }
            })
            .order(order::INPUT + 20)
            .name("audio_events");

        let mut had_listener = false;
        let mut had_listener_3d = false;
        engine
            .add_system(Stage::PostUpdate, move |cx: &mut Ctx<'_>| spatial_system(cx, &mut had_listener, &mut had_listener_3d))
            .order(order::TRANSFORM + 10)
            .name("audio_spatial");

        if let Some(scripts) = scripts {
            engine
                .add_system(Stage::PostUpdate, move |cx: &mut Ctx<'_>| crate::scripting::pump(&scripts, cx))
                .order(order::LATE)
                .name("audio_scripts_pump");
        }

        engine.add_system(Stage::Shutdown, move |_: &mut Ctx<'_>| rt.borrow_mut().close()).name("audio_shutdown");
    }
}

/// Listener and emitters (2D and 3D independently) from the world into [`Audio`] (see
/// `spatial.rs` and `spatial3d.rs`).
fn spatial_system(cx: &mut Ctx<'_>, had_listener: &mut bool, had_listener_3d: &mut bool) {
    let Some(audio) = cx.resources.get::<Audio>() else { return };
    let pose = |g: Option<&GlobalTransform>, t: &Transform| g.map_or((t.position, t.rotation), |g| (g.position(), g.rotation()));
    let listener = cx
        .query::<(Entity, Option<&GlobalTransform>, &Transform, &AudioListener)>()
        .iter()
        .min_by_key(|(e, ..)| e.id())
        .map(|(_, g, t, _)| pose(g, t))
        .or_else(|| {
            cx.query::<(Entity, &Camera, Option<&GlobalTransform>, &Transform)>()
                .iter()
                .filter(|(_, c, ..)| c.kind == Camera::ORTHOGRAPHIC && c.active != 0)
                .min_by_key(|(e, ..)| e.id())
                .map(|(_, _, g, t)| pose(g, t))
        });
    // A listener set directly with `Audio::set_listener` stays unless this system set one before.
    match listener {
        Some((position, rotation)) => {
            audio.set_listener(position, rotation);
            *had_listener = true;
        }
        None if *had_listener => {
            audio.clear_listener();
            *had_listener = false;
        }
        None => {}
    }
    for (emitter, g, t) in &mut cx.query::<(&AudioEmitter, Option<&GlobalTransform>, &Transform)>() {
        if let Some(voice) = emitter.voice {
            audio.set_voice_spatial(voice, pose(g, t).0, emitter.spatial);
        }
    }
    drop(audio);
    spatial_system_3d(cx, had_listener_3d);
}

fn spatial_system_3d(cx: &mut Ctx<'_>, had_listener_3d: &mut bool) {
    let Some(audio) = cx.resources.get::<Audio>() else { return };
    let affine_3d = |g3: Option<&GlobalTransform3D>, t3: Option<&Transform3D>| {
        g3.map(GlobalTransform3D::affine).or_else(|| t3.map(Transform3D::affine))
    };
    let pose_3d = |g3: Option<&GlobalTransform3D>, t3: Option<&Transform3D>| affine_3d(g3, t3).and_then(ListenerPose3D::from_affine);
    let cam_pose_3d = |g3: Option<&GlobalTransform3D>, t3: Option<&Transform3D>, g: Option<&GlobalTransform>, t: Option<&Transform>| {
        pose_3d(g3, t3).or_else(|| {
            let (p, r) = match (g, t) {
                (Some(g), _) => (g.position(), g.rotation()),
                (None, Some(t)) => (t.position, t.rotation),
                (None, None) => return None,
            };
            let (sin, cos) = r.sin_cos();
            Some(ListenerPose3D::new(Vec3::new(p.x, p.y, 0.0), Vec3::new(cos, sin, 0.0), Vec3::NEG_Z))
        })
    };
    let listener_3d = cx
        .query::<(Entity, Option<&GlobalTransform3D>, Option<&Transform3D>, &AudioListener3D)>()
        .iter()
        .filter_map(|(e, g3, t3, _)| pose_3d(g3, t3).map(|p| (e.id(), p)))
        .min_by_key(|(id, _)| *id)
        .map(|(_, p)| p)
        .or_else(|| {
            cx.query::<(Entity, &Camera, Option<&GlobalTransform3D>, Option<&Transform3D>, Option<&GlobalTransform>, Option<&Transform>)>()
                .iter()
                .filter(|(_, c, ..)| c.kind == Camera::PERSPECTIVE && c.active != 0)
                .filter_map(|(e, _, g3, t3, g, t)| cam_pose_3d(g3, t3, g, t).map(|p| (e.id(), p)))
                .min_by_key(|(id, _)| *id)
                .map(|(_, p)| p)
        });
    // A listener set directly with `Audio::set_listener_3d` stays unless this system set one before.
    match listener_3d {
        Some(pose) => {
            audio.set_listener_3d(pose);
            *had_listener_3d = true;
        }
        None if *had_listener_3d => {
            audio.clear_listener_3d();
            *had_listener_3d = false;
        }
        None => {}
    }
    for (emitter, g3, t3) in &mut cx.query::<(&AudioEmitter3D, Option<&GlobalTransform3D>, Option<&Transform3D>)>() {
        if let Some(voice) = emitter.voice
            && let Some(pos) = g3.map(GlobalTransform3D::position).or_else(|| t3.map(|t| Vec3::from_array(t.position)))
        {
            audio.set_voice_spatial_3d(voice, pos, emitter.spatial);
        }
    }
}

fn headless(handle: &mut Option<HeadlessHandle>) -> Box<dyn AudioBackend> {
    let (b, h) = HeadlessBackend::new();
    *handle = Some(h);
    Box::new(b)
}
