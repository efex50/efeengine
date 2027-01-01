//! Main-thread pump applying queued audio script operations and sending `audio.finished`.

use std::collections::HashSet;

use efeengine_core::prelude::*;
use efeengine_core::scripting::ModuleId;

use super::assets::{AudioScripts, register_clip};
use super::state::{ClipRef, NS, Op, Slot};
use crate::audio::Audio;
use crate::clip::Clips;
use crate::types::{AudioEvent, VoiceId};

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
