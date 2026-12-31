//! Integration tests for package A4: runtime scheduling of mod system sides, `ModOptions::with_systems`,
//! `SystemPlan` dispatch order, shared budgets, role transitions, reload, and Buke task inheritance.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use efeengine_core::efemod::{Manifest, Package, Role, Side, SystemDecl, SystemKind};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::{ApiType, FuncType, FunctionBuilder, HostFn, HostOk, Interface, Module, ModuleBuilder, Op, Param, Provide};
use efeengine_core::mods::{Grant, LoadInput, ModError, ModOptions, ModRequest, Reloaded};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId, Script};

const DT: f64 = 1.0 / 60.0;

type Hits = Arc<Mutex<Vec<i64>>>;

const HIT_INIT: i64 = 1;
const HIT_SERVER: i64 = 2;
const HIT_CLIENT: i64 = 3;
const HIT_HYBRID: i64 = 4;
const HIT_LEGACY: i64 = 5;
const HIT_ENT_SERVER: i64 = 6;
const HIT_ENT_CLIENT: i64 = 7;
const HIT_ENT_HYBRID: i64 = 8;
const HIT_ENT_LEGACY: i64 = 9;
const HIT_ORDER_BASE: i64 = 100;

fn engine_with_threads(threads: Threads) -> (Engine, Hits) {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, threads, ..EngineConfig::headless() }).unwrap();
    e.define_namespace("test", 1, "testgame", "System-side test hooks.").unwrap();
    let hits: Hits = Arc::new(Mutex::new(Vec::new()));
    let h = hits.clone();
    e.register_host_fn(HostFn::new("test", "hit").doc("Record a numeric hit.").param("tag", ApiType::I64), move |_c, a, _r| {
        h.lock().unwrap().push(a.i64(0)?);
        Ok(HostOk::Continue)
    })
    .unwrap();
    e.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant { namespaces: vec!["test".into()], ..Grant::default() }));
    (e, hits)
}

fn engine() -> (Engine, Hits) {
    engine_with_threads(Threads::Single)
}

fn count(hits: &Hits, tag: i64) -> usize {
    hits.lock().unwrap().iter().filter(|&&v| v == tag).count()
}

fn errors(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect()
}

fn warns(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Warn).map(|l| l.text.clone()).collect()
}

fn decl(export: &str, kind: SystemKind, side: Side) -> SystemDecl {
    SystemDecl { export: export.into(), kind, side }
}

fn manifest(id: &str, ver: &str, systems: Vec<SystemDecl>) -> Manifest {
    let mut m = Manifest::new(id, ver.parse().unwrap());
    m.permissions.namespaces = vec!["test".into()];
    m.systems = systems;
    m
}

fn pack(m: &Manifest, module: &Module) -> Vec<u8> {
    Package::write(m, &module.encode(), &BTreeMap::new()).unwrap()
}

fn load_pkg(e: &mut Engine, bytes: &[u8]) -> Result<ModuleId, ModError> {
    match e.load_input(LoadInput::Package { label: "sided.efmod", bytes }) {
        Ok(l) => Ok(l.id()),
        Err(efeengine_core::mods::LoadError::Mod(err)) => Err(err),
        Err(efeengine_core::mods::LoadError::Script(err)) => Err(ModError::Script(err)),
        Err(other) => panic!("unexpected load error: {other}"),
    }
}

/// Builds a 4-counter frame module plus `init` and 4 entity script entries (`srv_ent`, `cli_ent`,
/// `hyb_ent`, `leg_ent`). Entity entries record a hit and return `state + 1`.
fn matrix_module(tag_offset: i64) -> Module {
    let mut mb = ModuleBuilder::new();
    let hit = mb.import("test", "hit", FuncType::new([I64], []));

    let mut init = FunctionBuilder::new(2);
    init.const_i64(0, HIT_INIT + tag_offset);
    init.call(hit, 0);
    init.ret(0);
    let init_fn = mb.add_func(FuncType::new([], []), init);
    mb.export_func("init", init_fn);

    for (name, tag) in [("server_tick", HIT_SERVER), ("client_tick", HIT_CLIENT), ("hybrid_tick", HIT_HYBRID), ("frame", HIT_LEGACY)] {
        let mut f = FunctionBuilder::new(2);
        f.const_i64(1, tag + tag_offset);
        f.call(hit, 1);
        f.ret(0);
        let id = mb.add_func(FuncType::new([F32], []), f);
        mb.export_func(name, id);
    }

    for (name, tag) in [("srv_ent", HIT_ENT_SERVER), ("cli_ent", HIT_ENT_CLIENT), ("hyb_ent", HIT_ENT_HYBRID), ("leg_ent", HIT_ENT_LEGACY)]
    {
        let mut f = FunctionBuilder::new(5);
        f.const_i64(3, tag + tag_offset);
        f.call(hit, 3);
        f.const_i64(4, 1);
        f.op3(Op::I64Add, 3, 2, 4);
        f.ret(3);
        let id = mb.add_func(FuncType::new([I64, F32, I64], [I64]), f);
        mb.export_func(name, id);
    }

    mb.finish().unwrap()
}

