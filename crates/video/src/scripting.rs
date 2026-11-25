//! Script and mod access to video playback (step V.8): the `video` host namespace, the
//! `video.finished` script event, and per-module player ownership & limits.
//!
//! # Why a queue
//!
//! Scripts run in parallel lanes without direct access to engine resources; [`Videos`] and the
//! video backend live on the main thread. Host functions validate arguments and ownership against
//! [`VideoScripts`] synchronously and queue operations; [`pump`] applies them on the main thread
//! in `(module, call_order)` order so results are independent of lane scheduling.
//!
//! # Handles and textures
//!
//! `video.play(path, looping)` returns a positive `i64` handle unique across modules
//! (`((module_id + 1) << 32) | local`) or a negative status (`-STATUS_*`). `video.texture(player)`
//! returns `0` until the next `pump` creates the underlying player and allocates its
//! [`TextureHandle`], after which it returns `TextureHandle.id`.
//!
//! # Ownership and assets
//!
//! * A **mod** (limited to a grant) can load videos from its own package assets (`.webm` files
//!   captured by the plugin's [`AssetHandler`]) or assets registered by the game via
//!   [`VideoScripts::add_asset`]. It never accesses the host filesystem, is capped at
//!   [`VideoScripts::set_mod_player_limit`] active players (default 8) and at 256 queued
//!   operations per frame (`play`, `pause`, `resume`, `seek`, `stop`; `texture` is a query and
//!   does not count; a refused call does not use up the quota), and can only control
//!   (`texture`, `pause`, `resume`, `seek`, `stop`) players it started. A handle of another
//!   module is `STATUS_BAD_HANDLE`, exactly like one that does not exist, so a mod cannot probe
//!   for other modules' players.
//! * A **game script** (trusted) can also load relative/native paths on non-wasm targets, has no
//!   player or operation limit, and can control any active script player.
//! * Paths are at most 256 bytes, non-empty, without NUL; seek times are finite and `>= 0`
//!   (`STATUS_BAD_ARG`). There are no volume arguments: sound goes through the audio crate.
//!
//! # `video.skip` and `video.skipped`
//!
//! `video.skip(player)` stops the player like `stop` (the handle is invalid straight away and the
//! player slot is free) but the host then reports it as skipped: the owner gets `video.skipped`
//! (same `VideoFinished` payload, host-only, owner only) once the skip has been applied, and
//! never `video.finished` for that player. It follows the `stop` rules: ownership (a foreign or
//! unknown handle is `STATUS_BAD_HANDLE`), one queued operation per call against the per-frame cap,
//! and a refused call uses no quota.
//!
//! # `video.finished`
//!
//! Registered host-only (scripts cannot send it) and delivered with
//! [`Ctx::send_script_event_to`] to the module that owns the player only; other modules and Rust
//! systems (`Ctx::script_events`) never see it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use efeengine_core::ecs::Resources;
use efeengine_core::efemod::Manifest;
use efeengine_core::efevm::{
    ApiType as T, Caller, EventDesc, FieldDesc, HostFn, HostOk, Prim, StructDesc, Trap,
};
use efeengine_core::mods::AssetHandler;
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId, ScriptHost};

use crate::backend::{PlayVideo, PlayerId, VideoEvent};
use crate::webm::WebmFile;

/// Namespace of the host functions and the `video.finished` event.
pub const NS: &str = "video";
/// Owner of the namespace in the API index.
pub const OWNER: &str = "efeengine-video";
/// Name of the event struct (payload of `video.finished`).
pub const FINISHED_STRUCT: &str = "VideoFinished";

const FINISHED_SIZE: usize = 8;
const DEFAULT_MOD_PLAYER_LIMIT: usize = 8;
const MAX_VIOLATIONS: usize = 64;
/// Queued operations a mod may issue per frame.
const MAX_OPS_PER_FRAME: usize = 256;
/// Queued operations all mods together may issue per frame.
const MAX_QUEUED_OPS: usize = 16_384;
const MAX_PATH_BYTES: usize = 256;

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
struct PlayerRecord {
    owner_module: u32,
    player_id: Option<PlayerId>,
    texture: TextureHandle,
    stopped: bool,
}

