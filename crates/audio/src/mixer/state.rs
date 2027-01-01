//! Bus state, `Mixer` struct, preload jobs, voice lifecycle and background policy resolution.

use std::{collections::HashMap, sync::Arc};

use efeengine_core::ecs::WindowActivity;

use super::voice::{
    BACKGROUND_RAMP_FRAMES, BLOCK, MAX_REPORTED_BUS_OVERFLOWS, MAX_SOURCE_CHANNELS, MAX_SPEED, MAX_TAGS, MAX_VOLUME, MIN_SPEED,
    MixerConfig, SCRATCH_CHANNELS, SCRATCH_FRAMES, Voice, VoicePositions, action_gain, step_q32,
};
use crate::{
    decode::{ClipInfo, PcmClip, PcmStream, PreparedClip, ReadStatus},
    effects::{EffectSlot, EffectState, VoiceLowPass},
    host::BLOCK_FRAMES,
    ramp::Ramp,
    types::{AudioEvent, BackgroundAction, BackgroundPolicy, Bus, ClipHandle, PlayParams, Tag, Tags, VoiceId},
};

pub(super) struct BusState {
    pub(super) id: Bus,
    pub(super) volume: f32,
    pub(super) muted: bool,
    pub(super) gain: Ramp,
    pub(super) acc: Box<[f32]>,
    pub(super) used: bool,
    pub(super) policy: BackgroundPolicy,
    /// The effect (see `effects.rs`) and the one it replaced, still fading out.
    pub(super) fx: Option<EffectSlot>,
    pub(super) fx_out: Option<EffectSlot>,
    /// Frames since the bus last had input (decides when an effect tail is over).
    idle: usize,
}

impl BusState {
    fn new(id: Bus) -> Self {
        Self {
            id,
            volume: 1.0,
            muted: false,
            gain: Ramp::at(1.0),
            acc: vec![0.0; BLOCK_FRAMES * 2].into(),
            used: false,
            policy: if id == Bus::NOTIFY { BackgroundPolicy::KEEP } else { BackgroundPolicy::DEFAULT },
            fx: None,
            fx_out: None,
            idle: 0,
        }
    }

    pub(super) fn target_gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }

    /// Runs the effects over the first `n` frames of `acc` (`input` = the bus had input this
    /// block). Returns false when there is nothing to process and the block can be skipped.
    /// Effects that finished fading out go to `retired` (or are dropped when it is full).
    pub(super) fn run_effects(&mut self, n: usize, input: bool, retired: &mut Vec<EffectState>) -> bool {
        if self.fx.is_none() && self.fx_out.is_none() {
            return false;
        }
        self.idle = if input { 0 } else { self.idle.saturating_add(n) };
        let tail = self.fx.iter().chain(self.fx_out.iter()).map(|s| s.fx.tail_frames()).max().unwrap_or(0);
        if !input && self.idle > tail {
            return false;
        }
        let buf = &mut self.acc[..n * 2];
        if let Some(s) = &mut self.fx_out {
            s.process(buf);
        }
        if self.fx_out.as_ref().is_some_and(|s| s.finished())
            && let Some(s) = self.fx_out.take()
        {
            retire(retired, *s.fx);
        }
        if let Some(s) = &mut self.fx {
            s.process(buf);
        }
        true
    }
}

/// Parks a finished effect for `Mixer::free_retired` (never freed inside `render`; if the list is
/// full, which needs more than `4 * max_buses` pending frees, it is dropped here).
fn retire(retired: &mut Vec<EffectState>, fx: EffectState) {
    if retired.len() < retired.capacity() {
        retired.push(fx);
    }
}

pub struct Mixer {
    pub(super) cfg: MixerConfig,
    pub(super) events: flume::Sender<AudioEvent>,
    pub(super) clips: HashMap<ClipHandle, Arc<dyn PreparedClip>>,
    /// In creation order, so "oldest" is the lowest index.
    pub(super) voices: Vec<Voice>,
    /// `buses[0]` is MASTER.
    pub(super) buses: Vec<BusState>,
    bus_overflow: Vec<u32>,
    pub(super) scratch: Vec<f32>,
    pub(super) positions: Arc<VoicePositions>,
    /// Unused `VoicePositions` slots; there is one per voice that can exist.
    pub(super) free_slots: Vec<usize>,
    pub(super) activity: WindowActivity,
    /// Per-tag policy and volume, at most [`MAX_TAGS`].
    pub(super) tag_table: Vec<TagState>,
    tag_overflow: Vec<u32>,
    /// Running async preloads (see [`Mixer::poll_preloads`]).
    pub(super) preloads: Vec<PreloadJob>,
    /// Effect states waiting to be freed outside `render`.
    pub(super) retired: Vec<EffectState>,
}

