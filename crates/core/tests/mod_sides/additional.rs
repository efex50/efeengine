//! Additional acceptance tests from section 1.7 that were not yet fully covered by A1–A5.

use efeengine_core::efemod::{Role, Side, SystemKind};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::{FuncType, FunctionBuilder, Interface, ModuleBuilder, Op, Provide};
use efeengine_core::mods::ModOptions;
use efeengine_core::prelude::*;
use efeengine_core::scripting::Script;

use crate::common::*;

/// Reloading repeatedly while a disabled-side Büke task is sleeping neither resumes the task on
/// the wrong side nor leaks task/fiber slots past `DEFAULT_MAX_TASKS` (64).
#[cfg(all(feature = "buke", not(target_family = "wasm")))]
#[test]
fn reload_with_sleeping_disabled_side_task_does_not_resume_or_leak() {
    use efeengine_core::efa::asm::MemSource;

    const SRC: &str = "\
from engine import time
from test import hit

var srv_spawned := false

func sleep_server():
    await time.sleep(0.5)
    hit(901)

@server_system
func server_tick(dt: float):
    if not srv_spawned:
        srv_spawned = true
        spawn_task(sleep_server)

@hybrid_system
func hybrid_tick(dt: float):
    hit(3)
";
    let toml_for = |ver: &str| {
        format!(
            "[mod]\nid = \"leakcheck\"\nversion = \"{ver}\"\n[permissions]\nnamespaces = [\"engine.time\", \"test\"]\n[build]\nentry = \"src/main.buke\"\n"
        )
    };
    let (tmp_eng, _) = new_engine(None, Threads::Single);
    let pkg_v1 = pack_folder(&tmp_eng, &MemSource::new().with("mod.toml", &toml_for("1.0.0")).with("src/main.buke", SRC));
    let pkg_v2 = pack_folder(&tmp_eng, &MemSource::new().with("mod.toml", &toml_for("1.0.1")).with("src/main.buke", SRC));

    let dir = TempDir::new("task_leak");
    let path = dir.0.join("leakcheck.efmod");
    std::fs::write(&path, &pkg_v1).unwrap();

    let (mut e, hits) = new_engine(Some(Role::Server), Threads::Single);
    let id = load_pkg(&mut e, "leakcheck.efmod", &pkg_v1).unwrap();
    e.watch_package(id, &path).unwrap();

    // 80 cycles exceeds `buke_rt::DEFAULT_MAX_TASKS` (64).
    for i in 0..80u64 {
        e.insert_resource(Role::Server);
        e.run_frames(2, 0.01); // Spawns sleeping Server task (wakes at +0.5 s).
        e.insert_resource(Role::Client); // Server task is now on a disabled side.
        let bytes = if i % 2 == 0 { &pkg_v2 } else { &pkg_v1 };
        replace_file(&path, bytes, i + 1);
        e.run_frames(1, 0.3); // Reloads while sleeping; cancels old task and bumps generation.
        e.run_frames(2, 0.3); // Advances past old wake time; disabled task must never run.
        assert!(errors(&e).is_empty(), "cycle {i}: {:?}", errors(&e));
        assert_eq!(count(&hits, 901), 0, "cycle {i}: disabled-side sleeping task must not resume");
    }
    assert!(count(&hits, 3) >= 80, "hybrid system kept running across every reload cycle");
}