fn matrix_decls() -> Vec<SystemDecl> {
    vec![
        decl("server_tick", SystemKind::Frame, Side::Server),
        decl("client_tick", SystemKind::Frame, Side::Client),
        decl("hybrid_tick", SystemKind::Frame, Side::Hybrid),
        decl("srv_ent", SystemKind::Entity, Side::Server),
        decl("cli_ent", SystemKind::Entity, Side::Client),
        decl("hyb_ent", SystemKind::Entity, Side::Hybrid),
    ]
}

fn assert_matrix(hits: &Hits, role: Option<Role>) {
    let want_srv = Side::Server.runs_on(role) as usize * 10;
    let want_cli = Side::Client.runs_on(role) as usize * 10;
    assert_eq!(count(hits, HIT_INIT), 1, "role={role:?} init must be role-neutral");
    assert_eq!(count(hits, HIT_SERVER), want_srv, "role={role:?} server_tick");
    assert_eq!(count(hits, HIT_CLIENT), want_cli, "role={role:?} client_tick");
    assert_eq!(count(hits, HIT_HYBRID), 10, "role={role:?} hybrid_tick");
    assert_eq!(count(hits, HIT_LEGACY), 10, "role={role:?} untagged frame");
    assert_eq!(count(hits, HIT_ENT_SERVER), want_srv, "role={role:?} srv_ent");
    assert_eq!(count(hits, HIT_ENT_CLIENT), want_cli, "role={role:?} cli_ent");
    assert_eq!(count(hits, HIT_ENT_HYBRID), 10, "role={role:?} hyb_ent");
    assert_eq!(count(hits, HIT_ENT_LEGACY), 10, "role={role:?} untagged leg_ent");
}

fn spawn_matrix_entities(e: &mut Engine, mod_id: ModuleId) -> [Entity; 4] {
    [
        e.world_mut().spawn((Script::new(mod_id, "srv_ent"),)),
        e.world_mut().spawn((Script::new(mod_id, "cli_ent"),)),
        e.world_mut().spawn((Script::new(mod_id, "hyb_ent"),)),
        e.world_mut().spawn((Script::new(mod_id, "leg_ent"),)),
    ]
}

#[test]
fn matrix_prepacked_package_serial_and_parallel() {
    let module = matrix_module(0);
    let pkg = pack(&manifest("arena", "1.0.0", matrix_decls()), &module);

    for threads in [Threads::Single, Threads::Fixed(4)] {
        for role in [Some(Role::Server), Some(Role::Client), None] {
            let (mut e, hits) = engine_with_threads(threads);
            if let Some(r) = role {
                e.insert_resource(r);
            }
            let id = load_pkg(&mut e, &pkg).unwrap();
            let ents = spawn_matrix_entities(&mut e, id);
            e.run_frames(10, DT);
            assert!(errors(&e).is_empty(), "{:?}", errors(&e));
            assert_matrix(&hits, role);

            let want_srv = if Side::Server.runs_on(role) { 10 } else { 0 };
            let want_cli = if Side::Client.runs_on(role) { 10 } else { 0 };
            assert_eq!(e.world().get::<&Script>(ents[0]).unwrap().state, want_srv);
            assert_eq!(e.world().get::<&Script>(ents[1]).unwrap().state, want_cli);
            assert_eq!(e.world().get::<&Script>(ents[2]).unwrap().state, 10);
            assert_eq!(e.world().get::<&Script>(ents[3]).unwrap().state, 10);
        }
    }
}

