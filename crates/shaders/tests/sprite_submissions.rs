//! Integration tests for `SpriteSubmissions` queueing, caps, validation, activation serials,
//! stable owner ordering, concurrent script lanes and `engine.shader.draw_sprite` from `.efa`
//! and Büke mods in a headless engine.
#![cfg(all(feature = "mods", not(target_arch = "wasm32")))]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use efeengine_core::buke;
use efeengine_core::efa::asm::{AsmOptions, assemble_with};
use efeengine_core::efemod::{Manifest, Package, ShaderPermissions};
use efeengine_core::efevm::api::json;
use efeengine_core::efevm::{ApiType, FuncType, FunctionBuilder, HostFn, HostOk, Module, ModuleBuilder};
use efeengine_core::engine::order;
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::ModuleId;
use efeengine_shaders::shader::{
    MAX_GLOBAL_SPRITE_QUADS, MAX_NAME_BYTES, MAX_OWNER_SPRITE_QUADS, ShaderAccess, ShaderCapabilities, ShaderDesc, ShaderKind, ShaderOwner,
    ShaderRegistry, ShaderStatus, SpriteBlend, SpriteQuad, SpriteShaderFrame, Stages,
};
use efeengine_shaders::{ensure_mod_bridge, ensure_registry};

const DT: f64 = 1.0 / 60.0;
const MIN_SPRITE_WGSL: &str = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
const MIN_EFFECT_WGSL: &str = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";

fn sprite_desc(name: &str, blend: SpriteBlend) -> ShaderDesc {
    ShaderDesc {
        name: name.into(),
        kind: ShaderKind::Sprite { blend },
        wgsl: Arc::from(MIN_SPRITE_WGSL),
        vertex: None,
        fragment: Some("fs_main".into()),
        compute: None,
        params: vec![[1.0, 0.0, 0.0, 0.0]],
    }
}

fn effect_desc(name: &str) -> ShaderDesc {
    ShaderDesc {
        name: name.into(),
        kind: ShaderKind::Effect { order: 0 },
        wgsl: Arc::from(MIN_EFFECT_WGSL),
        vertex: None,
        fragment: Some("fs_main".into()),
        compute: None,
        params: Vec::new(),
    }
}

fn unit_quad() -> SpriteQuad {
    SpriteQuad {
        center: [1.0, 2.0],
        size: [4.0, 5.0],
        radians: 0.5,
        color: [0.25, 0.5, 0.75, 1.0],
        data0: [0.1, 0.2, 0.3, 0.4],
        data1: [-1.0, 0.0, 1.0, 2.0],
    }
}

fn pack_sprite_mod(id: &str, version: &str, shader_name: &str, blend: &str, module: &Module, roots: Option<&[u8]>) -> Vec<u8> {
    let mut m = Manifest::new(id, version.parse().expect("semver"));
    m.permissions.namespaces = vec!["engine.shader".into(), "test".into()];
    m.permissions.shader = ShaderPermissions { fragment: true, ..Default::default() };
    let path = format!("shaders/{shader_name}.wgsl");
    let raw = format!(
        r#"{{"shader":[{{"abi":1,"name":"{shader_name}","kind":"sprite","path":"{path}","fragment":"fs_main","blend":"{blend}"}}]}}"#
    );
    m.meta = Some(json::parse(&raw).expect("manifest meta json"));
    let mut assets = BTreeMap::new();
    assets.insert(path, MIN_SPRITE_WGSL.as_bytes().to_vec());
    Package::write_with_roots(&m, &module.encode(), roots, &assets).expect("write efmod")
}

#[derive(Clone, Default)]
struct PublishedFrames(Arc<Mutex<Vec<Arc<SpriteShaderFrame>>>>);

impl PublishedFrames {
    fn snapshot(&self) -> Vec<Arc<SpriteShaderFrame>> {
        self.0.lock().expect("frames lock").clone()
    }
}

type Reports = Arc<Mutex<Vec<(i32, i32)>>>;

