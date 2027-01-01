//! Security-relevant edge cases for mod system sides (A6 Work list 5).

use efeengine_core::efemod::{Role, Side, SystemKind};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::{ApiType, EventDesc, FuncType, FunctionBuilder, Interface, ModuleBuilder, Op, Param, Provide};
use efeengine_core::mods::ModOptions;
use efeengine_core::prelude::*;
use efeengine_core::scripting::Script;

use crate::common::*;

/// A client engine loading a mixed-side mod cannot trigger its `Server` frame or entity systems
/// by sending broadcast or targeted script events, or by attaching `Script` components.
#[test]
fn client_cannot_trigger_server_systems_via_events_or_inputs() {
    let mut e_setup = new_engine(Some(Role::Client), Threads::Single);
    e_setup
        .0
        .register_event(EventDesc {
            namespace: "test".into(),
            name: "ping".into(),
            payload: None,
            doc: "Client-sent ping event.".into(),
            owner: String::new(),
        })
        .unwrap();
    let (ref mut e, ref hits) = e_setup;
    let pkg = pack(&manifest("sec_cli", "1.0.0", raw_counter_decls()), &raw_counter_module(0));
    let id = load_pkg(e, "sec_cli.efmod", &pkg).unwrap();
    let ents = spawn_matrix_entities(e, id);

    // Send both broadcast and targeted events aimed at the module before running frames.
    e.add_system(Stage::PreUpdate, move |cx: &mut Ctx<'_>| {
        let _ = cx.send_script_event("test.ping", &[]);
        let _ = cx.send_script_event_to(id, "test.ping", &[]);
    });
    for _ in 0..10 {
        e.send_script_event("test.ping", &[]).unwrap();
        e.run_frames(1, DT);
    }
    assert!(errors(e).is_empty(), "{:?}", errors(e));
    assert_eq!(count(hits, HIT_SERVER), 0, "Server frame system must never run on Client");
    assert_eq!(count(hits, HIT_ENT_SERVER), 0, "Server entity system must never run on Client");
    assert_eq!(count(hits, HIT_CLIENT), 10);
    assert_eq!(count(hits, HIT_HYBRID), 10);
    assert_eq!(count(hits, HIT_LEGACY), 10);
    assert_eq!(count(hits, HIT_ENT_CLIENT), 10);
    assert_eq!(count(hits, HIT_ENT_HYBRID), 10);
    assert_eq!(count(hits, HIT_ENT_LEGACY), 10);
    assert_eq!(e.world().get::<&Script>(ents[0]).unwrap().state, 0, "Server Script.state stays 0");
}

/// Switching `Role::Client -> Role::Server` inside `Stage::Update` (after `script_system`) does
/// not run `Server` systems during the current frame; they start on the next frame boundary in
/// exact declared order.
#[test]
fn role_change_client_to_server_starts_on_next_frame_boundary_in_order() {
    let mut mb = ModuleBuilder::new();
    let hit = mb.import("test", "hit", FuncType::new([I64], []));
    for (name, tag) in [("s1", 10i64), ("s2", 20), ("s3", 30), ("c1", 40)] {
        let mut f = FunctionBuilder::new(2);
        f.const_i64(1, tag);
        f.call(hit, 1);
        f.ret(0);
        let id = mb.add_func(FuncType::new([F32], []), f);
        mb.export_func(name, id);
    }
    let module = mb.finish().unwrap();
    let decls = vec![
        decl("s1", SystemKind::Frame, Side::Server),
        decl("c1", SystemKind::Frame, Side::Client),
        decl("s2", SystemKind::Frame, Side::Server),
        decl("s3", SystemKind::Frame, Side::Server),
    ];

    let (mut e, hits) = new_engine(Some(Role::Client), Threads::Single);
    e.load_mod(&module.encode(), ModOptions::new("boundary").allow("test").with_systems(decls)).unwrap();

    // Flip `Client -> Server` after `script_system` finishes on frame 1.
    let flipped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fl = flipped.clone();
    e.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
        if !fl.swap(true, std::sync::atomic::Ordering::SeqCst) {
            cx.resources.insert(Role::Server);
        }
    });

    // Frame 1: `script_system` already snapshotted `Role::Client`, so only `c1` runs.
    e.run_frames(1, DT);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(*hits.lock().unwrap(), vec![40], "Server systems must not start mid-frame");

    // Frame 2: next frame boundary sees `Role::Server` and runs `s1`, `s2`, `s3` in declared order.
    clear_hits(&hits);
    e.run_frames(1, DT);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(*hits.lock().unwrap(), vec![10, 20, 30], "Server systems must run in declared order");
}

