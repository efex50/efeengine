//! Script and mod access to audio (step A.7): the `audio` host namespace, the `audio.finished`
//! script event, and per-module voice ownership and limits.
//!
//! # Why a queue
//!
//! Scripts run in parallel lanes without access to engine resources; [`Audio`] and [`Clips`] live
//! on the main thread. Host functions validate arguments, policy and ownership against
//! [`AudioScripts`] synchronously and queue operations; [`pump`] (a `PostUpdate` system added by
//! [`AudioPlugin`](crate::AudioPlugin)) applies them on the main thread in `(module, call order)`
//! order, so the result does not depend on how the lanes were scheduled. A control operation on a
//! voice that another module is about to start in the same frame (a trusted script controlling a
//! mod's voice) is applied after the rest of the queue.
//!
//! # Functions
//!
//! Functions that create a voice return its handle (`> 0`) or `-status`; all others return a
//! status (`i32`, `0` is ok).
//!
//! | function | result |
//! |---|---|
//! | `play(path: str, volume: f32, bus: str)` | `i64` voice |
//! | `play_tagged(path: str, volume: f32, bus: str, tag: str)` | `i64` voice |
//! | `stop(voice)`, `pause(voice)`, `resume(voice)` | status |
//! | `set_volume(voice, volume: f32)`, `set_pan(voice, pan: f32)` | status |
//! | `fade(voice, to: f32, secs: f32)`, `set_looping(voice, on: bool)` | status |
//! | `set_bus_volume(bus: str, volume: f32)` | status |
//! | `set_bus_lowpass(bus: str, cutoff: f32, q: f32, mix: f32)` | status |
//! | `set_bus_reverb(bus: str, room: f32, damping: f32, mix: f32)` | status |
//! | `clear_bus_effect(bus: str)` | status |
//! | `set_position(voice, x: f32, y: f32)` | status |
//! | `set_position_3d(voice, x: f32, y: f32, z: f32)` | status |
//! | `stop_tag(tag)`, `pause_tag(tag)`, `resume_tag(tag)`, `set_tag_volume(tag, volume: f32)` | status |
//!
//! (The VM has no overloads, so the tagged `play` is its own function.)
//!
//! # Status codes
//!
//! * [`STATUS_OK`] (0).
//! * [`STATUS_BAD_HANDLE`] (1): the voice is unknown, finished, or not the caller's. A mod never
//!   learns whether another module's handle exists: a foreign handle is `BAD_HANDLE` for it.
//! * [`STATUS_NOT_FOUND`] (2): the path is not an asset the caller may use.
//! * [`STATUS_LIMIT`] (3): the voice limit, the tag limit, or the per-frame operation cap.
//! * [`STATUS_DENIED`] (4): policy: a bus a mod may not use, a bus volume a mod may not set,
//!   `notify` without permission.
//! * [`STATUS_BAD_ARG`] (5): empty or too long path or tag, NaN or infinite number, an unknown
//!   bus name for a mod.
//! * [`STATUS_BAD_CLIP`] (6): the asset is not decodable audio.
//!
//! # Handles
//!
//! `((module_id + 1) << 32) | local`, with `local` strictly increasing per module and never reused.
//! A voice slot is reserved when `play` is called (the record exists at once) and counted until the
//! mixer reports the voice finished, so a stop frees the slot one frame later.
//!
//! # Ownership and limits
//!
//! * A **mod** controls only its own voices, has at most
//!   [`AudioScripts::set_mod_voice_limit`] active voices (default 8; per name with
//!   [`set_mod_voice_limit_for`](AudioScripts::set_mod_voice_limit_for)), at most 256 queued
//!   operations per frame, and at most 8 distinct tags. Its volumes are clamped to `0..=1`.
//! * A **game script** (a module that is not a mod) may control any script voice, has no limits,
//!   and may set volumes up to `4`.
//! * Positions are clamped to `-1e6..=1e6`.
//! * Pan is clamped to `-1..=1`, fade seconds to `0..=60`. Non-finite numbers are `BAD_ARG`.
//!
//! # Buses
//!
//! Names: `master`, `music`, `sfx`, `voice`, `ui`, `notify`. A mod may play on `music`, `sfx`,
//! `voice`, `ui`; `notify` (audible in the background) only after
//! [`AudioScripts::allow_mod_notify`]; `master` is `DENIED`; any other name is `BAD_ARG`.
//! A game script may use any name (`Bus::new(name)`, so game-defined buses work).
//! `set_bus_volume` is `DENIED` for mods unless [`AudioScripts::allow_mod_bus_volume`], and always
//! for `master`; game scripts may always use it.
//!
//! # Bus effects
//!
//! `set_bus_lowpass`, `set_bus_reverb` and `clear_bus_effect` drive the per-bus effect slot
//! (`effects.rs`). Calling a setter again with the same kind glides the parameters (no click, no
//! new allocation), so a script may call it every frame; another kind replaces the effect with a
//! crossfade. The rules are those of `set_bus_volume`: a mod needs
//! [`AudioScripts::allow_mod_bus_volume`] (else `DENIED`), `master` is `DENIED`, `notify` is `DENIED`
//! for mods (even with `allow_mod_notify`), an unknown bus name is `BAD_ARG`; game scripts may use
//! any bus, master included. A non-finite number is `BAD_ARG`; cutoff (20..20000 Hz), q (0.1..20),
//! mix, room and damping (0..1) are clamped. Each call counts toward the 256 operations per frame.
//!
//! # Positional audio
//!
//! `set_position(voice, x, y)` makes the caller's own voice positional (world units, clamped to
//! +-1e6, non-finite is `BAD_ARG`): the game's listener (`AudioListener` entity, else the active 2D
//! camera) and distance model (`Audio::set_default_spatial`) turn it into a ramped pan and gain that
//! stack on `set_volume` / `set_pan`. Call it again to move the voice. A foreign or finished handle
//! is `BAD_HANDLE` for a mod (a trusted script may position any script voice); one operation of the
//! per-frame quota. Mods cannot change the distance model.
//!
//! # Tags
//!
//! For a mod the tag `x` becomes the mixer tag `mod:<module name>:x`, so `stop_tag` and friends
//! only reach the mod's own voices and two mods may use the same word. A game script's tag is the
//! plain `x`. The mixer never releases a tag entry once `set_tag_volume` created it (its table
//! holds [`MAX_TAGS`](crate::mixer::MAX_TAGS) tags for the whole game), hence the limit of 8
//! distinct tags per mod.
//!
//! # Assets and paths
//!
//! * A mod's `*.ogg` / `*.opus` package assets are checked when the mod loads (an undecodable file
//!   refuses the mod) and registered with [`Clips`]; `play` paths are the asset paths as the
//!   package lists them (relative to `assets/`, for example `"coin.ogg"`). Small clips (decoded
//!   size known and at most 2 MiB; at most 32 MiB per mod in total) are `Preload`ed, the rest
//!   streamed.
//! * Assets the game registers with [`AudioScripts::add_asset`] are available to everybody, after
//!   the mod's own assets. They are registered with `Clips` lazily by the pump, once per path.
//! * A game script may also read native files by path (not on wasm); they are cached by path
//!   in a registry of their own that mods never consult (a mod asking for such a path gets
//!   `NOT_FOUND`). A mod never touches the file system.
//! * An unknown path is `NOT_FOUND` at once; bytes that turn out not to decode make `play`
//!   return `BAD_CLIP` from then on (the first failure is only logged by the pump and frees the
//!   voice slot).
//!
//! # Events
//!
//! `audio.finished` (struct `AudioFinished { voice: i64 }`) is sent to the module that started the
//! voice (targeted delivery, readable next frame). It follows the mixer's `Finished`, so it fires
//! when the clip ends, when the script stops the voice, after a fade-out, and when the voice is
//! stolen. The event is host-only: a script that
//! sends `audio.finished` itself with `engine.events.send` traps. A voice that disappears because its module was unloaded sends nothing.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use efeengine_core::ecs::Resources;
use efeengine_core::efemod::Manifest;
use efeengine_core::efevm::{ApiType as T, Caller, EventDesc, FieldDesc, HostFn, HostOk, Prim, StructDesc, Trap};
use efeengine_core::mods::AssetHandler;
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId, ScriptHost};

use crate::audio::Audio;
use crate::clip::{ClipMode, Clips};
use crate::decode::{ClipInfo, builtin_decoders};
use crate::effects::{BusEffect, LowPass, Reverb};
use crate::types::{AudioEvent, Bus, ClipHandle, PlayParams, Tag, VoiceId};

/// Namespace of the host functions and the `audio.finished` event.
pub const NS: &str = "audio";
/// Owner of the namespace in the API index.
pub const OWNER: &str = "efeengine-audio";
/// Name of the event struct (payload of `audio.finished`).
pub const FINISHED_STRUCT: &str = "AudioFinished";

const FINISHED_SIZE: usize = 8;
const DEFAULT_MOD_VOICE_LIMIT: usize = 8;
const MAX_VIOLATIONS: usize = 64;
const MAX_OPS_PER_FRAME: usize = 256;
const MAX_QUEUED_OPS: usize = 16_384;
const MAX_MOD_TAGS: usize = 8;
const MAX_PATH_BYTES: usize = 256;
const MAX_TAG_BYTES: usize = 64;
/// Largest clip a game script may load from a native path.
#[cfg(not(target_arch = "wasm32"))]
const MAX_NATIVE_CLIP_BYTES: u64 = 256 << 20;
const MOD_MAX_VOLUME: f32 = 1.0;
const TRUSTED_MAX_VOLUME: f32 = 4.0;
const MAX_FADE_SECS: f32 = 60.0;
pub(crate) const MAX_POSITION: f32 = 1_000_000.0;
/// Rate the script effect parameters are clamped for in the queue (the mixer clamps again at its own).
const SCRIPT_RATE: u32 = 48_000;
const PRELOAD_CLIP_BYTES: u64 = 2 * 1024 * 1024;
const PRELOAD_MOD_BYTES: u64 = 32 * 1024 * 1024;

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