#[test]
fn parallel_lanes_with_independent_and_dependent_sided_mods() {
    // Provider + consumer share one lane; an independent mod runs in a second lane.
    let mut prov = ModuleBuilder::new();
    prov.memory(1, None);
    let hit_p = prov.import("test", "hit", FuncType::new([I64], []));
    let mut add = FunctionBuilder::new(3);
    add.op3(Op::I64Add, 2, 0, 1);
    add.ret(2);
    let add_fn = prov.add_func(FuncType::new([I64, I64], [I64]), add);
    let mut ps = FunctionBuilder::new(2);
    ps.const_i64(1, 200);
    ps.call(hit_p, 1);
    ps.ret(0);
    let ps_fn = prov.add_func(FuncType::new([F32], []), ps);
    prov.export_func("ps_tick", ps_fn);
    prov.interface(Interface {
        scratch: Some((1024, 4096)),
        provides: vec![Provide {
            name: "add".into(),
            func: add_fn,
            doc: "Add.".into(),
            params: vec![Param::new("a", ApiType::I64), Param::new("b", ApiType::I64)],
            results: vec![Param::new("sum", ApiType::I64)],
        }],
        ..Default::default()
    });
    let prov_mod = prov.finish().unwrap();

    let mut cons = ModuleBuilder::new();
    let p_add = cons.import("prov", "add", FuncType::new([I64, I64], [I64]));
    let hit_c = cons.import("test", "hit", FuncType::new([I64], []));
    for (name, base, mult) in [("cs_tick", 300i64, 1i64), ("cc_tick", 400i64, 2i64)] {
        let mut f = FunctionBuilder::new(5);
        f.const_i64(1, base);
        f.const_i64(2, mult);
        f.call(p_add, 1);
        f.call(hit_c, 1);
        f.ret(0);
        let id = cons.add_func(FuncType::new([F32], []), f);
        cons.export_func(name, id);
    }
    let cons_mod = cons.finish().unwrap();

    let indep_mod = matrix_module(1000);

    for role in [Role::Server, Role::Client] {
        let (mut e, hits) = engine_with_threads(Threads::Fixed(4));
        e.insert_resource(role);
        e.load_mod(
            &prov_mod.encode(),
            ModOptions::new("prov").allow("test").with_systems([decl("ps_tick", SystemKind::Frame, Side::Server)]),
        )
        .unwrap();
        e.load_mod(
            &cons_mod.encode(),
            ModOptions::new("cons")
                .allow("test")
                .allow("prov")
                .with_systems([decl("cs_tick", SystemKind::Frame, Side::Server), decl("cc_tick", SystemKind::Frame, Side::Client)]),
        )
        .unwrap();
        e.load_mod(&indep_mod.encode(), ModOptions::new("indep").allow("test").with_systems(matrix_decls())).unwrap();
        assert_eq!(e.scripting().lanes().len(), 2);

        e.run_frames(5, DT);
        assert!(errors(&e).is_empty(), "{:?}", errors(&e));
        assert_eq!(count(&hits, 200), if role == Role::Server { 5 } else { 0 });
        assert_eq!(count(&hits, 301), if role == Role::Server { 5 } else { 0 });
        assert_eq!(count(&hits, 402), if role == Role::Client { 5 } else { 0 });
        assert_eq!(count(&hits, HIT_SERVER + 1000), if role == Role::Server { 5 } else { 0 });
        assert_eq!(count(&hits, HIT_CLIENT + 1000), if role == Role::Client { 5 } else { 0 });
        assert_eq!(count(&hits, HIT_HYBRID + 1000), 5);
    }
}

#[test]
fn matrix_raw_efvm_with_mod_options() {
    let module = matrix_module(0).encode();
    for role in [Some(Role::Server), Some(Role::Client), None] {
        let (mut e, hits) = engine();
        if let Some(r) = role {
            e.insert_resource(r);
        }
        let id = e.load_mod(&module, ModOptions::new("raw").allow("test").with_systems(matrix_decls())).unwrap();
        spawn_matrix_entities(&mut e, id);
        e.run_frames(10, DT);
        assert!(errors(&e).is_empty(), "{:?}", errors(&e));
        assert_matrix(&hits, role);
    }
}

#[test]
fn explicit_frame_runs_once_in_declared_order() {
    let mut mb = ModuleBuilder::new();
    let hit = mb.import("test", "hit", FuncType::new([I64], []));
    for (name, tag) in [("first", HIT_ORDER_BASE + 1), ("frame", HIT_ORDER_BASE + 2), ("last", HIT_ORDER_BASE + 3)] {
        let mut f = FunctionBuilder::new(2);
        f.const_i64(1, tag);
        f.call(hit, 1);
        f.ret(0);
        let id = mb.add_func(FuncType::new([F32], []), f);
        mb.export_func(name, id);
    }
    let module = mb.finish().unwrap();
    let decls = vec![
        decl("first", SystemKind::Frame, Side::Server),
        decl("frame", SystemKind::Frame, Side::Client),
        decl("last", SystemKind::Frame, Side::Hybrid),
    ];

    for (role, want) in [
        (Some(Role::Server), vec![HIT_ORDER_BASE + 1, HIT_ORDER_BASE + 3]),
        (Some(Role::Client), vec![HIT_ORDER_BASE + 2, HIT_ORDER_BASE + 3]),
        (None, vec![HIT_ORDER_BASE + 1, HIT_ORDER_BASE + 2, HIT_ORDER_BASE + 3]),
    ] {
        let (mut e, hits) = engine();
        if let Some(r) = role {
            e.insert_resource(r);
        }
        e.load_mod(&module.encode(), ModOptions::new("ord").allow("test").with_systems(decls.clone())).unwrap();
        e.run_frames(1, DT);
        assert!(errors(&e).is_empty(), "{:?}", errors(&e));
        assert_eq!(*hits.lock().unwrap(), want, "role={role:?}");
    }

    // Declaring `frame` as an Entity system suppresses the conventional-frame mismatch warning.
    let mut emb = ModuleBuilder::new();
    let ehit = emb.import("test", "hit", FuncType::new([I64], []));
    let mut ef = FunctionBuilder::new(5);
    ef.const_i64(3, 77);
    ef.call(ehit, 3);
    ef.const_i64(4, 1);
    ef.op3(Op::I64Add, 3, 2, 4);
    ef.ret(3);
    let efn = emb.add_func(FuncType::new([I64, F32, I64], [I64]), ef);
    emb.export_func("frame", efn);
    let emod = emb.finish().unwrap();
    let (mut e, hits) = engine();
    e.insert_resource(Role::Client);
    let eid = e
        .load_mod(&emod.encode(), ModOptions::new("eframe").allow("test").with_systems([decl("frame", SystemKind::Entity, Side::Client)]))
        .unwrap();
    e.world_mut().spawn((Script::new(eid, "frame"),));
    e.run_frames(2, DT);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert!(warns(&e).is_empty(), "{:?}", warns(&e));
    assert_eq!(count(&hits, 77), 2);
}

