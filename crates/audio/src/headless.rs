//! Backends that need no device: [`HeadlessBackend`] (tests record what the mixer makes) and
//! [`NullBackend`] (a fallback that consumes audio at real time so voices still finish).

use std::sync::{Arc, Mutex, MutexGuard};

use crate::{
    backend::{AudioBackend, AudioBackendCx, AudioError, AudioOutput, MixDrive, OutputFormat},
    ring::RingReader,
};

/// Frames mixed and read back per step; below the ring capacity (8192) so the ring is always empty
/// when a step starts.
const STEP_FRAMES: usize = 4096;

#[derive(Default)]
struct State {
    manual: Option<crate::backend::ManualMixer>,
    reader: Option<RingReader>,
    recorded: Vec<f32>,
}

/// Mixes only when [`HeadlessHandle::render`] is called, so tests are deterministic.
pub struct HeadlessBackend {
    state: Arc<Mutex<State>>,
}

impl HeadlessBackend {
    pub fn new() -> (HeadlessBackend, HeadlessHandle) {
        let state = Arc::new(Mutex::new(State::default()));
        (HeadlessBackend { state: state.clone() }, HeadlessHandle { state })
    }
}

impl AudioBackend for HeadlessBackend {
    fn name(&self) -> &str {
        "headless"
    }

    fn init(&mut self, _cx: &mut AudioBackendCx) -> Result<OutputFormat, AudioError> {
        Ok(OutputFormat { sample_rate: 48_000, channels: 2, drive: MixDrive::Manual })
    }

    fn attach(&mut self, output: AudioOutput) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.manual = output.manual;
        st.reader = Some(output.ring);
    }
}

/// Resource inserted by the plugin when the headless backend is used.
#[derive(Clone)]
pub struct HeadlessHandle {
    state: Arc<Mutex<State>>,
}

impl HeadlessHandle {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Applies pending commands, mixes exactly `frames` frames and returns them (interleaved
    /// stereo); they are also appended to the recording. The mixer renders partial blocks, so no
    /// surplus is buffered between calls and a command sent before a call is heard from its first
    /// frame. Returns silence if the backend is not attached yet.
    pub fn render(&self, frames: usize) -> Vec<f32> {
        let mut st = self.lock();
        let State { manual, reader, recorded } = &mut *st;
        let mut out = vec![0.0; frames * 2];
        if let (Some(manual), Some(reader)) = (manual.as_ref(), reader.as_mut()) {
            let mut done = 0;
            while done < frames {
                let step = STEP_FRAMES.min(frames - done);
                let rendered = manual.render(step);
                let dst = &mut out[done * 2..(done + step) * 2];
                reader.read(&mut dst[..rendered * 2]);
                done += step;
            }
        }
        recorded.extend_from_slice(&out);
        out
    }

    /// `render(round(secs * 48000))`.
    pub fn render_secs(&self, secs: f64) -> Vec<f32> {
        self.render((secs * 48_000.0).round().max(0.0) as usize)
    }

    /// Everything rendered since the last call.
    pub fn take_recorded(&self) -> Vec<f32> {
        std::mem::take(&mut self.lock().recorded)
    }
}

/// Used when a real device cannot be opened: drains the ring at real time on a small thread so
/// voices still progress and finish. Native only.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub struct NullBackend {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl NullBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl AudioBackend for NullBackend {
    fn name(&self) -> &str {
        "null"
    }

    fn init(&mut self, _cx: &mut AudioBackendCx) -> Result<OutputFormat, AudioError> {
        Ok(OutputFormat { sample_rate: 48_000, channels: 2, drive: MixDrive::Thread { ahead_frames: 2048 } })
    }

    fn attach(&mut self, output: AudioOutput) {
        use std::{
            sync::atomic::Ordering,
            time::{Duration, Instant},
        };
        let stop = self.stop.clone();
        let mut ring = output.ring;
        self.thread = std::thread::Builder::new()
            .name("efe-audio-null".to_string())
            .spawn(move || {
                let start = Instant::now();
                let mut consumed = 0u64;
                let mut buf = vec![0.0; 4096 * 2];
                while !stop.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                    let due = (start.elapsed().as_secs_f64() * 48_000.0) as u64;
                    while consumed < due {
                        let n = ((due - consumed) as usize).min(4096);
                        // `read`, not `read_or_silence`: nobody listens, so a short ring is no underrun.
                        ring.read(&mut buf[..n * 2]);
                        consumed += n as u64;
                    }
                }
            })
            .ok();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for NullBackend {
    fn drop(&mut self) {
        self.shutdown();
    }
}