struct ModState {
    name: String,
    next_local: u32,
    assets: HashMap<String, Arc<[u8]>>,
    logged: Vec<(&'static str, i32)>,
}

impl ModState {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            next_local: 1,
            assets: HashMap::new(),
            logged: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
enum Op {
    Play {
        handle: i64,
        bytes: Arc<[u8]>,
        looping: bool,
    },
    Pause {
        handle: i64,
    },
    Resume {
        handle: i64,
    },
    Seek {
        handle: i64,
        secs: f64,
    },
    Stop {
        handle: i64,
    },
    Skip {
        handle: i64,
    },
}

struct Inner {
    mods: HashMap<u32, ModState>,
    players: HashMap<i64, PlayerRecord>,
    by_player_id: HashMap<PlayerId, i64>,
    assets: HashMap<String, Arc<[u8]>>,
    ops: Vec<(u32, u64, Op)>,
    seq: u64,
    ops_this_frame: HashMap<u32, usize>,
    mod_ops_total: usize,
    mod_player_limit: usize,
    mod_player_limits: HashMap<String, usize>,
    violations: Vec<Violation>,
    pending_logs: Vec<String>,
}

impl Inner {
    fn new() -> Self {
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

struct Who {
    id: u32,
    name: String,
    trusted: bool,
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
    if hi == 0 || lo == 0 {
        None
    } else {
        Some((hi as u32 - 1, lo))
    }
}

impl Inner {
    fn mod_state(&mut self, id: u32, name: &str) -> &mut ModState {
        self.mods.entry(id).or_insert_with(|| ModState::new(name))
    }

    fn deny(&mut self, w: &Who, function: &'static str, status: i32) -> i32 {
        if self.violations.len() >= MAX_VIOLATIONS {
            self.violations.remove(0);
        }
        self.violations.push(Violation {
            module: w.name.clone(),
            function,
            status,
        });
        let st = self.mod_state(w.id, &w.name);
        if !st.logged.contains(&(function, status)) {
            st.logged.push((function, status));
            self.pending_logs.push(format!(
                "[{}] {NS}.{function} refused (status {status}); further identical refusals are not logged",
                w.name
            ));
        }
        status
    }

    fn limit_for(&self, w: &Who) -> usize {
        if w.trusted {
            usize::MAX
        } else {
            self.mod_player_limits
                .get(&w.name)
                .copied()
                .unwrap_or(self.mod_player_limit)
        }
    }

    fn active_count(&self, module: u32) -> usize {
        self.players
            .values()
            .filter(|p| !p.stopped && p.owner_module == module)
            .count()
    }

    fn resolve_bytes(&self, w: &Who, path: &str) -> Option<Arc<[u8]>> {
        if let Some(bytes) = self.mods.get(&w.id).and_then(|st| st.assets.get(path)) {
            return Some(bytes.clone());
        }
        if let Some(bytes) = self.assets.get(path) {
            return Some(bytes.clone());
        }
        if w.trusted {
            #[cfg(not(target_arch = "wasm32"))]
            if let Ok(bytes) = std::fs::read(path) {
                return Some(Arc::from(bytes));
            }
        }
        None
    }

    fn lookup(
        &mut self,
        w: &Who,
        function: &'static str,
        handle: i64,
    ) -> Result<&PlayerRecord, i32> {
        let valid = split_handle(handle).is_some();
        let state = if valid {
            self.players
                .get(&handle)
                .filter(|p| !p.stopped)
                .map(|p| p.owner_module)
        } else {
            None
        };
        match state {
            None => Err(self.deny(w, function, STATUS_BAD_HANDLE)),
            // A foreign handle looks exactly like a missing one.
            Some(owner) if owner != w.id && !w.trusted => {
                Err(self.deny(w, function, STATUS_BAD_HANDLE))
            }
            Some(_) => Ok(self
                .players
                .get(&handle)
                .expect("player record verified above")),
        }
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

    fn push(&mut self, w: &Who, op: Op) {
        self.seq += 1;
        self.ops.push((w.id, self.seq, op));
    }

    fn play(&mut self, w: &Who, path: &str, looping: bool) -> i64 {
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
        self.players.insert(
            handle,
            PlayerRecord {
                owner_module: w.id,
                player_id: None,
                texture: TextureHandle::NONE,
                stopped: false,
            },
        );
        self.push(
            w,
            Op::Play {
                handle,
                bytes,
                looping,
            },
        );
        handle
    }

    fn texture(&mut self, w: &Who, handle: i64) -> u32 {
        match self.lookup(w, "texture", handle) {
            Ok(rec) => rec.texture.id,
            Err(_) => 0,
        }
    }

    fn pause(&mut self, w: &Who, handle: i64) -> i32 {
        if let Err(s) = self.lookup(w, "pause", handle) {
            return s;
        }
        if let Err(s) = self.reserve_op(w, "pause") {
            return s;
        }
        self.push(w, Op::Pause { handle });
        STATUS_OK
    }

    fn resume(&mut self, w: &Who, handle: i64) -> i32 {
        if let Err(s) = self.lookup(w, "resume", handle) {
            return s;
        }
        if let Err(s) = self.reserve_op(w, "resume") {
            return s;
        }
        self.push(w, Op::Resume { handle });
        STATUS_OK
    }

    fn seek(&mut self, w: &Who, handle: i64, secs: f64) -> i32 {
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

    fn stop(&mut self, w: &Who, handle: i64) -> i32 {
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
    fn skip(&mut self, w: &Who, handle: i64) -> i32 {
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

/// Resource configuring and tracking script/mod video access.
///
/// Cheap to clone (`Arc<Mutex<_>>`); inserted into [`Engine`] when [`register`] succeeds.
#[derive(Clone)]
pub struct VideoScripts {
    shared: Arc<Mutex<Inner>>,
}

const _: fn() = || {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<VideoScripts>();
};

impl Default for VideoScripts {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoScripts {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Mutex::new(Inner::new())),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers named WebM bytes so scripts and mods can play them via `video.play(path, looping)`
    /// on both native and web targets.
    pub fn add_asset(&self, path: impl Into<String>, bytes: impl Into<Arc<[u8]>>) {
        self.lock().assets.insert(path.into(), bytes.into());
    }

    /// Sets the maximum number of simultaneous active players per mod (default `8`).
    pub fn set_mod_player_limit(&self, limit: usize) {
        self.lock().mod_player_limit = limit;
    }

    /// Overrides the active player limit for a single mod by module name.
    pub fn set_mod_player_limit_for(&self, module: &str, limit: usize) {
        self.lock()
            .mod_player_limits
            .insert(module.to_string(), limit);
    }

    /// Number of active (non-stopped) script players currently owned by `module`.
    pub fn active_players_of(&self, module: &str) -> usize {
        let g = self.lock();
        g.mods
            .iter()
            .filter(|(_, st)| st.name == module)
            .map(|(id, _)| g.active_count(*id))
            .sum()
    }

    /// Recent violations recorded for diagnostics and tests (up to 64, oldest first).
    pub fn violations(&self) -> Vec<Violation> {
        self.lock().violations.clone()
    }

    pub fn clear_violations(&self) {
        self.lock().violations.clear();
    }
}

struct VideoAssetHandler {
    shared: Arc<Mutex<Inner>>,
}

impl AssetHandler for VideoAssetHandler {
    fn matches(&self, path: &str) -> bool {
        path.to_ascii_lowercase().ends_with(".webm")
    }

    fn check(&mut self, _m: &Manifest, path: &str, bytes: &[u8]) -> Result<(), String> {
        WebmFile::parse(Arc::from(bytes))
            .map(|_| ())
            .map_err(|e| format!("{path} is not a usable WebM video: {e}"))
    }

    fn commit(
        &mut self,
        id: ModuleId,
        m: &Manifest,
        path: &str,
        bytes: &[u8],
        _res: &mut Resources,
    ) {
        let mut g = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let st = g.mod_state(id.0, &m.id);
        st.assets.insert(path.to_string(), Arc::from(bytes));
    }

    fn unload(&mut self, id: ModuleId, _res: &mut Resources) {
        let mut g = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) = g.mods.get_mut(&id.0) {
            st.assets.clear();
        }
    }
}

fn who(c: &mut Caller<'_, ScriptHost>) -> Result<Who, Trap> {
    let h = c.host();
    let id = h
        .current_module()
        .ok_or_else(|| Trap::Host("video: called outside a module".into()))?;
    let name = h.module_name(id).unwrap_or("?").to_string();
    Ok(Who {
        id: id.0,
        name,
        trusted: !h.is_mod(id),
    })
}

fn run<R>(
    c: &mut Caller<'_, ScriptHost>,
    shared: &Arc<Mutex<Inner>>,
    f: impl FnOnce(&mut Inner, &Who) -> R,
) -> Result<R, Trap> {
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

/// Registers the `video` namespace, `video.finished` event, host functions, and mod `.webm`
/// asset handler. Inserts [`VideoScripts`] as an engine resource and returns it.
pub(crate) fn register(engine: &mut Engine) -> Option<VideoScripts> {
    if !engine.api_open() {
        global_warn(
            "[video] scripting API not registered: API registration is closed (add VideoPlugin before the game loop starts)",
        );
        return None;
    }
    match register_all(engine) {
        Ok(scripts) => {
            engine.add_asset_handler(VideoAssetHandler {
                shared: scripts.shared.clone(),
            });
            // A script must not forge `video.finished` (it carries other modules' handles).
            engine.scripting_mut().set_host_only_event("video.finished");
            engine.insert_resource(scripts.clone());
            Some(scripts)
        }
        Err(e) => {
            global_warn(&format!("[video] scripting API not registered: {e}"));
            None
        }
    }
}

fn register_all(engine: &mut Engine) -> Result<VideoScripts, String> {
    let map_err =
        |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let shared = Arc::new(Mutex::new(Inner::new()));

    map_err(engine.define_namespace(
        NS,
        1,
        OWNER,
        "Video playback for scripts and mods. `play` returns a positive `i64` player handle or a negative status (-2 not found, -3 player limit, -5 bad argument). Other functions return a status: 0 ok, 1 bad handle (unknown, stopped, or not yours), 2 not found, 3 limit (players or 256 calls per frame for a mod), 5 bad argument. `texture` returns the `TextureHandle` id (0 until the frame's pump creates the player, or if invalid/denied). A mod can only control players it started (another module's handle is a bad handle). `video.finished` (payload VideoFinished) is delivered only to the module that started the player, when a non-looping player ends; scripts cannot send it.",
    ))?;

    engine
        .register_struct(
            StructDesc::new(FINISHED_STRUCT, FINISHED_SIZE as u32, 8)
                .doc("Payload of video.finished: a non-looping video player reached the end.")
                .field(
                    FieldDesc::new("player", 0, Prim::I64, 1)
                        .with_doc("The player handle returned by video.play."),
                ),
        )
        .map_err(|e| e.to_string())?;

    map_err(
        engine.register_event(
            EventDesc::new(NS, "finished")
                .payload(FINISHED_STRUCT)
                .doc("Emitted when a non-looping script video player finishes playback."),
        ),
    )?;

    map_err(
        engine.register_event(
            EventDesc::new(NS, "skipped")
                .payload(FINISHED_STRUCT)
                .doc("Emitted after video.skip: the player was stopped as skipped (video.finished is not sent for it)."),
        ),
    )?;

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "play")
            .doc("Start playing a WebM video at `path` (from registered/mod assets, or filesystem for trusted scripts). Returns a positive player handle or a negative status (-2 not found, -3 limit, -5 bad argument).")
            .param("path", T::Str)
            .param("looping", T::Bool)
            .result("player", T::I64),
        move |c, a, r| {
            let (path, looping) = (c.read_str(a.str(0)?)?, a.bool(1)?);
            let h = run(c, &s, |g, w| g.play(w, &path, looping))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "texture")
            .doc("Return the TextureHandle id for `player`, or 0 if the handle is invalid, denied, or not yet pumped.")
            .param("player", T::I64)
            .result("texture", T::I32),
        move |c, a, r| {
            let h = a.i64(0)?;
            let id = run(c, &s, |g, w| g.texture(w, h))?;
            r.set_i32(0, id as i32)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "pause")
            .doc("Pause `player`. Returns status code.")
            .param("player", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let h = a.i64(0)?;
            let st = run(c, &s, |g, w| g.pause(w, h))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "resume")
            .doc("Resume `player`. Returns status code.")
            .param("player", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let h = a.i64(0)?;
            let st = run(c, &s, |g, w| g.resume(w, h))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "seek")
            .doc("Seek `player` to `secs` seconds (>= 0). Returns status code.")
            .param("player", T::I64)
            .param("secs", T::F64)
            .result("status", T::I32),
        move |c, a, r| {
            let (h, secs) = (a.i64(0)?, a.f64(1)?);
            let st = run(c, &s, |g, w| g.seek(w, h, secs))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "stop")
            .doc("Stop and release `player`. Returns status code.")
            .param("player", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let h = a.i64(0)?;
            let st = run(c, &s, |g, w| g.stop(w, h))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "skip")
            .doc("Skip `player`: stop and release it and report it with the video.skipped event instead of video.finished. Returns status code.")
            .param("player", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let h = a.i64(0)?;
            let st = run(c, &s, |g, w| g.skip(w, h))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(VideoScripts { shared })
}

/// Applies queued script video operations onto [`Videos`], refreshes synced texture handles,
/// cleans up unloaded modules' players, and forwards [`VideoEvent::Finished`] / [`VideoEvent::Skipped`]
/// as `video.finished` / `video.skipped` script events.
pub(crate) fn pump(
    scripts: &VideoScripts,
    videos: &mut crate::player::Videos,
    cx: &mut efeengine_core::prelude::Ctx<'_>,
    events: &[VideoEvent],
) {
    let (unloaded_pids, mut ops) = {
        let mut g = scripts.lock();
        g.begin_frame();

        let gone: Vec<u32> = g
            .mods
            .keys()
            .copied()
            .filter(|&m| !cx.scripting.is_loaded(ModuleId(m)))
            .collect();
        let mut pids_to_stop = Vec::new();
        for m in &gone {
            g.mods.remove(m);
        }
        if !gone.is_empty() {
            g.ops.retain(|(om, _, _)| !gone.contains(om));
            let dead_handles: Vec<i64> = g
                .players
                .iter()
                .filter(|(_, rec)| gone.contains(&rec.owner_module))
                .map(|(&h, _)| h)
                .collect();
            for h in dead_handles {
                if let Some(rec) = g.players.remove(&h)
                    && let Some(pid) = rec.player_id
                {
                    g.by_player_id.remove(&pid);
                    pids_to_stop.push(pid);
                }
            }
        }

        let ops = std::mem::take(&mut g.ops);
        (pids_to_stop, ops)
    };

    for pid in unloaded_pids {
        videos.stop(pid);
    }

    ops.sort_by_key(|(m, seq, _)| (*m, *seq));

    for (_, _, op) in ops {
        match op {
            Op::Play {
                handle,
                bytes,
                looping,
            } => match videos.add_bytes(bytes) {
                Ok(vh) => {
                    let pid = videos.play(vh, PlayVideo::new().looping(looping));
                    let tex = videos.texture(pid);
                    let mut g = scripts.lock();
                    let still_alive = g.players.get(&handle).is_some_and(|r| !r.stopped);
                    if still_alive {
                        if let Some(rec) = g.players.get_mut(&handle) {
                            rec.player_id = Some(pid);
                            rec.texture = tex;
                        }
                        g.by_player_id.insert(pid, handle);
                    } else {
                        drop(g);
                        videos.stop(pid);
                    }
                }
                Err(err) => {
                    global_warn(&format!(
                        "[video] failed to start script player {handle}: {err}"
                    ));
                    let mut g = scripts.lock();
                    g.players.remove(&handle);
                }
            },
            Op::Pause { handle } => {
                let pid = scripts
                    .lock()
                    .players
                    .get(&handle)
                    .and_then(|r| r.player_id);
                if let Some(pid) = pid {
                    videos.pause(pid);
                }
            }
            Op::Resume { handle } => {
                let pid = scripts
                    .lock()
                    .players
                    .get(&handle)
                    .and_then(|r| r.player_id);
                if let Some(pid) = pid {
                    videos.resume(pid);
                }
            }
            Op::Seek { handle, secs } => {
                let pid = scripts
                    .lock()
                    .players
                    .get(&handle)
                    .and_then(|r| r.player_id);
                if let Some(pid) = pid {
                    videos.seek(pid, secs);
                }
            }
            Op::Stop { handle } => {
                let pid = {
                    let mut g = scripts.lock();
                    let pid = g.players.remove(&handle).and_then(|r| r.player_id);
                    if let Some(pid) = pid {
                        g.by_player_id.remove(&pid);
                    }
                    pid
                };
                if let Some(pid) = pid {
                    videos.stop(pid);
                }
            }
            Op::Skip { handle } => {
                let pid = scripts.lock().players.get(&handle).and_then(|r| r.player_id);
                match pid {
                    // the record stays until the `Skipped` event below reaches the owner
                    Some(pid) => {
                        if !videos.skip(pid) {
                            // already finished: nothing to report
                            let mut g = scripts.lock();
                            g.players.remove(&handle);
                            g.by_player_id.remove(&pid);
                        }
                    }
                    None => {
                        scripts.lock().players.remove(&handle);
                    }
                }
            }
        }
    }

    // Refresh synced TextureHandles for active players and emit `video.finished` script events.
    let mut script_events = Vec::new();
    {
        let mut g = scripts.lock();
        let active_pids: Vec<(i64, PlayerId)> = g
            .players
            .iter()
            .filter_map(|(&h, rec)| {
                if !rec.stopped {
                    rec.player_id.map(|pid| (h, pid))
                } else {
                    None
                }
            })
            .collect();
        for (h, pid) in active_pids {
            let tex = videos.texture(pid);
            if !tex.is_none()
                && let Some(rec) = g.players.get_mut(&h)
            {
                rec.texture = tex;
            }
        }

        for ev in events {
            match ev {
                VideoEvent::Finished(pid) => {
                    if let Some(&handle) = g.by_player_id.get(pid)
                        && let Some(rec) = g.players.get(&handle)
                        && !rec.stopped
                    {
                        script_events.push((rec.owner_module, handle, "finished"));
                    }
                }
                VideoEvent::Skipped(pid) => {
                    if let Some(handle) = g.by_player_id.remove(pid)
                        && let Some(rec) = g.players.remove(&handle)
                    {
                        script_events.push((rec.owner_module, handle, "skipped"));
                    }
                }
                _ => {}
            }
        }
    }

    for (module, handle, name) in script_events {
        if let Err(e) = cx.send_script_event_to(
            ModuleId(module),
            &format!("{NS}.{name}"),
            &handle.to_le_bytes(),
        ) {
            global_warn(&format!("[video] video.{name} not sent: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mod_who(id: u32, name: &str) -> Who {
        Who {
            id,
            name: name.to_string(),
            trusted: false,
        }
    }

    fn trusted_who(id: u32, name: &str) -> Who {
        Who {
            id,
            name: name.to_string(),
            trusted: true,
        }
    }

    #[test]
    fn handle_round_trip_and_invalid_values() {
        let h = handle_of(0, 1);
        assert!(h > 0);
        assert_eq!(split_handle(h), Some((0, 1)));

        let h2 = handle_of(7, 42);
        assert!(h2 > 0);
        assert_eq!(split_handle(h2), Some((7, 42)));

        assert_eq!(split_handle(0), None);
        assert_eq!(split_handle(-1), None);
        assert_eq!(split_handle(1), None); // hi == 0
        assert_eq!(split_handle(1i64 << 32), None); // lo == 0
    }

    #[test]
    fn mod_play_enforces_assets_and_player_limit() {
        let scripts = VideoScripts::new();
        scripts.add_asset("intro.webm", Arc::<[u8]>::from(b"fake-webm".as_slice()));
        scripts.set_mod_player_limit(2);

        let w = mod_who(0, "mod_a");
        let mut g = scripts.lock();

        // Bad argument
        assert_eq!(g.play(&w, "", false), -(STATUS_BAD_ARG as i64));
        assert_eq!(g.play(&w, "bad\0path", false), -(STATUS_BAD_ARG as i64));

        // Not found (mods cannot load arbitrary filesystem paths)
        assert_eq!(g.play(&w, "Cargo.toml", false), -(STATUS_NOT_FOUND as i64));

        // Play up to limit (2)
        let h1 = g.play(&w, "intro.webm", false);
        let h2 = g.play(&w, "intro.webm", true);
        assert!(h1 > 0 && h2 > 0 && h1 != h2);
        assert_eq!(g.active_count(0), 2);

        // Third exceeds limit
        assert_eq!(g.play(&w, "intro.webm", false), -(STATUS_LIMIT as i64));

        // Stopping one frees a slot immediately
        assert_eq!(g.stop(&w, h1), STATUS_OK);
        assert_eq!(g.active_count(0), 1);
        let h3 = g.play(&w, "intro.webm", false);
        assert!(h3 > 0);
    }

    #[test]
    fn ownership_blocks_cross_mod_control_but_allows_trusted_scripts() {
        let scripts = VideoScripts::new();
        scripts.add_asset("cutscene.webm", Arc::<[u8]>::from(b"fake-webm".as_slice()));

        let mod_a = mod_who(1, "mod_a");
        let mod_b = mod_who(2, "mod_b");
        let game = trusted_who(3, "game_script");

        let mut g = scripts.lock();
        let h = g.play(&mod_a, "cutscene.webm", false);
        assert!(h > 0);

        // Set a non-zero texture to verify `video.texture` respects ownership
        g.players.get_mut(&h).unwrap().texture = TextureHandle { id: 77 };
        assert_eq!(g.texture(&mod_a, h), 77);

        // Mod B cannot control or inspect Mod A's player; a foreign handle looks exactly like a
        // missing one (BAD_HANDLE), so mods cannot probe for other mods' players.
        assert_eq!(g.pause(&mod_b, h), STATUS_BAD_HANDLE);
        assert_eq!(g.resume(&mod_b, h), STATUS_BAD_HANDLE);
        assert_eq!(g.seek(&mod_b, h, 1.5), STATUS_BAD_HANDLE);
        assert_eq!(g.stop(&mod_b, h), STATUS_BAD_HANDLE);
        assert_eq!(g.texture(&mod_b, h), 0);
        assert_eq!(g.pause(&mod_b, 999_999), g.pause(&mod_b, h));
        assert!(g.violations.iter().all(|v| v.status != STATUS_DENIED));
        assert_eq!(g.seek(&mod_a, h, -0.5), STATUS_BAD_ARG);
        assert_eq!(g.seek(&mod_a, h, f64::NAN), STATUS_BAD_ARG);

        // Trusted game script can control any player
        assert_eq!(g.texture(&game, h), 77);
        assert_eq!(g.pause(&game, h), STATUS_OK);
        assert_eq!(g.resume(&game, h), STATUS_OK);
        assert_eq!(g.seek(&game, h, 2.0), STATUS_OK);
        assert_eq!(g.stop(&game, h), STATUS_OK);

        // Once stopped, handle is no longer valid
        assert_eq!(g.pause(&mod_a, h), STATUS_BAD_HANDLE);
        assert_eq!(g.texture(&mod_a, h), 0);
    }

    #[test]
    fn skip_follows_the_stop_rules() {
        let scripts = scripts_with_asset();
        let (a, b) = (mod_who(1, "a"), mod_who(2, "b"));
        let game = trusted_who(3, "game");
        let mut g = scripts.lock();
        let h = g.play(&a, "a.webm", false);
        // foreign and unknown handles look the same
        assert_eq!(g.skip(&b, h), STATUS_BAD_HANDLE);
        assert_eq!(g.skip(&b, 424_242), STATUS_BAD_HANDLE);
        assert_eq!(g.skip(&a, 0), STATUS_BAD_HANDLE);
        assert_eq!(g.skip(&a, h), STATUS_OK);
        // the slot is free at once, the handle is dead, and the record waits for the event
        assert_eq!(g.active_count(1), 0);
        assert_eq!(g.skip(&a, h), STATUS_BAD_HANDLE);
        assert_eq!(g.stop(&a, h), STATUS_BAD_HANDLE);
        assert!(g.players.contains_key(&h));
        assert!(matches!(g.ops.last(), Some((_, _, Op::Skip { handle })) if *handle == h));
        // trusted scripts may skip any player
        let h2 = g.play(&a, "a.webm", false);
        assert_eq!(g.skip(&game, h2), STATUS_OK);
    }

    #[test]
    fn skip_counts_against_the_op_cap_and_refusals_do_not() {
        let scripts = scripts_with_asset();
        scripts.set_mod_player_limit(1000);
        let w = mod_who(0, "m");
        let game = trusted_who(1, "game");
        let mut g = scripts.lock();
        let handles: Vec<i64> = (0..255).map(|_| g.play(&w, "a.webm", false)).collect();
        assert!(handles.iter().all(|&h| h > 0));
        // 255 plays used 255 ops: one more fits, then the cap bites and the handle stays valid
        assert_eq!(g.skip(&w, handles[0]), STATUS_OK);
        assert_eq!(g.skip(&w, handles[1]), STATUS_LIMIT);
        assert_eq!(g.active_count(0), 254);
        // refused (bad handle) calls used nothing
        g.begin_frame();
        for _ in 0..400 {
            assert_eq!(g.skip(&w, 777), STATUS_BAD_HANDLE);
        }
        assert_eq!(g.skip(&w, handles[1]), STATUS_OK);
        // trusted scripts are not capped
        for &h in &handles[2..] {
            assert_eq!(g.skip(&game, h), STATUS_OK);
        }
    }

    #[test]
    fn mod_package_assets_are_isolated_per_module() {
        let scripts = VideoScripts::new();
        let mod_a = mod_who(10, "alpha");
        let mod_b = mod_who(11, "beta");

        {
            let mut g = scripts.lock();
            g.mod_state(10, "alpha").assets.insert(
                "secret.webm".into(),
                Arc::<[u8]>::from(b"alpha-bytes".as_slice()),
            );

            assert!(g.play(&mod_b, "secret.webm", false) == -(STATUS_NOT_FOUND as i64));
            assert!(g.play(&mod_a, "secret.webm", false) > 0);
        }
    }

    fn scripts_with_asset() -> VideoScripts {
        let scripts = VideoScripts::new();
        scripts.add_asset("a.webm", Arc::<[u8]>::from(b"fake-webm".as_slice()));
        scripts
    }

    #[test]
    fn a_mod_is_capped_at_256_ops_per_frame() {
        let scripts = scripts_with_asset();
        scripts.set_mod_player_limit(1000);
        let w = mod_who(0, "m");
        let game = trusted_who(1, "game");
        let mut g = scripts.lock();
        let h = g.play(&w, "a.webm", false); // 1 op
        assert!(h > 0);
        for i in 0..255 {
            assert_eq!(g.pause(&w, h), STATUS_OK, "call {i}");
        }
        assert_eq!(g.resume(&w, h), STATUS_LIMIT);
        assert_eq!(g.seek(&w, h, 1.0), STATUS_LIMIT);
        assert_eq!(g.stop(&w, h), STATUS_LIMIT);
        assert_eq!(g.play(&w, "a.webm", false), -(STATUS_LIMIT as i64));
        // texture is a query and does not count
        assert_eq!(g.texture(&w, h), 0);
        // the refused play left no record and no quota behind
        assert_eq!(g.active_count(0), 1);
        // other mods are not affected, and trusted scripts are not capped
        let other = mod_who(2, "other");
        assert!(g.play(&other, "a.webm", false) > 0);
        for _ in 0..300 {
            assert_eq!(g.pause(&game, h), STATUS_OK);
        }
        // the pump resets the count
        g.begin_frame();
        assert_eq!(g.resume(&w, h), STATUS_OK);
        // refusals are logged once per (function, status) but recorded each time
        assert!(g.violations.iter().any(|v| v.function == "resume" && v.status == STATUS_LIMIT));
        let limit_logs = g.pending_logs.iter().filter(|l| l.contains("status 3")).count();
        assert_eq!(limit_logs, 4, "{:?}", g.pending_logs);
    }

    #[test]
    fn refused_calls_do_not_use_up_the_op_quota() {
        let scripts = scripts_with_asset();
        let w = mod_who(0, "m");
        let mut g = scripts.lock();
        for _ in 0..400 {
            assert_eq!(g.pause(&w, 12345), STATUS_BAD_HANDLE);
            assert_eq!(g.seek(&w, 12345, f64::NAN), STATUS_BAD_ARG);
            assert_eq!(g.play(&w, "missing.webm", false), -(STATUS_NOT_FOUND as i64));
        }
        assert!(g.ops.is_empty());
        assert!(g.play(&w, "a.webm", false) > 0);
    }

    #[test]
    fn mods_are_capped_together_per_frame() {
        let scripts = scripts_with_asset();
        scripts.set_mod_player_limit(usize::MAX);
        let mut g = scripts.lock();
        g.mod_ops_total = MAX_QUEUED_OPS;
        assert_eq!(g.play(&mod_who(0, "m"), "a.webm", false), -(STATUS_LIMIT as i64));
        assert!(g.play(&trusted_who(1, "game"), "a.webm", false) > 0);
        g.begin_frame();
        assert!(g.play(&mod_who(0, "m"), "a.webm", false) > 0);
    }

    #[test]
    fn arguments_are_validated() {
        let scripts = scripts_with_asset();
        let w = mod_who(0, "m");
        let game = trusted_who(1, "game");
        let mut g = scripts.lock();
        let long = "a".repeat(MAX_PATH_BYTES + 1);
        for who in [&w, &game] {
            assert_eq!(g.play(who, "", false), -(STATUS_BAD_ARG as i64));
            assert_eq!(g.play(who, "a\0b", false), -(STATUS_BAD_ARG as i64));
            assert_eq!(g.play(who, &long, false), -(STATUS_BAD_ARG as i64));
        }
        assert!(g.ops.is_empty() && g.players.is_empty());
        let h = g.play(&w, "a.webm", false);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(g.seek(&w, h, bad), STATUS_BAD_ARG);
            assert_eq!(g.seek(&game, h, bad), STATUS_BAD_ARG);
        }
        assert_eq!(g.seek(&w, h, 0.0), STATUS_OK);
        assert_eq!(g.pause(&w, 0), STATUS_BAD_HANDLE);
        assert_eq!(g.stop(&w, -3), STATUS_BAD_HANDLE);
    }

    #[test]
    fn violations_are_recorded_and_logged_once() {
        let scripts = scripts_with_asset();
        let w = mod_who(0, "m");
        let mut g = scripts.lock();
        for _ in 0..3 {
            g.pause(&w, 0);
        }
        assert_eq!(g.violations.len(), 3);
        assert_eq!(g.violations[0].function, "pause");
        assert_eq!(g.violations[0].status, STATUS_BAD_HANDLE);
        assert_eq!(g.pending_logs.len(), 1);
        for _ in 0..100 {
            g.stop(&w, 0);
        }
        assert_eq!(g.violations.len(), MAX_VIOLATIONS);
    }

    #[test]
    fn registers_video_namespace_event_and_host_functions() {
        let mut engine = Engine::with_config(EngineConfig {
            headless: true,
            ..Default::default()
        })
        .expect("headless engine");
        let scripts = register(&mut engine).expect("video scripting should register");
        scripts.add_asset("test.webm", Arc::<[u8]>::from(b"test".as_slice()));

        let index = engine.api_index();
        assert!(index.namespace(NS).is_some());
        assert!(index.event(NS, "finished").is_some());
        assert!(index.event(NS, "skipped").is_some());
        for fn_name in ["play", "texture", "pause", "resume", "seek", "stop", "skip"] {
            assert!(
                index.function(NS, fn_name).is_some(),
                "missing video.{fn_name}"
            );
        }
        assert!(engine.resources().get::<VideoScripts>().is_some());
    }
}