#[test]
fn shared_budget_and_disabled_systems_skip_budget() {
    let mut mb = ModuleBuilder::new();
    let hit = mb.import("test", "hit", FuncType::new([I64], []));

    // Tight loop burning far more than budget = 20.
    let mut hog = FunctionBuilder::new(4);
    hog.const_i64(1, 0);
    hog.const_i64(2, 1);
    hog.const_i64(3, 1000);
    let lp = hog.new_label();
    hog.bind(lp);
    hog.op3(Op::I64Add, 1, 1, 2);
    hog.op3(Op::I64LtU, 0, 1, 3);
    hog.br_if(0, lp);
    hog.ret(0);
    let hog_fn = mb.add_func(FuncType::new([F32], []), hog);
    mb.export_func("hog", hog_fn);

    for (name, tag) in [("after", 10i64), ("hyb", 20i64)] {
        let mut f = FunctionBuilder::new(2);
        f.const_i64(1, tag);
        f.call(hit, 1);
        f.ret(0);
        let id = mb.add_func(FuncType::new([F32], []), f);
        mb.export_func(name, id);
    }
    let mut ent = FunctionBuilder::new(5);
    ent.const_i64(3, 30);
    ent.call(hit, 3);
    ent.ret(2);
    let ent_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), ent);
    mb.export_func("ent", ent_fn);
    let module = mb.finish().unwrap();

    // Disabled `hog` (Client) does not enter the VM or spend budget on Server.
    let (mut e, hits) = engine();
    e.insert_resource(Role::Server);
    let decls = [
        decl("hog", SystemKind::Frame, Side::Client),
        decl("after", SystemKind::Frame, Side::Server),
        decl("hyb", SystemKind::Frame, Side::Hybrid),
        decl("ent", SystemKind::Entity, Side::Server),
    ];
    let id = e.load_mod(&module.encode(), ModOptions::new("budget_ok").allow("test").with_budget(20).with_systems(decls)).unwrap();
    e.world_mut().spawn((Script::new(id, "ent"),));
    e.run_frames(3, DT);
    assert!(warns(&e).is_empty(), "{:?}", warns(&e));
    assert_eq!(count(&hits, 10), 3);
    assert_eq!(count(&hits, 20), 3);
    assert_eq!(count(&hits, 30), 3);

    // Enabled `hog` (Server) exhausts the shared budget and suppresses `after`, `hyb` and `ent`.
    let (mut e2, hits2) = engine();
    e2.insert_resource(Role::Server);
    let decls2 = [
        decl("hog", SystemKind::Frame, Side::Server),
        decl("after", SystemKind::Frame, Side::Server),
        decl("hyb", SystemKind::Frame, Side::Hybrid),
        decl("ent", SystemKind::Entity, Side::Server),
    ];
    let id2 = e2.load_mod(&module.encode(), ModOptions::new("budget_hit").allow("test").with_budget(20).with_systems(decls2)).unwrap();
    e2.world_mut().spawn((Script::new(id2, "ent"),));
    e2.run_frames(2, DT);
    assert!(warns(&e2).iter().any(|w| w.contains("ran out of its budget")), "{:?}", warns(&e2));
    assert_eq!(count(&hits2, 10), 0);
    assert_eq!(count(&hits2, 20), 0);
    assert_eq!(count(&hits2, 30), 0);
}

#[test]
fn invalid_mod_options_systems_rejected_without_consuming_slot() {
    let mut mb = ModuleBuilder::new();
    let imp = mb.import("test", "hit", FuncType::new([I64], []));
    mb.export_func("imp_fn", imp);
    let mut f = FunctionBuilder::new(2);
    f.ret(0);
    let ok = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("tick", ok);
    mb.export_func("tick_alias", ok);
    let mut init = FunctionBuilder::new(1);
    init.ret(0);
    let init_fn = mb.add_func(FuncType::new([], []), init);
    mb.export_func("init", init_fn);
    let mut prov = FunctionBuilder::new(2);
    prov.ret(0);
    let prov_fn = mb.add_func(FuncType::new([F32], []), prov);
    mb.export_func("provided", prov_fn);
    mb.interface(Interface {
        provides: vec![Provide {
            name: "p".into(),
            func: prov_fn,
            doc: "p".into(),
            params: vec![Param::new("x", ApiType::F32)],
            results: vec![],
        }],
        ..Default::default()
    });
    let module = mb.finish().unwrap().encode();

    let bad_cases = [
        vec![decl("missing", SystemKind::Frame, Side::Server)],
        vec![decl("tick", SystemKind::Frame, Side::Server), decl("tick", SystemKind::Frame, Side::Client)],
        vec![decl("tick", SystemKind::Frame, Side::Server), decl("tick_alias", SystemKind::Frame, Side::Client)],
        vec![decl("tick", SystemKind::Entity, Side::Server)],
        vec![decl("imp_fn", SystemKind::Frame, Side::Server)],
        vec![decl("init", SystemKind::Frame, Side::Server)],
        vec![decl("provided", SystemKind::Frame, Side::Server)],
    ];

    let (mut e, _) = engine();
    for bad in bad_cases {
        let err = e.load_mod(&module, ModOptions::new("bad").allow("test").with_systems(bad.clone())).unwrap_err();
        assert!(err.to_string().contains("invalid system declarations"), "{bad:?}: {err}");
    }
    let id =
        e.load_mod(&module, ModOptions::new("good").allow("test").with_systems([decl("tick", SystemKind::Frame, Side::Server)])).unwrap();
    assert_eq!(id, ModuleId(0), "failed loads must not consume module slot ids");
}

