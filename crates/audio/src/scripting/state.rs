//! Constants, state, voice handles, clip resolution and policy checks for audio scripting.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use efeengine_core::prelude::global_warn;

use crate::decode::{ClipInfo, builtin_decoders};
use crate::effects::BusEffect;
use crate::types::{Bus, ClipHandle, PlayParams, Tag, VoiceId};

/// Namespace of the host functions and the `audio.finished` event.
pub const NS: &str = "audio";
/// Owner of the namespace in the API index.
pub const OWNER: &str = "efeengine-audio";
/// Name of the event struct (payload of `audio.finished`).
pub const FINISHED_STRUCT: &str = "AudioFinished";

pub(super) const FINISHED_SIZE: usize = 8;
const DEFAULT_MOD_VOICE_LIMIT: usize = 8;
pub(super) const MAX_VIOLATIONS: usize = 64;
pub(super) const MAX_OPS_PER_FRAME: usize = 256;
pub(super) const MAX_QUEUED_OPS: usize = 16_384;
const MAX_MOD_TAGS: usize = 8;
const MAX_PATH_BYTES: usize = 256;
const MAX_TAG_BYTES: usize = 64;
/// Largest clip a game script may load from a native path.
#[cfg(not(target_arch = "wasm32"))]
pub(super) const MAX_NATIVE_CLIP_BYTES: u64 = 256 << 20;
const MOD_MAX_VOLUME: f32 = 1.0;
const TRUSTED_MAX_VOLUME: f32 = 4.0;
const MAX_FADE_SECS: f32 = 60.0;
pub(crate) const MAX_POSITION: f32 = 1_000_000.0;
/// Rate the script effect parameters are clamped for in the queue (the mixer clamps again at its own).
const SCRIPT_RATE: u32 = 48_000;
pub(super) const PRELOAD_CLIP_BYTES: u64 = 2 * 1024 * 1024;
pub(super) const PRELOAD_MOD_BYTES: u64 = 32 * 1024 * 1024;

/// Status codes returned by `audio.*` host functions (`0` is ok; creating functions return `-code`).
pub const STATUS_OK: i32 = 0;
/// Unknown, finished, or not the caller's voice handle.
pub const STATUS_BAD_HANDLE: i32 = 1;
/// The audio path is not an asset the caller may use.
pub const STATUS_NOT_FOUND: i32 = 2;
/// Voice limit, tag limit, or per-frame operation cap reached.
pub const STATUS_LIMIT: i32 = 3;
/// Refused by policy (bus, bus volume, notify).
pub const STATUS_DENIED: i32 = 4;
/// Invalid argument (empty or too long path or tag, non-finite number, unknown bus for a mod).
pub const STATUS_BAD_ARG: i32 = 5;
/// The asset is not decodable audio.
pub const STATUS_BAD_CLIP: i32 = 6;

/// A violation a module caused, recorded for diagnostics and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub module: String,
    pub function: &'static str,
    pub status: i32,
}

/// What registering an asset with [`crate::clip::Clips`] gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Slot {
    Ready(ClipHandle),
    Failed,
}

/// The clip of a queued `play`: already registered, or a path in the shared asset caches that the
/// pump registers first.
#[derive(Clone, Debug)]
pub(crate) enum ClipRef {
    Ready(ClipHandle),
    /// A game asset ([`super::assets::AudioScripts::add_asset`]) the pump registers first.
    Shared(String),
    /// A native file a trusted script read; the pump registers it first.
    Native(String),
}

#[derive(Clone, Debug)]
pub(super) struct VoiceRec {
    pub(super) owner_module: u32,
    /// Set when the pump has started the voice.
    pub(super) voice: Option<VoiceId>,
}

