//! Sleeping-task reload tests for watched `.buke` sources, `watch_package`, `reload_mod`,
//! and dependent folder rebuilds.

use std::collections::BTreeMap;

use crate::common::*;
use efeengine_core::efemod::{Package, Role, Side};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::{FuncType, FunctionBuilder, Module, ModuleBuilder, Op};
use efeengine_core::mods::Reloaded;
use efeengine_core::prelude::*;
use efeengine_core::scripting::Script;

fn buke_roots_for(m: &Module) -> efeengine_core::buke::abi::RootMaps {
    let d = m.data();
    let mut maps = efeengine_core::buke::abi::RootMaps::default();
    for (i, f) in d.functions.iter().enumerate() {
        let idx = (d.imports.len() + i) as u32;
        for (pc, inst) in f.code.iter().enumerate() {
            if matches!(inst.op, Op::Call | Op::CallIndirect) {
                maps.sites.insert((idx, pc as u32 + 1), Vec::new());
            }
        }
    }
    maps
}

/// Builds a Buke-task module whose `srv_tick` (101), `cli_tick` (102) and `hyb_tick` (103) each
/// spawn a sleeping task (0.5 s) once per instance, recording `tag` when the sleeper wakes.
fn task_module_and_roots(tag_offset: i64) -> (Module, Vec<u8>) {
    use efeengine_core::buke::abi::{self, NULL, box_func};
    use efeengine_core::buke::metadata::{CallTarget, ContextKind, RuntimeMeta};

    let bimp = |mb: &mut ModuleBuilder, name: &str| -> u32 {
        let (p, r) = abi::host_sig(name).unwrap();
        mb.import("buke", name, FuncType::new(p.iter().copied(), r.iter().copied()))
    };

    let mut mb = ModuleBuilder::new();
    let hit = mb.import("test", "hit", FuncType::new([I64], []));
    let list_new = bimp(&mut mb, "list_new");
    let task_spawn = bimp(&mut mb, "task_spawn");
    let sleep = bimp(&mut mb, "sleep");
    let resolve_call = bimp(&mut mb, "resolve_call");
    mb.memory(1, None);

    let srv_done = mb.global_i64(true, 0);
    let cli_done = mb.global_i64(true, 0);
    let hyb_done = mb.global_i64(true, 0);

    let sleeper_fn = mb.declare_func(FuncType::new([I64], [I64]));
    let mut sl = FunctionBuilder::new(8);
    sl.const_f64(3, 0.5);
    sl.call(sleep, 3);
    sl.mov(4, 0);
    sl.call(hit, 4);
    sl.const_i64(0, NULL as i64);
    sl.ret(0);
    mb.define(sleeper_fn, sl);

    let mk_sleeper = |mb: &mut ModuleBuilder, tag: i64| -> u32 {
        let mut f = FunctionBuilder::new(6);
        f.const_i64(2, tag);
        f.call(sleeper_fn, 2);
        f.ret(2);
        mb.add_func(FuncType::new([I64, I64], [I64]), f)
    };
    let t_srv = mk_sleeper(&mut mb, 101 + tag_offset);
    let t_cli = mk_sleeper(&mut mb, 102 + tag_offset);
    let t_hyb = mk_sleeper(&mut mb, 103 + tag_offset);

    let dyn_ty = mb.add_type(FuncType::new([I64, I64], [I64]));
    let mut task_d = FunctionBuilder::new(8);
    task_d.mov(2, 0);
    task_d.const_i32(3, 0);
    task_d.call(resolve_call, 2);
    task_d.mov(4, 3);
    task_d.mov(5, 1);
    task_d.call_indirect(dyn_ty, 2, 4);
    task_d.ret(0);
    let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

    let mk_once_frame = |mb: &mut ModuleBuilder, flag: u32, entry: u32| -> u32 {
        let mut f = FunctionBuilder::new(8);
        let skip = f.new_label();
        f.global_get(1, flag);
        f.br_if(1, skip);
        f.const_i64(1, 1);
        f.global_set(flag, 1);
        f.const_i64(2, 0);
        f.call(list_new, 2);
        f.const_i64(4, box_func(entry, 0) as i64);
        f.mov(5, 2);
        f.call(task_spawn, 4);
        f.bind(skip);
        f.ret(0);
        mb.add_func(FuncType::new([F32], []), f)
    };
    let srv_fn = mk_once_frame(&mut mb, srv_done, 0);
    let cli_fn = mk_once_frame(&mut mb, cli_done, 1);
    let hyb_fn = mk_once_frame(&mut mb, hyb_done, 2);
    mb.export_func("srv_tick", srv_fn);
    mb.export_func("cli_tick", cli_fn);
    mb.export_func("hyb_tick", hyb_fn);

    let mut ent = FunctionBuilder::new(5);
    ent.const_i64(3, 1);
    ent.op3(Op::I64Add, 3, 2, 3);
    ent.ret(3);
    let ent_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), ent);
    mb.export_func("ent", ent_fn);

    mb.table(vec![Some(t_srv), Some(t_cli), Some(t_hyb)]);
    let m = mb.finish().unwrap();
    let bytes = m.encode();
    let digest = *blake3::hash(&bytes).as_bytes();
    let targets = [t_srv, t_cli, t_hyb]
        .into_iter()
        .map(|function| CallTarget { function, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 })
        .collect();
    let meta = RuntimeMeta { roots: buke_roots_for(&m), targets, task_dispatcher: Some(task_fn), ..RuntimeMeta::default() };
    (m, meta.encode_v2(Some(digest)))
}