/// An async clip being decoded to PCM in the background.
pub(super) struct PreloadJob {
    pub(super) handle: ClipHandle,
    pub(super) stream: Box<dyn PcmStream>,
    pub(super) info: ClipInfo,
    pub(super) samples: Vec<f32>,
}

/// Most frames one preload job reads per [`Mixer::poll_preloads`] call (about one second at 48 kHz).
const PRELOAD_BUDGET_FRAMES: usize = 48_000;

pub(super) struct TagState {
    pub(super) tag: Tag,
    pub(super) policy: Option<BackgroundPolicy>,
    pub(super) volume: f32,
}

impl Mixer {
    /// `events` must be an unbounded channel: the mixer never blocks on it and drops an event when
    /// it is full.
    pub fn new(cfg: MixerConfig, events: flume::Sender<AudioEvent>) -> Self {
        let cfg = MixerConfig { sample_rate: cfg.sample_rate.max(1), max_voices: cfg.max_voices.max(1), max_buses: cfg.max_buses.max(1) };
        let mut buses = Vec::with_capacity(cfg.max_buses);
        buses.push(BusState::new(Bus::MASTER));
        Self {
            cfg,
            events,
            clips: HashMap::new(),
            // Room for ramping-out voices on top of the active ones.
            voices: Vec::with_capacity(cfg.max_voices * 2),
            buses,
            bus_overflow: Vec::with_capacity(16),
            scratch: vec![0.0; SCRATCH_FRAMES * SCRATCH_CHANNELS],
            positions: Arc::new(VoicePositions::new(cfg.max_voices * 2)),
            free_slots: (0..cfg.max_voices * 2).rev().collect(),
            activity: WindowActivity::Focused,
            tag_table: Vec::with_capacity(MAX_TAGS),
            tag_overflow: Vec::with_capacity(16),
            preloads: Vec::new(),
            retired: Vec::with_capacity(cfg.max_buses * 4),
        }
    }

    /// Frees the effects that finished fading out (not done in `render`, which must not touch the allocator).
    pub(super) fn free_retired(&mut self) {
        self.retired.clear();
    }

    /// Advances the async preloads (`AudioCommand::Preload`): reads each job for at most about one
    /// second of frames, and leaves it for the next call as soon as it returns `Pending`, so an
    /// event loop can run the decoder's callbacks in between. A finished job replaces the encoded
    /// clip by PCM and emits `Ready`; a failed one emits `Error` and keeps the encoded clip.
    pub fn poll_preloads(&mut self) {
        self.free_retired();
        if self.preloads.is_empty() {
            return;
        }
        let mut jobs = std::mem::take(&mut self.preloads);
        jobs.retain_mut(|job| !self.poll_job(job));
        // `poll_job` cannot add jobs, so nothing was pushed meanwhile.
        self.preloads = jobs;
    }

    /// True when the job is over (done or failed).
    fn poll_job(&mut self, job: &mut PreloadJob) -> bool {
        let ch = job.info.channels.max(1) as usize;
        let mut buf = vec![0.0; 4096 * ch];
        let mut budget = PRELOAD_BUDGET_FRAMES;
        while budget > 0 {
            match job.stream.read(&mut buf) {
                Ok(ReadStatus::Frames(0)) => {
                    self.emit(AudioEvent::Error(Some(job.handle), "decoder returned an empty read".into()));
                    return true;
                }
                Ok(ReadStatus::Frames(n)) => {
                    let n = n.min(4096);
                    job.samples.extend_from_slice(&buf[..n * ch]);
                    budget = budget.saturating_sub(n);
                }
                Ok(ReadStatus::Pending) => return false,
                Ok(ReadStatus::End) => {
                    let samples = std::mem::take(&mut job.samples);
                    let clip = PcmClip::new(samples.into(), job.info.sample_rate, job.info.channels);
                    self.clips.insert(job.handle, Arc::new(clip));
                    self.emit(AudioEvent::Ready(job.handle));
                    return true;
                }
                Err(e) => {
                    self.emit(AudioEvent::Error(Some(job.handle), format!("preload failed: {e}")));
                    return true;
                }
            }
        }
        false
    }

