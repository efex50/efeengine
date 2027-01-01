//! `AudioScripts` resource, mod asset handler, clip registration and host call wrapper.

use std::sync::{Arc, Mutex, MutexGuard};

use efeengine_core::ecs::Resources;
use efeengine_core::efemod::Manifest;
use efeengine_core::efevm::{Caller, Trap};
use efeengine_core::mods::AssetHandler;
use efeengine_core::prelude::global_warn;
use efeengine_core::scripting::{LogLevel, ModuleId, ScriptHost};

use super::state::{Inner, PRELOAD_CLIP_BYTES, PRELOAD_MOD_BYTES, Slot, Violation, Who, decoded_bytes, probe_clip};
use crate::audio::Audio;
use crate::clip::{ClipMode, Clips};
use crate::types::{ClipHandle, VoiceId};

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

pub(super) struct AudioAssetHandler {
    pub(super) shared: Arc<Mutex<Inner>>,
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
pub(super) fn register_clip(clips: &mut Clips, bytes: &Arc<[u8]>, mod_used: Option<u64>) -> (Slot, u64) {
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
