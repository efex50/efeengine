//! The `audio` script namespace end to end (step A.7): a headless engine with `AudioPlugin`,
//! VM modules built with `ModuleBuilder`, one game module and one mod, a second game module that
//! must not receive the targeted `audio.finished`.
#![cfg(all(feature = "opus", feature = "vorbis", not(target_arch = "wasm32")))]

use std::sync::{Arc, Mutex};

use efeengine_audio::{AudioEvent, AudioPlugin, AudioScripts, HeadlessHandle};
use efeengine_core::efevm::ValType::F32;
use efeengine_core::efevm::{ApiType, FuncType, FunctionBuilder, HostFn, HostOk, Module, ModuleBuilder, Op};
use efeengine_core::mods::ModOptions;
use efeengine_core::prelude::*;
use efeengine_core::scripting::ScriptError;

const TONE: &[u8] = include_bytes!("fixtures/sine440_mono_44k.ogg");

type Reports = Arc<Mutex<Vec<(i64, i64)>>>;

fn import(mb: &mut ModuleBuilder, e: &Engine, ns: &str, name: &str) -> u32 {
    let idx = e.api_index();
    let f = idx
        .function(ns, name)
        .unwrap_or_else(|| panic!("missing {ns}.{name}"));
    mb.import(ns, name, f.func_type())
}

/// Guest memory: `100..108` "tone.ogg", `120..` the bus name, `264..268` the frame counter,
/// `256..264` the handle, `512..520` the event payload.
///
/// Frame 0: `audio.play("tone.ogg", volume, bus)`, reports `(play_tag, result)`; if `second_bus`
/// is given, a second play on it reports `(play_tag + 1, result)`. Every frame: each
/// `audio.finished` received is reported as `(event_tag, voice)`.
fn player(e: &Engine, bus: &[u8], volume: f32, play_tag: i64, event_tag: i64, second_bus: Option<&[u8]>) -> Module {
    let mut mb = ModuleBuilder::new();
    mb.event_ref("audio", "finished", Some(("AudioFinished", 8)));
    let play = import(&mut mb, e, "audio", "play");
    let ev_count = import(&mut mb, e, "engine.events", "count");
    let ev_read = import(&mut mb, e, "engine.events", "read");
    let report = import(&mut mb, e, "test", "report");
    mb.memory(1, None);
    mb.data(100, b"tone.ogg");
    mb.data(120, bus);
    if let Some(b) = second_bus {
        mb.data(140, b);
    }

    let mut f = FunctionBuilder::new(64);
    let lbl_events = f.new_label();
    let lbl_done = f.new_label();

    // step = mem[264]; mem[264] = step + 1
    f.const_i64(1, 0);
    f.load(Op::I32Load, 2, 1, 264);
    f.const_i32(3, 1);
    f.op3(Op::I32Add, 4, 2, 3);
    f.store(Op::I32Store, 4, 1, 264);
    f.const_i32(5, 0);
    f.op3(Op::I32Eq, 6, 2, 5);
    f.br_ifz(6, lbl_events);

    let play_call = |f: &mut FunctionBuilder, bus_ptr: i64, bus_len: i64, tag: i64| {
        f.const_i64(10, 100);
        f.const_i64(11, 8);
        f.const_f32(12, volume);
        f.const_i64(13, bus_ptr);
        f.const_i64(14, bus_len);
        f.call(play, 10);
        f.const_i64(20, tag);
        f.mov(21, 10);
        f.call(report, 20);
    };
    play_call(&mut f, 120, bus.len() as i64, play_tag);
    if let Some(b) = second_bus {
        play_call(&mut f, 140, b.len() as i64, play_tag + 1);
    }

    f.bind(lbl_events);
    f.const_i32(10, 0);
    f.call(ev_count, 10);
    f.const_i32(11, 0);
    f.op3(Op::I32GtS, 12, 10, 11);
    f.br_ifz(12, lbl_done);
    f.const_i32(10, 0);
    f.const_i32(11, 0);
    f.const_i64(12, 512);
    f.call(ev_read, 10);
    f.load(Op::I64Load, 21, 1, 512);
    f.const_i64(20, event_tag);
    f.call(report, 20);

    f.bind(lbl_done);
    f.ret(0);
    let id = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", id);
    mb.finish().expect("player module")
}

