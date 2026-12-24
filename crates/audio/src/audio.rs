//! The [`Audio`] resource: the game-facing API. Every call is a command to the mixer thread.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
};

use efeengine_core::ecs::WindowActivity;
use efeengine_core::prelude::Vec2;

use crate::{
    commands::AudioCommand,
    decode::PcmStream,
    effects::{BusEffect, EffectKind, EffectState},
    mixer::VoicePositions,
    ring::RingStats,
    spatial::{ListenerPose, Source, Spatial, SpatialState, spatial_mix},
    types::{BackgroundPolicy, Bus, ClipHandle, PlayParams, Tag, VoiceId},
};

/// Resource; all methods take `&self` so any system can use `cx.resources.get::<Audio>()`.
pub struct Audio {
    tx: flume::Sender<AudioCommand>,
    next_voice: AtomicU64,
    positions: Arc<VoicePositions>,
    stats: RingStats,
    sample_rate: u32,
    activity: AtomicU8,
    /// Listener and positional voices (game thread only; the mutex is never contended).
    spatial: Mutex<SpatialState>,
    /// The kind of effect each bus was last given, so a repeated `set_bus_effect` of the same kind
    /// sends only parameters (no new delay lines).
    effect_kinds: Mutex<HashMap<Bus, EffectKind>>,
}

/// Positional voices the resource tracks at most (the mixer has far fewer voices).
const MAX_SPATIAL_SOURCES: usize = 1024;

impl Audio {
    pub(crate) fn new(tx: flume::Sender<AudioCommand>, positions: Arc<VoicePositions>, stats: RingStats, sample_rate: u32) -> Self {
        Self {
            tx,
            next_voice: AtomicU64::new(1),
            positions,
            stats,
            sample_rate: sample_rate.max(1),
            activity: AtomicU8::new(0),
            spatial: Mutex::default(),
            effect_kinds: Mutex::default(),
        }
    }

    fn send(&self, cmd: AudioCommand) {
        // The receiver is gone only after shutdown; nothing is left to play then.
        let _ = self.tx.send(cmd);
    }

    fn voice_id(&self) -> VoiceId {
        VoiceId(self.next_voice.fetch_add(1, Ordering::Relaxed))
    }

    /// Starts a voice; the id is valid at once, the sound starts with the next mixed block.
    pub fn play(&self, clip: ClipHandle, params: PlayParams) -> VoiceId {
        let voice = self.voice_id();
        self.send(AudioCommand::Play { voice, clip, params });
        voice
    }

    /// Plays a stream that is not a clip (for example a video's audio track).
    pub fn play_stream(&self, stream: Box<dyn PcmStream>, params: PlayParams) -> VoiceId {
        let voice = self.voice_id();
        self.send(AudioCommand::PlayStream { voice, stream, params });
        voice
    }

    pub fn stop(&self, v: VoiceId) {
        self.send(AudioCommand::Stop(v));
    }
    pub fn pause(&self, v: VoiceId) {
        self.send(AudioCommand::Pause(v));
    }
    pub fn resume(&self, v: VoiceId) {
        self.send(AudioCommand::Resume(v));
    }
    pub fn set_volume(&self, v: VoiceId, volume: f32) {
        self.send(AudioCommand::SetVolume { voice: v, volume });
    }
    pub fn set_pan(&self, v: VoiceId, pan: f32) {
        self.send(AudioCommand::SetPan { voice: v, pan });
    }
    pub fn set_speed(&self, v: VoiceId, speed: f32) {
        self.send(AudioCommand::SetSpeed { voice: v, speed });
    }
    pub fn seek(&self, v: VoiceId, secs: f64) {
        self.send(AudioCommand::Seek { voice: v, secs });
    }
    pub fn fade_to(&self, v: VoiceId, volume: f32, secs: f32) {
        self.send(AudioCommand::FadeTo { voice: v, volume, secs, stop_at_end: false });
    }
    /// Fades to silence over `secs`, then stops the voice.
    pub fn fade_out(&self, v: VoiceId, secs: f32) {
        self.send(AudioCommand::FadeTo { voice: v, volume: 0.0, secs, stop_at_end: true });
    }
    pub fn set_looping(&self, v: VoiceId, looping: bool) {
        self.send(AudioCommand::SetLooping { voice: v, looping });
    }
    pub fn set_bus_volume(&self, bus: Bus, volume: f32) {
        self.send(AudioCommand::SetBusVolume { bus, volume });
    }
    pub fn set_bus_mute(&self, bus: Bus, muted: bool) {
        self.send(AudioCommand::SetBusMute { bus, muted });
    }
    /// Puts `effect` on `bus` (`None` removes it); the bus is created if needed. The wet amount
    /// crossfades in or out over 50 ms. Setting an effect of the kind the bus already has keeps its
    /// state (a reverb tail rings on) and glides the parameters, so it is safe to call every frame;
    /// another kind replaces it with a crossfade. Parameters are clamped, a non-finite one ignores the
    /// call. Allocation (the reverb's delay lines) happens here, on the calling thread.
    pub fn set_bus_effect(&self, bus: Bus, effect: Option<BusEffect>) {
        let mut kinds = lock(&self.effect_kinds);
        match effect {
            None => {
                kinds.remove(&bus);
                self.send(AudioCommand::SetBusEffect { bus, effect: None });
            }
            Some(e) if !e.is_finite() => {}
            Some(e) if kinds.get(&bus) == Some(&e.kind()) => self.send(AudioCommand::SetBusEffectParams { bus, params: e }),
            Some(e) => {
                kinds.insert(bus, e.kind());
                let state = Box::new(EffectState::new(&e, self.sample_rate));
                self.send(AudioCommand::SetBusEffect { bus, effect: Some(state) });
            }
        }
    }