/// What registering an asset with [`Clips`] gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Ready(ClipHandle),
    Failed,
}

/// The clip of a queued `play`: already registered, or a path in the shared asset caches that the
/// pump registers first.
#[derive(Clone, Debug)]
pub(crate) enum ClipRef {
    Ready(ClipHandle),
    /// A game asset ([`AudioScripts::add_asset`]) the pump registers first.
    Shared(String),
    /// A native file a trusted script read; the pump registers it first.
    Native(String),
}

#[derive(Clone, Debug)]
struct VoiceRec {
    owner_module: u32,
    /// Set when the pump has started the voice.
    voice: Option<VoiceId>,
}

struct ModState {
    name: String,
    next_local: u32,
    /// The mod's tags as the script wrote them (at most [`MAX_MOD_TAGS`]).
    tags: HashSet<String>,
    preloaded_bytes: u64,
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
    mods: HashMap<u32, ModState>,
    voices: HashMap<i64, VoiceRec>,
    by_voice: HashMap<VoiceId, i64>,
    /// Game assets ([`AudioScripts::add_asset`]).
    assets: HashMap<String, Arc<[u8]>>,
    /// Native files a trusted script read, by path.
    native: HashMap<String, Arc<[u8]>>,
    /// Registrations of game assets, by path (never of native files: mods may use these).
    shared_clips: HashMap<String, Slot>,
    /// Registrations of native files, by path; only trusted scripts consult them.
    native_clips: HashMap<String, Slot>,
    /// Clips of replaced game assets, removed from `Clips` by the next pump.
    stale_clips: Vec<ClipHandle>,
    /// Operations mods queued since the last pump.
    mod_ops_total: usize,
    /// Registrations of mod package assets, by `(module id, path)`.
    mod_clips: HashMap<(u32, String), Slot>,
    ops: Vec<(u32, u64, Op)>,
    ops_this_frame: HashMap<u32, usize>,
    seq: u64,
    mod_voice_limit: usize,
    mod_voice_limits: HashMap<String, usize>,
    notify_allowed: HashSet<String>,
    bus_volume_allowed: HashSet<String>,
    violations: Vec<Violation>,
    pending_logs: Vec<String>,
}