fn setup_sprite_engine() -> (Engine, ShaderRegistry, PublishedFrames, Reports) {
    let mut engine = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).expect("headless engine");
    let reg = ensure_registry(&mut engine);
    reg.add_capabilities(ShaderCapabilities { scene: true, sprite: true });
    ensure_mod_bridge(&mut engine).expect("mod bridge");

    let reports: Reports = Arc::new(Mutex::new(Vec::new()));
    let rep = Arc::clone(&reports);
    engine.define_namespace("test", 1, "testgame", "Test reporting namespace.").expect("test ns");
    engine
        .register_host_fn(
            HostFn::new("test", "report").doc("Record (tag, status).").param("tag", ApiType::I32).param("status", ApiType::I32),
            move |_c, a, _r| {
                rep.lock().expect("reports lock").push((a.i32(0)?, a.i32(1)?));
                Ok(HostOk::Continue)
            },
        )
        .expect("register test.report");

    engine.set_mod_policy(|_req: &ModRequest<'_>| {
        Ok(Grant {
            namespaces: vec!["test".into()],
            shader: ShaderPermissions { fragment: true, ..Default::default() },
            ..Grant::default()
        })
    });

    // Install the Part 1 section 5 sprite submission frame sequence.
    let published = PublishedFrames::default();
    let subs_reset = reg.sprite_submissions();
    let frame_no = Arc::new(Mutex::new(0u64));
    let fn_reset = Arc::clone(&frame_no);
    engine
        .add_system(Stage::PreUpdate, move |_cx: &mut Ctx<'_>| {
            let mut n = fn_reset.lock().expect("frame counter");
            *n += 1;
            subs_reset.reset(*n);
        })
        .name("test_sprite_reset");

    let subs_open = reg.sprite_submissions();
    engine
        .add_system(Stage::Update, move |_cx: &mut Ctx<'_>| {
            subs_open.open();
        })
        .name("test_sprite_open")
        .order(order::SCRIPTS - 1);

    let subs_close = reg.sprite_submissions();
    engine
        .add_system(Stage::Update, move |_cx: &mut Ctx<'_>| {
            subs_close.close();
        })
        .name("test_sprite_close")
        .order(order::SCRIPTS + 1);

    let subs_finish = reg.sprite_submissions();
    let pub_out = published.clone();
    engine
        .add_system(Stage::RenderExtract, move |_cx: &mut Ctx<'_>| {
            let frame = subs_finish.finish();
            pub_out.0.lock().expect("frames lock").push(frame);
        })
        .name("test_sprite_finish")
        .order(order::USER + 110);

    (engine, reg, published, reports)
}

#[test]
fn caps_enforce_owner_and_global_limits_without_charging_invalid_or_churn() {
    let reg = ShaderRegistry::default();
    reg.add_capabilities(ShaderCapabilities { scene: true, sprite: true });
    let frag = ShaderAccess::stages(Stages::FRAGMENT);

    let owners: Vec<_> = (0..9)
        .map(|i| reg.register_mod(ModuleId(i + 1), 1, format!("m{i}"), frag, sprite_desc("sp", SpriteBlend::Alpha)).expect("register"))
        .collect();
    for &id in &owners {
        assert_eq!(reg.enable(id), ShaderStatus::Pending);
    }

    let subs = reg.sprite_submissions();
    subs.reset(1);
    subs.open();

    // Invalid commands must consume no capacity.
    let mut bad = unit_quad();
    bad.size[0] = 0.0;
    for _ in 0..10 {
        assert_eq!(subs.submit(owners[0], bad), ShaderStatus::BadArgument);
    }
    for _ in 0..MAX_OWNER_SPRITE_QUADS {
        assert_eq!(subs.submit(owners[0], unit_quad()), ShaderStatus::Pending);
    }
    assert_eq!(subs.submit(owners[0], unit_quad()), ShaderStatus::Limit);
    assert_eq!(subs.submit(owners[0], bad), ShaderStatus::BadArgument);

    // Disable + re-enable churn clears queued commands immediately without refunding quota.
    assert_eq!(reg.disable(owners[0]), ShaderStatus::Disabled);
    assert_eq!(reg.enable(owners[0]), ShaderStatus::Pending);
    assert_eq!(subs.submit(owners[0], unit_quad()), ShaderStatus::Limit);

    // Remaining 7 owners fill the global cap of 4,096; the 9th owner hits Limit.
    for &id in &owners[1..8] {
        for _ in 0..MAX_OWNER_SPRITE_QUADS {
            assert_eq!(subs.submit(id, unit_quad()), ShaderStatus::Pending);
        }
        assert_eq!(subs.submit(id, unit_quad()), ShaderStatus::Limit);
    }
    assert_eq!(subs.submit(owners[8], unit_quad()), ShaderStatus::Limit);

    let frame = subs.finish();
    // owners[0] was disabled after hitting 512, so its 512 commands were purged; owners 1..8 remain.
    assert_eq!(frame.commands.len(), 7 * MAX_OWNER_SPRITE_QUADS);
    assert_eq!(MAX_GLOBAL_SPRITE_QUADS, 8 * MAX_OWNER_SPRITE_QUADS);

    // Reset clears both commands and quota counters for the next frame.
    subs.reset(2);
    subs.open();
    assert_eq!(subs.submit(owners[0], unit_quad()), ShaderStatus::Pending);
    assert_eq!(subs.submit(owners[8], unit_quad()), ShaderStatus::Pending);
    let frame2 = subs.finish();
    assert_eq!(frame2.frame, 2);
    assert_eq!(frame2.commands.len(), 2);
}

