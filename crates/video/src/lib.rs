//! EfeEngine video playback: WebM (AV1 + Opus/Vorbis), native & web backends (see `docs/VIDEO_PLAN.md`).
//!
//! Add [`VideoPlugin`] to the engine (after `AudioPlugin`), register WebM bytes with the [`Videos`]
//! resource, play them to get a [`PlayerId`], and bind [`Videos::texture`] onto a `Sprite` or UI
//! image widget.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]
// All unsafe FFI lives in `av1::ffi`, which explicitly opts in.
#![deny(unsafe_code)]

pub mod audio_stream;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod av1;
pub mod backend;
pub mod cutscene;
pub mod headless;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod native_backend;
pub mod player;
pub mod scripting;
pub mod web_backend;
pub mod webm;

pub use audio_stream::WebmAudioStream;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub use av1::Av1Decoder;
pub use backend::{
    ColorMatrix, ColorRange, DecodedFrame, PlayVideo, PlaybackState, PlayerId, VideoBackend, VideoBackendCx, VideoError, VideoEvent,
    VideoHandle, VideoInfo, YuvFrame,
};
pub use cutscene::Cutscene;
pub use headless::HeadlessVideoBackend;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub use native_backend::{NativeVideoBackend, YuvGpuConverter, YuvGpuTarget};
pub use player::{VideoPlugin, Videos};
pub use scripting::VideoScripts;
#[cfg(all(feature = "web", target_arch = "wasm32"))]
pub use web_backend::WebVideoBackend;
pub use web_backend::{is_can_play_supported, webm_mime_type};
pub use webm::{
    AudioCodec, AudioTrackInfo, CueEntry, Packet, TrackKind, VideoTrackInfo, WebmDemuxer, WebmError, WebmFile, WebmInfo,
    parse_vorbis_codec_private,
};