impl Inner {
    fn new() -> Self {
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

fn handle_of(module: u32, local: u32) -> i64 {
    (((module as u64 + 1) << 32) | local as u64) as i64
}

fn split_handle(handle: i64) -> Option<(u32, u32)> {
    if handle <= 0 {
        return None;
    }
    let hi = (handle as u64) >> 32;
    let lo = handle as u64 as u32;
    if hi == 0 || lo == 0 { None } else { Some((hi as u32 - 1, lo)) }
}

/// Probes and prepares `bytes` with the built-in decoders.
fn probe_clip(bytes: &Arc<[u8]>) -> Result<ClipInfo, String> {
    let decoders = builtin_decoders();
    let decoder = decoders
        .iter()
        .find(|d| d.probe(bytes))
        .ok_or_else(|| "unknown audio format (only Ogg Opus and Ogg Vorbis are supported)".to_string())?;
    let prepared = decoder.prepare(bytes.clone()).map_err(|e| e.to_string())?;
    Ok(prepared.info())
}

/// The size of the clip decoded to f32, when the decoder knows the length.
fn decoded_bytes(info: &ClipInfo) -> Option<u64> {
    info.len_frames.map(|n| n.saturating_mul(u64::from(info.channels)).saturating_mul(4))
}

impl Inner {
    fn mod_state(&mut self, id: u32, name: &str) -> &mut ModState {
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

    fn active_count(&self, module: u32) -> usize {
        self.voices.values().filter(|v| v.owner_module == module).count()
    }

    /// Start of a frame's counting (the pump calls it): the per-frame quotas reset.
    fn begin_frame(&mut self) {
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
    fn resolve_clip(&mut self, w: &Who, path: &str) -> Result<ClipRef, i32> {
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

    fn play(&mut self, w: &Who, function: &'static str, path: &str, volume: f32, bus: &str, tag: Option<&str>) -> i64 {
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

    fn stop(&mut self, w: &Who, handle: i64) -> i32 {
        self.control(w, "stop", handle, Op::Stop { handle })
    }

    fn pause(&mut self, w: &Who, handle: i64) -> i32 {
        self.control(w, "pause", handle, Op::Pause { handle })
    }

    fn resume(&mut self, w: &Who, handle: i64) -> i32 {
        self.control(w, "resume", handle, Op::Resume { handle })
    }

    fn set_volume(&mut self, w: &Who, handle: i64, volume: f32) -> i32 {
        let Some(volume) = Self::volume(w, volume) else {
            return self.deny(w, "set_volume", STATUS_BAD_ARG);
        };
        self.control(w, "set_volume", handle, Op::SetVolume { handle, volume })
    }

    fn set_pan(&mut self, w: &Who, handle: i64, pan: f32) -> i32 {
        if !pan.is_finite() {
            return self.deny(w, "set_pan", STATUS_BAD_ARG);
        }
        let pan = pan.clamp(-1.0, 1.0);
        self.control(w, "set_pan", handle, Op::SetPan { handle, pan })
    }

    fn fade(&mut self, w: &Who, handle: i64, to: f32, secs: f32) -> i32 {
        let (Some(to), true) = (Self::volume(w, to), secs.is_finite()) else {
            return self.deny(w, "fade", STATUS_BAD_ARG);
        };
        let secs = secs.clamp(0.0, MAX_FADE_SECS);
        self.control(w, "fade", handle, Op::Fade { handle, to, secs })
    }

    fn set_looping(&mut self, w: &Who, handle: i64, on: bool) -> i32 {
        self.control(w, "set_looping", handle, Op::SetLooping { handle, on })
    }

    fn set_bus_volume(&mut self, w: &Who, bus: &str, volume: f32) -> i32 {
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
    fn set_position(&mut self, w: &Who, handle: i64, x: f32, y: f32) -> i32 {
        if !x.is_finite() || !y.is_finite() {
            return self.deny(w, "set_position", STATUS_BAD_ARG);
        }
        let (x, y) = (x.clamp(-MAX_POSITION, MAX_POSITION), y.clamp(-MAX_POSITION, MAX_POSITION));
        self.control(w, "set_position", handle, Op::SetPosition { handle, x, y })
    }

    /// The bus effect functions (`effect` is `None` for `clear_bus_effect`). Same rules as
    /// `set_bus_volume` (a mod needs [`AudioScripts::allow_mod_bus_volume`]; `master` is denied),
    /// and `notify` is denied for mods outright.
    fn bus_effect(&mut self, w: &Who, function: &'static str, bus: &str, effect: Option<BusEffect>) -> i32 {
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

    fn stop_tag(&mut self, w: &Who, tag: &str) -> i32 {
        self.tag_op(w, "stop_tag", tag, None)
    }

    fn pause_tag(&mut self, w: &Who, tag: &str) -> i32 {
        self.tag_op(w, "pause_tag", tag, None)
    }

    fn resume_tag(&mut self, w: &Who, tag: &str) -> i32 {
        self.tag_op(w, "resume_tag", tag, None)
    }

    fn set_tag_volume(&mut self, w: &Who, tag: &str, volume: f32) -> i32 {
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
    fn finish(&mut self, voice: VoiceId) -> Option<(u32, i64)> {
        let handle = self.by_voice.remove(&voice)?;
        let rec = self.voices.remove(&handle)?;
        Some((rec.owner_module, handle))
    }

    /// [`finish`](Self::finish) for several voices, in order.
    fn finish_all(&mut self, voices: &[VoiceId]) -> Vec<(u32, i64)> {
        voices.iter().filter_map(|&v| self.finish(v)).collect()
    }

    /// Forgets everything of module `m`: its state, voice records, queued ops. Returns its
    /// started mixer voices for the caller to stop. With `keep_counter` (a reload in place, the
    /// module id stays) the handle counter survives, so a handle is never reused.
    fn drop_module(&mut self, m: u32, keep_counter: bool) -> Vec<VoiceId> {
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

/// Resource configuring and tracking script and mod audio access.
///
/// Cheap to clone (`Arc<Mutex<_>>`); inserted into the engine by [`AudioPlugin`](crate::AudioPlugin)
/// when the API registration is still open.
#[derive(Clone)]
pub struct AudioScripts {
    pub(crate) shared: Arc<Mutex<Inner>>,
}

const _: fn() = || {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<AudioScripts>();
};

impl Default for AudioScripts {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioScripts {
    pub fn new() -> Self {
        Self { shared: Arc::new(Mutex::new(Inner::new())) }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers named Ogg Opus / Vorbis bytes so scripts and mods can play them with
    /// `audio.play(path, ..)` on native and web. The clip is registered with [`Clips`] on the first
    /// pump that needs it. Replacing a path makes the next `play` register the new bytes.
    pub fn add_asset(&self, path: impl Into<String>, bytes: impl Into<Arc<[u8]>>) {
        let path = path.into();
        let mut g = self.lock();
        if let Some(Slot::Ready(h)) = g.shared_clips.remove(&path) {
            g.stale_clips.push(h);
        }
        g.assets.insert(path, bytes.into());
    }

    /// Sets the maximum number of simultaneously active voices per mod (default `8`).
    pub fn set_mod_voice_limit(&self, limit: usize) {
        self.lock().mod_voice_limit = limit;
    }

    /// Overrides the active voice limit for one mod, by module name.
    pub fn set_mod_voice_limit_for(&self, module: &str, limit: usize) {
        self.lock().mod_voice_limits.insert(module.to_string(), limit);
    }

    /// Lets (or stops letting) the mod `module` play on the `notify` bus, which stays audible in
    /// the background. Off by default.
    pub fn allow_mod_notify(&self, module: &str, allowed: bool) {
        let mut g = self.lock();
        if allowed {
            g.notify_allowed.insert(module.to_string());
        } else {
            g.notify_allowed.remove(module);
        }
    }

    /// Lets (or stops letting) the mod `module` call `audio.set_bus_volume` (never for `master`).
    /// Off by default.
    pub fn allow_mod_bus_volume(&self, module: &str, allowed: bool) {
        let mut g = self.lock();
        if allowed {
            g.bus_volume_allowed.insert(module.to_string());
        } else {
            g.bus_volume_allowed.remove(module);
        }
    }

    /// Script voices of the module named `module` that have not finished (slots in use).
    pub fn active_voices_of(&self, module: &str) -> usize {
        let g = self.lock();
        g.mods.iter().filter(|(_, st)| st.name == module).map(|(id, _)| g.active_count(*id)).sum()
    }

    /// The mixer voice behind a script handle: `None` for an unknown or finished handle, or before
    /// the pump has started it.
    pub fn voice_of(&self, handle: i64) -> Option<VoiceId> {
        self.lock().voices.get(&handle).and_then(|v| v.voice)
    }

    /// Recent violations recorded for diagnostics and tests (up to 64, oldest first).
    pub fn violations(&self) -> Vec<Violation> {
        self.lock().violations.clone()
    }

    pub fn clear_violations(&self) {
        self.lock().violations.clear();
    }
}

struct AudioAssetHandler {
    shared: Arc<Mutex<Inner>>,
}

impl AssetHandler for AudioAssetHandler {
    fn matches(&self, path: &str) -> bool {
        let p = path.to_ascii_lowercase();
        p.ends_with(".ogg") || p.ends_with(".opus")
    }

    fn check(&mut self, _m: &Manifest, path: &str, bytes: &[u8]) -> Result<(), String> {
        let bytes: Arc<[u8]> = Arc::from(bytes);
        probe_clip(&bytes).map(|_| ()).map_err(|e| format!("{path} is not a usable Ogg Opus or Vorbis clip: {e}"))
    }

    fn commit(&mut self, id: ModuleId, m: &Manifest, path: &str, bytes: &[u8], res: &mut Resources) {
        let Some(clips) = res.get_mut::<Clips>() else {
            global_warn(&format!("[audio] asset {path} of `{}` not registered: no Clips resource", m.id));
            return;
        };
        let bytes: Arc<[u8]> = Arc::from(bytes);
        let mut g = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let used = g.mod_state(id.0, &m.id).preloaded_bytes;
        let (slot, preloaded) = register_clip(clips, &bytes, Some(used));
        if preloaded > 0 {
            g.mod_state(id.0, &m.id).preloaded_bytes += preloaded;
        }
        if slot == Slot::Failed {
            global_warn(&format!("[audio] asset {path} of `{}` could not be registered", m.id));
        }
        g.mod_clips.insert((id.0, path.to_string()), slot);
    }

    fn unload(&mut self, id: ModuleId, res: &mut Resources) {
        let (handles, voices) = {
            let mut g = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<(u32, String)> = g.mod_clips.keys().filter(|(m, _)| *m == id.0).cloned().collect();
            let handles: Vec<ClipHandle> = keys
                .iter()
                .filter_map(|k| match g.mod_clips.remove(k) {
                    Some(Slot::Ready(h)) => Some(h),
                    _ => None,
                })
                .collect();
            // A reload in place keeps the module id: start clean, never control the old voices.
            (handles, g.drop_module(id.0, true))
        };
        if let Some(clips) = res.get_mut::<Clips>() {
            for h in handles {
                clips.remove(h);
            }
        }
        if let Some(audio) = res.get::<Audio>() {
            for v in voices {
                audio.stop(v);
            }
        }
    }
}

/// Registers `bytes` with `clips`: `Preload` when the decoded size is known and at most 2 MiB (and,
/// with `mod_used`, the mod's preloaded total stays within 32 MiB), else `Stream`. Returns the slot
/// and the bytes preloaded.
fn register_clip(clips: &mut Clips, bytes: &Arc<[u8]>, mod_used: Option<u64>) -> (Slot, u64) {
    let size = match probe_clip(bytes) {
        Ok(info) => decoded_bytes(&info),
        Err(_) => return (Slot::Failed, 0),
    };
    let preload = size.filter(|&b| b <= PRELOAD_CLIP_BYTES && mod_used.is_none_or(|used| used.saturating_add(b) <= PRELOAD_MOD_BYTES));
    let mode = if preload.is_some() { ClipMode::Preload } else { ClipMode::Stream };
    match clips.add_bytes_with(bytes.clone(), mode) {
        Ok(h) => (Slot::Ready(h), preload.unwrap_or(0)),
        Err(_) => (Slot::Failed, 0),
    }
}

fn who(c: &mut Caller<'_, ScriptHost>) -> Result<Who, Trap> {
    let h = c.host();
    let id = h.current_module().ok_or_else(|| Trap::Host("audio: called outside a module".into()))?;
    let name = h.module_name(id).unwrap_or("?").to_string();
    Ok(Who { id: id.0, name, trusted: !h.is_mod(id) })
}

#[cfg(test)]
impl AudioScripts {
    pub(crate) fn bind_test_voice(&self, handle: i64, voice: VoiceId) {
        assert!(self.lock().bind(handle, voice));
    }
}

pub(crate) fn run<R>(c: &mut Caller<'_, ScriptHost>, shared: &Arc<Mutex<Inner>>, f: impl FnOnce(&mut Inner, &Who) -> R) -> Result<R, Trap> {
    let w = who(c)?;
    let (res, logs) = {
        let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
        let res = f(&mut g, &w);
        (res, std::mem::take(&mut g.pending_logs))
    };
    for line in logs {
        c.host().log(LogLevel::Warn, line);
    }
    Ok(res)
}

/// Registers the `audio` namespace, the `audio.finished` event, the host functions and the mod
/// `.ogg` / `.opus` asset handler, and inserts [`AudioScripts`] as an engine resource.
pub(crate) fn register(engine: &mut Engine) -> Option<AudioScripts> {
    if !engine.api_open() {
        global_warn("[audio] scripting API not registered: API registration is closed (add AudioPlugin before the game loop starts)");
        return None;
    }
    match register_all(engine) {
        Ok(scripts) => {
            engine.add_asset_handler(AudioAssetHandler { shared: scripts.shared.clone() });
            // A script must not forge `audio.finished` (it carries other modules' handles).
            engine.scripting_mut().set_host_only_event("audio.finished");
            engine.insert_resource(scripts.clone());
            Some(scripts)
        }
        Err(e) => {
            global_warn(&format!("[audio] scripting API not registered: {e}"));
            None
        }
    }
}

fn register_all(engine: &mut Engine) -> Result<AudioScripts, String> {
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let shared = Arc::new(Mutex::new(Inner::new()));

    map_err(engine.define_namespace(
        NS,
        1,
        OWNER,
        "Sound for scripts and mods. `play` and `play_tagged` return a positive `i64` voice handle or a negative status; every other function returns a status: 0 ok, 1 bad handle (unknown, finished or not yours), 2 path not found, 3 limit (voices, tags, or calls per frame), 4 denied by policy (bus, bus volume, notify), 5 bad argument, 6 not decodable audio. `set_position` and `set_position_3d` place a voice for 2D/3D positional audio; `set_bus_lowpass`, `set_bus_reverb` and `clear_bus_effect` drive a bus effect (same permission as bus volume). A mod controls only its own voices and tags; buses are master, music, sfx, voice, ui, notify. `audio.finished` (payload AudioFinished) is sent to the module that started a voice when it ends for any reason, including stop.",
    ))?;

    engine
        .register_struct(
            StructDesc::new(FINISHED_STRUCT, FINISHED_SIZE as u32, 8)
                .doc("Payload of audio.finished: a script voice ended.")
                .field(FieldDesc::new("voice", 0, Prim::I64, 1).with_doc("The voice handle returned by audio.play.")),
        )
        .map_err(|e| e.to_string())?;

    map_err(
        engine.register_event(
            EventDesc::new(NS, "finished")
                .payload(FINISHED_STRUCT)
                .doc("Sent to the module that started a voice when it ends (end of clip, stop, fade-out, stolen)."),
        ),
    )?;

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    // play(path, volume, bus) -> voice
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "play")
            .doc("Play the Ogg Opus/Vorbis asset `path` once at `volume` (mods 0..1, clamped) on `bus` (master, music, sfx, voice, ui, notify). Returns a positive voice handle or a negative status (-2 not found, -3 limit, -4 denied bus, -5 bad argument, -6 not decodable).")
            .param("path", T::Str)
            .param("volume", T::F32)
            .param("bus", T::Str)
            .result("voice", T::I64),
        move |c, a, r| {
            let path = c.read_str(a.str(0)?)?;
            let volume = a.f32(1)?;
            let bus = c.read_str(a.str(2)?)?;
            let h = run(c, &s, |g, w| g.play(w, "play", &path, volume, &bus, None))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );

    // play_tagged(path, volume, bus, tag) -> voice
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "play_tagged")
            .doc("Like play, with a tag the voice can be controlled by (stop_tag, pause_tag, resume_tag, set_tag_volume). A mod's tags are private to it, at most 8 distinct ones.")
            .param("path", T::Str)
            .param("volume", T::F32)
            .param("bus", T::Str)
            .param("tag", T::Str)
            .result("voice", T::I64),
        move |c, a, r| {
            let path = c.read_str(a.str(0)?)?;
            let volume = a.f32(1)?;
            let bus = c.read_str(a.str(2)?)?;
            let tag = c.read_str(a.str(3)?)?;
            let h = run(c, &s, |g, w| {
                g.play(w, "play_tagged", &path, volume, &bus, Some(&tag))
            })?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );

    macro_rules! voice_fn {
        ($name:literal, $doc:literal, $method:ident) => {{
            let s = shared.clone();
            reg!(HostFn::new(NS, $name).doc($doc).param("voice", T::I64).result("status", T::I32), move |c, a, r| {
                let h = a.i64(0)?;
                let st = run(c, &s, |g, w| g.$method(w, h))?;
                r.set_i32(0, st)?;
                Ok(HostOk::Continue)
            });
        }};
    }
    voice_fn!("stop", "Stop `voice`. `audio.finished` follows. Returns a status code.", stop);
    voice_fn!("pause", "Pause `voice`. Returns a status code.", pause);
    voice_fn!("resume", "Resume a paused `voice`. Returns a status code.", resume);

    macro_rules! voice_f32_fn {
        ($name:literal, $doc:literal, $arg:literal, $method:ident) => {{
            let s = shared.clone();
            reg!(HostFn::new(NS, $name).doc($doc).param("voice", T::I64).param($arg, T::F32).result("status", T::I32), move |c, a, r| {
                let (h, x) = (a.i64(0)?, a.f32(1)?);
                let st = run(c, &s, |g, w| g.$method(w, h, x))?;
                r.set_i32(0, st)?;
                Ok(HostOk::Continue)
            });
        }};
    }
    voice_f32_fn!(
        "set_volume",
        "Set the volume of `voice` (mods 0..1, clamped; non-finite is a bad argument). Returns a status code.",
        "volume",
        set_volume
    );
    voice_f32_fn!("set_pan", "Set the pan of `voice`, -1 (left) to 1 (right), clamped. Returns a status code.", "pan", set_pan);

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "fade")
            .doc("Fade `voice` to volume `to` over `secs` seconds (0..60, clamped). To fade out, fade to 0 and then stop. Returns a status code.")
            .param("voice", T::I64)
            .param("to", T::F32)
            .param("secs", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let (h, to, secs) = (a.i64(0)?, a.f32(1)?, a.f32(2)?);
            let st = run(c, &s, |g, w| g.fade(w, h, to, secs))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_looping")
            .doc("Turn looping of `voice` on or off. Returns a status code.")
            .param("voice", T::I64)
            .param("on", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let (h, on) = (a.i64(0)?, a.bool(1)?);
            let st = run(c, &s, |g, w| g.set_looping(w, h, on))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_bus_volume")
            .doc("Set the volume of `bus`. Mods are denied unless the game allowed it, and never for master. Returns a status code.")
            .param("bus", T::Str)
            .param("volume", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let bus = c.read_str(a.str(0)?)?;
            let volume = a.f32(1)?;
            let st = run(c, &s, |g, w| g.set_bus_volume(w, &bus, volume))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_position")
            .doc("Place `voice` at world position (x, y) for positional audio: its pan and gain follow the listener (the entity with AudioListener, else the 2D camera). Call it again to move the voice. Returns a status code.")
            .param("voice", T::I64)
            .param("x", T::F32)
            .param("y", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let (h, x, y) = (a.i64(0)?, a.f32(1)?, a.f32(2)?);
            let st = run(c, &s, |g, w| g.set_position(w, h, x, y))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_bus_lowpass")
            .doc("Put a low-pass filter on `bus`: cutoff in Hz (20..20000), q (0.1..20, 0.707 is flat), mix (0..1, 1 fully filtered). Calling it again glides to the new values. Mods need the game's bus permission and are denied on master and notify. Returns a status code.")
            .param("bus", T::Str)
            .param("cutoff", T::F32)
            .param("q", T::F32)
            .param("mix", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let bus = c.read_str(a.str(0)?)?;
            let (cutoff_hz, q, mix) = (a.f32(1)?, a.f32(2)?, a.f32(3)?);
            let fx = BusEffect::LowPass(LowPass { cutoff_hz, q, mix });
            let st = run(c, &s, |g, w| g.bus_effect(w, "set_bus_lowpass", &bus, Some(fx)))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_bus_reverb")
            .doc("Put a reverb on `bus`: room (0..1), damping (0..1), mix (0..1). Calling it again glides to the new values. Mods need the game's bus permission and are denied on master and notify. Returns a status code.")
            .param("bus", T::Str)
            .param("room", T::F32)
            .param("damping", T::F32)
            .param("mix", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let bus = c.read_str(a.str(0)?)?;
            let (room_size, damping, mix) = (a.f32(1)?, a.f32(2)?, a.f32(3)?);
            let fx = BusEffect::Reverb(Reverb { room_size, damping, mix });
            let st = run(c, &s, |g, w| g.bus_effect(w, "set_bus_reverb", &bus, Some(fx)))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "clear_bus_effect")
            .doc("Remove the effect of `bus` (it fades out). Same permissions as set_bus_lowpass. Returns a status code.")
            .param("bus", T::Str)
            .result("status", T::I32),
        move |c, a, r| {
            let bus = c.read_str(a.str(0)?)?;
            let st = run(c, &s, |g, w| g.bus_effect(w, "clear_bus_effect", &bus, None))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    macro_rules! tag_fn {
        ($name:literal, $doc:literal, $method:ident) => {{
            let s = shared.clone();
            reg!(HostFn::new(NS, $name).doc($doc).param("tag", T::Str).result("status", T::I32), move |c, a, r| {
                let tag = c.read_str(a.str(0)?)?;
                let st = run(c, &s, |g, w| g.$method(w, &tag))?;
                r.set_i32(0, st)?;
                Ok(HostOk::Continue)
            });
        }};
    }
    tag_fn!("stop_tag", "Stop every voice of the caller's `tag`. Returns a status code.", stop_tag);
    tag_fn!("pause_tag", "Pause every voice of the caller's `tag`. Returns a status code.", pause_tag);
    tag_fn!("resume_tag", "Resume every paused voice of the caller's `tag`. Returns a status code.", resume_tag);

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_tag_volume")
            .doc("Scale every voice of the caller's `tag` by `volume` (mods 0..1, clamped). Returns a status code.")
            .param("tag", T::Str)
            .param("volume", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let tag = c.read_str(a.str(0)?)?;
            let volume = a.f32(1)?;
            let st = run(c, &s, |g, w| g.set_tag_volume(w, &tag, volume))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(AudioScripts { shared })
}

/// The mixer voice of `handle`, `Err(true)` when the record exists but the voice is not started
/// yet (its `play` comes later in the queue), `Err(false)` when the record is gone.
fn bound_voice(scripts: &AudioScripts, handle: i64) -> Result<VoiceId, bool> {
    let g = scripts.lock();
    match g.voices.get(&handle) {
        Some(rec) => rec.voice.ok_or(true),
        None => Err(false),
    }
}

/// Applies one queued operation. Returns false when it must wait (see [`bound_voice`]).
pub(crate) fn apply(scripts: &AudioScripts, audio: &Audio, op: &Op) -> bool {
    if let Some(handle) = op.control_handle() {
        let voice = match bound_voice(scripts, handle) {
            Ok(v) => v,
            Err(wait) => return !wait,
        };
        match *op {
            Op::Stop { .. } => audio.stop(voice),
            Op::Pause { .. } => audio.pause(voice),
            Op::Resume { .. } => audio.resume(voice),
            Op::SetVolume { volume, .. } => audio.set_volume(voice, volume),
            Op::SetPan { pan, .. } => audio.set_pan(voice, pan),
            Op::Fade { to, secs, .. } => audio.fade_to(voice, to, secs),
            Op::SetLooping { on, .. } => audio.set_looping(voice, on),
            Op::SetPosition { x, y, .. } => audio.set_voice_position(voice, Vec2::new(x, y)),
            Op::SetPosition3D { x, y, z, .. } => audio.set_voice_position_3d(voice, Vec3::new(x, y, z)),
            _ => {}
        }
        return true;
    }
    match op {
        Op::Play { handle, clip, params } => {
            let clip = match clip {
                ClipRef::Ready(h) => Some(*h),
                ClipRef::Shared(path) => match scripts.lock().shared_clips.get(path) {
                    Some(Slot::Ready(h)) => Some(*h),
                    _ => None,
                },
                ClipRef::Native(path) => match scripts.lock().native_clips.get(path) {
                    Some(Slot::Ready(h)) => Some(*h),
                    _ => None,
                },
            };
            let Some(clip) = clip else {
                global_warn(&format!("[audio] script voice {handle} not started: its clip could not be registered"));
                scripts.lock().voices.remove(handle);
                return true;
            };
            let voice = audio.play(clip, *params);
            if !scripts.lock().bind(*handle, voice) {
                // The module went away in the meantime.
                audio.stop(voice);
            }
        }
        Op::BusVolume { bus, volume } => audio.set_bus_volume(*bus, *volume),
        Op::BusEffect { bus, effect } => audio.set_bus_effect(*bus, *effect),
        Op::StopTag(tag) => audio.stop_tag(*tag),
        Op::PauseTag(tag) => audio.pause_tag(*tag),
        Op::ResumeTag(tag) => audio.resume_tag(*tag),
        Op::TagVolume { tag, volume } => audio.set_tag_volume(*tag, *volume),
        _ => {}
    }
    true
}

/// Registers a game asset (or, with `native`, a native file a trusted script read) the queued
/// plays need, once per path. Native bytes are dropped afterwards, registered or not.
fn register_shared(scripts: &AudioScripts, clips: &mut Clips, path: &str, native: bool) {
    let mut g = scripts.lock();
    let cached = if native { g.native_clips.contains_key(path) } else { g.shared_clips.contains_key(path) };
    if cached {
        return;
    }
    let bytes = if native { g.native.remove(path) } else { g.assets.get(path).cloned() };
    let slot = match bytes {
        Some(b) => {
            let (slot, _) = register_clip(clips, &b, None);
            if slot == Slot::Failed {
                global_warn(&format!("[audio] script asset `{path}` is not decodable Ogg Opus or Vorbis"));
            }
            slot
        }
        None => Slot::Failed,
    };
    if native {
        g.native_clips.insert(path.to_string(), slot);
    } else {
        g.shared_clips.insert(path.to_string(), slot);
    }
}

/// Applies the queued script audio operations onto [`Audio`], registers the shared assets they
/// need, drops the state of unloaded modules (stopping their voices), and turns the mixer's
/// `Finished` into `audio.finished` events for the owners.
///
/// Order: cleanup of unloaded modules, then this frame's `Finished` events (so slots are free
/// before the ops run and a module that is gone gets nothing), then the ops.
pub(crate) fn pump(scripts: &AudioScripts, cx: &mut Ctx<'_>) {
    // Without the mixer the queue stays put (no ops are drained into nowhere).
    if cx.resources.get::<Audio>().is_none() {
        return;
    }
    let finished: Vec<VoiceId> = cx
        .events::<AudioEvent>()
        .iter()
        .filter_map(|e| match e {
            AudioEvent::Finished(v) => Some(*v),
            _ => None,
        })
        .collect();

    let (orphans, outgoing) = {
        let mut g = scripts.lock();
        g.begin_frame();

        // The unload hook already cleans a module that goes away; this is the backstop.
        let mut owners: HashSet<u32> = g.mods.keys().copied().collect();
        owners.extend(g.voices.values().map(|v| v.owner_module));
        owners.extend(g.ops.iter().map(|(m, _, _)| *m));
        let gone: Vec<u32> = owners.into_iter().filter(|&m| !cx.scripting.is_loaded(ModuleId(m))).collect();
        let mut orphans = Vec::new();
        for m in gone {
            orphans.extend(g.drop_module(m, false));
        }
        let outgoing = g.finish_all(&finished);
        (orphans, outgoing)
    };

    for (module, handle) in outgoing {
        if let Err(e) = cx.send_script_event_to(ModuleId(module), &format!("{NS}.finished"), &handle.to_le_bytes()) {
            global_warn(&format!("[audio] audio.finished not sent: {e}"));
        }
    }

    let mut ops = std::mem::take(&mut scripts.lock().ops);
    ops.sort_by_key(|(m, seq, _)| (*m, *seq));

    // Register the game assets (and native files) the plays need; free replaced clips.
    let wanted: Vec<(bool, String)> = {
        let mut seen = HashSet::new();
        ops.iter()
            .filter_map(|(_, _, op)| match op {
                Op::Play { clip: ClipRef::Shared(p), .. } => Some((false, p.clone())),
                Op::Play { clip: ClipRef::Native(p), .. } => Some((true, p.clone())),
                _ => None,
            })
            .filter(|k| seen.insert(k.clone()))
            .collect()
    };
    let stale = std::mem::take(&mut scripts.lock().stale_clips);
    if let Some(clips) = cx.resources.get_mut::<Clips>() {
        for h in stale {
            clips.remove(h);
        }
        for (native, p) in &wanted {
            register_shared(scripts, clips, p, *native);
        }
    }
    // Without `Clips` nothing is cached as failed: `apply` frees the slots of those plays.

    {
        let Some(audio) = cx.resources.get::<Audio>() else {
            return;
        };
        for v in orphans {
            audio.stop(v);
        }
        let mut waiting = Vec::new();
        for (_, _, op) in &ops {
            if !apply(scripts, &audio, op) {
                waiting.push(op);
            }
        }
        // A control operation that came before the `play` of its voice (a trusted script
        // controlling another module's voice): once more, now that the plays have run.
        for op in waiting {
            apply(scripts, &audio, op);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mod_who(id: u32, name: &str) -> Who {
        Who { id, name: name.to_string(), trusted: false }
    }

    fn trusted_who(id: u32, name: &str) -> Who {
        Who { id, name: name.to_string(), trusted: true }
    }

    fn scripts_with_assets() -> AudioScripts {
        let scripts = AudioScripts::new();
        scripts.add_asset("coin.ogg", Arc::<[u8]>::from(b"fake".as_slice()));
        scripts.add_asset("loop.ogg", Arc::<[u8]>::from(b"fake".as_slice()));
        scripts
    }

    fn neg(code: i32) -> i64 {
        -(code as i64)
    }

    fn last_tag_op(g: &Inner) -> Tag {
        match g.ops.last().expect("an op").2 {
            Op::StopTag(t) | Op::PauseTag(t) | Op::ResumeTag(t) => t,
            Op::TagVolume { tag, .. } => tag,
            ref other => panic!("not a tag op: {other:?}"),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_paths_load_for_trusted_scripts_within_the_size_limit() {
        let dir = std::env::temp_dir().join(format!("efe-audio-native-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (ok, big) = (dir.join("ok.ogg"), dir.join("big.ogg"));
        std::fs::write(&ok, b"bytes").unwrap();
        std::fs::File::create(&big).unwrap().set_len(MAX_NATIVE_CLIP_BYTES + 1).unwrap(); // sparse
        let (ok, big) = (ok.to_str().unwrap(), big.to_str().unwrap());

        let scripts = AudioScripts::new();
        let mut g = scripts.lock();
        assert!(matches!(g.resolve_clip(&mod_who(0, "mod_a"), ok), Err(STATUS_NOT_FOUND)));
        assert!(matches!(g.resolve_clip(&trusted_who(1, "game"), ok), Ok(ClipRef::Native(_))));
        assert_eq!(&g.native[ok][..], b"bytes");
        assert!(matches!(g.resolve_clip(&trusted_who(1, "game"), big), Err(STATUS_BAD_CLIP)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn handle_round_trip_and_invalid_values() {
        let h = handle_of(0, 1);
        assert_eq!(h, (1i64 << 32) | 1);
        assert_eq!(split_handle(h), Some((0, 1)));
        assert_eq!(split_handle(handle_of(7, 42)), Some((7, 42)));
        assert_eq!(split_handle(0), None);
        assert_eq!(split_handle(-5), None);
        assert_eq!(split_handle(1), None);
        assert_eq!(split_handle(1i64 << 32), None);
    }

    #[test]
    fn bad_arguments_return_negative_codes() {
        let scripts = scripts_with_assets();
        let w = mod_who(0, "m");
        let mut g = scripts.lock();
        assert_eq!(g.play(&w, "play", "", 1.0, "sfx", None), neg(STATUS_BAD_ARG));
        assert_eq!(g.play(&w, "play", "a\0b", 1.0, "sfx", None), neg(STATUS_BAD_ARG));
        let long = "x".repeat(257);
        assert_eq!(g.play(&w, "play", &long, 1.0, "sfx", None), neg(STATUS_BAD_ARG));
        assert_eq!(g.play(&w, "play", "coin.ogg", f32::NAN, "sfx", None), neg(STATUS_BAD_ARG));
        assert_eq!(g.play(&w, "play", "coin.ogg", f32::INFINITY, "sfx", None), neg(STATUS_BAD_ARG));
        assert_eq!(g.play(&w, "play_tagged", "coin.ogg", 1.0, "sfx", Some("")), neg(STATUS_BAD_ARG));
        let long_tag = "t".repeat(65);
        assert_eq!(g.play(&w, "play_tagged", "coin.ogg", 1.0, "sfx", Some(&long_tag)), neg(STATUS_BAD_ARG));
        assert_eq!(g.play(&w, "play", "coin.ogg", 1.0, "", None), neg(STATUS_BAD_ARG));
        assert!(g.voices.is_empty() && g.ops.is_empty());

        let h = g.play(&w, "play", "coin.ogg", 1.0, "sfx", None);
        assert!(h > 0);
        assert_eq!(g.set_volume(&w, h, f32::NAN), STATUS_BAD_ARG);
        assert_eq!(g.set_pan(&w, h, f32::INFINITY), STATUS_BAD_ARG);
        assert_eq!(g.fade(&w, h, 0.5, f32::NAN), STATUS_BAD_ARG);
        assert_eq!(g.fade(&w, h, f32::NAN, 1.0), STATUS_BAD_ARG);
        assert_eq!(g.set_bus_volume(&trusted_who(1, "g"), "sfx", f32::NAN), STATUS_BAD_ARG);
        assert_eq!(g.stop_tag(&w, ""), STATUS_BAD_ARG);
        assert_eq!(g.set_tag_volume(&w, "t", f32::NAN), STATUS_BAD_ARG);
        assert_eq!(g.stop(&w, 0), STATUS_BAD_HANDLE);
        assert_eq!(g.stop(&w, -3), STATUS_BAD_HANDLE);
    }

    #[test]
    fn values_are_clamped_per_role() {
        let scripts = scripts_with_assets();
        let (m, t) = (mod_who(0, "m"), trusted_who(1, "game"));
        let mut g = scripts.lock();
        let hm = g.play(&m, "play", "coin.ogg", 9.0, "sfx", None);
        let ht = g.play(&t, "play", "coin.ogg", 9.0, "sfx", None);
        let vol_of = |g: &Inner, h: i64| {
            g.ops
                .iter()
                .find_map(|(_, _, op)| match op {
                    Op::Play { handle, params, .. } if *handle == h => Some(params.volume),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(vol_of(&g, hm), 1.0);
        assert_eq!(vol_of(&g, ht), 4.0);
        assert_eq!(g.set_pan(&m, hm, 7.0), STATUS_OK);
        assert_eq!(g.fade(&m, hm, 2.0, 500.0), STATUS_OK);
        let ops: Vec<&Op> = g.ops.iter().map(|(_, _, o)| o).collect();
        assert!(matches!(ops[2], Op::SetPan { pan, .. } if *pan == 1.0));
        assert!(matches!(ops[3], Op::Fade { to, secs, .. } if *to == 1.0 && *secs == 60.0));
    }

    #[test]
    fn paths_outside_the_mod_are_not_found() {
        let scripts = scripts_with_assets();
        let w = mod_who(0, "m");
        let mut g = scripts.lock();
        assert_eq!(g.play(&w, "play", "Cargo.toml", 1.0, "sfx", None), neg(STATUS_NOT_FOUND));
        assert_eq!(g.play(&w, "play", "../Cargo.toml", 1.0, "sfx", None), neg(STATUS_NOT_FOUND));
        assert_eq!(g.play(&w, "play", "nothing.ogg", 1.0, "sfx", None), neg(STATUS_NOT_FOUND));
        // a known failure is BAD_CLIP, not NOT_FOUND
        g.shared_clips.insert("coin.ogg".into(), Slot::Failed);
        assert_eq!(g.play(&w, "play", "coin.ogg", 1.0, "sfx", None), neg(STATUS_BAD_CLIP));
        assert!(g.play(&w, "play", "loop.ogg", 1.0, "sfx", None) > 0);
    }

    #[test]
    fn voice_limit_and_slot_freeing() {
        let scripts = scripts_with_assets();
        scripts.set_mod_voice_limit(2);
        let w = mod_who(0, "m");
        let mut g = scripts.lock();
        let h1 = g.play(&w, "play", "coin.ogg", 1.0, "sfx", None);
        let h2 = g.play(&w, "play", "coin.ogg", 1.0, "sfx", None);
        assert!(h1 > 0 && h2 > 0 && h1 != h2);
        assert_eq!(g.active_count(0), 2);
        assert_eq!(g.play(&w, "play", "coin.ogg", 1.0, "sfx", None), neg(STATUS_LIMIT));
        // a stop does not free the slot: the mixer's Finished does
        assert_eq!(g.stop(&w, h1), STATUS_OK);
        assert_eq!(g.active_count(0), 2);
        assert!(g.bind(h1, VoiceId(10)));
        assert_eq!(g.finish(VoiceId(10)), Some((0, h1)));
        assert_eq!(g.active_count(0), 1);
        // the finished handle is invalid, the next one is new and never equals an old one
        assert_eq!(g.stop(&w, h1), STATUS_BAD_HANDLE);
        let h3 = g.play(&w, "play", "coin.ogg", 1.0, "sfx", None);
        assert!(h3 > h2);
        // a voice nobody bound finishes nothing
        assert_eq!(g.finish(VoiceId(99)), None);
        drop(g);
        assert_eq!(scripts.active_voices_of("m"), 2);

        // per-name override, and trusted scripts have no limit
        scripts.set_mod_voice_limit_for("m", 3);
        let mut g = scripts.lock();
        assert!(g.play(&w, "play", "coin.ogg", 1.0, "sfx", None) > 0);
        assert_eq!(g.play(&w, "play", "coin.ogg", 1.0, "sfx", None), neg(STATUS_LIMIT));
        let t = trusted_who(5, "game");
        for _ in 0..20 {
            assert!(g.play(&t, "play", "coin.ogg", 1.0, "sfx", None) > 0);
        }
    }

    #[test]
    fn foreign_handles_are_bad_handles_for_mods_but_ok_for_trusted() {
        let scripts = scripts_with_assets();
        let (a, b, game) = (mod_who(1, "a"), mod_who(2, "b"), trusted_who(3, "game"));
        let mut g = scripts.lock();
        let h = g.play(&a, "play", "coin.ogg", 1.0, "sfx", None);
        assert!(h > 0);
        let before = g.ops.len();
        assert_eq!(g.stop(&b, h), STATUS_BAD_HANDLE);
        assert_eq!(g.pause(&b, h), STATUS_BAD_HANDLE);
        assert_eq!(g.set_volume(&b, h, 0.5), STATUS_BAD_HANDLE);
        assert_eq!(g.set_looping(&b, h, true), STATUS_BAD_HANDLE);
        // the same answer as for a handle that never existed
        assert_eq!(g.stop(&b, handle_of(9, 9)), STATUS_BAD_HANDLE);
        assert_eq!(g.ops.len(), before);
        assert_eq!(g.pause(&game, h), STATUS_OK);
        assert_eq!(g.resume(&game, h), STATUS_OK);
        assert_eq!(g.stop(&game, h), STATUS_OK);
        assert_eq!(g.pause(&a, h), STATUS_OK);
    }

    #[test]
    fn bus_policy() {
        let scripts = scripts_with_assets();
        let m = mod_who(0, "m");
        let t = trusted_who(1, "game");
        let mut g = scripts.lock();
        for ok in ["music", "sfx", "voice", "ui"] {
            assert!(g.play(&m, "play", "coin.ogg", 1.0, ok, None) > 0, "{ok}");
        }
        assert_eq!(g.play(&m, "play", "coin.ogg", 1.0, "master", None), neg(STATUS_DENIED));
        assert_eq!(g.play(&m, "play", "coin.ogg", 1.0, "notify", None), neg(STATUS_DENIED));
        assert_eq!(g.play(&m, "play", "coin.ogg", 1.0, "ambience", None), neg(STATUS_BAD_ARG));
        g.notify_allowed.insert("m".into());
        g.mod_voice_limits.insert("m".into(), 100);
        assert!(g.play(&m, "play", "coin.ogg", 1.0, "notify", None) > 0);
        // trusted: any name, game-defined buses included
        assert!(g.play(&t, "play", "coin.ogg", 1.0, "ambience", None) > 0);
        assert!(g.play(&t, "play", "coin.ogg", 1.0, "master", None) > 0);

        // set_bus_volume
        assert_eq!(g.set_bus_volume(&m, "sfx", 0.5), STATUS_DENIED);
        g.bus_volume_allowed.insert("m".into());
        assert_eq!(g.set_bus_volume(&m, "sfx", 0.5), STATUS_OK);
        assert_eq!(g.set_bus_volume(&m, "master", 0.5), STATUS_DENIED);
        assert_eq!(g.set_bus_volume(&m, "ambience", 0.5), STATUS_BAD_ARG);
        assert_eq!(g.set_bus_volume(&t, "master", 0.5), STATUS_OK);
        assert_eq!(g.set_bus_volume(&t, "ambience", 2.0), STATUS_OK);
        assert!(matches!(
            g.ops.last().unwrap().2,
            Op::BusVolume { bus, volume } if bus == Bus::new("ambience") && volume == 2.0
        ));
    }

    #[test]
    fn bus_effects_follow_the_bus_volume_rules() {
        let scripts = scripts_with_assets();
        let (m, t) = (mod_who(0, "m"), trusted_who(1, "game"));
        let mut g = scripts.lock();
        let lp = |g: &mut Inner, w: &Who, bus: &str| g.bus_effect(w, "set_bus_lowpass", bus, Some(BusEffect::LowPass(LowPass::new(800.0))));
        // denied until the game allows bus control
        assert_eq!(lp(&mut g, &m, "sfx"), STATUS_DENIED);
        g.bus_volume_allowed.insert("m".into());
        assert_eq!(lp(&mut g, &m, "sfx"), STATUS_OK);
        assert_eq!(lp(&mut g, &m, "music"), STATUS_OK);
        assert_eq!(lp(&mut g, &m, "master"), STATUS_DENIED);
        assert_eq!(lp(&mut g, &m, "notify"), STATUS_DENIED);
        g.notify_allowed.insert("m".into());
        assert_eq!(lp(&mut g, &m, "notify"), STATUS_DENIED, "notify stays denied for mods");
        assert_eq!(lp(&mut g, &m, "ambience"), STATUS_BAD_ARG);
        assert_eq!(lp(&mut g, &m, ""), STATUS_BAD_ARG);
        assert_eq!(g.bus_effect(&m, "clear_bus_effect", "master", None), STATUS_DENIED);
        assert_eq!(g.bus_effect(&m, "clear_bus_effect", "sfx", None), STATUS_OK);
        // trusted scripts: any bus, master included
        assert_eq!(lp(&mut g, &t, "master"), STATUS_OK);
        assert_eq!(lp(&mut g, &t, "ambience"), STATUS_OK);
        assert_eq!(g.violations.last().map(|v| v.function), Some("clear_bus_effect"));
    }

    #[test]
    fn bus_effect_arguments_are_validated_and_clamped() {
        let scripts = scripts_with_assets();
        let (m, t) = (mod_who(0, "m"), trusted_who(1, "game"));
        let mut g = scripts.lock();
        g.bus_volume_allowed.insert("m".into());
        let before = g.ops.len();
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                g.bus_effect(&m, "set_bus_lowpass", "sfx", Some(BusEffect::LowPass(LowPass { cutoff_hz: bad, q: 1.0, mix: 1.0 }))),
                STATUS_BAD_ARG
            );
            assert_eq!(
                g.bus_effect(&m, "set_bus_lowpass", "sfx", Some(BusEffect::LowPass(LowPass { cutoff_hz: 500.0, q: bad, mix: 1.0 }))),
                STATUS_BAD_ARG
            );
            assert_eq!(
                g.bus_effect(&t, "set_bus_reverb", "sfx", Some(BusEffect::Reverb(Reverb { room_size: 0.5, damping: 0.5, mix: bad }))),
                STATUS_BAD_ARG
            );
            assert_eq!(
                g.bus_effect(&t, "set_bus_reverb", "sfx", Some(BusEffect::Reverb(Reverb { room_size: bad, damping: 0.5, mix: 0.5 }))),
                STATUS_BAD_ARG
            );
        }
        assert_eq!(g.ops.len(), before, "refused calls queue nothing");
        assert_eq!(
            g.bus_effect(&m, "set_bus_lowpass", "sfx", Some(BusEffect::LowPass(LowPass { cutoff_hz: 1e9, q: -3.0, mix: 7.0 }))),
            STATUS_OK
        );
        assert!(matches!(
            g.ops.last().unwrap().2,
            Op::BusEffect { bus, effect: Some(BusEffect::LowPass(p)) } if bus == Bus::SFX && p.cutoff_hz == 20_000.0 && p.q == 0.1 && p.mix == 1.0
        ));
        assert_eq!(
            g.bus_effect(&t, "set_bus_reverb", "ambience", Some(BusEffect::Reverb(Reverb { room_size: -1.0, damping: 9.0, mix: 0.5 }))),
            STATUS_OK
        );
        assert!(matches!(
            g.ops.last().unwrap().2,
            Op::BusEffect { bus, effect: Some(BusEffect::Reverb(p)) } if bus == Bus::new("ambience") && p.room_size == 0.0 && p.damping == 1.0
        ));
    }

    #[test]
    fn set_position_is_for_your_own_voices_and_counts_as_an_op() {
        let scripts = scripts_with_assets();
        let (a, b, game) = (mod_who(1, "alpha"), mod_who(2, "beta"), trusted_who(3, "game"));
        let mut g = scripts.lock();
        let h = g.play(&a, "play", "coin.ogg", 1.0, "sfx", None);
        assert!(h > 0);
        assert_eq!(g.set_position(&a, h, 10.0, -20.0), STATUS_OK);
        assert!(matches!(g.ops.last().unwrap().2, Op::SetPosition { x, y, .. } if x == 10.0 && y == -20.0));
        assert_eq!(g.set_position(&a, h, 1e12, f32::MIN), STATUS_OK);
        assert!(matches!(g.ops.last().unwrap().2, Op::SetPosition { x, y, .. } if x == MAX_POSITION && y == -MAX_POSITION));
        for bad in [f32::NAN, f32::INFINITY] {
            assert_eq!(g.set_position(&a, h, bad, 0.0), STATUS_BAD_ARG);
            assert_eq!(g.set_position(&a, h, 0.0, bad), STATUS_BAD_ARG);
        }
        // a foreign handle is a bad handle for a mod, and so is garbage; trusted may position any voice
        assert_eq!(g.set_position(&b, h, 1.0, 1.0), STATUS_BAD_HANDLE);
        assert_eq!(g.set_position(&a, 0, 1.0, 1.0), STATUS_BAD_HANDLE);
        assert_eq!(g.set_position(&a, 12345, 1.0, 1.0), STATUS_BAD_HANDLE);
        assert_eq!(g.set_position(&game, h, 1.0, 1.0), STATUS_OK);
        assert!(matches!(g.ops.last().unwrap().2, Op::SetPosition { .. }));
        assert_eq!(Op::SetPosition { handle: h, x: 0.0, y: 0.0 }.control_handle(), Some(h));
    }

    #[test]
    fn queued_ops_reach_the_audio_resource() {
        use crate::{
            commands::AudioCommand,
            mixer::{Mixer, MixerConfig},
            ring,
        };
        let (tx, rx) = flume::unbounded();
        let (ev_tx, _ev_rx) = flume::unbounded();
        let mixer = Mixer::new(MixerConfig::default(), ev_tx);
        let (_w, reader) = ring::channel(1024, 2);
        let audio = Audio::new(tx, mixer.positions(), reader.stats(), 48_000);
        audio.set_listener(Vec2::ZERO, 0.0);
        audio.set_default_spatial(crate::Spatial::new(10.0, 1000.0));
        let scripts = scripts_with_assets();
        let (m, t) = (mod_who(0, "m"), trusted_who(1, "game"));
        let h = {
            let mut g = scripts.lock();
            g.bus_volume_allowed.insert("m".into());
            let h = g.play(&m, "play", "coin.ogg", 1.0, "sfx", None);
            assert!(g.bind(h, VoiceId(7)));
            assert_eq!(g.set_position(&m, h, 100.0, 0.0), STATUS_OK);
            assert_eq!(g.bus_effect(&m, "set_bus_lowpass", "sfx", Some(BusEffect::LowPass(LowPass::new(500.0)))), STATUS_OK);
            assert_eq!(g.bus_effect(&t, "set_bus_reverb", "music", Some(BusEffect::Reverb(Reverb::new()))), STATUS_OK);
            assert_eq!(g.bus_effect(&t, "clear_bus_effect", "music", None), STATUS_OK);
            h
        };
        let ops: Vec<Op> = scripts.lock().ops.iter().map(|(_, _, o)| o.clone()).collect();
        for op in ops.iter().skip(1) {
            assert!(apply(&scripts, &audio, op));
        }
        let cmds: Vec<AudioCommand> = rx.try_iter().collect();
        assert!(
            matches!(&cmds[0], AudioCommand::SetSpatial { voice, pan, gain } if *voice == VoiceId(7) && *pan == 1.0 && *gain < 1.0),
            "{cmds:?}"
        );
        assert!(
            matches!(&cmds[1], AudioCommand::SetBusEffect { bus, effect: Some(e) } if *bus == Bus::SFX && e.kind() == crate::EffectKind::LowPass),
            "{cmds:?}"
        );
        assert!(
            matches!(&cmds[2], AudioCommand::SetBusEffect { bus, effect: Some(e) } if *bus == Bus::MUSIC && e.kind() == crate::EffectKind::Reverb)
        );
        assert!(matches!(&cmds[3], AudioCommand::SetBusEffect { bus, effect: None } if *bus == Bus::MUSIC));
        assert_eq!(cmds.len(), 4);
        let _ = h;
    }

    #[test]
    fn effect_and_position_calls_use_the_256_op_quota() {
        let scripts = scripts_with_assets();
        let m = mod_who(0, "m");
        let mut g = scripts.lock();
        g.bus_volume_allowed.insert("m".into());
        let h = g.play(&m, "play", "coin.ogg", 1.0, "sfx", None);
        // the play used one op already
        for i in 0..MAX_OPS_PER_FRAME - 1 {
            let st = if i % 2 == 0 {
                g.set_position(&m, h, i as f32, 0.0)
            } else {
                g.bus_effect(&m, "set_bus_lowpass", "sfx", Some(BusEffect::LowPass(LowPass::new(500.0))))
            };
            assert_eq!(st, STATUS_OK, "call {i}");
        }
        assert_eq!(g.set_position(&m, h, 0.0, 0.0), STATUS_LIMIT);
        assert_eq!(g.bus_effect(&m, "clear_bus_effect", "sfx", None), STATUS_LIMIT);
        g.begin_frame();
        assert_eq!(g.set_position(&m, h, 0.0, 0.0), STATUS_OK);
    }

    #[test]
    fn tags_are_scoped_per_mod() {
        let scripts = scripts_with_assets();
        let (a, b, game) = (mod_who(1, "alpha"), mod_who(2, "beta"), trusted_who(3, "game"));
        let mut g = scripts.lock();
        assert_eq!(g.stop_tag(&a, "music"), STATUS_OK);
        let ta = last_tag_op(&g);
        assert_eq!(g.stop_tag(&b, "music"), STATUS_OK);
        let tb = last_tag_op(&g);
        assert_eq!(g.stop_tag(&game, "music"), STATUS_OK);
        let tg = last_tag_op(&g);
        assert_eq!(ta, Tag::new("mod:alpha:music"));
        assert_eq!(tb, Tag::new("mod:beta:music"));
        assert_eq!(tg, Tag::new("music"));
        assert!(ta != tb && ta != tg && tb != tg);

        // play_tagged carries the scoped tag
        let h = g.play(&a, "play_tagged", "coin.ogg", 1.0, "sfx", Some("music"));
        assert!(h > 0);
        let Op::Play { params, .. } = &g.ops.last().unwrap().2 else { panic!("play op") };
        assert!(params.tags.contains(ta));
        assert!(!params.tags.contains(tg));
    }

    #[test]
    fn a_mod_has_at_most_eight_distinct_tags() {
        let scripts = scripts_with_assets();
        let w = mod_who(0, "m");
        let game = trusted_who(1, "game");
        let mut g = scripts.lock();
        for i in 0..8 {
            assert_eq!(g.pause_tag(&w, &format!("t{i}")), STATUS_OK);
        }
        // known tags stay usable, a ninth is refused
        assert_eq!(g.pause_tag(&w, "t3"), STATUS_OK);
        assert_eq!(g.pause_tag(&w, "t8"), STATUS_LIMIT);
        assert_eq!(g.play(&w, "play_tagged", "coin.ogg", 1.0, "sfx", Some("t9")), neg(STATUS_LIMIT));
        assert!(g.play(&w, "play_tagged", "coin.ogg", 1.0, "sfx", Some("t0")) > 0);
        // trusted modules have no tag limit
        for i in 0..20 {
            assert_eq!(g.pause_tag(&game, &format!("t{i}")), STATUS_OK);
        }
    }

    #[test]
    fn a_mod_is_capped_at_256_ops_per_frame() {
        let scripts = scripts_with_assets();
        let w = mod_who(0, "m");
        let game = trusted_who(1, "game");
        let mut g = scripts.lock();
        let h = g.play(&w, "play", "coin.ogg", 1.0, "sfx", None);
        for i in 0..255 {
            assert_eq!(g.set_volume(&w, h, 0.5), STATUS_OK, "call {i}");
        }
        assert_eq!(g.set_volume(&w, h, 0.5), STATUS_LIMIT);
        assert_eq!(g.stop_tag(&w, "x"), STATUS_LIMIT);
        assert_eq!(g.play(&w, "play", "coin.ogg", 1.0, "sfx", None), neg(STATUS_LIMIT));
        // other modules are not affected, and trusted scripts are not capped
        let other = mod_who(1, "other");
        assert!(g.play(&other, "play", "coin.ogg", 1.0, "sfx", None) > 0);
        assert_eq!(g.set_volume(&game, h, 0.5), STATUS_OK);
        // the pump resets the count
        g.ops_this_frame.clear();
        assert_eq!(g.set_volume(&w, h, 0.5), STATUS_OK);
    }

    #[test]
    fn mod_package_assets_are_isolated_per_module() {
        let scripts = AudioScripts::new();
        let (a, b) = (mod_who(10, "alpha"), mod_who(11, "beta"));
        let mut g = scripts.lock();
        g.mod_clips.insert((10, "secret.ogg".into()), Slot::Ready(ClipHandle(5)));
        assert_eq!(g.play(&b, "play", "secret.ogg", 1.0, "sfx", None), neg(STATUS_NOT_FOUND));
        let h = g.play(&a, "play", "secret.ogg", 1.0, "sfx", None);
        assert!(h > 0);
        assert!(matches!(g.ops.last().unwrap().2, Op::Play { clip: ClipRef::Ready(ClipHandle(5)), .. }));
        // a mod's asset shadows a game asset of the same path, for that mod only
        g.assets.insert("secret.ogg".into(), Arc::from(b"x".as_slice()));
        assert!(matches!(
            g.play(&b, "play", "secret.ogg", 1.0, "sfx", None),
            h if h > 0
        ));
        assert!(matches!(g.ops.last().unwrap().2, Op::Play { clip: ClipRef::Shared(_), .. }));
    }

    #[test]
    fn violations_are_recorded_and_logged_once() {
        let scripts = scripts_with_assets();
        let w = mod_who(0, "m");
        let mut g = scripts.lock();
        for _ in 0..3 {
            g.play(&w, "play", "coin.ogg", 1.0, "master", None);
        }
        assert_eq!(g.violations.len(), 3);
        assert_eq!(g.violations[0].function, "play");
        assert_eq!(g.violations[0].status, STATUS_DENIED);
        assert_eq!(g.pending_logs.len(), 1);
        for _ in 0..100 {
            g.stop(&w, 0);
        }
        assert_eq!(g.violations.len(), MAX_VIOLATIONS);
    }

    #[test]
    fn registers_audio_namespace_event_and_host_functions() {
        let mut engine = Engine::with_config(EngineConfig { headless: true, ..Default::default() }).expect("headless engine");
        let scripts = register(&mut engine).expect("audio scripting should register");
        scripts.add_asset("test.ogg", Arc::<[u8]>::from(b"test".as_slice()));

        let index = engine.api_index();
        assert!(index.namespace(NS).is_some());
        assert!(index.event(NS, "finished").is_some());
        let names = [
            "play",
            "play_tagged",
            "stop",
            "pause",
            "resume",
            "set_volume",
            "set_pan",
            "fade",
            "set_looping",
            "set_bus_volume",
            "stop_tag",
            "pause_tag",
            "resume_tag",
            "set_tag_volume",
            "set_position",
            "set_bus_lowpass",
            "set_bus_reverb",
            "clear_bus_effect",
        ];
        for fn_name in names {
            assert!(index.function(NS, fn_name).is_some(), "missing audio.{fn_name}");
        }
        assert_eq!(names.len(), 18);
        assert!(engine.resources().get::<AudioScripts>().is_some());
    }

    #[test]
    fn native_file_clips_are_invisible_to_mods() {
        let scripts = AudioScripts::new();
        let (m, t) = (mod_who(0, "m"), trusted_who(1, "game"));
        let mut g = scripts.lock();
        g.native.insert("disk.ogg".into(), Arc::from(b"x".as_slice()));
        assert_eq!(g.play(&m, "play", "disk.ogg", 1.0, "sfx", None), neg(STATUS_NOT_FOUND));
        assert!(matches!(
            g.play(&t, "play", "disk.ogg", 1.0, "sfx", None),
            h if h > 0
        ));
        assert!(matches!(g.ops.last().unwrap().2, Op::Play { clip: ClipRef::Native(_), .. }));
        // registered or failed native files: still nothing for a mod, not even BAD_CLIP
        g.native.clear();
        g.native_clips.insert("disk.ogg".into(), Slot::Ready(ClipHandle(3)));
        g.native_clips.insert("bad.ogg".into(), Slot::Failed);
        assert_eq!(g.play(&m, "play", "disk.ogg", 1.0, "sfx", None), neg(STATUS_NOT_FOUND));
        assert_eq!(g.play(&m, "play", "bad.ogg", 1.0, "sfx", None), neg(STATUS_NOT_FOUND));
        assert!(g.play(&t, "play", "disk.ogg", 1.0, "sfx", None) > 0);
        assert!(matches!(g.ops.last().unwrap().2, Op::Play { clip: ClipRef::Ready(ClipHandle(3)), .. }));
        assert_eq!(g.play(&t, "play", "bad.ogg", 1.0, "sfx", None), neg(STATUS_BAD_CLIP));
    }

    #[test]
    fn finished_voices_free_their_slots_before_new_plays() {
        let scripts = scripts_with_assets();
        scripts.set_mod_voice_limit(1);
        let w = mod_who(0, "m");
        let mut g = scripts.lock();
        let h = g.play(&w, "play", "coin.ogg", 1.0, "sfx", None);
        assert!(g.bind(h, VoiceId(5)));
        assert_eq!(g.play(&w, "play", "coin.ogg", 1.0, "sfx", None), neg(STATUS_LIMIT));
        // the pump processes Finished first: the owner is reported, the slot is free
        assert_eq!(g.finish_all(&[VoiceId(5), VoiceId(6)]), vec![(0, h)]);
        assert!(g.play(&w, "play", "coin.ogg", 1.0, "sfx", None) > 0);
    }

    #[test]
    fn dropping_a_module_forgets_its_voices_ops_and_state_but_not_its_counter() {
        let scripts = scripts_with_assets();
        let (a, game) = (mod_who(0, "a"), trusted_who(9, "game"));
        let mut g = scripts.lock();
        let h1 = g.play(&a, "play_tagged", "coin.ogg", 1.0, "sfx", Some("t"));
        let h2 = g.play(&a, "play", "coin.ogg", 1.0, "sfx", None);
        assert!(g.bind(h1, VoiceId(1)));
        let other = g.play(&game, "play", "coin.ogg", 1.0, "sfx", None);
        assert_eq!(g.drop_module(0, true), vec![VoiceId(1)]);
        assert!(!g.voices.contains_key(&h1) && !g.voices.contains_key(&h2));
        assert!(g.by_voice.is_empty());
        assert!(g.ops.iter().all(|(m, _, _)| *m != 0));
        assert!(g.voices.contains_key(&other));
        assert_eq!(g.active_count(0), 0);
        // the old handles are dead for everybody, trusted scripts included
        assert_eq!(g.stop(&a, h1), STATUS_BAD_HANDLE);
        assert_eq!(g.stop(&game, h2), STATUS_BAD_HANDLE);
        // the tags were reset, the counter was kept: a handle is never reused
        assert!(g.mods[&0].tags.is_empty());
        let h3 = g.play(&a, "play", "coin.ogg", 1.0, "sfx", None);
        assert!(h3 > h2);
        // without keep_counter everything goes
        g.drop_module(0, false);
        assert!(!g.mods.contains_key(&0));
    }

    #[test]
    fn only_mods_count_against_the_global_queue_cap() {
        let scripts = scripts_with_assets();
        let (m, t) = (mod_who(0, "m"), trusted_who(1, "game"));
        let mut g = scripts.lock();
        let h = g.play(&t, "play", "coin.ogg", 1.0, "sfx", None);
        let hm = g.play(&m, "play", "coin.ogg", 1.0, "sfx", None);
        g.mod_ops_total = MAX_QUEUED_OPS;
        assert_eq!(g.set_volume(&m, hm, 0.5), STATUS_LIMIT);
        assert_eq!(g.set_volume(&t, h, 0.5), STATUS_OK);
        assert!(g.play(&t, "play", "coin.ogg", 1.0, "sfx", None) > 0);
        g.begin_frame();
        assert_eq!(g.set_volume(&m, hm, 0.5), STATUS_OK);
    }

    #[test]
    fn refused_calls_do_not_use_up_the_quota() {
        let scripts = scripts_with_assets();
        let w = mod_who(0, "m");
        let mut g = scripts.lock();
        for i in 0..8 {
            assert!(g.play(&w, "play_tagged", "coin.ogg", 1.0, "sfx", Some(&format!("t{i}"))) > 0);
        }
        g.mod_voice_limits.insert("m".into(), 100);
        let used = g.ops_this_frame[&0];
        let tags = g.mods[&0].tags.len();
        // a ninth tag, in play and in the tag functions
        assert_eq!(g.play(&w, "play_tagged", "coin.ogg", 1.0, "sfx", Some("t9")), neg(STATUS_LIMIT));
        assert_eq!(g.stop_tag(&w, "t9"), STATUS_LIMIT);
        // the voice limit
        g.mod_voice_limits.insert("m".into(), 1);
        assert_eq!(g.play(&w, "play", "coin.ogg", 1.0, "sfx", None), neg(STATUS_LIMIT));
        assert_eq!(g.ops_this_frame[&0], used);
        assert_eq!(g.mods[&0].tags.len(), tags, "a refused tag is not counted");
    }
}