#[test]
fn validation_rejects_nan_inf_and_out_of_range_accepts_boundaries() {
    let reg = ShaderRegistry::default();
    reg.add_capabilities(ShaderCapabilities { scene: true, sprite: true });
    let fx = reg.register("core", effect_desc("fx")).expect("fx");
    let sp = reg.register("core", sprite_desc("sp", SpriteBlend::Additive)).expect("sp");
    let denied = reg.register_mod(ModuleId(1), 1, "denied", ShaderAccess::NONE, sprite_desc("d", SpriteBlend::Alpha)).expect("denied");
    let subs = reg.sprite_submissions();

    subs.reset(1);
    assert_eq!(subs.submit(sp, unit_quad()), ShaderStatus::BadArgument);
    subs.open();
    assert_eq!(subs.submit(fx, unit_quad()), ShaderStatus::BadArgument);
    assert_eq!(subs.submit(denied, unit_quad()), ShaderStatus::Denied);
    assert_eq!(subs.submit(sp, unit_quad()), ShaderStatus::Disabled);

    assert_eq!(reg.enable(sp), ShaderStatus::Pending);

    let mut invalid = Vec::new();
    let mut push_bad = |mutate: &dyn Fn(&mut SpriteQuad)| {
        let mut q = unit_quad();
        mutate(&mut q);
        invalid.push(q);
    };
    push_bad(&|q| q.center[0] = f32::NAN);
    push_bad(&|q| q.center[1] = f32::INFINITY);
    push_bad(&|q| q.center[0] = f32::NEG_INFINITY);
    push_bad(&|q| q.center[0] = 16_777_218.0);
    push_bad(&|q| q.center[1] = -16_777_218.0);
    push_bad(&|q| q.size[0] = 0.0);
    push_bad(&|q| q.size[1] = -0.0);
    push_bad(&|q| q.size[0] = -1.0);
    push_bad(&|q| q.size[0] = f32::NAN);
    push_bad(&|q| q.size[1] = f32::INFINITY);
    push_bad(&|q| q.size[0] = 65_537.0);
    push_bad(&|q| q.radians = f32::NAN);
    push_bad(&|q| q.radians = f32::INFINITY);
    push_bad(&|q| q.radians = f32::NEG_INFINITY);
    for i in 0..4 {
        push_bad(&|q| q.color[i] = f32::NAN);
        push_bad(&|q| q.color[i] = f32::INFINITY);
        push_bad(&|q| q.color[i] = -0.001);
        push_bad(&|q| q.color[i] = 1.001);
        push_bad(&|q| q.data0[i] = f32::NAN);
        push_bad(&|q| q.data0[i] = 1_000_001.0);
        push_bad(&|q| q.data0[i] = -1_000_001.0);
        push_bad(&|q| q.data1[i] = f32::NEG_INFINITY);
        push_bad(&|q| q.data1[i] = 1_000_001.0);
    }
    for q in invalid {
        assert_eq!(subs.submit(sp, q), ShaderStatus::BadArgument, "expected BadArgument for {q:?}");
    }

    // Exact boundary values are accepted.
    let edge = SpriteQuad {
        center: [-16_777_216.0, 16_777_216.0],
        size: [0.001, 65_536.0],
        radians: -1000.0,
        color: [0.0, 1.0, 0.0, 1.0],
        data0: [-1e6, 1e6, -0.0, 0.0],
        data1: [1e6, -1e6, 42.0, -42.0],
    };
    assert_eq!(subs.submit(sp, edge), ShaderStatus::Pending);

    // Pipeline failure rejects further submissions and purges queued ones.
    assert!(reg.reporter().report_status(sp, 1, ShaderStatus::Pipeline));
    assert_eq!(subs.submit(sp, unit_quad()), ShaderStatus::Pipeline);
    let frame = subs.finish();
    assert!(frame.commands.is_empty());
    assert!(frame.active.is_empty());
}