#[test]
fn role_switch_resets_entity_state_and_preserves_globals() {
    let mut mb = ModuleBuilder::new();
    let hit = mb.import("test", "hit", FuncType::new([I64], []));
    let g = mb.global_i64(true, 100);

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

    for name in ["srv_ent", "cli_ent", "hyb_ent", "leg_ent"] {
        let mut f = FunctionBuilder::new(4);
        f.const_i64(3, 1);
        f.op3(Op::I64Add, 3, 2, 3);
        f.ret(3);
        let id = mb.add_func(FuncType::new([I64, F32, I64], [I64]), f);
        mb.export_func(name, id);
    }
    let module = mb.finish().unwrap();

    let (mut e, hits) = engine();
    e.insert_resource(Role::Server);
    let id = e
        .load_mod(
            &module.encode(),
            ModOptions::new("switch").allow("test").with_systems([
                decl("srv_tick", SystemKind::Frame, Side::Server),
                decl("cli_tick", SystemKind::Frame, Side::Client),
                decl("srv_ent", SystemKind::Entity, Side::Server),
                decl("cli_ent", SystemKind::Entity, Side::Client),
                decl("hyb_ent", SystemKind::Entity, Side::Hybrid),
            ]),
        )
        .unwrap();
    let srv_e = e.world_mut().spawn((Script { module: id, entry: "srv_ent".into(), state: 5 },));
    let cli_e = e.world_mut().spawn((Script { module: id, entry: "cli_ent".into(), state: 7 },));
    let hyb_e = e.world_mut().spawn((Script::new(id, "hyb_ent"),));
    let leg_e = e.world_mut().spawn((Script::new(id, "leg_ent"),));

    // Frame 1 establishes initial role `Server` without spuriously wiping `srv_e.state` (5 -> 8 after 3 frames).
    e.run_frames(3, DT);
    assert_eq!(e.world().get::<&Script>(srv_e).unwrap().state, 8);
    assert_eq!(e.world().get::<&Script>(cli_e).unwrap().state, 7);
    assert_eq!(e.world().get::<&Script>(hyb_e).unwrap().state, 3);
    assert_eq!(e.world().get::<&Script>(leg_e).unwrap().state, 3);

    // Switch Server -> Client: srv_ent leaves (reset to 0), cli_ent re-enters (reset to 0, runs -> 1),
    // hyb_ent and leg_ent keep counting (3 -> 4), shared global `g` survives at 103.
    e.insert_resource(Role::Client);
    e.run_frames(1, DT);
    assert_eq!(e.world().get::<&Script>(srv_e).unwrap().state, 0);
    assert_eq!(e.world().get::<&Script>(cli_e).unwrap().state, 1);
    assert_eq!(e.world().get::<&Script>(hyb_e).unwrap().state, 4);
    assert_eq!(e.world().get::<&Script>(leg_e).unwrap().state, 4);
    assert_eq!(*hits.lock().unwrap(), vec![103]);

    // Switch Client -> None: srv_ent re-enters (0 -> 1), cli_ent stays eligible (1 -> 2).
    e.resources_mut().remove::<Role>();
    e.run_frames(1, DT);
    assert_eq!(e.world().get::<&Script>(srv_e).unwrap().state, 1);
    assert_eq!(e.world().get::<&Script>(cli_e).unwrap().state, 2);
    assert_eq!(e.world().get::<&Script>(hyb_e).unwrap().state, 5);
    assert_eq!(e.world().get::<&Script>(leg_e).unwrap().state, 5);

    // Switch None -> Server: cli_ent leaves (reset to 0), srv_ent stays eligible (1 -> 2).
    e.insert_resource(Role::Server);
    e.run_frames(1, DT);
    assert_eq!(e.world().get::<&Script>(srv_e).unwrap().state, 2);
    assert_eq!(e.world().get::<&Script>(cli_e).unwrap().state, 0);
    assert_eq!(e.world().get::<&Script>(hyb_e).unwrap().state, 6);
    assert_eq!(e.world().get::<&Script>(leg_e).unwrap().state, 6);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn reload_package_and_raw_watch_preserve_and_swap_systems() {
    use std::path::PathBuf;
    struct Dir(PathBuf);
    impl Dir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("efe_sides_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn replace(path: &std::path::Path, bytes: &[u8], bump: u64) {
        std::fs::write(path, bytes).unwrap();
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + bump);
        let f = std::fs::File::options().write(true).open(path).unwrap();
        f.set_modified(t).unwrap();
    }

    let dir = Dir::new("reload");
    let pkg_path = dir.0.join("arena.efmod");
    let module = matrix_module(0);

    // v1 untagged -> v2 tagged -> v3 swapped sides -> invalid v4 refused (v3 stays active).
    let v1 = pack(&manifest("arena", "1.0.0", Vec::new()), &module);
    let v2 = pack(&manifest("arena", "2.0.0", matrix_decls()), &module);
    let v3_decls = vec![
        decl("server_tick", SystemKind::Frame, Side::Client),
        decl("client_tick", SystemKind::Frame, Side::Server),
        decl("hybrid_tick", SystemKind::Frame, Side::Hybrid),
    ];
    let v3 = pack(&manifest("arena", "3.0.0", v3_decls), &module);
    std::fs::write(&pkg_path, &v1).unwrap();

    let (mut e, hits) = engine();
    e.insert_resource(Role::Client);
    let id = load_pkg(&mut e, &v1).unwrap();
    e.watch_package(id, &pkg_path).unwrap();

    // v1 untagged: both server_tick and client_tick? No, only untagged `frame` runs.
    e.run_frames(2, 0.3);
    assert_eq!(count(&hits, HIT_LEGACY), 2);
    assert_eq!(count(&hits, HIT_SERVER), 0);
    assert_eq!(count(&hits, HIT_CLIENT), 0);

    // Reload to v2 on Client: client_tick, hybrid_tick and legacy frame run; server_tick does not.
    hits.lock().unwrap().clear();
    replace(&pkg_path, &v2, 1);
    e.run_frames(1, 0.3);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(count(&hits, HIT_SERVER), 0);
    assert_eq!(count(&hits, HIT_CLIENT), 1);
    assert_eq!(count(&hits, HIT_HYBRID), 1);
    assert_eq!(count(&hits, HIT_LEGACY), 1);

    // Reload to v3 (sides swapped): now server_tick runs on Client and client_tick is skipped.
    hits.lock().unwrap().clear();
    replace(&pkg_path, &v3, 2);
    e.run_frames(1, 0.3);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(count(&hits, HIT_SERVER), 1);
    assert_eq!(count(&hits, HIT_CLIENT), 0);
    assert_eq!(count(&hits, HIT_HYBRID), 1);
    assert_eq!(count(&hits, HIT_LEGACY), 1);

    // Write invalid format-2 package (declares nonexistent export): reload fails and v3 keeps running.
    let bad_manifest = manifest("arena", "4.0.0", vec![decl("nope", SystemKind::Frame, Side::Client)]);
    let bad_pkg = efeengine_core::efemod::container::write(&[
        ("manifest.json", bad_manifest.to_json().as_bytes()),
        ("module.efvm", &module.encode()),
    ]);
    hits.lock().unwrap().clear();
    replace(&pkg_path, &bad_pkg, 3);
    e.run_frames(1, 0.3);
    assert!(errors(&e).iter().any(|l| l.contains("reload failed")), "{:?}", errors(&e));
    assert_eq!(e.package(id).unwrap().manifest.version.to_string(), "3.0.0");
    assert_eq!(count(&hits, HIT_SERVER), 1);
    assert_eq!(count(&hits, HIT_CLIENT), 0);

    // Full replacement via `reload_mod` switches back to v2 cleanly.
    let errs_before = errors(&e).len();
    hits.lock().unwrap().clear();
    replace(&pkg_path, &v2, 4);
    let reloaded = e.reload_mod(&pkg_path).unwrap();
    assert!(matches!(reloaded, Reloaded::Replaced { .. }), "{reloaded:?}");
    e.run_frames(2, DT);
    assert_eq!(errors(&e).len(), errs_before, "{:?}", errors(&e));
    assert_eq!(count(&hits, HIT_SERVER), 0);
    assert_eq!(count(&hits, HIT_CLIENT), 2);
    assert_eq!(count(&hits, HIT_HYBRID), 2);
    assert_eq!(count(&hits, HIT_LEGACY), 2);

    // Raw `.efvm` watch retains original `ModOptions::with_systems` and refuses breaking bytecode.
    let raw_path = dir.0.join("raw.efvm");
    let raw_v1 = matrix_module(100).encode();
    let raw_v2 = matrix_module(200).encode();
    let mut broke = ModuleBuilder::new();
    let mut bf = FunctionBuilder::new(1);
    bf.ret(0);
    let bfn = broke.add_func(FuncType::new([F32], []), bf);
    broke.export_func("frame", bfn);
    let raw_bad = broke.finish().unwrap().encode();
    std::fs::write(&raw_path, &raw_v1).unwrap();

    let (mut e2, hits2) = engine();
    e2.insert_resource(Role::Server);
    let rid = e2
        .load_mod(
            &raw_v1,
            ModOptions::new("raw_watch")
                .allow("test")
                .with_systems([decl("server_tick", SystemKind::Frame, Side::Server), decl("client_tick", SystemKind::Frame, Side::Client)]),
        )
        .unwrap();
    e2.watch_module(rid, &raw_path).unwrap();
    replace(&raw_path, &raw_v2, 1);
    e2.run_frames(1, 0.3);
    assert!(errors(&e2).is_empty(), "{:?}", errors(&e2));
    assert_eq!(count(&hits2, HIT_SERVER + 200), 1);
    assert_eq!(count(&hits2, HIT_CLIENT + 200), 0);

    hits2.lock().unwrap().clear();
    replace(&raw_path, &raw_bad, 2);
    e2.run_frames(1, 0.3);
    assert!(errors(&e2).iter().any(|l| l.contains("reload failed")), "{:?}", errors(&e2));
    assert_eq!(count(&hits2, HIT_SERVER + 200), 1);
    assert_eq!(count(&hits2, HIT_CLIENT + 200), 0);
}

