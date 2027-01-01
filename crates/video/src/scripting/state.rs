//! Constants, state, player handles, asset resolution and quota/policy checks for video scripting.

use std::collections::HashMap;
use std::sync::Arc;

use efeengine_core::prelude::TextureHandle;
#[cfg(not(target_arch = "wasm32"))]
use efeengine_core::prelude::global_warn;

use crate::backend::PlayerId;

/// Namespace of the host functions and the `video.finished` / `video.skipped` events.
pub const NS: &str = "video";
/// Owner of the namespace in the API index.
pub const OWNER: &str = "efeengine-video";
/// Name of the event struct (payload of `video.finished`).
pub const FINISHED_STRUCT: &str = "VideoFinished";
/// Name of the event struct (payload of `video.skipped`).
pub const SKIPPED_STRUCT: &str = "VideoSkipped";

pub(super) const FINISHED_SIZE: usize = 8;
pub(super) const SKIPPED_SIZE: usize = 8;
const DEFAULT_MOD_PLAYER_LIMIT: usize = 8;
pub(super) const MAX_VIOLATIONS: usize = 64;
/// Queued operations a mod may issue per frame.
const MAX_OPS_PER_FRAME: usize = 256;
/// Queued operations all mods together may issue per frame.
pub(super) const MAX_QUEUED_OPS: usize = 16_384;
pub(super) const MAX_PATH_BYTES: usize = 256;
/// Largest video a game script may load from a native path.
#[cfg(not(target_arch = "wasm32"))]
pub(super) const MAX_NATIVE_VIDEO_BYTES: u64 = 512 << 20;

/// Status codes returned by `video.*` host functions (`0` is ok; creating functions return `-code`).
pub const STATUS_OK: i32 = 0;
/// Unknown, stopped, invalid, or (for a mod) another module's player handle.
pub const STATUS_BAD_HANDLE: i32 = 1;
/// Video asset path was not found.
pub const STATUS_NOT_FOUND: i32 = 2;
/// The mod's active player limit or per-frame operation cap is reached.
pub const STATUS_LIMIT: i32 = 3;
/// Reserved: policy refusal. No `video` function returns it today (a foreign handle is
/// [`STATUS_BAD_HANDLE`]).
pub const STATUS_DENIED: i32 = 4;
/// Invalid argument (empty or too long path, non-finite or negative seek time).
pub const STATUS_BAD_ARG: i32 = 5;

/// A violation a module caused, recorded for diagnostics and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub module: String,
    pub function: &'static str,
    pub status: i32,
}

#[derive(Clone, Debug)]
pub(super) struct PlayerRecord {
    pub(super) owner_module: u32,
    pub(super) player_id: Option<PlayerId>,
    pub(super) texture: TextureHandle,
    pub(super) stopped: bool,
}

