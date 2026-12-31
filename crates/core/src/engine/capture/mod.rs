//! Offscreen capture (native only): run a game without a window or display, with its real
//! renderer, UI and audio mixer, and save screenshots, a video and the sound.
//!
//! Every game that calls `Engine::game_loop` supports it without changes: set `EFE_CAPTURE=<dir>`
//! (or use `cargo xtask capture <example>`). The game then runs on a synthetic clock for a fixed
//! number of frames, gets scripted input, and exits. See `docs/CAPTURE.md`.
//!
//! From code (tests, tools): an [`EngineConfig`](crate::engine::config::EngineConfig) with
//! `offscreen: true`, then [`run`], or `init_graphics` + `run_frames` + [`screenshot`].

mod script;
mod sink;

use std::path::PathBuf;
use std::sync::Arc;

use efeengine_platform::{fs::native as fs, time::Instant};
use serde::Serialize;

use super::{Engine, Lifecycle};
pub use script::{Action, Script};
use sink::{VideoSink, WavSink};

/// Where the capture gets the game's sound from. The audio plugin inserts it as a resource when the
/// engine runs offscreen: called once per frame with a frame count, it mixes exactly that many
/// frames and returns them (interleaved stereo at `sample_rate`).
#[derive(Clone)]
pub struct AudioTap {
    pub sample_rate: u32,
    pub pull: Arc<dyn Fn(usize) -> Vec<f32> + Send + Sync>,
}

/// What to capture. [`CaptureConfig::from_env`] reads it from `EFE_CAPTURE*`.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureConfig {
    /// Output directory (created).
    pub dir: PathBuf,
    /// Render size in pixels; `None` keeps the game's window size.
    pub size: Option<(u32, u32)>,
    /// Game seconds to run.
    pub seconds: f64,
    /// Simulated frames per second (also the video's).
    pub fps: u32,
    /// Write `video.mp4` (needs `ffmpeg` on the PATH) and `audio.wav`.
    pub video: bool,
    /// Times (seconds) of extra screenshots. The last frame is always saved as `end.png`.
    pub shots: Vec<f64>,
    /// Scripted input and named screenshots.
    pub script: Script,
    /// Do not run faster than real time (for work on other threads: video decoding, async loads).
    pub realtime: bool,
}

impl CaptureConfig {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            size: None,
            seconds: 5.0,
            fps: 60,
            video: false,
            shots: Vec::new(),
            script: Script::default(),
            realtime: false,
        }
    }

    /// The capture asked for by the environment; `Ok(None)` without `EFE_CAPTURE`.
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_vars(|k| efeengine_platform::env::var(k).ok().flatten().filter(|v| !v.trim().is_empty()))
    }

    fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let Some(dir) = var("EFE_CAPTURE") else { return Ok(None) };
        let mut c = Self::new(dir);
        if let Some(v) = var("EFE_CAPTURE_SIZE") {
            let size = v.split_once('x').and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)));
            c.size = Some(
                size.filter(|&(w, h): &(u32, u32)| (1..=8192).contains(&w) && (1..=8192).contains(&h))
                    .ok_or_else(|| format!("EFE_CAPTURE_SIZE={v:?}: expected WIDTHxHEIGHT"))?,
            );
        }
        if let Some(v) = var("EFE_CAPTURE_SECONDS") {
            c.seconds = v
                .trim()
                .parse()
                .ok()
                .filter(|s: &f64| s.is_finite() && *s >= 0.0)
                .ok_or_else(|| format!("EFE_CAPTURE_SECONDS={v:?}: expected seconds"))?;
        }
        if let Some(v) = var("EFE_CAPTURE_FPS") {
            c.fps = v
                .trim()
                .parse()
                .ok()
                .filter(|f| (1..=1000).contains(f))
                .ok_or_else(|| format!("EFE_CAPTURE_FPS={v:?}: expected 1..=1000"))?;
        }
        if let Some(v) = var("EFE_CAPTURE_SHOTS") {
            c.shots = v
                .split(',')
                .map(|s| s.trim().parse().ok().filter(|s: &f64| s.is_finite() && *s >= 0.0))
                .collect::<Option<_>>()
                .ok_or_else(|| format!("EFE_CAPTURE_SHOTS={v:?}: expected seconds separated by commas"))?;
        }
        if let Some(v) = var("EFE_CAPTURE_INPUT") {
            c.script = Script::parse(&v)?;
        }
        let on = |k: &str| var(k).is_some_and(|v| v != "0");
        c.video = on("EFE_CAPTURE_VIDEO");
        c.realtime = on("EFE_CAPTURE_REALTIME");
        Ok(Some(c))
    }

    /// Frames to run: at least one, so there is always a picture.
    fn frames(&self) -> u64 {
        ((self.seconds * self.fps as f64).round() as u64).max(1)
    }
}