pub(super) struct ModState {
    pub(super) name: String,
    next_local: u32,
    /// The mod's tags as the script wrote them (at most [`MAX_MOD_TAGS`]).
    pub(super) tags: HashSet<String>,
    pub(super) preloaded_bytes: u64,
    logged: Vec<(&'static str, i32)>,
}

impl ModState {
    fn new(name: &str) -> Self {
        Self { name: name.to_string(), next_local: 1, tags: HashSet::new(), preloaded_bytes: 0, logged: Vec::new() }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Op {
    Play { handle: i64, clip: ClipRef, params: PlayParams },
    Stop { handle: i64 },
    Pause { handle: i64 },
    Resume { handle: i64 },
    SetVolume { handle: i64, volume: f32 },
    SetPan { handle: i64, pan: f32 },
    Fade { handle: i64, to: f32, secs: f32 },
    SetLooping { handle: i64, on: bool },
    BusVolume { bus: Bus, volume: f32 },
    BusEffect { bus: Bus, effect: Option<BusEffect> },
    SetPosition { handle: i64, x: f32, y: f32 },
    SetPosition3D { handle: i64, x: f32, y: f32, z: f32 },
    StopTag(Tag),
    PauseTag(Tag),
    ResumeTag(Tag),
    TagVolume { tag: Tag, volume: f32 },
}

impl Op {
    /// The voice handle this operation controls (not `Play`).
    pub(crate) fn control_handle(&self) -> Option<i64> {
        match self {
            Op::Stop { handle }
            | Op::Pause { handle }
            | Op::Resume { handle }
            | Op::SetVolume { handle, .. }
            | Op::SetPan { handle, .. }
            | Op::Fade { handle, .. }
            | Op::SetLooping { handle, .. }
            | Op::SetPosition { handle, .. }
            | Op::SetPosition3D { handle, .. } => Some(*handle),
            _ => None,
        }
    }
}

pub(crate) struct Inner {
    pub(super) mods: HashMap<u32, ModState>,
    pub(super) voices: HashMap<i64, VoiceRec>,
    pub(super) by_voice: HashMap<VoiceId, i64>,
    /// Game assets ([`super::assets::AudioScripts::add_asset`]).
    pub(super) assets: HashMap<String, Arc<[u8]>>,
    /// Native files a trusted script read, by path.
    pub(super) native: HashMap<String, Arc<[u8]>>,
    /// Registrations of game assets, by path (never of native files: mods may use these).
    pub(super) shared_clips: HashMap<String, Slot>,
    /// Registrations of native files, by path; only trusted scripts consult them.
    pub(super) native_clips: HashMap<String, Slot>,
    /// Clips of replaced game assets, removed from `Clips` by the next pump.
    pub(super) stale_clips: Vec<ClipHandle>,
    /// Operations mods queued since the last pump.
    pub(super) mod_ops_total: usize,
    /// Registrations of mod package assets, by `(module id, path)`.
    pub(super) mod_clips: HashMap<(u32, String), Slot>,
    pub(super) ops: Vec<(u32, u64, Op)>,
    pub(super) ops_this_frame: HashMap<u32, usize>,
    seq: u64,
    pub(super) mod_voice_limit: usize,
    pub(super) mod_voice_limits: HashMap<String, usize>,
    pub(super) notify_allowed: HashSet<String>,
    pub(super) bus_volume_allowed: HashSet<String>,
    pub(super) violations: Vec<Violation>,
    pub(super) pending_logs: Vec<String>,
}

impl Inner {
    pub(super) fn new() -> Self {
        Self {
            mods: HashMap::new(),
            voices: HashMap::new(),
            by_voice: HashMap::new(),
            assets: HashMap::new(),
            native: HashMap::new(),
            shared_clips: HashMap::new(),
            native_clips: HashMap::new(),
            stale_clips: Vec::new(),
            mod_ops_total: 0,
            mod_clips: HashMap::new(),
            ops: Vec::new(),
            ops_this_frame: HashMap::new(),
            seq: 0,
            mod_voice_limit: DEFAULT_MOD_VOICE_LIMIT,
            mod_voice_limits: HashMap::new(),
            notify_allowed: HashSet::new(),
            bus_volume_allowed: HashSet::new(),
            violations: Vec::new(),
            pending_logs: Vec::new(),
        }
    }
}

pub(crate) struct Who {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) trusted: bool,
}

pub(super) fn handle_of(module: u32, local: u32) -> i64 {
    (((module as u64 + 1) << 32) | local as u64) as i64
}

pub(super) fn split_handle(handle: i64) -> Option<(u32, u32)> {
    if handle <= 0 {
        return None;
    }
    let hi = (handle as u64) >> 32;
    let lo = handle as u64 as u32;
    if hi == 0 || lo == 0 { None } else { Some((hi as u32 - 1, lo)) }
}

/// Probes and prepares `bytes` with the built-in decoders.
pub(super) fn probe_clip(bytes: &Arc<[u8]>) -> Result<ClipInfo, String> {
    let decoders = builtin_decoders();
    let decoder = decoders
        .iter()
        .find(|d| d.probe(bytes))
        .ok_or_else(|| "unknown audio format (only Ogg Opus and Ogg Vorbis are supported)".to_string())?;
    let prepared = decoder.prepare(bytes.clone()).map_err(|e| e.to_string())?;
    Ok(prepared.info())
}

/// The size of the clip decoded to f32, when the decoder knows the length.
pub(super) fn decoded_bytes(info: &ClipInfo) -> Option<u64> {
    info.len_frames.map(|n| n.saturating_mul(u64::from(info.channels)).saturating_mul(4))
}

impl Inner {
    pub(super) fn mod_state(&mut self, id: u32, name: &str) -> &mut ModState {
        self.mods.entry(id).or_insert_with(|| ModState::new(name))
    }

