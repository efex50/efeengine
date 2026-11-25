//! The output side: the [`AudioBackend`] trait and the types the plugin and backends exchange.
//!
//! The mixer produces stereo f32 at [`OutputFormat::sample_rate`]. A backend only moves finished
//! samples from the ring to a device (or to a test), converting the channel layout if needed.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::{
    decode::DecodeError,
    host::MixerHost,
    ring::{RingReader, RingStats},
};

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    /// The device or backend could not be opened or used.
    #[error("audio device error: {0}")]
    Device(String),
    #[error(transparent)]
    Decode(#[from] DecodeError),
    /// No registered decoder recognises the bytes.
    #[error("unknown audio format (only Ogg Opus and Ogg Vorbis are supported)")]
    UnknownFormat,
}

/// Who mixes into the ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixDrive {
    /// The plugin runs the mixer on its own thread (native), keeping the ring `ahead_frames` ahead.
    Thread { ahead_frames: u32 },
    /// Nobody mixes on a clock: the owner calls [`ManualMixer::render`] (headless tests). Pending
    /// commands are still applied every frame so memory stays bounded.
    Manual,
    /// The backend runs the mixer itself (the web backend: a Web Worker). The plugin builds the
    /// [`MixerHost`] and hands it by value in [`AudioOutput::host`]; the backend drives it wherever
    /// it wants, keeping the ring about `ahead_frames` ahead (clamped like `Thread`). The host is
    /// `Send`; nothing in the plugin runs it.
    External { ahead_frames: u32 },
}

/// What the device wants. The mixer mixes at `sample_rate` (it resamples every voice to it) and
/// always makes stereo; a backend that reports another channel count must convert itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub drive: MixDrive,
}

/// Per-frame context for backends; extended later (the web backend needs more).
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct AudioBackendCx {
    pub headless: bool,
}

impl AudioBackendCx {
    pub fn new(headless: bool) -> Self {
        Self { headless }
    }
}

/// Everything a backend needs to pull audio, handed over once by [`AudioBackend::attach`].
pub struct AudioOutput {
    pub ring: RingReader,
    pub stats: RingStats,
    /// Present with [`MixDrive::Manual`].
    pub manual: Option<ManualMixer>,
    /// Present with [`MixDrive::External`]: the backend owns and runs the mixer.
    pub host: Option<MixerHost>,
    /// A clone of the plugin's command sender, so a backend can send commands itself (for example
    /// `AudioCommand::SetActivity` when no frames run, as in a hidden browser tab).
    pub commands: flume::Sender<crate::commands::AudioCommand>,
}

pub trait AudioBackend: 'static {
    fn name(&self) -> &str;
    /// Open the device. The mixer produces f32 stereo at the returned `sample_rate`; the backend converts if the channel count differs.
    fn init(&mut self, cx: &mut AudioBackendCx) -> Result<OutputFormat, AudioError>;
    /// Hands over the ring (once, after init). The device may start pulling only from here on.
    fn attach(&mut self, output: AudioOutput);
    /// Main thread, once per frame.
    fn update(&mut self, _cx: &mut AudioBackendCx) {}
    /// Not called by the plugin yet: games keep playing in the background and the engine has no
    /// minimize event.
    fn suspend(&mut self) {}
    /// See [`suspend`](Self::suspend).
    fn resume(&mut self) {}
    /// Close the device (`Stage::Shutdown`, before SDL quits). Must be idempotent; Drop calls it too.
    fn shutdown(&mut self) {}
}

/// The mixer host behind a lock, for [`MixDrive::Manual`]: the owner decides when audio is made.
#[derive(Clone)]
pub struct ManualMixer(Arc<Mutex<MixerHost>>);

impl ManualMixer {
    pub(crate) fn new(host: MixerHost) -> Self {
        Self(Arc::new(Mutex::new(host)))
    }

    fn host(&self) -> MutexGuard<'_, MixerHost> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Applies pending commands and renders `frames` frames into the ring (any size up to the
    /// ring's free space; partial blocks are fine). Returns the frames rendered.
    pub fn render(&self, frames: usize) -> usize {
        self.host().render_frames(frames)
    }

    /// Applies pending commands and mixes `frames` frames without touching the ring (the output
    /// is not running yet: voices still advance at real time). Returns the frames mixed.
    pub fn render_discard(&self, frames: usize) -> usize {
        self.host().render_discard(frames)
    }

    pub fn drain_commands(&self) {
        self.host().drain_commands();
    }
}