#[cfg(feature = "buke")]
#[test]
fn tasks_inherit_side_cancel_on_role_switch_and_reload() {
    use efeengine_core::buke::abi::{self, NULL, RootMaps, box_func, box_int48};
    use efeengine_core::buke::metadata::{CallTarget, ContextKind, RuntimeMeta};

    fn bimp(mb: &mut ModuleBuilder, name: &str) -> u32 {
        let (p, r) = abi::host_sig(name).unwrap();
        mb.import("buke", name, FuncType::new(p.iter().copied(), r.iter().copied()))
    }

    fn roots_for(m: &Module) -> RootMaps {
        let d = m.data();
        let mut maps = RootMaps::default();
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

    /// Builds a Buke-task module packaged as format 2:
    /// - `init` spawns Hybrid task (tag 1001, sleeps 0.5 s)
    /// - `srv_tick` (Server, once) spawns Server parent (tag 1002) which spawns Server child (tag 1003, sleeps 0.5 s)
    /// - `hyb_tick` (Hybrid, once) spawns Hybrid task (tag 1004, sleeps 0.5 s)
    /// - `cli_ent` (Client entity, once) spawns Client task (tag 1005, sleeps 0.5 s)
    fn task_mod_pkg() -> Vec<u8> {
        let mut mb = ModuleBuilder::new();
        let hit = mb.import("test", "hit", FuncType::new([I64], []));
        let list_new = bimp(&mut mb, "list_new");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let sleep = bimp(&mut mb, "sleep");
        let resolve_call = bimp(&mut mb, "resolve_call");
        mb.memory(1, None);

        let srv_done = mb.global_i64(true, 0);
        let hyb_done = mb.global_i64(true, 0);

        // Helper fn(tag, sleep_sec) -> i64: sleeps then calls test.hit(tag).
        let sleeper_fn = mb.declare_func(FuncType::new([I64], [I64]));
        // Table entries (all `(i64 ctx, i64 argv) -> i64`):
        // 0: init hybrid sleeper (1001)
        // 1: server parent (1002) -> spawns entry 2 (child, inherits Server!) and sleeps (1002)
        // 2: server child sleeper (1003)
        // 3: hybrid frame sleeper (1004)
        // 4: client entity sleeper (1005)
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
        let t_init = mk_sleeper(&mut mb, 1001);
        let mut parent = FunctionBuilder::new(8);
        parent.const_i64(2, 0);
        parent.call(list_new, 2);
        parent.const_i64(4, box_func(2, 0) as i64);
        parent.mov(5, 2);
        parent.call(task_spawn, 4);
        parent.const_i64(2, 1002);
        parent.call(sleeper_fn, 2);
        parent.ret(2);
        let t_srv_parent = mb.add_func(FuncType::new([I64, I64], [I64]), parent);
        let t_srv_child = mk_sleeper(&mut mb, 1003);
        let t_hyb = mk_sleeper(&mut mb, 1004);
        let t_cli = mk_sleeper(&mut mb, 1005);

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

        let spawn_entry = |f: &mut FunctionBuilder, entry: u32| {
            f.const_i64(0, 0);
            f.call(list_new, 0);
            f.const_i64(2, box_func(entry, 0) as i64);
            f.mov(3, 0);
            f.call(task_spawn, 2);
        };

        let mut init = FunctionBuilder::new(6);
        spawn_entry(&mut init, 0);
        init.ret(0);
        let init_fn = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", init_fn);

        let mk_once_frame = |mb: &mut ModuleBuilder, flag: u32, entry: u32| -> u32 {
            let mut f = FunctionBuilder::new(8);
            let skip = f.new_label();
            f.global_get(1, flag);
            f.br_if(1, skip);
            f.const_i64(1, 1);
            f.global_set(flag, 1);
            spawn_entry(&mut f, entry);
            f.bind(skip);
            f.ret(0);
            mb.add_func(FuncType::new([F32], []), f)
        };
        let srv_fn = mk_once_frame(&mut mb, srv_done, 1);
        let hyb_fn = mk_once_frame(&mut mb, hyb_done, 3);
        mb.export_func("srv_tick", srv_fn);
        mb.export_func("hyb_tick", hyb_fn);

        let mut cli_ent = FunctionBuilder::new(8);
        let skip = cli_ent.new_label();
        cli_ent.br_if(2, skip);
        cli_ent.const_i64(4, 0);
        cli_ent.call(list_new, 4);
        cli_ent.const_i64(6, box_func(4, 0) as i64);
        cli_ent.mov(7, 4);
        cli_ent.call(task_spawn, 6);
        cli_ent.const_i64(3, box_int48(1).unwrap() as i64);
        cli_ent.ret(3);
        cli_ent.bind(skip);
        cli_ent.ret(2);
        let cli_ent_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), cli_ent);
        mb.export_func("cli_ent", cli_ent_fn);

        mb.table(vec![Some(t_init), Some(t_srv_parent), Some(t_srv_child), Some(t_hyb), Some(t_cli)]);
        let m = mb.finish().unwrap();
        let bytes = m.encode();
        let digest = *blake3::hash(&bytes).as_bytes();
        let targets = [t_init, t_srv_parent, t_srv_child, t_hyb, t_cli]
            .into_iter()
            .map(|function| CallTarget { function, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 })
            .collect();
        let meta = RuntimeMeta { roots: roots_for(&m), targets, task_dispatcher: Some(task_fn), ..RuntimeMeta::default() };
        let roots_bytes = meta.encode_v2(Some(digest));
        let decls = vec![
            decl("srv_tick", SystemKind::Frame, Side::Server),
            decl("hyb_tick", SystemKind::Frame, Side::Hybrid),
            decl("cli_ent", SystemKind::Entity, Side::Client),
        ];
        Package::write_with_roots(&manifest("tasks", "1.0.0", decls), &bytes, Some(&roots_bytes), &BTreeMap::new()).unwrap()
    }

    let pkg = task_mod_pkg();

    // 1. Server parent + inherited Server child cancelled on Server -> Client; Hybrid tasks survive.
    let (mut e, hits) = engine();
    e.insert_resource(Role::Server);
    let id = load_pkg(&mut e, &pkg).unwrap();
    let _cli_e = e.world_mut().spawn((Script::new(id, "cli_ent"),));
    // Run 3 short frames: init(1001), srv_tick(1002 -> spawns child 1003), hyb_tick(1004) all sleep 0.5 s.
    e.run_frames(3, 0.01);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert!(hits.lock().unwrap().is_empty());

    // Switch to Client: Server parent (1002) and inherited child (1003) are cancelled before waking.
    e.insert_resource(Role::Client);
    e.run_frames(4, 0.25);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(count(&hits, 1001), 1, "init hybrid task must survive role switch");
    assert_eq!(count(&hits, 1004), 1, "hybrid frame task must survive role switch");
    assert_eq!(count(&hits, 1002), 0, "server parent task must be cancelled");
    assert_eq!(count(&hits, 1003), 0, "inherited server child task must be cancelled");
    assert_eq!(count(&hits, 1005), 1, "client entity task runs on Client");

    // Switching back to Server must not resurrect cancelled Server tasks.
    e.insert_resource(Role::Server);
    e.run_frames(4, 0.25);
    assert_eq!(count(&hits, 1002), 0);
    assert_eq!(count(&hits, 1003), 0);

    // 2. Client entity task is cancelled on Client -> Server and Script.state resets to 0.
    let (mut e2, hits2) = engine();
    e2.insert_resource(Role::Client);
    let id2 = load_pkg(&mut e2, &pkg).unwrap();
    let ent = e2.world_mut().spawn((Script::new(id2, "cli_ent"),));
    e2.run_frames(2, 0.01);
    assert_ne!(e2.world().get::<&Script>(ent).unwrap().state, 0);
    e2.insert_resource(Role::Server);
    e2.run_frames(4, 0.25);
    assert_eq!(e2.world().get::<&Script>(ent).unwrap().state, 0);
    assert_eq!(count(&hits2, 1005), 0, "client entity task must be cancelled on Server");

    // 3. Reloading while a disabled-side task is sleeping cancels it cleanly and bumps generation.
    #[cfg(not(target_family = "wasm"))]
    {
        let dir = std::env::temp_dir().join(format!("efe_sides_task_reload_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tasks.efmod");
        std::fs::write(&path, &pkg).unwrap();

        let (mut e3, hits3) = engine();
        e3.insert_resource(Role::Server);
        let id3 = load_pkg(&mut e3, &pkg).unwrap();
        e3.watch_package(id3, &path).unwrap();
        e3.run_frames(3, 0.01); // Server tasks 1002/1003 sleeping.
        e3.insert_resource(Role::Client); // Now Server tasks belong to a disabled side.
        std::fs::write(&path, &pkg).unwrap();
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_050);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(t).unwrap();
        e3.run_frames(1, 0.3); // Reload happens while sleeping.
        e3.run_frames(4, 0.25);
        assert!(errors(&e3).is_empty(), "{:?}", errors(&e3));
        assert_eq!(count(&hits3, 1002), 0);
        assert_eq!(count(&hits3, 1003), 0);
        assert_eq!(count(&hits3, 1001), 1, "new generation init task ran cleanly");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
