//! EfeEngine audio: Ogg Opus / Ogg Vorbis decoding, mixing and output (see `docs/AUDIO_PLAN.md`).
//!
//! Add [`AudioPlugin`] to the engine, register sounds with the [`Clips`] resource and play them
//! with the [`Audio`] resource. [`decode`] turns encoded bytes into interleaved f32 PCM behind the
//! [`PcmStream`] trait, the mixer makes 48 kHz stereo, and an [`AudioBackend`] moves it to the
//! speakers (SDL3 natively, [`HeadlessBackend`] in tests).

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod audio;
pub mod backend;
pub mod clip;
pub mod commands;
pub mod decode;
pub mod effects;
pub mod headless;
pub mod host;
pub mod mixer;
pub mod plugin;
mod ramp;
pub mod ring;
pub mod scripting;
mod scripting_3d;
#[cfg(all(feature = "sdl", not(target_arch = "wasm32")))]
pub mod sdl_backend;
pub mod spatial;
pub mod spatial3d;
pub mod types;
#[cfg(all(feature = "web", target_arch = "wasm32"))]
pub mod web_backend;

#[cfg(all(feature = "opus", feature = "web", target_arch = "wasm32"))]
pub use decode::OpusDecoder;
pub use decode::{
    AsyncPacketCodec, ClipInfo, DecodeError, MemoryStream, PacketCodec, PcmClip, PcmDecoder, PcmStream, PreparedClip, ReadStatus,
    builtin_decoders, decode_all,
};
#[cfg(all(feature = "opus", not(target_arch = "wasm32")))]
pub use decode::{OpusDecoder, OpusPacketDecoder};
#[cfg(feature = "vorbis")]
pub use decode::{VorbisDecoder, VorbisPacketDecoder};

pub use commands::AudioCommand;
#[cfg(not(target_arch = "wasm32"))]
pub use host::MixerThread;
pub use host::{BLOCK_FRAMES, MixerHost};
pub use mixer::{Mixer, MixerConfig, VoicePositions};
pub use ring::{RingReader, RingStats, RingWriter};
pub use types::{AudioEvent, BackgroundAction, BackgroundPolicy, Bus, ClipHandle, PlayParams, Tag, Tags, VoiceId};

pub use audio::Audio;
pub use backend::{AudioBackend, AudioBackendCx, AudioError, AudioOutput, ManualMixer, MixDrive, OutputFormat};
pub use clip::{ClipMode, Clips};
pub use effects::{BusEffect, EffectKind, EffectState, LowPass, Reverb};
#[cfg(not(target_arch = "wasm32"))]
pub use headless::NullBackend;
pub use headless::{HeadlessBackend, HeadlessHandle};
pub use plugin::AudioPlugin;
pub use scripting::AudioScripts;
#[cfg(all(feature = "sdl", not(target_arch = "wasm32")))]
pub use sdl_backend::SdlBackend;
pub use spatial::{AudioEmitter, AudioListener, ListenerPose, Rolloff, Spatial, spatial_mix};
pub use spatial3d::{
    AudioEmitter3D, AudioListener3D, ListenerPose3D, Spatial3D, attenuation_3d, occlusion_cutoff_hz, occlusion_gain, pan_3d, spatial_mix_3d,
};
#[cfg(all(feature = "web", target_arch = "wasm32"))]
pub use web_backend::WebBackend;