#[test]
fn stale_activation_disable_remove_and_unsupported_purge_immediately() {
    let reg = ShaderRegistry::default();
    reg.add_capabilities(ShaderCapabilities { scene: true, sprite: true });
    let frag = ShaderAccess::stages(Stages::FRAGMENT);

    let a = reg.register("p", sprite_desc("a", SpriteBlend::Alpha)).expect("a");
    let b = reg.register_mod(ModuleId(1), 1, "b", frag, sprite_desc("b", SpriteBlend::Alpha)).expect("b");
    let c = reg.register_mod(ModuleId(2), 1, "c", frag, sprite_desc("c", SpriteBlend::Alpha)).expect("c");
    assert_eq!(reg.enable(a), ShaderStatus::Pending);
    assert_eq!(reg.enable(b), ShaderStatus::Pending);
    assert_eq!(reg.enable(c), ShaderStatus::Pending);

    let subs = reg.sprite_submissions();
    subs.reset(3);
    subs.open();
    assert_eq!(subs.submit(a, unit_quad()), ShaderStatus::Pending);
    assert_eq!(subs.submit(b, unit_quad()), ShaderStatus::Pending);
    assert_eq!(subs.submit(c, unit_quad()), ShaderStatus::Pending);

    // Disable + re-enable without a new draw drops old activation while keeping shader active.
    assert_eq!(reg.disable(a), ShaderStatus::Disabled);
    assert_eq!(reg.enable(a), ShaderStatus::Pending);
    assert!(reg.remove(b));
    assert_eq!(reg.remove_owner(&ShaderOwner::Mod { module: ModuleId(2), generation: 1 }), 1);

    let frame = subs.finish();
    assert_eq!(frame.frame, 3);
    assert!(frame.commands.is_empty());
    assert!(frame.active.contains_key(&a));

    // Global unsupported transitions purge immediately and reject submissions.
    subs.reset(4);
    subs.open();
    assert_eq!(subs.submit(a, unit_quad()), ShaderStatus::Pending);
    reg.set_supported(false);
    assert_eq!(subs.submit(a, unit_quad()), ShaderStatus::Unsupported);
    let frame4 = subs.finish();
    assert!(frame4.commands.is_empty());
    assert!(frame4.active.is_empty());
}

#[test]
fn stable_owner_order_and_local_shader_order() {
    let reg = ShaderRegistry::default();
    reg.add_capabilities(ShaderCapabilities { scene: false, sprite: true });
    let frag = ShaderAccess::stages(Stages::FRAGMENT);

    let p_zeta = reg.register("zeta", sprite_desc("s1", SpriteBlend::Alpha)).expect("p_zeta");
    let p_alpha = reg.register("alpha", sprite_desc("s1", SpriteBlend::Alpha)).expect("p_alpha");
    let m_beta = reg.register_mod(ModuleId(9), 1, "beta", frag, sprite_desc("s1", SpriteBlend::Alpha)).expect("m_beta");
    let m_alpha_g2_m1 = reg.register_mod(ModuleId(1), 2, "alpha", frag, sprite_desc("s1", SpriteBlend::Alpha)).expect("g2m1");
    let m_alpha_g1_m5_a = reg.register_mod(ModuleId(5), 1, "alpha", frag, sprite_desc("s1", SpriteBlend::Alpha)).expect("g1m5a");
    let m_alpha_g1_m5_b = reg.register_mod(ModuleId(5), 1, "alpha", frag, sprite_desc("s2", SpriteBlend::Additive)).expect("g1m5b");
    let m_alpha_g1_m2 = reg.register_mod(ModuleId(2), 1, "alpha", frag, sprite_desc("s1", SpriteBlend::Alpha)).expect("g1m2");

    for id in [p_zeta, p_alpha, m_beta, m_alpha_g2_m1, m_alpha_g1_m5_a, m_alpha_g1_m5_b, m_alpha_g1_m2] {
        assert_eq!(reg.enable(id), ShaderStatus::Pending);
    }

    let quad_tag = |tag: f32| {
        let mut q = unit_quad();
        q.data0[0] = tag;
        q
    };

    let subs = reg.sprite_submissions();
    subs.reset(10);
    subs.open();
    // Interleave owners and two shaders within (alpha, g1, m5).
    subs.submit(p_zeta, quad_tag(60.0));
    subs.submit(m_alpha_g1_m5_b, quad_tag(20.0));
    subs.submit(m_beta, quad_tag(50.0));
    subs.submit(m_alpha_g1_m5_a, quad_tag(21.0));
    subs.submit(m_alpha_g2_m1, quad_tag(40.0));
    subs.submit(m_alpha_g1_m2, quad_tag(10.0));
    subs.submit(m_alpha_g1_m5_b, quad_tag(22.0));
    subs.submit(p_alpha, quad_tag(0.0));

    let frame = subs.finish();
    let got: Vec<i32> = frame.commands.iter().map(|c| c.quad.data0[0] as i32).collect();
    assert_eq!(got, vec![0, 10, 20, 21, 22, 40, 50, 60]);
}

