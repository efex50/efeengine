//! `VideoScripts` resource, mod asset handler, host registration and main-thread pump.

use std::sync::{Arc, Mutex, MutexGuard};

use efeengine_core::ecs::Resources;
use efeengine_core::efemod::Manifest;
use efeengine_core::efevm::{ApiType as T, Caller, EventDesc, FieldDesc, HostFn, HostOk, Prim, StructDesc, Trap};
use efeengine_core::mods::AssetHandler;
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId, ScriptHost};

use super::state::{FINISHED_SIZE, FINISHED_STRUCT, Inner, NS, OWNER, Op, SKIPPED_SIZE, SKIPPED_STRUCT, Violation, Who};
use crate::backend::{PlayVideo, PlayerId, VideoEvent};
use crate::webm::WebmFile;

/// Resource configuring and tracking script/mod video access.
///
/// Cheap to clone (`Arc<Mutex<_>>`); inserted into [`efeengine_core::prelude::Engine`] when [`register`] succeeds.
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
        Self { shared: Arc::new(Mutex::new(Inner::new())) }
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Inner> {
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
        self.lock().mod_player_limits.insert(module.to_string(), limit);
    }

    /// Number of active (non-stopped) script players currently owned by `module`.
    pub fn active_players_of(&self, module: &str) -> usize {
        let g = self.lock();
        g.mods.iter().filter(|(_, st)| st.name == module).map(|(id, _)| g.active_count(*id)).sum()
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
        WebmFile::parse(Arc::from(bytes)).map(|_| ()).map_err(|e| format!("{path} is not a usable WebM video: {e}"))
    }

    fn commit(&mut self, id: ModuleId, m: &Manifest, path: &str, bytes: &[u8], _res: &mut Resources) {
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
    let id = h.current_module().ok_or_else(|| Trap::Host("video: called outside a module".into()))?;
    let name = h.module_name(id).unwrap_or("?").to_string();
    Ok(Who { id: id.0, name, trusted: !h.is_mod(id) })
}

fn run<R>(c: &mut Caller<'_, ScriptHost>, shared: &Arc<Mutex<Inner>>, f: impl FnOnce(&mut Inner, &Who) -> R) -> Result<R, Trap> {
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

/// Registers the `video` namespace, `video.finished` and `video.skipped` events, host functions,
/// and mod `.webm` asset handler. Inserts [`VideoScripts`] as an engine resource and returns it.
pub(crate) fn register(engine: &mut Engine) -> Option<VideoScripts> {
    if !engine.api_open() {
        global_warn("[video] scripting API not registered: API registration is closed (add VideoPlugin before the game loop starts)");
        return None;
    }
    match register_all(engine) {
        Ok(scripts) => {
            engine.add_asset_handler(VideoAssetHandler { shared: scripts.shared.clone() });
            // Scripts must not forge `video.finished` or `video.skipped` (they carry player handles).
            engine.scripting_mut().set_host_only_event("video.finished");
            engine.scripting_mut().set_host_only_event("video.skipped");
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
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let shared = Arc::new(Mutex::new(Inner::new()));

    map_err(engine.define_namespace(
        NS,
        1,
        OWNER,
        "Video playback for scripts and mods. `play` returns a positive `i64` player handle or a negative status (-2 not found, -3 player limit, -5 bad argument). Other functions return a status: 0 ok, 1 bad handle (unknown, stopped, or not yours), 2 not found, 3 limit (players or 256 calls per frame for a mod), 5 bad argument. `texture` returns the `TextureHandle` id (0 until the frame's pump creates the player, or if invalid/denied). A mod can only control players it started (another module's handle is a bad handle). `video.finished` (payload VideoFinished) and `video.skipped` (payload VideoSkipped) are delivered only to the module that started the player; scripts cannot send either.",
    ))?;

    engine
        .register_struct(
            StructDesc::new(FINISHED_STRUCT, FINISHED_SIZE as u32, 8)
                .doc("Payload of video.finished: a non-looping video player reached the end.")
                .field(FieldDesc::new("player", 0, Prim::I64, 1).with_doc("The player handle returned by video.play.")),
        )
        .map_err(|e| e.to_string())?;

    engine
        .register_struct(
            StructDesc::new(SKIPPED_STRUCT, SKIPPED_SIZE as u32, 8)
                .doc("Payload of video.skipped: a video player was skipped and stopped.")
                .field(FieldDesc::new("player", 0, Prim::I64, 1).with_doc("The player handle returned by video.play.")),
        )
        .map_err(|e| e.to_string())?;

    map_err(engine.register_event(
        EventDesc::new(NS, "finished").payload(FINISHED_STRUCT).doc("Emitted when a non-looping script video player finishes playback."),
    ))?;

    map_err(
        engine.register_event(
            EventDesc::new(NS, "skipped")
                .payload(SKIPPED_STRUCT)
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
        HostFn::new(NS, "pause").doc("Pause `player`. Returns status code.").param("player", T::I64).result("status", T::I32),
        move |c, a, r| {
            let h = a.i64(0)?;
            let st = run(c, &s, |g, w| g.pause(w, h))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = shared.clone();
    reg!(
        HostFn::new(NS, "resume").doc("Resume `player`. Returns status code.").param("player", T::I64).result("status", T::I32),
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
        HostFn::new(NS, "stop").doc("Stop and release `player`. Returns status code.").param("player", T::I64).result("status", T::I32),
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

/// Applies queued script video operations onto [`crate::player::Videos`], refreshes synced texture handles,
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

        let gone: Vec<u32> = g.mods.keys().copied().filter(|&m| !cx.scripting.is_loaded(ModuleId(m))).collect();
        let mut pids_to_stop = Vec::new();
        for m in &gone {
            g.mods.remove(m);
        }
        if !gone.is_empty() {
            g.ops.retain(|(om, _, _)| !gone.contains(om));
            let dead_handles: Vec<i64> = g.players.iter().filter(|(_, rec)| gone.contains(&rec.owner_module)).map(|(&h, _)| h).collect();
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
            Op::Play { handle, bytes, looping } => match videos.add_bytes(bytes) {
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
                    global_warn(&format!("[video] failed to start script player {handle}: {err}"));
                    let mut g = scripts.lock();
                    g.players.remove(&handle);
                }
            },
            Op::Pause { handle } => {
                let pid = scripts.lock().players.get(&handle).and_then(|r| r.player_id);
                if let Some(pid) = pid {
                    videos.pause(pid);
                }
            }
            Op::Resume { handle } => {
                let pid = scripts.lock().players.get(&handle).and_then(|r| r.player_id);
                if let Some(pid) = pid {
                    videos.resume(pid);
                }
            }
            Op::Seek { handle, secs } => {
                let pid = scripts.lock().players.get(&handle).and_then(|r| r.player_id);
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

    // Refresh synced TextureHandles for active players and emit `video.finished` / `video.skipped` script events.
    let mut script_events = Vec::new();
    {
        let mut g = scripts.lock();
        let active_pids: Vec<(i64, PlayerId)> =
            g.players.iter().filter_map(|(&h, rec)| if rec.stopped { None } else { rec.player_id.map(|pid| (h, pid)) }).collect();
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
        if let Err(e) = cx.send_script_event_to(ModuleId(module), &format!("{NS}.{name}"), &handle.to_le_bytes()) {
            global_warn(&format!("[video] video.{name} not sent: {e}"));
        }
    }
}