    pub fn config(&self) -> &MixerConfig {
        &self.cfg
    }

    /// The activity the mixer is following.
    pub fn activity(&self) -> WindowActivity {
        self.activity
    }

    /// Voices not yet finished, including ones ramping out.
    pub fn voice_count(&self) -> usize {
        self.voices.len()
    }

    /// Shared lock-free table of voice positions, readable from the game thread.
    pub fn positions(&self) -> Arc<VoicePositions> {
        self.positions.clone()
    }

    pub(super) fn emit(&self, e: AudioEvent) {
        let _ = self.events.try_send(e);
    }

    pub(super) fn voice_index(&self, id: VoiceId) -> Option<usize> {
        self.voices.iter().position(|v| v.id == id)
    }

    /// The index of `bus`, created on first use; `None` (reported once) when there is no room.
    /// The flag is true when the bus was just created.
    pub(super) fn bus_index(&mut self, bus: Bus) -> Option<(usize, bool)> {
        if let Some(i) = self.buses.iter().position(|b| b.id == bus) {
            return Some((i, false));
        }
        if self.buses.len() < self.cfg.max_buses {
            self.buses.push(BusState::new(bus));
            return Some((self.buses.len() - 1, true));
        }
        if !self.bus_overflow.contains(&bus.0) && self.bus_overflow.len() < MAX_REPORTED_BUS_OVERFLOWS {
            self.bus_overflow.push(bus.0);
            self.emit(AudioEvent::Error(None, format!("too many buses (max {}); bus {:#010x} ignored", self.cfg.max_buses, bus.0)));
        }
        None
    }
}

impl Mixer {
    pub(super) fn set_bus_effect(&mut self, bus: Bus, effect: Option<Box<EffectState>>) {
        if let Some(fx) = &effect
            && fx.sample_rate() != self.cfg.sample_rate
        {
            self.emit(AudioEvent::Error(
                None,
                format!("bus effect built for {} Hz, mixer runs at {} Hz: ignored", fx.sample_rate(), self.cfg.sample_rate),
            ));
            return;
        }
        let i = if effect.is_some() { self.bus_index(bus).map(|(i, _)| i) } else { self.buses.iter().position(|b| b.id == bus) };
        let Some(i) = i else { return };
        let b = &mut self.buses[i];
        match effect {
            None => {
                if let Some(mut old) = b.fx.take() {
                    old.fade_out();
                    if let Some(older) = b.fx_out.replace(old) {
                        retire(&mut self.retired, *older.fx);
                    }
                }
            }
            Some(new) => {
                if let Some(cur) = &mut b.fx
                    && cur.fx.kind() == new.kind()
                {
                    // Same kind: keep the running state, glide to the new parameters.
                    cur.fx.adopt_params(&new);
                    cur.fade_in();
                    retire(&mut self.retired, *new);
                    return;
                }
                if let Some(mut old) = b.fx.take() {
                    old.fade_out();
                    if let Some(older) = b.fx_out.replace(old) {
                        retire(&mut self.retired, *older.fx);
                    }
                }
                b.fx = Some(EffectSlot::new(new));
            }
        }
    }

    /// The index of `tag` in the table, added on first use; `None` (reported once per tag) when full.
    pub(super) fn tag_index(&mut self, tag: Tag) -> Option<usize> {
        if let Some(i) = self.tag_table.iter().position(|t| t.tag == tag) {
            return Some(i);
        }
        if self.tag_table.len() < MAX_TAGS {
            self.tag_table.push(TagState { tag, policy: None, volume: 1.0 });
            return Some(self.tag_table.len() - 1);
        }
        if !self.tag_overflow.contains(&tag.0) && self.tag_overflow.len() < MAX_REPORTED_BUS_OVERFLOWS {
            self.tag_overflow.push(tag.0);
            self.emit(AudioEvent::Error(None, format!("too many tags (max {MAX_TAGS}); tag {:#010x} ignored", tag.0)));
        }
        None
    }

    /// Product of the volumes of `tags` (1 for tags the table does not know).
    pub(super) fn tags_gain(&self, tags: &Tags) -> f32 {
        tags.iter().map(|t| self.tag_table.iter().find(|s| s.tag == t).map_or(1.0, |s| s.volume)).product()
    }

