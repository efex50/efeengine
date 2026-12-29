//! Game thread -> mixer commands, sent over a flume channel.

use std::{fmt, sync::Arc};

use efeengine_core::ecs::WindowActivity;

use crate::{
    decode::{PcmStream, PreparedClip},
    effects::{BusEffect, EffectState},
    types::{BackgroundPolicy, Bus, ClipHandle, PlayParams, Tag, VoiceId},
};

pub enum AudioCommand {
    AddClip {
        handle: ClipHandle,
        clip: Arc<dyn PreparedClip>,
    },
    /// Registers an encoded clip whose streams decode asynchronously and decodes it to PCM in the
    /// background ([`Mixer::poll_preloads`](crate::Mixer::poll_preloads)). Until then a `Play`
    /// streams the encoded clip; the mixer emits `AudioEvent::Ready` once the PCM replaced it.
    Preload {
        handle: ClipHandle,
        clip: Arc<dyn PreparedClip>,
    },
    /// Playing voices keep their stream.
    RemoveClip(ClipHandle),
    Play {
        voice: VoiceId,
        clip: ClipHandle,
        params: PlayParams,
    },
    /// Plays a stream that is not a clip, e.g. the audio track of a video.
    PlayStream {
        voice: VoiceId,
        stream: Box<dyn PcmStream>,
        params: PlayParams,
    },
    Stop(VoiceId),
    Pause(VoiceId),
    Resume(VoiceId),
    SetVolume {
        voice: VoiceId,
        volume: f32,
    },
    SetPan {
        voice: VoiceId,
        pan: f32,
    },
    SetSpeed {
        voice: VoiceId,
        speed: f32,
    },
    Seek {
        voice: VoiceId,
        secs: f64,
    },
    FadeTo {
        voice: VoiceId,
        volume: f32,
        secs: f32,
        stop_at_end: bool,
    },
    SetLooping {
        voice: VoiceId,
        looping: bool,
    },
    SetBusVolume {
        bus: Bus,
        volume: f32,
    },
    SetBusMute {
        bus: Bus,
        muted: bool,
    },
    StopAll,
    /// What the game window is doing; voices follow their background policy.
    SetActivity(WindowActivity),
    SetBusBackground {
        bus: Bus,
        policy: BackgroundPolicy,
    },
    SetTagBackground {
        tag: Tag,
        policy: BackgroundPolicy,
    },
    StopTag(Tag),
    PauseTag(Tag),
    ResumeTag(Tag),
    SetTagVolume {
        tag: Tag,
        volume: f32,
    },
    /// Puts an effect on `bus` (`None` removes it). The state is built (and allocated) by the sender
    /// for the mixer's sample rate; see [`EffectState::new`]. An effect of the kind the bus already
    /// has only hands its parameters over (smoothed, the running state is kept).
    SetBusEffect {
        bus: Bus,
        effect: Option<Box<EffectState>>,
    },
    /// Smoothly changes the parameters of the effect on `bus`; ignored when there is none of that kind.
    SetBusEffectParams {
        bus: Bus,
        params: BusEffect,
    },
    /// The positional part of a voice's mix: an added pan (-1..=1) and a gain factor (0..=1),
    /// both ramped and independent of `SetVolume` / `SetPan`.
    SetSpatial {
        voice: VoiceId,
        pan: f32,
        gain: f32,
    },
    /// The occlusion amount (0..=1) of a voice's per-voice low-pass filter, ramped over
    /// [`SPATIAL_RAMP_FRAMES`](crate::mixer::SPATIAL_RAMP_FRAMES).
    SetSpatialOcclusion {
        voice: VoiceId,
        occlusion: f32,
    },
}

impl fmt::Debug for AudioCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AddClip { handle, .. } => f.debug_struct("AddClip").field("handle", handle).finish_non_exhaustive(),
            Self::Preload { handle, .. } => f.debug_struct("Preload").field("handle", handle).finish_non_exhaustive(),
            Self::RemoveClip(h) => f.debug_tuple("RemoveClip").field(h).finish(),
            Self::Play { voice, clip, params } => {
                f.debug_struct("Play").field("voice", voice).field("clip", clip).field("params", params).finish()
            }
            Self::PlayStream { voice, params, .. } => {
                f.debug_struct("PlayStream").field("voice", voice).field("params", params).finish_non_exhaustive()
            }
            Self::Stop(v) => f.debug_tuple("Stop").field(v).finish(),
            Self::Pause(v) => f.debug_tuple("Pause").field(v).finish(),
            Self::Resume(v) => f.debug_tuple("Resume").field(v).finish(),
            Self::SetVolume { voice, volume } => f.debug_struct("SetVolume").field("voice", voice).field("volume", volume).finish(),
            Self::SetPan { voice, pan } => f.debug_struct("SetPan").field("voice", voice).field("pan", pan).finish(),
            Self::SetSpeed { voice, speed } => f.debug_struct("SetSpeed").field("voice", voice).field("speed", speed).finish(),
            Self::Seek { voice, secs } => f.debug_struct("Seek").field("voice", voice).field("secs", secs).finish(),
            Self::FadeTo { voice, volume, secs, stop_at_end } => f
                .debug_struct("FadeTo")
                .field("voice", voice)
                .field("volume", volume)
                .field("secs", secs)
                .field("stop_at_end", stop_at_end)
                .finish(),
            Self::SetLooping { voice, looping } => f.debug_struct("SetLooping").field("voice", voice).field("looping", looping).finish(),
            Self::SetBusVolume { bus, volume } => f.debug_struct("SetBusVolume").field("bus", bus).field("volume", volume).finish(),
            Self::SetBusMute { bus, muted } => f.debug_struct("SetBusMute").field("bus", bus).field("muted", muted).finish(),
            Self::StopAll => f.write_str("StopAll"),
            Self::SetActivity(a) => f.debug_tuple("SetActivity").field(a).finish(),
            Self::SetBusBackground { bus, policy } => f.debug_struct("SetBusBackground").field("bus", bus).field("policy", policy).finish(),
            Self::SetTagBackground { tag, policy } => f.debug_struct("SetTagBackground").field("tag", tag).field("policy", policy).finish(),
            Self::StopTag(t) => f.debug_tuple("StopTag").field(t).finish(),
            Self::PauseTag(t) => f.debug_tuple("PauseTag").field(t).finish(),
            Self::ResumeTag(t) => f.debug_tuple("ResumeTag").field(t).finish(),
            Self::SetTagVolume { tag, volume } => f.debug_struct("SetTagVolume").field("tag", tag).field("volume", volume).finish(),
            Self::SetBusEffect { bus, effect } => f.debug_struct("SetBusEffect").field("bus", bus).field("effect", effect).finish(),
            Self::SetBusEffectParams { bus, params } => {
                f.debug_struct("SetBusEffectParams").field("bus", bus).field("params", params).finish()
            }
            Self::SetSpatial { voice, pan, gain } => {
                f.debug_struct("SetSpatial").field("voice", voice).field("pan", pan).field("gain", gain).finish()
            }
            Self::SetSpatialOcclusion { voice, occlusion } => {
                f.debug_struct("SetSpatialOcclusion").field("voice", voice).field("occlusion", occlusion).finish()
            }
        }
    }
}
