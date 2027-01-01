//! Unit tests for video scripting.

use std::sync::Arc;

use efeengine_core::prelude::{Engine, EngineConfig, TextureHandle};

use super::register::{VideoScripts, register};
#[cfg(not(target_arch = "wasm32"))]
use super::state::MAX_NATIVE_VIDEO_BYTES;
use super::state::{
    FINISHED_STRUCT, MAX_PATH_BYTES, MAX_QUEUED_OPS, MAX_VIOLATIONS, NS, Op, SKIPPED_STRUCT, STATUS_BAD_ARG, STATUS_BAD_HANDLE,
    STATUS_DENIED, STATUS_LIMIT, STATUS_NOT_FOUND, STATUS_OK, Who, handle_of, split_handle,
};

fn mod_who(id: u32, name: &str) -> Who {
    Who { id, name: name.to_string(), trusted: false }
}

fn trusted_who(id: u32, name: &str) -> Who {
    Who { id, name: name.to_string(), trusted: true }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_paths_load_for_trusted_scripts_within_the_size_limit() {
    let dir = std::env::temp_dir().join(format!("efe-video-native-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (ok, big) = (dir.join("ok.webm"), dir.join("big.webm"));
    std::fs::write(&ok, b"bytes").unwrap();
    std::fs::File::create(&big).unwrap().set_len(MAX_NATIVE_VIDEO_BYTES + 1).unwrap(); // sparse
    let (ok, big) = (ok.to_str().unwrap(), big.to_str().unwrap());

    let scripts = VideoScripts::new();
    let g = scripts.lock();
    assert!(g.resolve_bytes(&mod_who(0, "mod_a"), ok).is_none());
    assert_eq!(g.resolve_bytes(&trusted_who(1, "game"), ok).as_deref(), Some(b"bytes".as_slice()));
    assert!(g.resolve_bytes(&trusted_who(1, "game"), big).is_none());
    std::fs::remove_dir_all(&dir).unwrap();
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
        g.mod_state(10, "alpha").assets.insert("secret.webm".into(), Arc::<[u8]>::from(b"alpha-bytes".as_slice()));

        assert_eq!(g.play(&mod_b, "secret.webm", false), -(STATUS_NOT_FOUND as i64));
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
    let mut engine = Engine::with_config(EngineConfig { headless: true, ..Default::default() }).expect("headless engine");
    let scripts = register(&mut engine).expect("video scripting should register");
    scripts.add_asset("test.webm", Arc::<[u8]>::from(b"test".as_slice()));

    let index = engine.api_index();
    assert!(index.namespace(NS).is_some());
    assert_eq!(index.event(NS, "finished").and_then(|e| e.payload.as_deref()), Some(FINISHED_STRUCT));
    assert_eq!(index.event(NS, "skipped").and_then(|e| e.payload.as_deref()), Some(SKIPPED_STRUCT));
    assert!(index.struct_type(FINISHED_STRUCT).is_some());
    assert!(index.struct_type(SKIPPED_STRUCT).is_some());
    for fn_name in ["play", "texture", "pause", "resume", "seek", "stop", "skip"] {
        assert!(index.function(NS, fn_name).is_some(), "missing video.{fn_name}");
    }
    assert!(engine.resources().get::<VideoScripts>().is_some());
}