    /// The background action of a voice now: its own override, else the most permissive of its
    /// tags' policies, else its bus's policy. Focused is always `Keep`.
    fn resolve(&self, bus: usize, over: Option<BackgroundPolicy>, tags: &Tags) -> BackgroundAction {
        if self.activity == WindowActivity::Focused {
            return BackgroundAction::Keep;
        }
        let a = self.activity;
        if let Some(p) = over {
            return p.action(a);
        }
        let mut best: Option<BackgroundAction> = None;
        for t in tags.iter() {
            if let Some(p) = self.tag_table.iter().find(|s| s.tag == t).and_then(|s| s.policy) {
                let act = p.action(a);
                best = Some(best.map_or(act, |b| b.most_permissive(act)));
            }
        }
        best.unwrap_or_else(|| self.buses[bus].policy.action(a))
    }

    /// Re-resolves the voices `pick` selects and ramps them to their new action.
    pub(super) fn refresh_background(&mut self, pick: impl Fn(&Voice) -> bool) {
        let mut i = 0;
        while i < self.voices.len() {
            let before = self.voices.len();
            let v = &self.voices[i];
            if !v.stopping && pick(v) {
                let action = self.resolve(v.bus, v.bg_override, &v.tags);
                if action != v.bg_action {
                    self.apply_action(i, action);
                }
            }
            if self.voices.len() == before {
                i += 1;
            }
        }
    }

    /// Moves a live voice to `action` (ramped). `Stop` is final.
    fn apply_action(&mut self, i: usize, action: BackgroundAction) {
        if matches!(action, BackgroundAction::Stop) {
            self.begin_stop(i);
            return;
        }
        let v = &mut self.voices[i];
        v.bg_action = action;
        v.bg_paused = matches!(action, BackgroundAction::Pause);
        if let Some(g) = action_gain(action) {
            if v.run.cur == 0.0 && v.run.target == 0.0 {
                // Silent or held right now: nobody hears a ramp, and a held voice's gains do not
                // advance, so jump to the target (it fades in with `run` when un-held).
                v.bg = Ramp::at(g);
            } else if g != v.bg.target {
                v.bg.to(g, BACKGROUND_RAMP_FRAMES);
            }
        }
        v.sync_run();
    }

    pub(super) fn voice_mut(&mut self, id: VoiceId) -> Option<&mut Voice> {
        self.voices.iter_mut().find(|v| v.id == id)
    }

    /// A new voice that cannot start: an error, then its (only) `Finished`.
    pub(super) fn reject(&self, voice: VoiceId, clip: Option<ClipHandle>, msg: String) {
        self.emit(AudioEvent::Error(clip, msg));
        self.emit(AudioEvent::Finished(voice));
    }

    /// Takes a voice out and frees its position slot at once.
    fn remove_voice(&mut self, index: usize) -> Voice {
        let v = self.voices.remove(index);
        self.positions.clear(v.slot);
        self.free_slots.push(v.slot);
        v
    }

    /// Ends a live voice with an error.
    pub(super) fn fail(&mut self, index: usize, msg: String) {
        let v = self.remove_voice(index);
        self.emit(AudioEvent::Error(v.clip, msg));
        self.emit(AudioEvent::Finished(v.id));
    }

    /// Ramps a voice out and finishes it afterwards (at once if it is already silent).
    pub(super) fn begin_stop(&mut self, index: usize) {
        if self.voices[index].stopping {
            return;
        }
        // `cur == 0` even with a ramp up pending (just un-held): nothing audible to ramp out.
        if self.voices[index].run.cur == 0.0 {
            let v = self.remove_voice(index);
            self.emit(AudioEvent::Finished(v.id));
        } else {
            let v = &mut self.voices[index];
            v.stopping = true;
            v.run.to(0.0, BLOCK);
        }
    }

