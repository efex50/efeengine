//! Decoding: encoded bytes -> interleaved f32 PCM behind [`PcmStream`].
//!
//! Only Ogg Opus and Ogg Vorbis are supported (see `docs/AUDIO_PLAN.md`). The Ogg demuxer is pure Rust
//! and always built; Opus uses libopus natively (WebCodecs `AudioDecoder` on the web, see `opus_web`) and Vorbis uses the
//! pure-Rust `lewton` everywhere.

// Pure Rust and codec-independent, so always built; unused in builds without a codec that uses it,
// hence the dead_code allowance.
#[cfg_attr(
    not(any(feature = "vorbis", all(feature = "opus", any(not(target_arch = "wasm32"), feature = "web")))),
    allow(dead_code)
)]
mod async_ogg;
pub mod ogg;
#[cfg_attr(
    not(any(feature = "vorbis", all(feature = "opus", any(not(target_arch = "wasm32"), feature = "web")))),
    allow(dead_code)
)]
mod ogg_stream;
#[cfg(all(feature = "opus", not(target_arch = "wasm32")))]
mod opus;
#[cfg(all(feature = "opus", feature = "web", target_arch = "wasm32"))]
mod opus_web;
mod stream;
#[cfg(feature = "vorbis")]
mod vorbis;
// Pure helpers of the web Opus adapter; also built natively for tests.
#[cfg(any(test, all(feature = "opus", feature = "web", target_arch = "wasm32")))]
mod webcodecs_util;

use std::sync::Arc;

#[cfg(all(feature = "opus", not(target_arch = "wasm32")))]
pub use opus::{OpusDecoder, OpusPacketDecoder};
#[cfg(all(feature = "opus", feature = "web", target_arch = "wasm32"))]
pub use opus_web::OpusDecoder;
pub use async_ogg::AsyncPacketCodec;
pub use stream::{
    ClipInfo, DecodeError, MemoryStream, PacketCodec, PcmClip, PcmDecoder, PcmStream, PreparedClip,
    ReadStatus, decode_all,
};
#[cfg(feature = "vorbis")]
pub use vorbis::{VorbisDecoder, VorbisPacketDecoder};

/// The decoders compiled in, in probe order.
pub fn builtin_decoders() -> Vec<Arc<dyn PcmDecoder>> {
    vec![
        #[cfg(all(feature = "opus", not(target_arch = "wasm32")))]
        Arc::new(OpusDecoder),
        #[cfg(all(feature = "opus", feature = "web", target_arch = "wasm32"))]
        Arc::new(OpusDecoder),
        #[cfg(feature = "vorbis")]
        Arc::new(VorbisDecoder),
    ]
}
