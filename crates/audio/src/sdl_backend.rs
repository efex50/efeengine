//! Native output through an SDL3 audio stream, using raw `sdl3::sys` FFI.
//!
//! The engine core owns the one `sdl3::Sdl` context; a second safe context would misbehave, so this
//! backend only adds the audio subsystem with `SDL_InitSubSystem`. The stream opens on the default
//! playback device with 48 kHz f32 stereo and SDL converts if the device differs. SDL moves such
//! a stream to the new default device by itself, so no code reacts to default-output changes; only
//! a lost device (stream without a device) is reopened.

use std::{
    ffi::{CStr, c_int, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    time::Duration,
};

use sdl3::sys::{
    audio::{
        SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, SDL_AUDIO_F32, SDL_AudioSpec, SDL_AudioStream, SDL_DestroyAudioStream, SDL_GetAudioDeviceFormat,
        SDL_GetAudioStreamDevice, SDL_OpenAudioDeviceStream, SDL_PutAudioStreamData, SDL_ResumeAudioStreamDevice,
    },
    error::SDL_GetError,
    init::{SDL_INIT_AUDIO, SDL_InitSubSystem, SDL_QuitSubSystem, SDL_WasInit},
};

use efeengine_core::prelude::{global_info, global_warn};
use efeengine_platform::time::Instant;

use crate::{
    backend::{AudioBackend, AudioBackendCx, AudioError, AudioOutput, MixDrive, OutputFormat},
    ring::RingReader,
};

/// Bytes of one stereo f32 frame.
const FRAME_BYTES: usize = 8;
const SCRATCH_FRAMES: usize = 4096;
const REOPEN_INTERVAL: Duration = Duration::from_secs(2);

/// What the SDL audio thread touches. The main thread writes `reader` only while the stream is
/// paused or destroyed.
struct CallbackState {
    reader: Option<RingReader>,
    scratch: Vec<f32>,
}

fn sdl_error() -> String {
    // SAFETY: SDL_GetError returns a valid NUL-terminated string (possibly empty).
    unsafe { CStr::from_ptr(SDL_GetError()).to_string_lossy().into_owned() }
}

/// Runs on SDL's audio thread: never allocates, locks, logs or panics out.
unsafe extern "C" fn callback(userdata: *mut c_void, stream: *mut SDL_AudioStream, additional: c_int, _total: c_int) {
    if additional <= 0 {
        return;
    }
    // SAFETY: userdata is the leaked CallbackState, alive until the stream is destroyed.
    let state = unsafe { &mut *userdata.cast::<CallbackState>() };
    let mut frames = (additional as usize).div_ceil(FRAME_BYTES);
    let result = catch_unwind(AssertUnwindSafe(|| {
        while frames > 0 {
            let chunk = frames.min(SCRATCH_FRAMES);
            let buf = &mut state.scratch[..chunk * 2];
            match state.reader.as_mut() {
                Some(r) => {
                    r.read_or_silence(buf);
                }
                None => buf.fill(0.0),
            }
            // SAFETY: buf is chunk * 8 valid bytes.
            unsafe { SDL_PutAudioStreamData(stream, buf.as_ptr().cast(), (chunk * FRAME_BYTES) as c_int) };
            frames -= chunk;
        }
    }));
    if result.is_err() {
        let n = frames.min(SCRATCH_FRAMES);
        state.scratch[..n * 2].fill(0.0);
        // SAFETY: as above.
        unsafe { SDL_PutAudioStreamData(stream, state.scratch.as_ptr().cast(), (n * FRAME_BYTES) as c_int) };
    }
}

pub struct SdlBackend {
    stream: *mut SDL_AudioStream,
    state: *mut CallbackState,
    attached: bool,
    last_reopen: Option<Instant>,
    closed: bool,
}

impl SdlBackend {
    pub fn new() -> Self {
        Self { stream: std::ptr::null_mut(), state: std::ptr::null_mut(), attached: false, last_reopen: None, closed: false }
    }

    /// Opens a paused stream on the default device; returns the device's period in frames.
    fn open_stream(&mut self) -> Result<u32, AudioError> {
        let spec = SDL_AudioSpec { format: SDL_AUDIO_F32, channels: 2, freq: 48_000 };
        // SAFETY: plain FFI; `state` outlives the stream (freed only after it is destroyed).
        let stream =
            unsafe { SDL_OpenAudioDeviceStream(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, &raw const spec, Some(callback), self.state.cast()) };
        if stream.is_null() {
            return Err(AudioError::Device(sdl_error()));
        }
        self.stream = stream;
        let mut dev = SDL_AudioSpec::default();
        let mut period: c_int = 0;
        // SAFETY: valid out-pointers; the stream's device id was just obtained.
        let ok = unsafe { SDL_GetAudioDeviceFormat(SDL_GetAudioStreamDevice(stream), &raw mut dev, &raw mut period) };
        if ok {
            global_info(&format!(
                "[efeengine-audio] SDL device: {} Hz, {} ch, {} frames per period (SDL converts from 48 kHz f32 stereo)",
                dev.freq, dev.channels, period
            ));
        }
        Ok(if ok { period.max(0) as u32 } else { 0 })
    }

    fn destroy_stream(&mut self) {
        if !self.stream.is_null() {
            // SAFETY: destroying the stream stops the callback.
            unsafe { SDL_DestroyAudioStream(self.stream) };
            self.stream = std::ptr::null_mut();
        }
    }

    fn resume_stream(&self) {
        // SAFETY: the stream is valid.
        if !unsafe { SDL_ResumeAudioStreamDevice(self.stream) } {
            global_warn(&format!("[efeengine-audio] cannot start the SDL audio stream: {}", sdl_error()));
        }
    }
}

impl Default for SdlBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioBackend for SdlBackend {
    fn name(&self) -> &str {
        "sdl3"
    }

    fn init(&mut self, _cx: &mut AudioBackendCx) -> Result<OutputFormat, AudioError> {
        // SAFETY: plain FFI; also safe when the core never initialised SDL (headless).
        if !unsafe { SDL_InitSubSystem(SDL_INIT_AUDIO) } {
            return Err(AudioError::Device(sdl_error()));
        }
        self.closed = false;
        self.state = Box::into_raw(Box::new(CallbackState { reader: None, scratch: vec![0.0; SCRATCH_FRAMES * 2] }));
        match self.open_stream() {
            Ok(period) => {
                let ahead = (period * 2).max(2048).div_ceil(256) * 256;
                Ok(OutputFormat { sample_rate: 48_000, channels: 2, drive: MixDrive::Thread { ahead_frames: ahead.min(4096) } })
            }
            Err(e) => {
                self.shutdown();
                Err(e)
            }
        }
    }

    fn attach(&mut self, output: AudioOutput) {
        if self.state.is_null() || self.stream.is_null() {
            return;
        }
        // SAFETY: the stream is paused, so the callback does not run.
        unsafe { (*self.state).reader = Some(output.ring) };
        self.attached = true;
        self.resume_stream();
    }

    fn update(&mut self, _cx: &mut AudioBackendCx) {
        if self.closed || self.state.is_null() {
            return;
        }
        // SAFETY: the stream is valid when non-null.
        let lost = self.stream.is_null() || unsafe { SDL_GetAudioStreamDevice(self.stream) }.0 == 0;
        if !lost || self.last_reopen.is_some_and(|t| t.elapsed() < REOPEN_INTERVAL) {
            return;
        }
        self.last_reopen = Some(Instant::now());
        global_warn("[efeengine-audio] SDL audio device lost: reopening");
        self.destroy_stream();
        match self.open_stream() {
            Ok(_) if self.attached => self.resume_stream(),
            Ok(_) => {}
            Err(e) => global_warn(&format!("[efeengine-audio] cannot reopen the audio device: {e}")),
        }
    }

    fn shutdown(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        // The engine quits SDL (SDL_Quit) before it drops its systems; then there is nothing left to
        // destroy and the callback can no longer run, but the state must still be freed.
        // SAFETY: plain FFI queries and teardown.
        if unsafe { SDL_WasInit(SDL_INIT_AUDIO) }.0 != 0 {
            self.destroy_stream();
            // SAFETY: balances the `SDL_InitSubSystem` of `init`, and audio is still up.
            unsafe { SDL_QuitSubSystem(SDL_INIT_AUDIO) };
        }
        self.stream = std::ptr::null_mut();
        if !self.state.is_null() {
            // SAFETY: allocated by Box::into_raw in init; the callback cannot run any more.
            drop(unsafe { Box::from_raw(self.state) });
            self.state = std::ptr::null_mut();
        }
    }
}

impl Drop for SdlBackend {
    fn drop(&mut self) {
        self.shutdown();
    }
}