pub(super) struct ModState {
    pub(super) name: String,
    next_local: u32,
    pub(super) assets: HashMap<String, Arc<[u8]>>,
    logged: Vec<(&'static str, i32)>,
}

impl ModState {
    fn new(name: &str) -> Self {
        Self { name: name.to_string(), next_local: 1, assets: HashMap::new(), logged: Vec::new() }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Op {
    Play { handle: i64, bytes: Arc<[u8]>, looping: bool },
    Pause { handle: i64 },
    Resume { handle: i64 },
    Seek { handle: i64, secs: f64 },
    Stop { handle: i64 },
    Skip { handle: i64 },
}

pub(super) struct Inner {
    pub(super) mods: HashMap<u32, ModState>,
    pub(super) players: HashMap<i64, PlayerRecord>,
    pub(super) by_player_id: HashMap<PlayerId, i64>,
    pub(super) assets: HashMap<String, Arc<[u8]>>,
    pub(super) ops: Vec<(u32, u64, Op)>,
    seq: u64,
    ops_this_frame: HashMap<u32, usize>,
    pub(super) mod_ops_total: usize,
    pub(super) mod_player_limit: usize,
    pub(super) mod_player_limits: HashMap<String, usize>,
    pub(super) violations: Vec<Violation>,
    pub(super) pending_logs: Vec<String>,
}

impl Inner {
    pub(super) fn new() -> Self {
        Self {
            mods: HashMap::new(),
            players: HashMap::new(),
            by_player_id: HashMap::new(),
            assets: HashMap::new(),
            ops: Vec::new(),
            seq: 0,
            ops_this_frame: HashMap::new(),
            mod_ops_total: 0,
            mod_player_limit: DEFAULT_MOD_PLAYER_LIMIT,
            mod_player_limits: HashMap::new(),
            violations: Vec::new(),
            pending_logs: Vec::new(),
        }
    }
}

pub(super) struct Who {
    pub(super) id: u32,
    pub(super) name: String,
    pub(super) trusted: bool,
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

impl Inner {
    pub(super) fn mod_state(&mut self, id: u32, name: &str) -> &mut ModState {
        self.mods.entry(id).or_insert_with(|| ModState::new(name))
    }

    fn deny(&mut self, w: &Who, function: &'static str, status: i32) -> i32 {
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
        if w.trusted { usize::MAX } else { self.mod_player_limits.get(&w.name).copied().unwrap_or(self.mod_player_limit) }
    }

    pub(super) fn active_count(&self, module: u32) -> usize {
        self.players.values().filter(|p| !p.stopped && p.owner_module == module).count()
    }

    pub(super) fn resolve_bytes(&self, w: &Who, path: &str) -> Option<Arc<[u8]>> {
        if let Some(bytes) = self.mods.get(&w.id).and_then(|st| st.assets.get(path)) {
            return Some(bytes.clone());
        }
        if let Some(bytes) = self.assets.get(path) {
            return Some(bytes.clone());
        }
        if w.trusted {
            #[cfg(not(target_arch = "wasm32"))]
            match efeengine_platform::fs::native::read(path.as_ref(), MAX_NATIVE_VIDEO_BYTES) {
                Ok(bytes) => return Some(bytes),
                Err(e) if e.kind == efeengine_platform::ErrorKind::TooLarge => global_warn(&format!("[video] {e}")),
                Err(_) => {}
            }
        }
        None
    }

    fn lookup(&mut self, w: &Who, function: &'static str, handle: i64) -> Result<&PlayerRecord, i32> {
        let valid = split_handle(handle).is_some();
        let state = if valid { self.players.get(&handle).filter(|p| !p.stopped).map(|p| p.owner_module) } else { None };
        match state {
            None => Err(self.deny(w, function, STATUS_BAD_HANDLE)),
            // A foreign handle looks exactly like a missing one.
            Some(owner) if owner != w.id && !w.trusted => Err(self.deny(w, function, STATUS_BAD_HANDLE)),
            Some(_) => Ok(self.players.get(&handle).expect("player record verified above")),
        }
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

    fn push(&mut self, w: &Who, op: Op) {
        self.seq += 1;
        self.ops.push((w.id, self.seq, op));
    }

    pub(super) fn play(&mut self, w: &Who, path: &str, looping: bool) -> i64 {
        const F: &str = "play";
        if path.is_empty() || path.len() > MAX_PATH_BYTES || path.contains('\0') {
            return -(self.deny(w, F, STATUS_BAD_ARG) as i64);
        }
        let Some(bytes) = self.resolve_bytes(w, path) else {
            return -(self.deny(w, F, STATUS_NOT_FOUND) as i64);
        };
        let limit = self.limit_for(w);
        if self.active_count(w.id) >= limit {
            return -(self.deny(w, F, STATUS_LIMIT) as i64);
        }
        let st = self.mod_state(w.id, &w.name);
        let Some(next) = st.next_local.checked_add(1) else {
            return -(self.deny(w, F, STATUS_LIMIT) as i64);
        };
        // Last check: a refused call must not use up the quota.
        if let Err(s) = self.reserve_op(w, F) {
            return -(s as i64);
        }
        let st = self.mod_state(w.id, &w.name);
        let local = std::mem::replace(&mut st.next_local, next);
        let handle = handle_of(w.id, local);
        self.players.insert(handle, PlayerRecord { owner_module: w.id, player_id: None, texture: TextureHandle::NONE, stopped: false });
        self.push(w, Op::Play { handle, bytes, looping });
        handle
    }

    pub(super) fn texture(&mut self, w: &Who, handle: i64) -> u32 {
        match self.lookup(w, "texture", handle) {
            Ok(rec) => rec.texture.id,
            Err(_) => 0,
        }
    }

    pub(super) fn pause(&mut self, w: &Who, handle: i64) -> i32 {
        if let Err(s) = self.lookup(w, "pause", handle) {
            return s;
        }
        if let Err(s) = self.reserve_op(w, "pause") {
            return s;
        }
        self.push(w, Op::Pause { handle });
        STATUS_OK
    }

    pub(super) fn resume(&mut self, w: &Who, handle: i64) -> i32 {
        if let Err(s) = self.lookup(w, "resume", handle) {
            return s;
        }
        if let Err(s) = self.reserve_op(w, "resume") {
            return s;
        }
        self.push(w, Op::Resume { handle });
        STATUS_OK
    }

    pub(super) fn seek(&mut self, w: &Who, handle: i64, secs: f64) -> i32 {
        if !secs.is_finite() || secs < 0.0 {
            return self.deny(w, "seek", STATUS_BAD_ARG);
        }
        if let Err(s) = self.lookup(w, "seek", handle) {
            return s;
        }
        if let Err(s) = self.reserve_op(w, "seek") {
            return s;
        }
        self.push(w, Op::Seek { handle, secs });
        STATUS_OK
    }

    pub(super) fn stop(&mut self, w: &Who, handle: i64) -> i32 {
        if let Err(s) = self.lookup(w, "stop", handle) {
            return s;
        }
        if let Err(s) = self.reserve_op(w, "stop") {
            return s;
        }
        if let Some(rec) = self.players.get_mut(&handle) {
            rec.stopped = true;
        }
        self.push(w, Op::Stop { handle });
        STATUS_OK
    }

    /// Like [`stop`](Self::stop), but the record stays until the pump delivers `video.skipped`.
    pub(super) fn skip(&mut self, w: &Who, handle: i64) -> i32 {
        if let Err(s) = self.lookup(w, "skip", handle) {
            return s;
        }
        if let Err(s) = self.reserve_op(w, "skip") {
            return s;
        }
        if let Some(rec) = self.players.get_mut(&handle) {
            rec.stopped = true;
        }
        self.push(w, Op::Skip { handle });
        STATUS_OK
    }
}