/// Two mods declaring identical export names (`tick` and `ent`) with opposite sides do not mix.
#[test]
fn two_mods_with_same_system_name_do_not_mix() {
    let make_mod = |frame_tag: i64, ent_tag: i64| {
        let mut mb = ModuleBuilder::new();
        let hit = mb.import("test", "hit", FuncType::new([I64], []));
        let mut tf = FunctionBuilder::new(2);
        tf.const_i64(1, frame_tag);
        tf.call(hit, 1);
        tf.ret(0);
        let tid = mb.add_func(FuncType::new([F32], []), tf);
        mb.export_func("tick", tid);
        let mut ef = FunctionBuilder::new(5);
        ef.const_i64(3, ent_tag);
        ef.call(hit, 3);
        ef.const_i64(4, 1);
        ef.op3(Op::I64Add, 3, 2, 4);
        ef.ret(3);
        let eid = mb.add_func(FuncType::new([I64, F32, I64], [I64]), ef);
        mb.export_func("ent", eid);
        mb.finish().unwrap()
    };

    let mod_a = pack(
        &manifest("mod_a", "1.0.0", vec![decl("tick", SystemKind::Frame, Side::Server), decl("ent", SystemKind::Entity, Side::Client)]),
        &make_mod(1, 10),
    );
    let mod_b = pack(
        &manifest("mod_b", "1.0.0", vec![decl("tick", SystemKind::Frame, Side::Client), decl("ent", SystemKind::Entity, Side::Server)]),
        &make_mod(2, 20),
    );

    for role in [Some(Role::Server), Some(Role::Client), None] {
        let (mut e, hits) = new_engine(role, Threads::Fixed(4));
        let id_a = load_pkg(&mut e, "mod_a.efmod", &mod_a).unwrap();
        let id_b = load_pkg(&mut e, "mod_b.efmod", &mod_b).unwrap();
        e.world_mut().spawn((Script::new(id_a, "ent"),));
        e.world_mut().spawn((Script::new(id_b, "ent"),));
        e.run_frames(10, DT);
        assert!(errors(&e).is_empty(), "{:?}", errors(&e));
        let want_srv = usize::from(Side::Server.runs_on(role)) * 10;
        let want_cli = usize::from(Side::Client.runs_on(role)) * 10;
        assert_eq!(count(&hits, 1), want_srv, "mod_a.tick (Server) role={role:?}");
        assert_eq!(count(&hits, 2), want_cli, "mod_b.tick (Client) role={role:?}");
        assert_eq!(count(&hits, 10), want_cli, "mod_a.ent (Client) role={role:?}");
        assert_eq!(count(&hits, 20), want_srv, "mod_b.ent (Server) role={role:?}");
    }
}

/// Sides schedule systems, they do not block provided functions: a dependent mod calls a function
/// provided by a mod whose own systems are disabled on the current role (section 1.5).
#[test]
fn dependent_calls_provider_function_when_provider_systems_disabled() {
    let mut prov = ModuleBuilder::new();
    let hit_p = prov.import("test", "hit", FuncType::new([I64], []));
    let mut compute = FunctionBuilder::new(3);
    compute.const_i64(1, 100);
    compute.op3(Op::I64Add, 2, 0, 1);
    compute.ret(2);
    let compute_fn = prov.add_func(FuncType::new([I64], [I64]), compute);
    let mut ps = FunctionBuilder::new(2);
    ps.const_i64(1, 1);
    ps.call(hit_p, 1);
    ps.ret(0);
    let ps_fn = prov.add_func(FuncType::new([F32], []), ps);
    prov.export_func("srv_only", ps_fn);
    prov.interface(Interface {
        provides: vec![Provide {
            name: "compute".into(),
            func: compute_fn,
            doc: "Adds 100.".into(),
            params: vec![Param::new("x", ApiType::I64)],
            results: vec![Param::new("y", ApiType::I64)],
        }],
        ..Default::default()
    });
    let prov_bytes = prov.finish().unwrap().encode();

    let mut cons = ModuleBuilder::new();
    let p_compute = cons.import("prov", "compute", FuncType::new([I64], [I64]));
    let hit_c = cons.import("test", "hit", FuncType::new([I64], []));
    let mut ct = FunctionBuilder::new(3);
    ct.const_i64(1, 7);
    ct.call(p_compute, 1);
    ct.call(hit_c, 1);
    ct.ret(0);
    let ct_fn = cons.add_func(FuncType::new([F32], []), ct);
    cons.export_func("cli_tick", ct_fn);
    let cons_bytes = cons.finish().unwrap().encode();

    for role in [Some(Role::Server), Some(Role::Client), None] {
        let (mut e, hits) = new_engine(role, Threads::Single);
        e.load_mod(&prov_bytes, ModOptions::new("prov").allow("test").with_systems([decl("srv_only", SystemKind::Frame, Side::Server)]))
            .unwrap();
        e.load_mod(
            &cons_bytes,
            ModOptions::new("cons").allow("test").allow("prov").with_systems([decl("cli_tick", SystemKind::Frame, Side::Client)]),
        )
        .unwrap();
        e.run_frames(10, DT);
        assert!(errors(&e).is_empty(), "{:?}", errors(&e));
        assert_eq!(count(&hits, 1), usize::from(Side::Server.runs_on(role)) * 10, "prov.srv_only role={role:?}");
        assert_eq!(count(&hits, 107), usize::from(Side::Client.runs_on(role)) * 10, "cons called prov.compute(7)==107 role={role:?}");
    }
}