    pub(crate) fn deny(&mut self, w: &Who, function: &'static str, status: i32) -> i32 {
        if self.violations.len() >= MAX_VIOLATIONS {
            self.violations.remove(0);
        }
        self.violations.push(Violation { module: w.name.clone(), function, status });
        let st = self.mod_state(w.id, &w.name);
        if !st.logged.contains(&(function, status)) {
            st.logged.push((function, status));
            self.pending_logs
                .push(format!("[{}] {NS}.{function} refused (status {status}); further identical refusals are not logged", w.name));
        }
        status
    }

    fn limit_for(&self, w: &Who) -> usize {
        if w.trusted { usize::MAX } else { self.mod_voice_limits.get(&w.name).copied().unwrap_or(self.mod_voice_limit) }
    }

    pub(super) fn active_count(&self, module: u32) -> usize {
        self.voices.values().filter(|v| v.owner_module == module).count()
    }

    /// Start of a frame's counting (the pump calls it): the per-frame quotas reset.
    pub(super) fn begin_frame(&mut self) {
        self.ops_this_frame.clear();
        self.mod_ops_total = 0;
    }

    /// Reserves one queued operation for `w`: mods are capped per frame and together; trusted
    /// scripts are not capped. Call it last, after every other check, so a refused call does not
    /// use up the quota.
    fn reserve_op(&mut self, w: &Who, function: &'static str) -> Result<(), i32> {
        if !w.trusted {
            if self.mod_ops_total >= MAX_QUEUED_OPS {
                return Err(self.deny(w, function, STATUS_LIMIT));
            }
            let n = self.ops_this_frame.entry(w.id).or_insert(0);
            if *n >= MAX_OPS_PER_FRAME {
                return Err(self.deny(w, function, STATUS_LIMIT));
            }
            *n += 1;
            self.mod_ops_total += 1;
        }
        Ok(())
    }

    /// Queues an operation (after a successful [`reserve_op`](Self::reserve_op)).
    fn queue(&mut self, w: &Who, op: Op) {
        self.seq += 1;
        self.ops.push((w.id, self.seq, op));
    }

