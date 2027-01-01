//! Unit tests for audio scripting.

use std::sync::Arc;

use efeengine_core::prelude::{Engine, EngineConfig, Vec2};

use super::assets::AudioScripts;
use super::pump::apply;
use super::register::register;
#[cfg(not(target_arch = "wasm32"))]
use super::state::MAX_NATIVE_CLIP_BYTES;
use super::state::{
    ClipRef, Inner, MAX_OPS_PER_FRAME, MAX_POSITION, MAX_QUEUED_OPS, MAX_VIOLATIONS, NS, Op, STATUS_BAD_ARG, STATUS_BAD_CLIP,
    STATUS_BAD_HANDLE, STATUS_DENIED, STATUS_LIMIT, STATUS_NOT_FOUND, STATUS_OK, Slot, Who, handle_of, split_handle,
};
use crate::audio::Audio;
use crate::effects::{BusEffect, LowPass, Reverb};
use crate::types::{Bus, ClipHandle, Tag, VoiceId};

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