/// Reports `(tag, number of audio.finished events)` each frame it sees any.
fn listener(e: &Engine, tag: i64) -> Module {
    let mut mb = ModuleBuilder::new();
    mb.event_ref("audio", "finished", Some(("AudioFinished", 8)));
    let ev_count = import(&mut mb, e, "engine.events", "count");
    let report = import(&mut mb, e, "test", "report");
    mb.memory(1, None);
    let mut f = FunctionBuilder::new(64);
    let lbl_done = f.new_label();
    f.const_i32(10, 0);
    f.call(ev_count, 10);
    f.const_i32(11, 0);
    f.op3(Op::I32GtS, 12, 10, 11);
    f.br_ifz(12, lbl_done);
    f.const_i64(20, tag);
    f.op2(Op::I64ExtendI32S, 21, 10);
    f.call(report, 20);
    f.bind(lbl_done);
    f.ret(0);
    let id = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", id);
    mb.finish().expect("listener module")
}

fn rig() -> (Engine, Reports) {
    let mut engine = Engine::with_config(EngineConfig {
        fixed_dt: 1.0 / 60.0,
        ..EngineConfig::headless()
    })
    .expect("headless engine");
    engine.add_plugin(AudioPlugin::headless()).expect("AudioPlugin");
    engine
        .resources()
        .get::<AudioScripts>()
        .expect("AudioScripts resource")
        .add_asset("tone.ogg", Arc::<[u8]>::from(TONE));
    engine
        .define_namespace("test", 1, "testgame", "Test reporting helpers.")
        .expect("define_namespace");
    let reports: Reports = Arc::new(Mutex::new(Vec::new()));
    let cb = Arc::clone(&reports);
    engine
        .register_host_fn(
            HostFn::new("test", "report")
                .doc("Record a tagged value.")
                .param("tag", ApiType::I64)
                .param("val", ApiType::I64),
            move |_c, a, _r| {
                cb.lock().expect("lock").push((a.i64(0)?, a.i64(1)?));
                Ok(HostOk::Continue)
            },
        )
        .expect("register test.report");
    (engine, reports)
}

fn values(reports: &Reports, tag: i64) -> Vec<i64> {
    reports
        .lock()
        .expect("lock")
        .iter()
        .filter(|(t, _)| *t == tag)
        .map(|(_, v)| *v)
        .collect()
}