    fn lookup(&mut self, w: &Who, function: &'static str, handle: i64) -> Result<(), i32> {
        let ok = split_handle(handle).is_some() && self.voices.get(&handle).is_some_and(|v| w.trusted || v.owner_module == w.id);
        if ok { Ok(()) } else { Err(self.deny(w, function, STATUS_BAD_HANDLE)) }
    }

    /// `volume` clamped to the caller's range; `None` when not finite.
    fn volume(w: &Who, v: f32) -> Option<f32> {
        let max = if w.trusted { TRUSTED_MAX_VOLUME } else { MOD_MAX_VOLUME };
        v.is_finite().then(|| v.clamp(0.0, max))
    }

    fn valid_tag(tag: &str) -> bool {
        !tag.is_empty() && tag.len() <= MAX_TAG_BYTES && !tag.contains('\0')
    }

    /// The mixer tag of the script's `tag`, checking a mod's distinct-tag limit without counting
    /// the tag yet ([`tag_commit`](Self::tag_commit) does, once the call is accepted).
    fn tag_lookup(&mut self, w: &Who, function: &'static str, tag: &str) -> Result<Tag, i32> {
        if w.trusted {
            return Ok(Tag::new(tag));
        }
        let st = self.mod_state(w.id, &w.name);
        if !st.tags.contains(tag) && st.tags.len() >= MAX_MOD_TAGS {
            return Err(self.deny(w, function, STATUS_LIMIT));
        }
        Ok(Tag::new(&format!("mod:{}:{tag}", w.name)))
    }

    /// Counts a mod's tag.
    fn tag_commit(&mut self, w: &Who, tag: &str) {
        if !w.trusted {
            self.mod_state(w.id, &w.name).tags.insert(tag.to_string());
        }
    }

    /// The bus a script named. `for_volume` also refuses the buses a mod may not touch.
    fn bus_for(&mut self, w: &Who, function: &'static str, name: &str) -> Result<Bus, i32> {
        if name.is_empty() || name.len() > MAX_TAG_BYTES || name.contains('\0') {
            return Err(self.deny(w, function, STATUS_BAD_ARG));
        }
        if w.trusted {
            return Ok(Bus::new(name));
        }
        match name {
            "music" => Ok(Bus::MUSIC),
            "sfx" => Ok(Bus::SFX),
            "voice" => Ok(Bus::VOICE),
            "ui" => Ok(Bus::UI),
            "notify" if self.notify_allowed.contains(&w.name) => Ok(Bus::NOTIFY),
            "notify" | "master" => Err(self.deny(w, function, STATUS_DENIED)),
            _ => Err(self.deny(w, function, STATUS_BAD_ARG)),
        }
    }

    /// Finds the clip for `path`: the mod's own package assets, then the game's assets, then (game
    /// scripts only, not on wasm) a native file.
    pub(super) fn resolve_clip(&mut self, w: &Who, path: &str) -> Result<ClipRef, i32> {
        if let Some(slot) = self.mod_clips.get(&(w.id, path.to_string())) {
            return match slot {
                Slot::Ready(h) => Ok(ClipRef::Ready(*h)),
                Slot::Failed => Err(STATUS_BAD_CLIP),
            };
        }
        match self.shared_clips.get(path) {
            Some(Slot::Ready(h)) => return Ok(ClipRef::Ready(*h)),
            Some(Slot::Failed) => return Err(STATUS_BAD_CLIP),
            None => {}
        }
        if self.assets.contains_key(path) {
            return Ok(ClipRef::Shared(path.to_string()));
        }
        // Native files are for trusted scripts only; a mod never learns about them.
        if w.trusted {
            match self.native_clips.get(path) {
                Some(Slot::Ready(h)) => return Ok(ClipRef::Ready(*h)),
                Some(Slot::Failed) => return Err(STATUS_BAD_CLIP),
                None => {}
            }
            if self.native.contains_key(path) {
                return Ok(ClipRef::Native(path.to_string()));
            }
            #[cfg(not(target_arch = "wasm32"))]
            match efeengine_platform::fs::native::read(path.as_ref(), MAX_NATIVE_CLIP_BYTES) {
                Ok(bytes) => {
                    self.native.insert(path.to_string(), bytes);
                    return Ok(ClipRef::Native(path.to_string()));
                }
                Err(e) if e.kind == efeengine_platform::ErrorKind::TooLarge => {
                    global_warn(&format!("[audio] {e}"));
                    return Err(STATUS_BAD_CLIP);
                }
                Err(_) => {}
            }
        }
        Err(STATUS_NOT_FOUND)
    }

