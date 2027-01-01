//! Registration of the `audio` script namespace, `audio.finished` event and host functions.

use std::sync::{Arc, Mutex};

use efeengine_core::efevm::{ApiType as T, EventDesc, FieldDesc, HostFn, HostOk, Prim, StructDesc};
use efeengine_core::prelude::*;

use super::assets::{AudioAssetHandler, AudioScripts, run};
use super::state::{FINISHED_SIZE, FINISHED_STRUCT, Inner, NS, OWNER};
use crate::effects::{BusEffect, LowPass, Reverb};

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