/// Role switches with simultaneous sleeping Server, Client and Hybrid tasks and all four attached
/// script kinds cancel ineligible tasks, reset only transitioning `Script.state`, and keep
/// Hybrid/untagged tasks and states intact.
#[cfg(feature = "buke")]
#[test]
fn role_switch_with_outstanding_tasks_and_attached_scripts() {
    use efeengine_core::efa::asm::MemSource;

    const SRC: &str = "\
from engine import time
from test import hit

var srv_once := false
var cli_once := false
var hyb_once := false

func sleep_srv():
    await time.sleep(0.5)
    hit(101)

func sleep_cli():
    await time.sleep(0.5)
    hit(102)

func sleep_hyb():
    await time.sleep(0.5)
    hit(103)

@server_system
func srv_tick(dt: float):
    if not srv_once:
        srv_once = true
        spawn_task(sleep_srv)

@client_system
func cli_tick(dt: float):
    if not cli_once:
        cli_once = true
        spawn_task(sleep_cli)

@hybrid_system
func hyb_tick(dt: float):
    if not hyb_once:
        hyb_once = true
        spawn_task(sleep_hyb)

@server_system
@script
class SrvEnt:
    var n: int = 0
    func update(e: Entity, dt: float):
        self.n += 1
        hit(201)

@client_system
@script
class CliEnt:
    var n: int = 0
    func update(e: Entity, dt: float):
        self.n += 1
        hit(202)

@hybrid_system
@script
class HybEnt:
    var n: int = 0
    func update(e: Entity, dt: float):
        self.n += 1
        hit(203)

@script
class LegEnt:
    var n: int = 0
    func update(e: Entity, dt: float):
        self.n += 1
        hit(204)
";
    let toml = "[mod]\nid = \"switch_all\"\nversion = \"1.0.0\"\n[permissions]\nnamespaces = [\"engine.time\", \"test\"]\n[build]\nentry = \"src/main.buke\"\n";
    let (mut e, hits) = new_engine(Some(Role::Server), Threads::Single);
    let pkg = pack_folder(&e, &MemSource::new().with("mod.toml", toml).with("src/main.buke", SRC));
    let id = load_pkg(&mut e, "switch_all.efmod", &pkg).unwrap();
    let srv_e = e.world_mut().spawn((Script::new(id, "SrvEnt"),));
    let cli_e = e.world_mut().spawn((Script::new(id, "CliEnt"),));
    let hyb_e = e.world_mut().spawn((Script::new(id, "HybEnt"),));
    let leg_e = e.world_mut().spawn((Script::new(id, "LegEnt"),));

    // On Server: srv_tick & hyb_tick spawn sleeping tasks (0.5 s); SrvEnt, HybEnt, LegEnt run.
    e.run_frames(3, 0.05);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(count(&hits, 101) + count(&hits, 102) + count(&hits, 103), 0);
    assert_ne!(e.world().get::<&Script>(srv_e).unwrap().state, 0);
    assert_eq!(e.world().get::<&Script>(cli_e).unwrap().state, 0);
    let hyb_state_before = e.world().get::<&Script>(hyb_e).unwrap().state;
    let leg_state_before = e.world().get::<&Script>(leg_e).unwrap().state;
    assert_ne!(hyb_state_before, 0);
    assert_ne!(leg_state_before, 0);

    // Switch Server -> Client: Server task (101) cancelled, SrvEnt state reset to 0, Hybrid task
    // (103) survives, CliEnt and Client task (102) run.
    e.insert_resource(Role::Client);
    e.run_frames(4, 0.25);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(count(&hits, 101), 0, "Server task cancelled on switch to Client");
    assert_eq!(count(&hits, 102), 1, "Client task completes on Client");
    assert_eq!(count(&hits, 103), 1, "Hybrid task survives role switch");
    assert_eq!(e.world().get::<&Script>(srv_e).unwrap().state, 0, "SrvEnt reset on leaving eligibility");
    assert_ne!(e.world().get::<&Script>(cli_e).unwrap().state, 0, "CliEnt started on Client");
    assert_eq!(e.world().get::<&Script>(hyb_e).unwrap().state, hyb_state_before, "HybEnt handle preserved");
    assert_eq!(e.world().get::<&Script>(leg_e).unwrap().state, leg_state_before, "LegEnt handle preserved");

    // Switch Client -> None: SrvEnt re-enters at state 0 (frame 1 runs `ready`, frame 2 runs
    // `update`); cancelled Server task does not resurrect.
    clear_hits(&hits);
    e.resources_mut().remove::<Role>();
    e.run_frames(2, 0.05);
    assert_eq!(count(&hits, 101), 0);
    assert_eq!(count(&hits, 201), 1, "SrvEnt runs ready on frame 1 and update on frame 2");
    assert_eq!(count(&hits, 202), 2);
    assert_eq!(count(&hits, 203), 2);
    assert_eq!(count(&hits, 204), 2);

    // Switch None -> Server: CliEnt leaves and resets to 0.
    e.insert_resource(Role::Server);
    e.run_frames(1, 0.05);
    assert_eq!(e.world().get::<&Script>(cli_e).unwrap().state, 0, "CliEnt reset on leaving eligibility");
}