    pub(super) fn play(&mut self, w: &Who, function: &'static str, path: &str, volume: f32, bus: &str, tag: Option<&str>) -> i64 {
        if path.is_empty() || path.len() > MAX_PATH_BYTES || path.contains('\0') {
            return -(self.deny(w, function, STATUS_BAD_ARG) as i64);
        }
        let Some(volume) = Self::volume(w, volume) else {
            return -(self.deny(w, function, STATUS_BAD_ARG) as i64);
        };
        if let Some(t) = tag
            && !Self::valid_tag(t)
        {
            return -(self.deny(w, function, STATUS_BAD_ARG) as i64);
        }
        let bus = match self.bus_for(w, function, bus) {
            Ok(b) => b,
            Err(s) => return -(s as i64),
        };
        let clip = match self.resolve_clip(w, path) {
            Ok(c) => c,
            Err(s) => return -(self.deny(w, function, s) as i64),
        };
        if self.active_count(w.id) >= self.limit_for(w) {
            return -(self.deny(w, function, STATUS_LIMIT) as i64);
        }
        let mut params = PlayParams::new().volume(volume).bus(bus);
        if let Some(t) = tag {
            match self.tag_lookup(w, function, t) {
                Ok(tag) => params = params.tag(tag),
                Err(s) => return -(s as i64),
            }
        }
        let st = self.mod_state(w.id, &w.name);
        let Some(next) = st.next_local.checked_add(1) else {
            return -(self.deny(w, function, STATUS_LIMIT) as i64);
        };
        // Last check: a refused call must not use up the quota.
        if let Err(s) = self.reserve_op(w, function) {
            return -(s as i64);
        }
        if let Some(t) = tag {
            self.tag_commit(w, t);
        }
        let st = self.mod_state(w.id, &w.name);
        let local = std::mem::replace(&mut st.next_local, next);
        let handle = handle_of(w.id, local);
        self.voices.insert(handle, VoiceRec { owner_module: w.id, voice: None });
        self.queue(w, Op::Play { handle, clip, params });
        handle
    }

    /// The common shape of `stop`, `pause`, `resume`.
    pub(crate) fn control(&mut self, w: &Who, function: &'static str, handle: i64, op: Op) -> i32 {
        if let Err(s) = self.lookup(w, function, handle) {
            return s;
        }
        if let Err(s) = self.reserve_op(w, function) {
            return s;
        }
        self.queue(w, op);
        STATUS_OK
    }

    pub(super) fn stop(&mut self, w: &Who, handle: i64) -> i32 {
        self.control(w, "stop", handle, Op::Stop { handle })
    }

    pub(super) fn pause(&mut self, w: &Who, handle: i64) -> i32 {
        self.control(w, "pause", handle, Op::Pause { handle })
    }

    pub(super) fn resume(&mut self, w: &Who, handle: i64) -> i32 {
        self.control(w, "resume", handle, Op::Resume { handle })
    }

    pub(super) fn set_volume(&mut self, w: &Who, handle: i64, volume: f32) -> i32 {
        let Some(volume) = Self::volume(w, volume) else {
            return self.deny(w, "set_volume", STATUS_BAD_ARG);
        };
        self.control(w, "set_volume", handle, Op::SetVolume { handle, volume })
    }