/// One saved screenshot.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shot {
    pub time: f64,
    pub file: String,
}

/// What a capture did; also written as `report.json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CaptureReport {
    pub size: (u32, u32),
    pub fps: u32,
    /// Frames that ran (fewer than asked when the game quit).
    pub frames: u64,
    /// The game quit before the asked time was over.
    pub quit_early: bool,
    pub adapter: String,
    /// Entities in the world after the last frame.
    pub entities: u32,
    pub shots: Vec<Shot>,
    pub video: Option<String>,
    pub audio: Option<sink::AudioReport>,
}

/// The pixels of the last rendered frame of an offscreen engine: width, height, opaque RGBA8 (sRGB)
/// rows from the top. `None` for a windowed or headless engine, or before `init_graphics`.
pub fn screenshot(engine: &Engine) -> Option<(u32, u32, Vec<u8>)> {
    let gpu = engine.gpu.as_ref()?;
    let texture = gpu.offscreen_texture()?;
    let mut rgba = crate::engine::render::read_rgba8_texture(&gpu.device, &gpu.queue, texture);
    if matches!(texture.format(), wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb) {
        rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    }
    // A window ignores the alpha blending leaves behind; so does the picture.
    rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
    Some((texture.width(), texture.height(), rgba))
}

/// Run `engine` (created with `offscreen: true`) for the configured time and write the files.
/// The game gets its `Shutdown` stage at the end.
pub fn run(engine: &mut Engine, cfg: &CaptureConfig) -> Result<CaptureReport, String> {
    if !engine.config().offscreen {
        return Err("capture needs an engine created with `offscreen: true`".into());
    }
    fs::create_dir_all(&cfg.dir).map_err(|e| format!("cannot create {}: {e}", cfg.dir.display()))?;
    // A report from an earlier run must not pass for this one's.
    let _ = fs::remove_file(&cfg.dir.join("report.json"));
    engine.close_api();
    if engine.gpu.is_none() {
        pollster::block_on(engine.init_graphics());
    }
    let adapter = engine.gpu.as_ref().map(|g| g.adapter_name()).ok_or("no graphics adapter for offscreen rendering (see the log)")?;

    let tap = engine.resources().get::<AudioTap>().map(|t| t.clone());
    let mut wav = tap.as_ref().filter(|_| cfg.video).map(|t| WavSink::new(t.sample_rate));
    let mut video: Option<VideoSink> = None;
    let mut shots = Vec::new();
    let mut size = (0, 0);

    // One time-sorted list of input and screenshots.
    let mut actions = cfg.script.actions.clone();
    actions.extend(cfg.shots.iter().map(|&t| (t, Action::Shot(format!("shot_{t:06.2}s")))));
    actions.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut actions = actions.into_iter().peekable();

    let dt = 1.0 / cfg.fps as f64;
    let total = cfg.frames();
    let started = Instant::now();
    let (mut frames, mut mixed) = (0u64, 0u64);
    for i in 0..total {
        let t = i as f64 * dt;
        let mut due = Vec::new();
        // Half a frame of slack, so `1.0` means frame 60 whatever the rounding.
        while let Some((_, a)) = actions.next_if(|(at, _)| *at <= t + dt * 0.5) {
            match a {
                Action::Input(kind) => engine.inject(kind.into()),
                Action::Shot(name) => due.push(name),
            }
        }
        engine.frame(t);
        if engine.lifecycle == Lifecycle::Terminated {
            break;
        }
        frames += 1;
        if let Some(tap) = &tap {
            // Also without a WAV file: voices only progress (and finish) when they are mixed.
            let until = (frames as f64 * dt * tap.sample_rate as f64).round() as u64;
            let samples = (tap.pull)((until - mixed) as usize);
            mixed = until;
            if let Some(w) = &mut wav {
                w.push(&samples);
            }
        }
        let last = i + 1 == total;
        if last {
            due.push("end".into());
        }
        if cfg.video || !due.is_empty() {
            let (w, h, rgba) = screenshot(engine).ok_or("the offscreen target is gone")?;
            size = (w, h);
            for name in due {
                let file = format!("{name}.png");
                let path = cfg.dir.join(&file);
                crate::engine::render::write_png(&path, w, h, &rgba).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                shots.push(Shot { time: t, file });
            }
            if cfg.video {
                let v = match &mut video {
                    Some(v) => v,
                    None => video.insert(VideoSink::start(&cfg.dir, (w, h), cfg.fps)?),
                };
                v.frame((w, h), &rgba)?;
            }
        }
        if cfg.realtime
            && let Some(rest) = std::time::Duration::from_secs_f64(t + dt).checked_sub(started.elapsed())
        {
            efeengine_platform::thread::sleep(rest);
        }
    }

    let entities = engine.world().len();
    engine.request_shutdown();
    engine.shutdown_once();
    let audio = wav.map(|w| w.finish(&cfg.dir)).transpose()?;
    let video = video.map(|v| v.finish(audio.as_ref().map(|a| a.file.as_str()))).transpose()?;
    let report = CaptureReport { size, fps: cfg.fps, frames, quit_early: frames < total, adapter, entities, shots, video, audio };
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    let path = cfg.dir.join("report.json");
    fs::write_atomic(&path, json.as_bytes()).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(v: &[(&str, &str)]) -> Result<Option<CaptureConfig>, String> {
        CaptureConfig::from_vars(|k| v.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()))
    }

    #[test]
    fn env_parsing() {
        assert_eq!(vars(&[("EFE_CAPTURE_SECONDS", "3")]), Ok(None), "off without EFE_CAPTURE");
        assert_eq!(vars(&[("EFE_CAPTURE", "out")]), Ok(Some(CaptureConfig::new("out"))));
        let c = vars(&[
            ("EFE_CAPTURE", "out"),
            ("EFE_CAPTURE_SIZE", "320x200"),
            ("EFE_CAPTURE_SECONDS", "1.5"),
            ("EFE_CAPTURE_FPS", "30"),
            ("EFE_CAPTURE_SHOTS", "0, 1.25"),
            ("EFE_CAPTURE_VIDEO", "1"),
            ("EFE_CAPTURE_REALTIME", "0"),
        ])
        .unwrap()
        .unwrap();
        assert_eq!((c.size, c.frames(), c.shots.as_slice(), c.video, c.realtime), (Some((320, 200)), 45, &[0.0, 1.25][..], true, false));
        for bad in [
            ("EFE_CAPTURE_SIZE", "320"),
            ("EFE_CAPTURE_SIZE", "0x5"),
            ("EFE_CAPTURE_SECONDS", "-1"),
            ("EFE_CAPTURE_FPS", "0"),
            ("EFE_CAPTURE_SHOTS", "1,x"),
            ("EFE_CAPTURE_INPUT", "nope"),
        ] {
            assert!(vars(&[("EFE_CAPTURE", "out"), bad]).is_err(), "{bad:?}");
        }
    }
}