#[test]
fn skipped_frame_and_empty_next_frame_do_not_leak() {
    let reg = ShaderRegistry::default();
    reg.add_capabilities(ShaderCapabilities { scene: false, sprite: true });
    let sp = reg.register("core", sprite_desc("sp", SpriteBlend::Alpha)).expect("sp");
    assert_eq!(reg.enable(sp), ShaderStatus::Pending);
    let subs = reg.sprite_submissions();

    // Skipped frame: submit, close, never call finish.
    subs.reset(1);
    subs.open();
    assert_eq!(subs.submit(sp, unit_quad()), ShaderStatus::Pending);
    subs.close();
    assert_eq!(subs.submit(sp, unit_quad()), ShaderStatus::BadArgument);

    // Next frame resets and submits nothing.
    subs.reset(2);
    subs.open();
    subs.close();
    let f2 = subs.finish();
    assert_eq!(f2.frame, 2);
    assert!(f2.commands.is_empty());

    // Normal frame followed by empty frame and repeated finish.
    subs.reset(3);
    subs.open();
    assert_eq!(subs.submit(sp, unit_quad()), ShaderStatus::Pending);
    subs.close();
    assert_eq!(subs.finish().commands.len(), 1);
    assert!(subs.finish().commands.is_empty());

    subs.reset(4);
    subs.open();
    subs.close();
    assert!(subs.finish().commands.is_empty());
}

#[test]
fn concurrent_submission_threads_never_exceed_caps_and_preserve_owner_order() {
    let reg = ShaderRegistry::default();
    reg.add_capabilities(ShaderCapabilities { scene: false, sprite: true });
    let frag = ShaderAccess::stages(Stages::FRAGMENT);
    let subs = reg.sprite_submissions();

    // 12 distinct owners race for the global 4,096 quota.
    let ids: Vec<_> = (0..12)
        .map(|i| {
            let id = reg.register_mod(ModuleId(i + 1), 1, format!("o{i:02}"), frag, sprite_desc("sp", SpriteBlend::Alpha)).expect("reg");
            assert_eq!(reg.enable(id), ShaderStatus::Pending);
            id
        })
        .collect();

    subs.reset(1);
    subs.open();
    let mut accepted_total = 0usize;
    std::thread::scope(|scope| {
        let handles: Vec<_> = ids
            .iter()
            .copied()
            .map(|id| {
                let s = subs.clone();
                scope.spawn(move || {
                    let mut accepted = 0usize;
                    let mut seq = 0u32;
                    for _ in 0..520 {
                        let mut q = unit_quad();
                        q.data0[0] = seq as f32;
                        if s.submit(id, q) == ShaderStatus::Pending {
                            accepted += 1;
                            seq += 1;
                        }
                    }
                    accepted
                })
            })
            .collect();
        for h in handles {
            accepted_total += h.join().expect("thread join");
        }
    });
    let frame = subs.finish();
    assert_eq!(accepted_total, MAX_GLOBAL_SPRITE_QUADS);
    assert_eq!(frame.commands.len(), MAX_GLOBAL_SPRITE_QUADS);

    let mut by_owner: HashMap<ShaderOwner, Vec<u32>> = HashMap::new();
    for cmd in &frame.commands {
        by_owner.entry(cmd.owner).or_default().push(cmd.quad.data0[0] as u32);
    }
    for seqs in by_owner.values() {
        assert!(seqs.len() <= MAX_OWNER_SPRITE_QUADS);
        for (idx, &v) in seqs.iter().enumerate() {
            assert_eq!(v, idx as u32, "local owner order must be preserved");
        }
    }

    // 8 threads sharing one owner race for the per-owner 512 quota.
    subs.reset(2);
    subs.open();
    let shared_id = ids[0];
    let mut shared_accepted = 0usize;
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let s = subs.clone();
                scope.spawn(move || {
                    let mut n = 0usize;
                    for _ in 0..100 {
                        if s.submit(shared_id, unit_quad()) == ShaderStatus::Pending {
                            n += 1;
                        }
                    }
                    n
                })
            })
            .collect();
        for h in handles {
            shared_accepted += h.join().expect("thread join");
        }
    });
    let frame2 = subs.finish();
    assert_eq!(shared_accepted, MAX_OWNER_SPRITE_QUADS);
    assert_eq!(frame2.commands.len(), MAX_OWNER_SPRITE_QUADS);
}