#[test]
fn audio_namespace_end_to_end_with_targeted_finished_events() {
    let (mut engine, reports) = rig();
    let scripts: AudioScripts = engine.resources().get::<AudioScripts>().expect("scripts").clone();
    let headless: HeadlessHandle = engine.resources().get::<HeadlessHandle>().expect("headless").clone();

    // Game module "game_a" plays on sfx; game module "game_b" only listens; mod "mod_m" tries
    // master (denied) and then music.
    let game_a = player(&engine, b"sfx", 0.5, 1, 5, None);
    let game_b = listener(&engine, 6);
    let mod_m = player(&engine, b"master", 9.0, 7, 9, Some(b"music"));
    let id_a = engine.load_module("game_a", &game_a.encode()).expect("load game_a");
    engine.load_module("game_b", &game_b.encode()).expect("load game_b");
    let id_m = engine
        .load_mod(
            &mod_m.encode(),
            ModOptions::new("mod_m").allow("engine.events").allow("test").allow("audio"),
        )
        .expect("load mod_m");

    // Rust side: the mixer's Finished events, and the broadcast view of audio.finished.
    let finished: Arc<Mutex<Vec<AudioEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let broadcast_seen = Arc::new(Mutex::new(0usize));
    let (fin, bc) = (Arc::clone(&finished), Arc::clone(&broadcast_seen));
    engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
        fin.lock().expect("lock").extend(
            cx.events::<AudioEvent>()
                .iter()
                .filter(|e| matches!(e, AudioEvent::Finished(_)))
                .cloned(),
        );
        *bc.lock().expect("lock") += cx.script_events("audio.finished").count();
    });

    // Frame 0 plays (and the pump starts the voices); frame 1 hands the commands to the mixer.
    engine.run_frames(2, 1.0 / 60.0);
    assert!(
        engine.scripting().log_lines().all(|l| l.level != efeengine_core::scripting::LogLevel::Error),
        "script errors: {:?}",
        engine.scripting().log_lines().map(|l| l.text.clone()).collect::<Vec<_>>()
    );
    let handle_a = values(&reports, 1)[0];
    assert!(handle_a > 0, "play returned {handle_a}");
    assert_eq!(handle_a >> 32, i64::from(id_a.0) + 1);
    let voice_a = scripts.voice_of(handle_a).expect("a started voice");
    assert_eq!(scripts.active_voices_of("game_a"), 1);

    // The mod: master is denied (-4), music works and the handle carries the mod's id.
    assert_eq!(values(&reports, 7), vec![-4]);
    let handle_m = values(&reports, 8)[0];
    assert!(handle_m > 0 && handle_m >> 32 == i64::from(id_m.0) + 1, "mod handle {handle_m}");
    assert!(scripts.voice_of(handle_m).is_some());
    assert_eq!(scripts.active_voices_of("mod_m"), 1);
    assert!(
        scripts
            .violations()
            .iter()
            .any(|v| v.module == "mod_m" && v.function == "play" && v.status == 4),
        "{:?}",
        scripts.violations()
    );

    // Let the 1 s clip play out, then let the engine see Finished and the scripts the event.
    let out = headless.render_secs(1.5);
    assert!(out.iter().any(|s| s.abs() > 0.05), "the clip was audible");
    engine.run_frames(4, 1.0 / 60.0);

    let seen = finished.lock().expect("lock").clone();
    assert!(seen.contains(&AudioEvent::Finished(voice_a)), "{seen:?}");
    // slots are free again
    assert_eq!(scripts.active_voices_of("game_a"), 0);
    assert_eq!(scripts.active_voices_of("mod_m"), 0);
    assert_eq!(scripts.voice_of(handle_a), None);

    // Each module received exactly its own handle; the other game module got nothing, and Rust
    // systems never see the targeted event.
    assert_eq!(values(&reports, 5), vec![handle_a]);
    assert_eq!(values(&reports, 9), vec![handle_m]);
    assert!(values(&reports, 6).is_empty(), "{:?}", values(&reports, 6));
    assert_eq!(*broadcast_seen.lock().expect("lock"), 0);
}

#[test]
fn a_mod_without_audio_in_its_grant_cannot_import_it() {
    let (mut engine, _reports) = rig();
    let m = player(&engine, b"sfx", 1.0, 1, 5, None);
    // `ModOptions::allowed` is the import allow-list a package's grant becomes.
    let err = engine
        .load_mod(&m.encode(), ModOptions::new("no_audio").allow("engine.events").allow("test"))
        .unwrap_err();
    match err {
        ScriptError::Disallowed { module, namespaces } => {
            assert_eq!(module, "no_audio");
            assert!(namespaces.iter().any(|i: &String| i == "audio"), "{namespaces:?}");
        }
        other => panic!("{other}"),
    }
    // with it, the same module loads
    engine
        .load_mod(&m.encode(), ModOptions::new("with_audio").allow("engine.events").allow("test").allow("audio"))
        .expect("loads with audio allowed");
}

#[test]
fn a_script_cannot_forge_audio_finished() {
    let (mut engine, _reports) = rig();
    // A mod granted `audio` and `engine.events` that sends `audio.finished` itself.
    let mut mb = ModuleBuilder::new();
    mb.event_ref("audio", "finished", Some(("AudioFinished", 8)));
    let send = import(&mut mb, &engine, "engine.events", "send");
    mb.memory(1, None);
    mb.data(100, &[0; 8]);
    let mut f = FunctionBuilder::new(64);
    f.const_i32(10, 0);
    f.const_i64(11, 100);
    f.call(send, 10);
    f.ret(0);
    let id = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", id);
    let m = mb.finish().expect("forger module");
    engine
        .load_mod(&m.encode(), ModOptions::new("forger").allow("engine.events").allow("audio"))
        .expect("load forger");
    engine.run_frames(2, 1.0 / 60.0);
    let errs: Vec<String> = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    assert!(errs.iter().any(|l| l.contains("can only be sent by the host")), "{errs:?}");
}