    /// Changes the parameters of the effect `bus` already has (smoothed over 50 ms); ignored when it
    /// has none of that kind.
    pub fn set_bus_effect_params(&self, bus: Bus, params: BusEffect) {
        if params.is_finite() {
            self.send(AudioCommand::SetBusEffectParams { bus, params });
        }
    }

    /// Removes the effect of `bus` (a fade-out, then it is dropped).
    pub fn clear_bus_effect(&self, bus: Bus) {
        self.set_bus_effect(bus, None);
    }

    pub fn stop_all(&self) {
        self.send(AudioCommand::StopAll);
    }

    /// Sets what `bus` does while the game is unfocused or hidden (creates the bus if needed).
    pub fn set_bus_background(&self, bus: Bus, policy: BackgroundPolicy) {
        self.send(AudioCommand::SetBusBackground { bus, policy });
    }
    /// Sets what voices carrying `tag` do in the background; it beats the bus policy.
    pub fn set_tag_background(&self, tag: impl Into<Tag>, policy: BackgroundPolicy) {
        self.send(AudioCommand::SetTagBackground { tag: tag.into(), policy });
    }
    pub fn stop_tag(&self, tag: impl Into<Tag>) {
        self.send(AudioCommand::StopTag(tag.into()));
    }
    pub fn pause_tag(&self, tag: impl Into<Tag>) {
        self.send(AudioCommand::PauseTag(tag.into()));
    }
    pub fn resume_tag(&self, tag: impl Into<Tag>) {
        self.send(AudioCommand::ResumeTag(tag.into()));
    }
    /// Scales every voice carrying `tag` (0..=16; a voice with several tags gets the product).
    pub fn set_tag_volume(&self, tag: impl Into<Tag>, volume: f32) {
        self.send(AudioCommand::SetTagVolume { tag: tag.into(), volume });
    }

    // ---- positional audio (see `spatial.rs`) ----

    /// Sets the listener (the plugin's `audio_spatial` system does it from the `AudioListener`
    /// entity); every positional voice is re-mixed if anything changed.
    pub fn set_listener(&self, position: Vec2, rotation: f32) {
        if !position.is_finite() || !rotation.is_finite() {
            return;
        }
        let pose = ListenerPose { position, rotation };
        let mut st = lock(&self.spatial);
        if st.listener == Some(pose) {
            return;
        }
        st.listener = Some(pose);
        self.refresh(&mut st);
    }

    /// No listener: positional voices go back to centre and full gain.
    pub fn clear_listener(&self) {
        let mut st = lock(&self.spatial);
        if st.listener.take().is_some() {
            self.refresh(&mut st);
        }
    }

    pub fn listener(&self) -> Option<ListenerPose> {
        lock(&self.spatial).listener
    }

    /// The distance model [`set_voice_position`](Self::set_voice_position) uses (and so scripts).
    pub fn set_default_spatial(&self, spatial: Spatial) {
        lock(&self.spatial).default = Some(spatial.sanitized());
    }

    /// Makes `voice` positional at `position` with the default distance model; call it again to move it.
    pub fn set_voice_position(&self, voice: VoiceId, position: Vec2) {
        let spatial = lock(&self.spatial).default_spatial();
        self.set_voice_spatial(voice, position, spatial);
    }