/// Exhausting one mod's shared budget suppresses subsequent frame/entity systems of that mod in
/// the same frame, without suppressing another mod in the same lane or in a separate lane.
#[test]
fn budget_exhaustion_suppresses_only_same_mod_systems() {
    // Provider `prov` shares a lane with `hog`; `indep` runs in its own lane.
    let mut prov = ModuleBuilder::new();
    let hit_p = prov.import("test", "hit", FuncType::new([I64], []));
    let mut ping = FunctionBuilder::new(2);
    ping.ret(0);
    let ping_fn = prov.add_func(FuncType::new([], []), ping);
    let mut p_tick = FunctionBuilder::new(2);
    p_tick.const_i64(1, 200);
    p_tick.call(hit_p, 1);
    p_tick.ret(0);
    let p_tick_fn = prov.add_func(FuncType::new([F32], []), p_tick);
    prov.export_func("p_tick", p_tick_fn);
    prov.interface(Interface {
        provides: vec![Provide { name: "ping".into(), func: ping_fn, doc: "Ping.".into(), params: vec![], results: vec![] }],
        ..Default::default()
    });
    let prov_mod = prov.finish().unwrap();

    let mut hog = ModuleBuilder::new();
    let _p_ping = hog.import("prov", "ping", FuncType::new([], []));
    let hit_h = hog.import("test", "hit", FuncType::new([I64], []));
    let mut loop_fn = FunctionBuilder::new(4);
    loop_fn.const_i64(1, 0);
    loop_fn.const_i64(2, 1);
    loop_fn.const_i64(3, 500);
    let lp = loop_fn.new_label();
    loop_fn.bind(lp);
    loop_fn.op3(Op::I64Add, 1, 1, 2);
    loop_fn.op3(Op::I64LtU, 0, 1, 3);
    loop_fn.br_if(0, lp);
    loop_fn.ret(0);
    let hog_fn = hog.add_func(FuncType::new([F32], []), loop_fn);
    hog.export_func("hog", hog_fn);
    let mut after = FunctionBuilder::new(2);
    after.const_i64(1, 100);
    after.call(hit_h, 1);
    after.ret(0);
    let after_fn = hog.add_func(FuncType::new([F32], []), after);
    hog.export_func("after", after_fn);
    let mut ent = FunctionBuilder::new(5);
    ent.const_i64(3, 101);
    ent.call(hit_h, 3);
    ent.ret(2);
    let ent_fn = hog.add_func(FuncType::new([I64, F32, I64], [I64]), ent);
    hog.export_func("ent", ent_fn);
    let hog_mod = hog.finish().unwrap();

    let mut indep = ModuleBuilder::new();
    let hit_i = indep.import("test", "hit", FuncType::new([I64], []));
    let mut i_tick = FunctionBuilder::new(2);
    i_tick.const_i64(1, 300);
    i_tick.call(hit_i, 1);
    i_tick.ret(0);
    let i_tick_fn = indep.add_func(FuncType::new([F32], []), i_tick);
    indep.export_func("i_tick", i_tick_fn);
    let indep_mod = indep.finish().unwrap();

    let (mut e, hits) = new_engine(Some(Role::Server), Threads::Fixed(4));
    e.load_mod(&prov_mod.encode(), ModOptions::new("prov").allow("test").with_systems([decl("p_tick", SystemKind::Frame, Side::Server)]))
        .unwrap();
    let hog_id = e
        .load_mod(
            &hog_mod.encode(),
            ModOptions::new("hog").allow("test").allow("prov").with_budget(20).with_systems([
                decl("hog", SystemKind::Frame, Side::Server),
                decl("after", SystemKind::Frame, Side::Server),
                decl("ent", SystemKind::Entity, Side::Server),
            ]),
        )
        .unwrap();
    e.world_mut().spawn((Script::new(hog_id, "ent"),));
    e.load_mod(&indep_mod.encode(), ModOptions::new("indep").allow("test").with_systems([decl("i_tick", SystemKind::Frame, Side::Server)]))
        .unwrap();
    assert_eq!(e.scripting().lanes().len(), 2, "prov+hog share lane 0; indep is lane 1");

    e.run_frames(5, DT);
    assert!(warns(&e).iter().any(|w| w.contains("ran out of its budget")), "{:?}", warns(&e));
    assert_eq!(count(&hits, 100), 0, "hog's following frame system must be suppressed");
    assert_eq!(count(&hits, 101), 0, "hog's entity system must be suppressed");
    assert_eq!(count(&hits, 200), 5, "same-lane neighbor mod `prov` must still run");
    assert_eq!(count(&hits, 300), 5, "separate-lane mod `indep` must still run");
}