    pub(super) fn set_pan(&mut self, w: &Who, handle: i64, pan: f32) -> i32 {
        if !pan.is_finite() {
            return self.deny(w, "set_pan", STATUS_BAD_ARG);
        }
        let pan = pan.clamp(-1.0, 1.0);
        self.control(w, "set_pan", handle, Op::SetPan { handle, pan })
    }

    pub(super) fn fade(&mut self, w: &Who, handle: i64, to: f32, secs: f32) -> i32 {
        let (Some(to), true) = (Self::volume(w, to), secs.is_finite()) else {
            return self.deny(w, "fade", STATUS_BAD_ARG);
        };
        let secs = secs.clamp(0.0, MAX_FADE_SECS);
        self.control(w, "fade", handle, Op::Fade { handle, to, secs })
    }

    pub(super) fn set_looping(&mut self, w: &Who, handle: i64, on: bool) -> i32 {
        self.control(w, "set_looping", handle, Op::SetLooping { handle, on })
    }

    pub(super) fn set_bus_volume(&mut self, w: &Who, bus: &str, volume: f32) -> i32 {
        const F: &str = "set_bus_volume";
        let Some(volume) = Self::volume(w, volume) else {
            return self.deny(w, F, STATUS_BAD_ARG);
        };
        if !w.trusted && !self.bus_volume_allowed.contains(&w.name) {
            return self.deny(w, F, STATUS_DENIED);
        }
        let bus = match self.bus_for(w, F, bus) {
            Ok(b) => b,
            Err(s) => return s,
        };
        if let Err(s) = self.reserve_op(w, F) {
            return s;
        }
        self.queue(w, Op::BusVolume { bus, volume });
        STATUS_OK
    }

    /// `set_position`: the voice's place in the world (positional audio, see `spatial.rs`); finite
    /// coordinates, clamped to +-1e6.
    pub(super) fn set_position(&mut self, w: &Who, handle: i64, x: f32, y: f32) -> i32 {
        if !x.is_finite() || !y.is_finite() {
            return self.deny(w, "set_position", STATUS_BAD_ARG);
        }
        let (x, y) = (x.clamp(-MAX_POSITION, MAX_POSITION), y.clamp(-MAX_POSITION, MAX_POSITION));
        self.control(w, "set_position", handle, Op::SetPosition { handle, x, y })
    }

    /// The bus effect functions (`effect` is `None` for `clear_bus_effect`). Same rules as
    /// `set_bus_volume` (a mod needs [`super::assets::AudioScripts::allow_mod_bus_volume`]; `master` is denied),
    /// and `notify` is denied for mods outright.
    pub(super) fn bus_effect(&mut self, w: &Who, function: &'static str, bus: &str, effect: Option<BusEffect>) -> i32 {
        if effect.is_some_and(|e| !e.is_finite()) {
            return self.deny(w, function, STATUS_BAD_ARG);
        }
        if !w.trusted && !self.bus_volume_allowed.contains(&w.name) {
            return self.deny(w, function, STATUS_DENIED);
        }
        if !w.trusted && bus == "notify" {
            return self.deny(w, function, STATUS_DENIED);
        }
        let bus = match self.bus_for(w, function, bus) {
            Ok(b) => b,
            Err(s) => return s,
        };
        if let Err(s) = self.reserve_op(w, function) {
            return s;
        }
        self.queue(w, Op::BusEffect { bus, effect: effect.map(|e| e.clamped(SCRIPT_RATE)) });
        STATUS_OK
    }