    /// Makes `voice` positional at `position` with its own distance model. The pan and gain
    /// reach the mixer as ramped updates that stack on `set_volume` / `set_pan`.
    pub fn set_voice_spatial(&self, voice: VoiceId, position: Vec2, spatial: Spatial) {
        if voice.0 == 0 || !position.is_finite() {
            return;
        }
        let mut st = lock(&self.spatial);
        if !st.sources.contains_key(&voice) && st.sources.len() >= MAX_SPATIAL_SOURCES {
            return;
        }
        let mut src = st.sources.get(&voice).copied().unwrap_or(Source { position, spatial, sent: None });
        src.position = position;
        src.spatial = spatial.sanitized();
        let listener = st.listener;
        self.push_source(listener, voice, &mut src);
        st.sources.insert(voice, src);
    }

    /// Takes `voice` out of positional audio and returns it to centre and full gain.
    pub fn clear_voice_position(&self, voice: VoiceId) {
        if lock(&self.spatial).sources.remove(&voice).is_some() {
            self.send(AudioCommand::SetSpatial { voice, pan: 0.0, gain: 1.0 });
        }
    }

    /// Plays a positional voice: like [`play`](Self::play) but it starts already panned and
    /// attenuated for `position` (no unattenuated first block).
    pub fn play_at(&self, clip: ClipHandle, params: PlayParams, position: Vec2, spatial: Spatial) -> VoiceId {
        let mut st = lock(&self.spatial);
        if !position.is_finite() || st.sources.len() >= MAX_SPATIAL_SOURCES {
            drop(st);
            return self.play(clip, params);
        }
        let spatial = spatial.sanitized();
        let (pan, gain) = st.mix(position, &spatial);
        let voice = self.voice_id();
        st.sources.insert(voice, Source { position, spatial, sent: Some((pan, gain)) });
        self.send(AudioCommand::Play { voice, clip, params: params.spatial_mix(pan, gain) });
        voice
    }

    /// Forgets a finished voice's position.
    pub(crate) fn forget_voice(&self, voice: VoiceId) {
        lock(&self.spatial).sources.remove(&voice);
    }

    fn refresh(&self, st: &mut SpatialState) {
        let listener = st.listener;
        for (voice, src) in st.sources.iter_mut() {
            self.push_source(listener, *voice, src);
        }
    }

    /// Sends the current mix of `src` if it differs from the last one sent.
    fn push_source(&self, listener: Option<ListenerPose>, voice: VoiceId, src: &mut Source) {
        let (pan, gain) = match listener {
            Some(l) => spatial_mix(l, src.position, &src.spatial),
            None => (0.0, 1.0),
        };
        let changed = src.sent.is_none_or(|(p, g)| (p - pan).abs() > 1e-4 || (g - gain).abs() > 1e-4);
        if changed {
            src.sent = Some((pan, gain));
            self.send(AudioCommand::SetSpatial { voice, pan, gain });
        }
    }

    /// The activity the mixer is following (the plugin updates it each frame).
    pub fn activity(&self) -> WindowActivity {
        match self.activity.load(Ordering::Relaxed) {
            1 => WindowActivity::Unfocused,
            2 => WindowActivity::Hidden,
            _ => WindowActivity::Focused,
        }
    }

    /// Records `a` and sends it to the mixer; false when it was already current.
    pub(crate) fn follow_activity(&self, a: WindowActivity) -> bool {
        let code = match a {
            WindowActivity::Focused => 0,
            WindowActivity::Unfocused => 1,
            WindowActivity::Hidden => 2,
        };
        if self.activity.swap(code, Ordering::Relaxed) == code {
            return false;
        }
        self.send(AudioCommand::SetActivity(a));
        true
    }

    /// Position of what is being heard, in seconds of the source: the mixer's position minus the
    /// audio still queued in the ring (at the output rate, ignoring the voice's speed), clamped at 0.
    /// `None` once the voice has finished.
    pub fn position(&self, v: VoiceId) -> Option<f64> {
        let mixed = self.positions.get(v)?;
        let queued = self.stats.buffered_frames() as f64 / self.sample_rate as f64;
        Some((mixed - queued).max(0.0))
    }

    /// The mixer's (output) sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Frames the output consumed, silence included. A wrapping 32-bit counter: take deltas with
    /// `wrapping_sub`.
    pub fn output_frames(&self) -> u64 {
        self.stats.output_frames()
    }

    /// Frames of mixed audio that reached the output (not silence). Wrapping 32-bit counter, like
    /// [`output_frames`](Self::output_frames).
    pub fn played_frames(&self) -> u64 {
        self.stats.played_frames()
    }

    /// Underruns counted by the output side so far.
    pub fn underruns(&self) -> u64 {
        self.stats.underruns()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