    /// Read-only validation of a new voice. `None`: not started (events are sent). `Some(victim)`:
    /// it may start, after stopping `victim` if the voice limit needs one.
    pub(super) fn check(&self, voice: VoiceId, clip: Option<ClipHandle>, p: &PlayParams) -> Option<Option<VoiceId>> {
        if voice.0 == 0 {
            return None;
        }
        if self.voice_index(voice).is_some() {
            self.emit(AudioEvent::Error(clip, format!("voice id {} is already playing", voice.0)));
            return None;
        }
        if ![p.volume, p.pan, p.speed, p.fade_in_secs, p.spatial_pan, p.spatial_gain, p.spatial_occlusion].iter().all(|x| x.is_finite())
            || !p.start_secs.is_finite()
        {
            self.reject(voice, clip, "non-finite play parameter".to_string());
            return None;
        }
        if p.background.is_some_and(|b| !b.is_finite()) {
            self.reject(voice, clip, "non-finite play parameter".to_string());
            return None;
        }
        let active = self.voices.iter().filter(|v| !v.stopping).count();
        if active < self.cfg.max_voices {
            return Some(None);
        }
        // Lowest priority, oldest first (`min_by_key` keeps the first minimum).
        match self.voices.iter().filter(|v| !v.stopping).min_by_key(|v| v.priority) {
            Some(v) if v.priority <= p.priority => Some(Some(v.id)),
            _ => {
                self.emit(AudioEvent::Finished(voice));
                None
            }
        }
    }

    pub(super) fn start(
        &mut self,
        voice: VoiceId,
        clip: Option<ClipHandle>,
        mut stream: Box<dyn PcmStream>,
        p: PlayParams,
        victim: Option<VoiceId>,
    ) {
        let info = stream.info();
        let ch = info.channels as usize;
        if info.sample_rate == 0 || ch == 0 || ch > MAX_SOURCE_CHANNELS {
            self.reject(voice, clip, format!("unsupported stream format ({} Hz, {} channels)", info.sample_rate, ch));
            return;
        }
        let start_frame = (p.start_secs.max(0.0) * info.sample_rate as f64).round() as u64;
        if start_frame > 0
            && let Err(e) = stream.seek(start_frame)
        {
            self.reject(voice, clip, e.to_string());
            return;
        }
        // A voice that starts in the background gets its action at once.
        let bus = self.bus_index(p.bus).map_or(0, |(i, _)| i);
        let action = self.resolve(bus, p.background, &p.tags);
        if matches!(action, BackgroundAction::Stop) {
            self.emit(AudioEvent::Finished(voice));
            return;
        }
        // The voice will start: only now make room for it.
        if let Some(i) = victim.and_then(|id| self.voice_index(id)) {
            self.begin_stop(i);
        }
        // Hard cap, so a burst of plays cannot grow the voice list or outrun the position slots.
        while self.voices.len() >= self.cfg.max_voices * 2 {
            let Some(i) = self.voices.iter().position(|v| v.stopping) else { break };
            let old = self.remove_voice(i);
            self.emit(AudioEvent::Finished(old.id));
        }
        let Some(slot) = self.free_slots.pop() else {
            self.reject(voice, clip, "no free voice slot".to_string());
            return;
        };
        let bg_paused = matches!(action, BackgroundAction::Pause);
        let tag_gain = self.tags_gain(&p.tags);
        let volume = p.volume.clamp(0.0, MAX_VOLUME);
        let speed = p.speed.clamp(MIN_SPEED, MAX_SPEED);
        let mut vol = Ramp::at(volume);
        if p.fade_in_secs > 0.0 {
            vol = Ramp::at(0.0);
            vol.to(volume, (p.fade_in_secs as f64 * self.cfg.sample_rate as f64).round().min(u32::MAX as f64) as u32);
        }
        self.voices.push(Voice {
            id: voice,
            clip,
            stream,
            src_rate: info.sample_rate,
            src_channels: ch,
            bus,
            priority: p.priority,
            looping: p.looping,
            speed,
            step: step_q32(info.sample_rate, speed, self.cfg.sample_rate),
            vol,
            pan: Ramp::at(p.pan.clamp(-1.0, 1.0)),
            sp_pan: Ramp::at(p.spatial_pan.clamp(-1.0, 1.0)),
            sp_gain: Ramp::at(p.spatial_gain.clamp(0.0, 1.0)),
            occlusion: VoiceLowPass::new(p.spatial_occlusion, self.cfg.sample_rate),
            run: Ramp::at(if bg_paused { 0.0 } else { 1.0 }),
            paused: false,
            bg_paused,
            bg: Ramp::at(action_gain(action).unwrap_or(1.0)),
            bg_action: action,
            bg_override: p.background,
            tags: p.tags,
            tag_gain: Ramp::at(tag_gain),
            stopping: false,
            finish_at_fade_end: false,
            s0: [0.0; 2],
            s1: [0.0; 2],
            filled: 0,
            ended: false,
            looped_empty: false,
            slot,
            frac: 0,
            owed: 0,
            src_pos: start_frame,
            budget: 0,
        });
    }
}