    /// The common shape of the tag functions; `volume` is `Some` for `set_tag_volume`.
    fn tag_op(&mut self, w: &Who, function: &'static str, tag: &str, volume: Option<f32>) -> i32 {
        let volume = match volume {
            Some(v) => match Self::volume(w, v) {
                Some(v) => Some(v),
                None => return self.deny(w, function, STATUS_BAD_ARG),
            },
            None => None,
        };
        if !Self::valid_tag(tag) {
            return self.deny(w, function, STATUS_BAD_ARG);
        }
        let mixer_tag = match self.tag_lookup(w, function, tag) {
            Ok(t) => t,
            Err(s) => return s,
        };
        if let Err(s) = self.reserve_op(w, function) {
            return s;
        }
        self.tag_commit(w, tag);
        let tag = mixer_tag;
        let op = match (function, volume) {
            ("stop_tag", _) => Op::StopTag(tag),
            ("pause_tag", _) => Op::PauseTag(tag),
            ("resume_tag", _) => Op::ResumeTag(tag),
            (_, v) => Op::TagVolume { tag, volume: v.unwrap_or(1.0) },
        };
        self.queue(w, op);
        STATUS_OK
    }

    pub(super) fn stop_tag(&mut self, w: &Who, tag: &str) -> i32 {
        self.tag_op(w, "stop_tag", tag, None)
    }

    pub(super) fn pause_tag(&mut self, w: &Who, tag: &str) -> i32 {
        self.tag_op(w, "pause_tag", tag, None)
    }

    pub(super) fn resume_tag(&mut self, w: &Who, tag: &str) -> i32 {
        self.tag_op(w, "resume_tag", tag, None)
    }

    pub(super) fn set_tag_volume(&mut self, w: &Who, tag: &str, volume: f32) -> i32 {
        self.tag_op(w, "set_tag_volume", tag, Some(volume))
    }

    /// Records the mixer voice of a script voice. False when the record is gone.
    pub(crate) fn bind(&mut self, handle: i64, voice: VoiceId) -> bool {
        match self.voices.get_mut(&handle) {
            Some(rec) => {
                rec.voice = Some(voice);
                self.by_voice.insert(voice, handle);
                true
            }
            None => false,
        }
    }

    #[cfg(test)]
    pub(crate) fn insert_test_voice(&mut self, handle: i64, owner_module: u32) {
        self.voices.insert(handle, VoiceRec { owner_module, voice: None });
    }

    #[cfg(test)]
    pub(crate) fn drain_test_ops(&mut self) -> Vec<Op> {
        self.ops.drain(..).map(|(_, _, op)| op).collect()
    }

    /// The mixer reported `voice` finished: frees the slot and returns `(owner module, handle)`
    /// when it was a script voice.
    pub(super) fn finish(&mut self, voice: VoiceId) -> Option<(u32, i64)> {
        let handle = self.by_voice.remove(&voice)?;
        let rec = self.voices.remove(&handle)?;
        Some((rec.owner_module, handle))
    }

    /// [`finish`](Self::finish) for several voices, in order.
    pub(super) fn finish_all(&mut self, voices: &[VoiceId]) -> Vec<(u32, i64)> {
        voices.iter().filter_map(|&v| self.finish(v)).collect()
    }

    /// Forgets everything of module `m`: its state, voice records, queued ops. Returns its
    /// started mixer voices for the caller to stop. With `keep_counter` (a reload in place, the
    /// module id stays) the handle counter survives, so a handle is never reused.
    pub(super) fn drop_module(&mut self, m: u32, keep_counter: bool) -> Vec<VoiceId> {
        let old = self.mods.remove(&m);
        self.ops.retain(|(om, _, _)| *om != m);
        let dead: Vec<i64> = self.voices.iter().filter(|(_, rec)| rec.owner_module == m).map(|(&h, _)| h).collect();
        let mut stopped = Vec::new();
        for h in dead {
            if let Some(rec) = self.voices.remove(&h)
                && let Some(v) = rec.voice
            {
                self.by_voice.remove(&v);
                stopped.push(v);
            }
        }
        if keep_counter && let Some(old) = old {
            let mut st = ModState::new(&old.name);
            st.next_local = old.next_local;
            self.mods.insert(m, st);
        }
        stopped
    }
}