#[test]
fn isolation_overlong_name_traps_and_reload_in_headless_engine() {
    let (mut engine, reg, published, reports) = setup_sprite_engine();
    let idx = engine.api_index();

    // Verify draw_sprite signature in the exported API index.
    let f = idx.function("engine.shader", "draw_sprite").expect("engine.shader.draw_sprite");
    let params: Vec<(&str, ApiType)> = f.params.iter().map(|p| (p.name.as_str(), p.ty.clone())).collect();
    let mut want = vec![("name", ApiType::Str)];
    for name in ["x", "y", "width", "height", "radians", "r", "g", "b", "a", "d0x", "d0y", "d0z", "d0w", "d1x", "d1y", "d1z", "d1w"] {
        want.push((name, ApiType::F32));
    }
    assert_eq!(params, want);
    assert_eq!(f.results.iter().map(|r| r.ty.clone()).collect::<Vec<_>>(), vec![ApiType::I32]);

    let emit_draw = |f: &mut FunctionBuilder, draw_fn: u32, ptr: i64, len: i64, x: f32, tag: i32, rep_fn: u32| {
        f.const_i64(10, ptr);
        f.const_i64(11, len);
        f.const_f32(12, x);
        f.const_f32(13, 2.0);
        f.const_f32(14, 10.0);
        f.const_f32(15, 10.0);
        f.const_f32(16, 0.0);
        f.const_f32(17, 1.0);
        f.const_f32(18, 1.0);
        f.const_f32(19, 1.0);
        f.const_f32(20, 1.0);
        for reg_idx in 21..29 {
            f.const_f32(reg_idx, 0.0);
        }
        f.call(draw_fn, 10);
        f.const_i32(30, tag);
        f.mov(31, 10);
        f.call(rep_fn, 30);
    };

    // Mod A: enables and draws own "spark", tries foreign "glow", exact 128-byte name, and 129-byte name at bogus pointer.
    let build_mod_a = |x: f32| -> Module {
        let mut mb = ModuleBuilder::new();
        let en = mb.import("engine.shader", "enable", idx.function("engine.shader", "enable").expect("enable").func_type());
        let draw = mb.import("engine.shader", "draw_sprite", f.func_type());
        let rep = mb.import("test", "report", idx.function("test", "report").expect("report").func_type());
        mb.memory(1, None);
        mb.data(100, b"spark");
        mb.data(120, b"glow");
        mb.data(200, &[b'a'; MAX_NAME_BYTES]);
        let mut frame = FunctionBuilder::new(40);
        frame.const_i64(10, 100);
        frame.const_i64(11, 5);
        frame.call(en, 10);
        emit_draw(&mut frame, draw, 100, 5, x, 1, rep);
        emit_draw(&mut frame, draw, 120, 4, x, 2, rep);
        emit_draw(&mut frame, draw, 200, MAX_NAME_BYTES as i64, x, 3, rep);
        emit_draw(&mut frame, draw, 0xdead_beef, (MAX_NAME_BYTES + 1) as i64, x, 4, rep);
        frame.ret(0);
        let frame_fn = mb.add_func(FuncType::new([efeengine_core::efevm::ValType::F32], []), frame);
        mb.export_func("frame", frame_fn);
        mb.finish().expect("mod_a module")
    };

    let pkg_a_v1 = pack_sprite_mod("mod_a", "1.0.0", "spark", "alpha", &build_mod_a(1.0), None);
    let pkg_b = {
        let mut mb = ModuleBuilder::new();
        let en = mb.import("engine.shader", "enable", idx.function("engine.shader", "enable").expect("enable").func_type());
        let draw = mb.import("engine.shader", "draw_sprite", f.func_type());
        let rep = mb.import("test", "report", idx.function("test", "report").expect("report").func_type());
        mb.memory(1, None);
        mb.data(100, b"glow");
        mb.data(120, b"spark");
        let mut frame = FunctionBuilder::new(40);
        frame.const_i64(10, 100);
        frame.const_i64(11, 4);
        frame.call(en, 10);
        emit_draw(&mut frame, draw, 120, 5, 2.0, 10, rep);
        // Valid len <= 128 with malformed pointer must trap.
        emit_draw(&mut frame, draw, 0xdead_beef, 5, 2.0, 11, rep);
        frame.ret(0);
        let frame_fn = mb.add_func(FuncType::new([efeengine_core::efevm::ValType::F32], []), frame);
        mb.export_func("frame", frame_fn);
        pack_sprite_mod("mod_b", "1.0.0", "glow", "alpha", &mb.finish().expect("mod_b module"), None)
    };

    let _loaded_a = engine.load_input(LoadInput::Package { label: "mod_a.efmod", bytes: &pkg_a_v1 }).expect("load mod_a");
    let _loaded_b = engine.load_input(LoadInput::Package { label: "mod_b.efmod", bytes: &pkg_b }).expect("load mod_b");

    engine.run_frames(1, DT);
    let got: BTreeMap<i32, i32> = reports.lock().expect("reports").iter().copied().collect();
    assert_eq!(got.get(&1), Some(&(ShaderStatus::Pending as i32)));
    assert_eq!(got.get(&2), Some(&(ShaderStatus::Unknown as i32)));
    assert_eq!(got.get(&3), Some(&(ShaderStatus::Unknown as i32)));
    assert_eq!(got.get(&4), Some(&(ShaderStatus::BadArgument as i32)));
    assert_eq!(got.get(&10), Some(&(ShaderStatus::Unknown as i32)));
    // Tag 11 must never be reached because the malformed pointer trapped.
    assert!(!got.contains_key(&11));

    let frames = published.snapshot();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].commands.len(), 1);
    assert_eq!(frames[0].commands[0].quad.center[0], 1.0);
    let old_gen = match frames[0].commands[0].owner {
        ShaderOwner::Mod { generation, .. } => generation,
        other @ ShaderOwner::Plugin(_) => panic!("expected mod owner, got {other:?}"),
    };
    let old_id = frames[0].commands[0].id;

    // Reload mod_a in place: generation advances, old shader is purged, new draw succeeds.
    let pkg_a_v2 = pack_sprite_mod("mod_a", "1.0.1", "spark", "additive", &build_mod_a(9.0), None);
    engine.reload_mod_input(LoadInput::Package { label: "mod_a.efmod", bytes: &pkg_a_v2 }).expect("reload mod_a");
    assert_eq!(reg.status(old_id), ShaderStatus::Unknown);

    engine.run_frames(1, DT);
    let frames = published.snapshot();
    let f2 = frames.last().expect("frame 2");
    assert_eq!(f2.commands.len(), 1);
    assert_eq!(f2.commands[0].quad.center[0], 9.0);
    match f2.commands[0].owner {
        ShaderOwner::Mod { generation, .. } => assert!(generation > old_gen),
        other @ ShaderOwner::Plugin(_) => panic!("expected mod owner, got {other:?}"),
    }
}