/// Watched `.buke` source reloads honor decorator-only swaps (same byte length!), cancel sleeping
/// tasks on reload, reset attached `Script.state`, and keep the old plan alive on broken edits.
#[test]
fn watched_buke_source_reload_by_role_with_sleeping_tasks() {
    let buke_src = |s1: &str, s2: &str, se: &str| {
        format!(
            "\
from engine import log, time

var srv_once := false
var cli_once := false
var hyb_once := false

func sleep_and_log(msg: str):
    await time.sleep(0.5)
    log.info(msg)

@{s1}_system
func tick_a(dt: float):
    log.info(\"tick_a\")
    if not srv_once:
        srv_once = true
        spawn_task(sleep_and_log, \"task_a\")

@{s2}_system
func tick_b(dt: float):
    log.info(\"tick_b\")
    if not cli_once:
        cli_once = true
        spawn_task(sleep_and_log, \"task_b\")

@hybrid_system
func tick_h(dt: float):
    log.info(\"tick_h\")
    if not hyb_once:
        hyb_once = true
        spawn_task(sleep_and_log, \"task_h\")

@{se}_system
@script
class Ent:
    var count: int = 0

    func update(e: Entity, dt: float):
        self.count += 1
        log.info(\"ent_run\")
"
        )
    };

    for role in [Some(Role::Server), Some(Role::Client), None] {
        let ctx = format!("role={role:?}");
        let dir = TempDir::new("buke_watch");
        let path = dir.0.join("game.buke");
        let (mut e, _) = headless_engine(role);
        let src1 = buke_src("server", "client", "client");
        std::fs::write(&path, &src1).unwrap();
        let id = e.load_buke("game", &src1).unwrap();
        let ent = e.world_mut().spawn((Script::new(id, "Ent"),));
        e.watch_source(id, &path).unwrap();

        let count_log = |e: &Engine, suffix: &str| e.scripting().log_lines().filter(|l| l.text.ends_with(suffix)).count();

        e.run_frames(3, 0.1);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(count_log(&e, "task_a"), 0, "{ctx}");
        assert_eq!(count_log(&e, "task_b"), 0, "{ctx}");
        assert_eq!(count_log(&e, "task_h"), 0, "{ctx}");

        let src2 = buke_src("client", "server", "server");
        assert_eq!(src1.len(), src2.len());
        let before_a = count_log(&e, "tick_a");
        let before_b = count_log(&e, "tick_b");
        let before_ent = count_log(&e, "ent_run");
        replace_file(&path, src2.as_bytes(), 1);
        // Frame at t=0.3 reloads, cancels old sleepers, runs `Ent.ready`, spawns new tasks; clock -> 0.65.
        e.run_frames(1, 0.35);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(count_log(&e, "tick_a") - before_a, usize::from(Side::Client.runs_on(role)), "{ctx}");
        assert_eq!(count_log(&e, "tick_b") - before_b, usize::from(Side::Server.runs_on(role)), "{ctx}");
        // Frame at t=0.65 passes old 0.6 wake; `Ent.update` runs now; new tasks sleep until t=1.15.
        e.run_frames(1, 0.3);
        assert_eq!(count_log(&e, "ent_run") - before_ent, usize::from(Side::Server.runs_on(role)), "{ctx}");
        assert_eq!(count_log(&e, "task_a"), 0, "{ctx}: old sleeping task_a cancelled");
        assert_eq!(count_log(&e, "task_b"), 0, "{ctx}: old sleeping task_b cancelled");
        assert_eq!(count_log(&e, "task_h"), 0, "{ctx}: old sleeping task_h cancelled");
        if !Side::Server.runs_on(role) {
            assert_eq!(e.world().get::<&Script>(ent).unwrap().state, 0, "{ctx}");
        }

        e.run_frames(2, 0.3);
        assert_eq!(count_log(&e, "task_a"), usize::from(Side::Client.runs_on(role)), "{ctx}");
        assert_eq!(count_log(&e, "task_b"), usize::from(Side::Server.runs_on(role)), "{ctx}");
        assert_eq!(count_log(&e, "task_h"), 1, "{ctx}");

        let before_a2 = count_log(&e, "tick_a");
        let before_b2 = count_log(&e, "tick_b");
        replace_file(&path, b"@server_system\n@client_system\nfunc broken(dt: float):\n    pass\n", 2);
        e.run_frames(1, 0.3);
        assert!(errors(&e).iter().any(|l| l.contains("reload failed")), "{ctx}: {:?}", errors(&e));
        assert_eq!(count_log(&e, "tick_a") - before_a2, usize::from(Side::Client.runs_on(role)), "{ctx}");
        assert_eq!(count_log(&e, "tick_b") - before_b2, usize::from(Side::Server.runs_on(role)), "{ctx}");
    }
}

/// Sleeping Buke tasks are cancelled on metadata-only reloads via `watch_package`, `reload_mod`,
/// and `rebuild_dependents` (folder), and survive when `rebuild_dependents` skips an unchanged mod.
#[cfg(feature = "efa")]
#[test]
fn sleeping_tasks_cancelled_on_metadata_reload_and_preserved_on_skip() {
    use crate::common::folder_sources::{ControlledSource, MutableFolder};

    for role in [Some(Role::Server), Some(Role::Client), None] {
        let ctx = format!("role={role:?}");
        let dir = TempDir::new("tasks_meta");
        let (module, roots) = task_module_and_roots(0);
        let m1 = make_manifest("tmod", "1.0.0", default_decls());
        let m2 = make_manifest("tmod", "1.0.0", swapped_decls());
        let p1 = Package::write_with_roots(&m1, &module.encode(), Some(&roots), &BTreeMap::new()).unwrap();
        let p2 = Package::write_with_roots(&m2, &module.encode(), Some(&roots), &BTreeMap::new()).unwrap();

        // 1. watch_package metadata-only side swap cancels sleeping tasks.
        let path = dir.0.join("tmod.efmod");
        std::fs::write(&path, &p1).unwrap();
        let (mut e, hits) = headless_engine(role);
        let id = load_pkg(&mut e, "tmod.efmod", &p1).unwrap();
        e.watch_package(id, &path).unwrap();
        let _ent = e.world_mut().spawn((Script::new(id, "ent"),));
        e.run_frames(3, 0.1);
        assert_eq!(count(&hits, 101) + count(&hits, 102) + count(&hits, 103), 0, "{ctx}");

        replace_file(&path, &p2, 1);
        e.run_frames(1, 0.35);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        e.run_frames(1, 0.3);
        assert_eq!(count(&hits, 101) + count(&hits, 102) + count(&hits, 103), 0, "{ctx}: old tasks cancelled");
        e.run_frames(2, 0.3);
        assert_eq!(count(&hits, 101), usize::from(Side::Client.runs_on(role)), "{ctx}: srv_tick is now Client");
        assert_eq!(count(&hits, 102), usize::from(Side::Server.runs_on(role)), "{ctx}: cli_tick is now Server");
        assert_eq!(count(&hits, 103), 1, "{ctx}: hyb_tick always runs");

        // 2. `reload_mod` metadata-only side swap cancels old sleeping tasks and rebinds `Script`.
        let (mut e2, hits2) = headless_engine(role);
        let id2 = load_pkg(&mut e2, "tmod.efmod", &p1).unwrap();
        let ent2 = e2.world_mut().spawn((Script::new(id2, "ent"),));
        e2.run_frames(3, 0.1);
        replace_file(&path, &p2, 2);
        let Reloaded::Replaced { id: new_id, .. } = e2.reload_mod(&path).unwrap() else { panic!("{ctx}: expected Replaced") };
        assert_eq!(e2.world().get::<&Script>(ent2).unwrap().module, new_id, "{ctx}");
        assert_eq!(e2.world().get::<&Script>(ent2).unwrap().state, 0, "{ctx}");
        e2.run_frames(1, 0.35);
        e2.run_frames(1, 0.3);
        assert_eq!(count(&hits2, 101) + count(&hits2, 102) + count(&hits2, 103), 0, "{ctx}: old slot tasks never fire");
        e2.run_frames(2, 0.3);
        assert_eq!(count(&hits2, 101), usize::from(Side::Client.runs_on(role)), "{ctx}");
        assert_eq!(count(&hits2, 102), usize::from(Side::Server.runs_on(role)), "{ctx}");
        assert_eq!(count(&hits2, 103), 1, "{ctx}");

        // 3. Buke folder dependent under `rebuild_dependents`: sleeping task survives skip and
        // is cancelled on metadata-only permission change.
        let buke_mod_src = "\
from engine import time
from test import hit

var done := false

func wait_hit():
    await time.sleep(0.5)
    hit(777)

@hybrid_system
func tick(dt: float):
    if not done:
        done = true
        spawn_task(wait_hit)
";
        let (mut e3, hits3) = headless_engine(role);
        let src = ControlledSource::default();
        let base = MutableFolder::default().with("mod.toml", &base_toml("1.0.0")).with("src/main.efa", &base_efa(1));
        let app_toml_for = |budget: u64| {
            format!(
                "[mod]\nid = \"bkapp\"\nversion = \"1.0.0\"\n[build]\nentry = \"src/main.buke\"\n[dependencies]\nbase = \"^1.0.0\"\n[permissions]\nnamespaces = [\"test\"]\nbudget = {budget}\n"
            )
        };
        let bkapp = MutableFolder::default().with("mod.toml", &app_toml_for(100_000)).with("src/main.buke", buke_mod_src);
        src.insert("base", base.clone());
        src.insert("bkapp", bkapp.clone());
        e3.add_mod_source(src.clone());
        let rep = e3.load_mods();
        assert!(rep.failed.is_empty(), "{ctx}: {:?}", rep.failed);
        let bk_id = e3.scripting().module_id("bkapp").unwrap();

        e3.run_frames(3, 0.1);
        base.set("src/main.efa", &base_efa(2));
        src.mark_changed("base");
        e3.run_frames(3, 0.3);
        assert!(errors(&e3).is_empty(), "{ctx}: {:?}", errors(&e3));
        assert_eq!(e3.scripting().module_generation(bk_id), Some(0), "{ctx}: skipped dependent keeps generation");
        assert_eq!(count(&hits3, 777), 1, "{ctx}: surviving sleeping task fires");

        clear_hits(&hits3);
        bkapp.set("mod.toml", &app_toml_for(200_000));
        base.set("src/main.efa", &base_efa(3));
        src.mark_changed("base");
        e3.run_frames(1, 0.3);
        assert!(errors(&e3).is_empty(), "{ctx}: {:?}", errors(&e3));
        assert_eq!(e3.scripting().module_generation(bk_id), Some(1), "{ctx}");
        assert_eq!(count(&hits3, 777), 0, "{ctx}: new sleeper still sleeping");
        e3.run_frames(3, 0.3);
        assert_eq!(count(&hits3, 777), 1, "{ctx}: new sleeper wakes");
    }
}