/// Invalid replacement metadata leaves the previous module running with its global state,
/// `Script.state`, module generation, and scheduling plan completely intact.
#[cfg(not(target_family = "wasm"))]
#[test]
fn invalid_replacement_metadata_preserves_state_and_plan() {
    let mut mb = ModuleBuilder::new();
    let hit = mb.import("test", "hit", FuncType::new([I64], []));
    let g = mb.global_i64(true, 10);
    let mut srv = FunctionBuilder::new(3);
    srv.global_get(1, g);
    srv.const_i64(2, 1);
    srv.op3(Op::I64Add, 1, 1, 2);
    srv.global_set(g, 1);
    srv.ret(0);
    let srv_fn = mb.add_func(FuncType::new([F32], []), srv);
    mb.export_func("srv_tick", srv_fn);
    let mut cli = FunctionBuilder::new(3);
    cli.global_get(1, g);
    cli.call(hit, 1);
    cli.ret(0);
    let cli_fn = mb.add_func(FuncType::new([F32], []), cli);
    mb.export_func("cli_tick", cli_fn);
    let mut ent = FunctionBuilder::new(4);
    ent.const_i64(3, 1);
    ent.op3(Op::I64Add, 3, 2, 3);
    ent.ret(3);
    let ent_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), ent);
    mb.export_func("ent", ent_fn);
    let module = mb.finish().unwrap();

    let good_decls = vec![
        decl("srv_tick", SystemKind::Frame, Side::Server),
        decl("cli_tick", SystemKind::Frame, Side::Client),
        decl("ent", SystemKind::Entity, Side::Server),
    ];
    let v1 = pack(&manifest("stateful", "1.0.0", good_decls.clone()), &module);
    let tmp = TempDir::new("invalid_meta_state");
    let path = tmp.0.join("stateful.efmod");
    std::fs::write(&path, &v1).unwrap();

    let (mut e, hits) = new_engine(Some(Role::Server), Threads::Single);
    let id = load_pkg(&mut e, "stateful.efmod", &v1).unwrap();
    let ent_e = e.world_mut().spawn((Script::new(id, "ent"),));
    e.watch_package(id, &path).unwrap();

    // Advance global `10 -> 13` and `Script.state` `0 -> 3`.
    e.run_frames(3, DT);
    assert_eq!(e.world().get::<&Script>(ent_e).unwrap().state, 3);
    assert_eq!(e.scripting().module_generation(id), Some(0));

    // Write invalid format-2 replacement (missing export in `systems`).
    let bad_m = manifest("stateful", "2.0.0", vec![decl("does_not_exist", SystemKind::Frame, Side::Server)]);
    let bad_bytes =
        efeengine_core::efemod::container::write(&[("manifest.json", bad_m.to_json().as_bytes()), ("module.efvm", &module.encode())]);
    replace_file(&path, &bad_bytes, 1);

    trigger_reload(&mut e);
    assert!(errors(&e).iter().any(|l| l.contains("reload failed")), "{:?}", errors(&e));
    assert_eq!(e.scripting().module_generation(id), Some(0), "generation unchanged");
    assert_eq!(e.package(id).unwrap().manifest.version.to_string(), "1.0.0");
    assert_eq!(e.world().get::<&Script>(ent_e).unwrap().state, 5, "Script.state continued 3 -> 5");

    assert!(e.reload_mod(&path).is_err(), "reload_mod must reject invalid metadata too");
    assert_eq!(e.world().get::<&Script>(ent_e).unwrap().state, 5, "Script.state not reset on refused reload_mod");

    // Switching to Client reads the preserved global counter (15, proving global state survived).
    e.insert_resource(Role::Client);
    clear_hits(&hits);
    e.run_frames(1, DT);
    assert_eq!(*hits.lock().unwrap(), vec![15], "global counter survived invalid replacements intact");
}