#[test]
fn concurrent_script_lanes_with_efa_and_buke_mods_in_headless_engine() {
    let (mut engine, reg, published, reports) = setup_sprite_engine();
    let api = engine.api_index();

    let efa_src = r#"
import engine.shader.enable
import engine.shader.draw_sprite
import test.report

s_spark db "spark"
s_glow db "glow"
global mut did_enable: i32 = 0

export fn frame(dt: f32) {
    reg st, enabled, tag, c, x, y, w, h, rad, cr, cg, cb, ca, d0x, d0y, d0z, d0w, d1x, d1y, d1z, d1w
    global.get enabled, did_enable
    br_if enabled, ready
    call engine.shader.enable(s_spark, s_spark.len) -> st
    const.i32 c, 1
    global.set did_enable, c
ready:
    const.f32 x, 50.0
    const.f32 y, 60.0
    const.f32 w, 16.0
    const.f32 h, 24.0
    const.f32 rad, 0.75
    const.f32 cr, 1.0
    const.f32 cg, 0.5
    const.f32 cb, 0.25
    const.f32 ca, 0.9
    const.f32 d0x, 7.0
    const.f32 d0y, 8.0
    const.f32 d0z, 9.0
    const.f32 d0w, 10.0
    const.f32 d1x, 11.0
    const.f32 d1y, 12.0
    const.f32 d1z, 13.0
    const.f32 d1w, 14.0
    call engine.shader.draw_sprite(s_spark, s_spark.len, x, y, w, h, rad, cr, cg, cb, ca, d0x, d0y, d0z, d0w, d1x, d1y, d1z, d1w) -> st
    const.i32 tag, 101
    call test.report(tag, st)

    call engine.shader.draw_sprite(s_glow, s_glow.len, x, y, w, h, rad, cr, cg, cb, ca, d0x, d0y, d0z, d0w, d1x, d1y, d1z, d1w) -> st
    const.i32 tag, 102
    call test.report(tag, st)

    const.f32 d0w, 1e7
    call engine.shader.draw_sprite(s_spark, s_spark.len, x, y, w, h, rad, cr, cg, cb, ca, d0x, d0y, d0z, d0w, d1x, d1y, d1z, d1w) -> st
    const.i32 tag, 103
    call test.report(tag, st)
    ret
}
"#;
    let efa_module = assemble_with(efa_src, "efa_sparks.efa", &AsmOptions { api: Some(&api), ..Default::default() })
        .unwrap_or_else(|d| panic!("assemble efa failed: {d}"));
    let efa_pkg = pack_sprite_mod("efa_sparks", "1.0.0", "spark", "additive", &efa_module, None);

    let buke_src = r#"
from engine import shader
from test import report

var did_enable: bool = false

func frame(dt: float):
    if not did_enable:
        shader.enable("glow")
        did_enable = true
    var ok := shader.draw_sprite(
        "glow",
        12.0, -4.0, 20.0, 10.0, 0.25,
        0.2, 0.6, 0.9, 0.75,
        1.0, 2.0, 3.0, 4.0,
        -1.0, -2.0, -3.0, -4.0
    )
    report(201, ok)
    var foreign := shader.draw_sprite(
        "spark",
        0.0, 0.0, 1.0, 1.0, 0.0,
        1.0, 1.0, 1.0, 1.0,
        0.0, 0.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 0.0
    )
    report(202, foreign)
    var zero := dt - dt
    var bad := shader.draw_sprite(
        "glow",
        zero / zero, 0.0, 1.0, 1.0, 0.0,
        1.0, 1.0, 1.0, 1.0,
        0.0, 0.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 0.0
    )
    report(203, bad)
"#;
    let compiled = buke::compile_with(buke_src, "buke_glow.buke", &api, &buke::CompileOptions { mod_id: Some("buke_glow".into()) })
        .unwrap_or_else(|e| panic!("compile buke failed: {e}"));
    let roots = compiled.roots.encode();
    let buke_pkg = pack_sprite_mod("buke_glow", "1.0.0", "glow", "alpha", &compiled.module, Some(&roots));

    engine.load_input(LoadInput::Package { label: "efa_sparks.efmod", bytes: &efa_pkg }).expect("load efa mod");
    engine.load_input(LoadInput::Package { label: "buke_glow.efmod", bytes: &buke_pkg }).expect("load buke mod");
    assert_eq!(engine.scripting().lanes().len(), 2, "two independent mods must run in two lanes");

    // Frame 1: both shaders are Pending.
    engine.run_frames(1, DT);
    let rep1: BTreeMap<i32, i32> = reports.lock().expect("reports").drain(..).collect();
    assert_eq!(rep1[&101], ShaderStatus::Pending as i32);
    assert_eq!(rep1[&102], ShaderStatus::Unknown as i32);
    assert_eq!(rep1[&103], ShaderStatus::BadArgument as i32);
    assert_eq!(rep1[&201], ShaderStatus::Pending as i32);
    assert_eq!(rep1[&202], ShaderStatus::Unknown as i32);
    assert_eq!(rep1[&203], ShaderStatus::BadArgument as i32);

    let f1 = published.snapshot().pop().expect("frame 1");
    assert_eq!(f1.commands.len(), 2);
    // Stable owner ordering puts "buke_glow" before "efa_sparks".
    assert_eq!(
        f1.commands[0].quad,
        SpriteQuad {
            center: [12.0, -4.0],
            size: [20.0, 10.0],
            radians: 0.25,
            color: [0.2, 0.6, 0.9, 0.75],
            data0: [1.0, 2.0, 3.0, 4.0],
            data1: [-1.0, -2.0, -3.0, -4.0],
        }
    );
    assert_eq!(
        f1.commands[1].quad,
        SpriteQuad {
            center: [50.0, 60.0],
            size: [16.0, 24.0],
            radians: 0.75,
            color: [1.0, 0.5, 0.25, 0.9],
            data0: [7.0, 8.0, 9.0, 10.0],
            data1: [11.0, 12.0, 13.0, 14.0],
        }
    );

    // Mark both shaders Ready and confirm frame 2 reports Ready (0).
    let reporter = reg.reporter();
    for (&id, draw) in &f1.active {
        assert!(reporter.report_status(id, draw.revision, ShaderStatus::Ready));
    }
    engine.run_frames(1, DT);
    let rep2: BTreeMap<i32, i32> = reports.lock().expect("reports").drain(..).collect();
    assert_eq!(rep2[&101], ShaderStatus::Ready as i32);
    assert_eq!(rep2[&201], ShaderStatus::Ready as i32);
}
