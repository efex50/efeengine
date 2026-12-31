//! Mod system sides (package A2): `@server_system`, `@client_system`, `@hybrid_system`.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::abi::{self, RootMaps};
use buke::analysis;
use buke::class::{MAX_SYSTEM_EXPORT_LEN, MAX_SYSTEMS};
use buke::{
    CompileOptions, CompiledBuke, CompiledSide, CompiledSystem, CompiledSystemKind, ReplCompiler, ReplHost, compile, compile_standalone,
    compile_with,
};
use common::Heap;
use efemod::systems::{Side, SystemDecl, SystemKind, validate_systems};
use efevm::*;

fn to_efemod(systems: &[CompiledSystem]) -> Vec<SystemDecl> {
    systems
        .iter()
        .map(|s| SystemDecl {
            export: s.export.clone(),
            kind: match s.kind {
                CompiledSystemKind::Frame => SystemKind::Frame,
                CompiledSystemKind::Entity => SystemKind::Entity,
            },
            side: match s.side {
                CompiledSide::Server => Side::Server,
                CompiledSide::Client => Side::Client,
                CompiledSide::Hybrid => Side::Hybrid,
            },
        })
        .collect()
}

fn compile_ok(src: &str) -> CompiledBuke {
    let (_, ix) = common::api();
    compile(src, "t.buke", &ix).unwrap_or_else(|e| panic!("compile error:\n{e}\nsource:\n{src}"))
}

fn compile_mod_ok(mod_id: &str, src: &str) -> CompiledBuke {
    let (_, ix) = common::api();
    let opts = CompileOptions { mod_id: Some(mod_id.into()) };
    compile_with(src, "t.buke", &ix, &opts).unwrap_or_else(|e| panic!("compile error:\n{e}\nsource:\n{src}"))
}

fn compile_err(src: &str) -> buke::BukeError {
    let (_, ix) = common::api();
    match compile(src, "t.buke", &ix) {
        Ok(_) => panic!("expected compile error for:\n{src}"),
        Err(e) => e,
    }
}

fn compile_mod_err(mod_id: &str, src: &str) -> buke::BukeError {
    let (_, ix) = common::api();
    let opts = CompileOptions { mod_id: Some(mod_id.into()) };
    match compile_with(src, "main.buke", &ix, &opts) {
        Ok(_) => panic!("expected compile error for:\n{src}"),
        Err(e) => e,
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn mix64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0x243f_6a88_85a3_08d3;
    for (i, &b) in bytes.iter().enumerate() {
        h = h.rotate_left(7) ^ u64::from(b).wrapping_add(i as u64);
        h = h.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    h ^ (h >> 33)
}

fn export_func_type<'a>(module: &'a Module, name: &str) -> &'a FuncType {
    let data = module.data();
    let exp = data.exports.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("missing export `{name}`"));
    let ExportKind::Func(fidx) = exp.kind else { panic!("export `{name}` is not a function") };
    data.func_type(fidx).unwrap_or_else(|| panic!("missing type for `{name}`"))
}

fn func_debug_name(module: &Module, export: &str) -> String {
    let data = module.data();
    let exp = data.exports.iter().find(|e| e.name == export).unwrap_or_else(|| panic!("missing export `{export}`"));
    let ExportKind::Func(fidx) = exp.kind else { panic!("export `{export}` is not a function") };
    data.names.funcs.iter().find(|(i, _)| *i == fidx).map(|(_, n)| n.clone()).unwrap_or_default()
}

/// Verifies GC root map invariants, including raw arrival registers on all Frame and Entity exports.
fn check_roots(c: &CompiledBuke) {
    assert_eq!(c.metadata.roots, c.roots);
    let data = c.module.data();
    let nimp = data.imports.len();
    let roots: &RootMaps = &c.roots;
    for (fi, f) in data.functions.iter().enumerate() {
        let findex = (nimp + fi) as u32;
        let params = &data.types[f.type_idx as usize].params;
        let is_frame_export = c.systems.iter().any(|s| {
            s.kind == CompiledSystemKind::Frame && data.exports.iter().any(|e| e.name == s.export && e.kind == ExportKind::Func(findex))
        }) || data.exports.iter().any(|e| e.name == "frame" && e.kind == ExportKind::Func(findex));
        let is_script_export = data.names.funcs.iter().any(|(i, n)| *i == findex && n.ends_with("$entry"));
        let is_provide = data.interface.as_ref().is_some_and(|iface| iface.provides.iter().any(|p| p.func == findex));
        for (pc, inst) in f.code.iter().enumerate() {
            if matches!(inst.op, Op::Call | Op::CallIndirect) {
                let key = (findex, pc as u32 + 1);
                let regs = roots.sites.get(&key).unwrap_or_else(|| panic!("no root site for {key:?}"));
                assert!(regs.windows(2).all(|w| w[0] < w[1]), "unsorted or duplicate {regs:?}");
                assert!(regs.iter().all(|r| *r < f.nregs), "register out of range in {key:?}");
                for p in 0..params.len() as u16 {
                    let is_raw = is_frame_export || is_provide || (is_script_export && p < 2) || params[p as usize] != ValType::I64;
                    if is_raw {
                        assert!(!regs.contains(&p), "raw param register {p} must not be rooted at {key:?}");
                    } else {
                        assert!(regs.contains(&p), "param register {p} missing at {key:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn untagged_fixtures_compile_to_identical_bytes() {
    struct Case {
        name: &'static str,
        src: &'static str,
        mod_id: Option<&'static str>,
        len: usize,
        fnv: u64,
        mix: u64,
    }
    let cases = [
        Case {
            name: "init_frame",
            src: "var g: int = 1\nfunc helper(x: int) -> int:\n    return x + 1\nfunc init():\n    g = helper(2)\nfunc frame(dt: float):\n    g += int(dt * 10.0)\n",
            mod_id: None,
            len: 1078,
            fnv: 0x7c6d_30e1_76f7_865e,
            mix: 0x90be_141f_14c8_23cf,
        },
        Case {
            name: "mod_decls",
            src: "@component\nclass Hp:\n    val: i32\n@event\nclass Hit:\n    dmg: i32\n@provide\nfunc add(a: i32, b: i32) -> i32:\n    return a + b\nfunc frame(dt: float):\n    print(add(1, 2))\n",
            mod_id: Some("demo"),
            len: 1417,
            fnv: 0x4ea1_7572_baf1_a4dd,
            mix: 0xeecb_bcb3_b0c2_d17e,
        },
        Case {
            name: "untagged_script",
            src: "@script\nclass Player:\n    var hp: int = 10\n    func ready(e: Entity):\n        self.hp = 20\n    func update(e: Entity, dt: float):\n        self.hp += int(dt)\n",
            mod_id: None,
            len: 1736,
            fnv: 0x3e0c_38d5_c7d1_7abc,
            mix: 0x4592_96d6_9e06_73b8,
        },
        Case {
            name: "classes_closures_tasks",
            src: "class Base:\n    var x: int = 1\n    func val() -> int:\n        return self.x\nclass Sub(Base):\n    func val() -> int:\n        return super.val() + 1\nfunc bg():\n    await next_frame()\nfunc frame(dt: float):\n    var s := Sub()\n    var f := fn(n: int) -> int: n + s.val()\n    print(f(3))\n    spawn_task(bg)\n",
            mod_id: None,
            len: 3199,
            fnv: 0x9286_d8e2_30b3_1122,
            mix: 0x2284_ff82_dfd7_bb75,
        },
        Case {
            name: "prelude_map",
            src: "func inc(x: int) -> int:\n    return x + 1\nfunc init():\n    print(map(inc, [1, 2, 3]))\n",
            mod_id: None,
            len: 1326,
            fnv: 0x9b18_9757_a5e3_2b3a,
            mix: 0xc723_fd64_2944_817e,
        },
    ];
    for c_in in cases {
        let c = match c_in.mod_id {
            Some(id) => compile_mod_ok(id, c_in.src),
            None => compile_ok(c_in.src),
        };
        assert!(c.systems.is_empty(), "{}: untagged fixture must have empty systems", c_in.name);
        let bytes = c.module.encode();
        assert_eq!(bytes.len(), c_in.len, "{}: encoded length changed", c_in.name);
        assert_eq!(fnv1a64(&bytes), c_in.fnv, "{}: fnv1a64 changed", c_in.name);
        assert_eq!(mix64(&bytes), c_in.mix, "{}: mix64 changed", c_in.name);
    }
}

#[test]
fn decorated_functions_and_scripts_order_abi_and_validate() {
    let src = "\
func helper(dt: float) -> float:
    return dt * 2.0

@server_system
func update_score(dt: float):
    print(f\"score:{helper(dt)}\")

@client_system
@script
class CameraFollow:
    var ticks: int = 0
    func ready(e: Entity):
        print(f\"cam_ready:{e}\")
    func update(e: Entity, dt: float):
        self.ticks += 1
        print(f\"cam_upd:{self.ticks}:{dt}\")

@hybrid_system
func frame(dt: float):
    print(f\"frame:{dt}\")

@script
@server_system
class Spawner:
    var n: int = 0
    func ready(e: Entity):
        print(f\"sp_ready:{e}\")

@client_system
func update_hud(dt):
    if dt == 0.0:
        return
    print(f\"hud:{dt}\")

@hybrid_system
func untyped_any(dt: Any):
    var local := fn(x: int) -> int:
        return x + 1
    func inner(x: int) -> int:
        return x + 1
    print(f\"any:{dt}:{inner(local(0))}\")

@script
class UntaggedScript:
    pass

@hybrid_system
@script
class EmptyClient:
    var v: int = 0

func init():
    update_score(0.5)
";
    let c = compile_ok(src);
    check_roots(&c);
    assert_eq!(
        c.systems,
        vec![
            CompiledSystem { export: "update_score".into(), kind: CompiledSystemKind::Frame, side: CompiledSide::Server },
            CompiledSystem { export: "CameraFollow".into(), kind: CompiledSystemKind::Entity, side: CompiledSide::Client },
            CompiledSystem { export: "frame".into(), kind: CompiledSystemKind::Frame, side: CompiledSide::Hybrid },
            CompiledSystem { export: "Spawner".into(), kind: CompiledSystemKind::Entity, side: CompiledSide::Server },
            CompiledSystem { export: "update_hud".into(), kind: CompiledSystemKind::Frame, side: CompiledSide::Client },
            CompiledSystem { export: "untyped_any".into(), kind: CompiledSystemKind::Frame, side: CompiledSide::Hybrid },
            CompiledSystem { export: "EmptyClient".into(), kind: CompiledSystemKind::Entity, side: CompiledSide::Hybrid },
        ]
    );
    // `helper` is not exported (rule 9); `frame` is exported exactly once.
    let exports = &c.module.data().exports;
    assert!(!exports.iter().any(|e| e.name == "helper"));
    assert_eq!(exports.iter().filter(|e| e.name == "frame").count(), 1);
    assert!(exports.iter().any(|e| e.name == "UntaggedScript"));
    assert!(!c.systems.iter().any(|s| s.export == "UntaggedScript"));

    // Exact ABI and `efemod::validate_systems`.
    for s in &c.systems {
        let ft = export_func_type(&c.module, &s.export);
        let (want_p, want_r) = match s.kind {
            CompiledSystemKind::Frame => (SystemKind::Frame.params(), SystemKind::Frame.results()),
            CompiledSystemKind::Entity => (SystemKind::Entity.params(), SystemKind::Entity.results()),
        };
        assert_eq!(ft.params.as_slice(), want_p, "{}", s.export);
        assert_eq!(ft.results.as_slice(), want_r, "{}", s.export);
    }
    assert_eq!(func_debug_name(&c.module, "frame"), "$frame");
    assert_eq!(func_debug_name(&c.module, "update_score"), "update_score$frame");
    assert_eq!(func_debug_name(&c.module, "update_hud"), "update_hud$frame");
    assert_eq!(func_debug_name(&c.module, "CameraFollow"), "CameraFollow$entry");
    assert_eq!(func_debug_name(&c.module, "Spawner"), "Spawner$entry");
    validate_systems(&c.module, &to_efemod(&c.systems)).expect("efemod validates systems");

    // Execute every wrapper and verify f32->f64 promotion, boxing, direct call, and ready/update lifecycle.
    let (reg, _) = common::api();
    let mut inst = Instance::new(&c.module, &reg.imports(), Limits::default()).expect("link");
    let mut heap = Heap { meta: Some(c.metadata.clone()), ..Default::default() };
    inst.call("init", &[], &mut heap, 10_000_000).expect("init");
    inst.call("update_score", &[0.25f32.to_bits() as u64], &mut heap, 10_000_000).expect("update_score");
    inst.call("frame", &[0.5f32.to_bits() as u64], &mut heap, 10_000_000).expect("frame");
    inst.call("update_hud", &[0.0f32.to_bits() as u64], &mut heap, 10_000_000).expect("update_hud early return");
    inst.call("update_hud", &[0.75f32.to_bits() as u64], &mut heap, 10_000_000).expect("update_hud");
    inst.call("untyped_any", &[1.0f32.to_bits() as u64], &mut heap, 10_000_000).expect("untyped_any");

    let r0 = inst.call("CameraFollow", &[42, 0.1f32.to_bits() as u64, 0], &mut heap, 10_000_000).expect("cam init");
    assert_ne!(r0[0], 0);
    let r1 = inst.call("CameraFollow", &[42, 0.25f32.to_bits() as u64, r0[0]], &mut heap, 10_000_000).expect("cam upd");
    assert_eq!(r1[0], r0[0]);

    let s0 = inst.call("Spawner", &[7, 0.1f32.to_bits() as u64, 0], &mut heap, 10_000_000).expect("sp init");
    let s1 = inst.call("Spawner", &[7, 0.1f32.to_bits() as u64, s0[0]], &mut heap, 10_000_000).expect("sp upd");
    assert_eq!(s1[0], s0[0]);

    let lines: Vec<&str> = heap.out.lines().collect();
    assert_eq!(
        lines,
        [
            "score:1.0",
            "score:0.5",
            "frame:0.5",
            "hud:0.75",
            "any:1.0:2",
            "cam_ready:<entity 0x2a>",
            "cam_upd:1:0.25",
            "sp_ready:<entity 0x7>"
        ]
    );
}

#[test]
fn mod_with_components_events_provides_and_sided_systems_validates() {
    let src = "\
@component
class Health:
    val: i32

@event
class Hurt:
    amount: i32

@provide
func heal(x: i32) -> i32:
    return x + 1

@server_system
func server_tick(dt: float):
    print(heal(int(dt)))

@client_system
@script
class HealthBar:
    func update(e: Entity, dt: float):
        pass

func frame(dt: float):
    pass
";
    let c = compile_mod_ok("combat", src);
    check_roots(&c);
    assert_eq!(
        c.systems,
        vec![
            CompiledSystem { export: "server_tick".into(), kind: CompiledSystemKind::Frame, side: CompiledSide::Server },
            CompiledSystem { export: "HealthBar".into(), kind: CompiledSystemKind::Entity, side: CompiledSide::Client },
        ]
    );
    validate_systems(&c.module, &to_efemod(&c.systems)).expect("efemod validates mod systems");
}

#[test]
fn suspension_and_spawn_rules_match_frame() {
    // spawn_task is allowed inside sided functions and sided @script methods.
    let ok_src = "\
func bg():
    await next_frame()

@server_system
func srv(dt: float):
    spawn_task(bg)

@client_system
@script
class Cli:
    func ready(e: Entity):
        spawn_task(bg)
    func update(e: Entity, dt: float):
        spawn_task(bg)
";
    let c = compile_ok(ok_src);
    check_roots(&c);
    validate_systems(&c.module, &to_efemod(&c.systems)).expect("efemod validates");

    // Verify `srv$frame` brackets the call to `srv` with `buke.perm_push(EXEC_PERM_SPAWN)` and `buke.perm_pop()`.
    let data = c.module.data();
    let exp = data.exports.iter().find(|e| e.name == "srv").unwrap();
    let ExportKind::Func(fidx) = exp.kind else { panic!("not a func") };
    let fi = (fidx as usize) - data.imports.len();
    let calls: Vec<&str> = data.functions[fi]
        .code
        .iter()
        .filter(|inst| inst.op == Op::Call)
        .map(|inst| data.names.funcs.iter().find(|(i, _)| *i == inst.a).unwrap().1.as_str())
        .collect();
    assert_eq!(calls, ["buke.perm_push", "srv", "buke.perm_pop"]);
    let push_inst = data.functions[fi].code.iter().find(|inst| inst.op == Op::ConstI32).unwrap();
    assert_eq!(push_inst.b, u32::from(abi::EXEC_PERM_SPAWN));

    // Direct await in decorated free function.
    let e = compile_err("@server_system\nfunc srv(dt: float):\n    await next_frame()\n");
    assert!(e.to_string().contains("`await` is not allowed in `@server_system func srv`"), "{e}");
    assert_eq!(e.diagnostics()[0].span.line, 3);

    // Transitive await in decorated free function.
    let e = compile_err("func deep():\n    await next_frame()\nfunc mid():\n    deep()\n@client_system\nfunc cli(dt: float):\n    mid()\n");
    let msg = e.to_string();
    assert!(msg.contains("`await` is not allowed in `@client_system func cli`"), "{msg}");
    assert!(msg.contains("mid") && msg.contains("deep"), "{msg}");

    // Decorated `frame` with await reports once.
    let e = compile_err("@hybrid_system\nfunc frame(dt: float):\n    await next_frame()\n");
    assert_eq!(e.diagnostics().len(), 1, "{e}");
    assert!(e.diagnostics()[0].message.contains("`@hybrid_system func frame`"), "{e}");

    // Decorated `@script` class ready/update with await.
    let e = compile_err(
        "@client_system\n@script\nclass C:\n    func ready(e: Entity):\n        await next_frame()\n    func update(e: Entity, dt: float):\n        await next_frame()\n",
    );
    let msgs: Vec<&str> = e.diagnostics().iter().map(|d| d.message.as_str()).collect();
    assert!(msgs.iter().any(|m| m.contains("C.ready")), "{msgs:?}");
    assert!(msgs.iter().any(|m| m.contains("C.update")), "{msgs:?}");
}

#[test]
fn diagnostics_with_positions_for_every_invalid_use() {
    // 1. Duplicate identical side decorator (func and @script class).
    let e = compile_err("@server_system\n@server_system\nfunc tick(dt: float):\n    pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 2);
    assert!(e.diagnostics()[0].message.contains("given twice"), "{e}");

    let e = compile_err("@client_system\n@script\n@client_system\nclass C:\n    pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 3);
    assert!(e.diagnostics()[0].message.contains("given twice"), "{e}");

    // 2. Two different side decorators (func and @script class).
    let e = compile_err("@server_system\n@client_system\nfunc tick(dt: float):\n    pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 2);
    assert!(e.diagnostics()[0].message.contains("only one side decorator"), "{e}");

    let e = compile_err("@script\n@hybrid_system\n@server_system\nclass C:\n    pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 3);
    assert!(e.diagnostics()[0].message.contains("only one side decorator"), "{e}");

    // 3. Arguments passed to side decorator.
    let e = compile_err("@server_system()\nfunc tick(dt: float):\n    pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 1);
    assert!(e.diagnostics()[0].message.contains("takes no arguments"), "{e}");

    let e = compile_err("@client_system(1)\n@script\nclass C:\n    pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 1);
    assert!(e.diagnostics()[0].message.contains("takes no arguments"), "{e}");

    // 4. Ordinary class and ordinary class with inheritance.
    let e = compile_err("@server_system\nclass Plain:\n    var x: int = 1\n");
    assert_eq!(e.diagnostics()[0].span.line, 1);
    assert!(e.diagnostics()[0].message.contains("free `func` or a `@script` class"), "{e}");

    let e = compile_err("class Base:\n    pass\n@client_system\nclass Sub(Base):\n    pass\n");
    assert_eq!(e.diagnostics().len(), 1, "{e}");
    assert_eq!(e.diagnostics()[0].span.line, 3);
    assert!(e.diagnostics()[0].message.contains("free `func` or a `@script` class"), "{e}");

    // 5. `@component`, `@event`, `@provide` combinations in both orders.
    for src in [
        "@server_system\n@component\nclass H:\n    x: i32\n",
        "@component\n@server_system\nclass H:\n    x: i32\n",
        "@client_system\n@event\nclass E:\n    x: i32\n",
        "@event\n@client_system\nclass E:\n    x: i32\n",
    ] {
        let e = compile_mod_err("m", src);
        assert!(e.to_string().contains("cannot be combined"), "{e}\n{src}");
    }
    for src in ["@server_system\n@provide\nfunc p(dt: f32):\n    pass\n", "@provide\n@server_system\nfunc p(dt: f32):\n    pass\n"] {
        let e = compile_mod_err("m", src);
        assert!(e.to_string().contains("cannot be combined with `@provide`"), "{e}\n{src}");
    }

    // 6. Methods, initializers, nested functions and unsupported declarations.
    let e = compile_err("class Foo:\n    @server_system\n    func bar(dt: float):\n        pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 2);
    assert!(e.diagnostics()[0].message.contains("methods are not supported"), "{e}");

    let e = compile_err("class Foo:\n    @server_system\n    func init():\n        pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 2);
    assert!(e.diagnostics()[0].message.contains("methods are not supported"), "{e}");

    let e = compile_err("@script\nclass Bar:\n    @client_system\n    func update(e: Entity, dt: float):\n        pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 3);
    assert!(e.diagnostics()[0].message.contains("methods are not supported"), "{e}");

    let e = compile_err("func outer():\n    @server_system\n    func inner(dt: float):\n        pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 2);
    assert!(e.diagnostics()[0].message.contains("nested functions"), "{e}");

    let e = compile_err("@server_system\nvar x: int = 1\n");
    assert_eq!(e.diagnostics()[0].span.line, 2);
    assert!(e.diagnostics()[0].message.contains("`class` or `func`"), "{e}");

    // 7. Reserved `init`.
    let e = compile_err("@server_system\nfunc init(dt: float):\n    pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 2);
    assert!(e.diagnostics()[0].message.contains("`init` is an export"), "{e}");

    // 8. Wrong parameter count or type.
    for (src, line) in [
        ("@server_system\nfunc a():\n    pass\n", 2),
        ("@client_system\nfunc b(dt: float, extra: int):\n    pass\n", 2),
        ("@hybrid_system\nfunc c(dt: int):\n    pass\n", 2),
        ("@server_system\nfunc d(dt: str):\n    pass\n", 2),
    ] {
        let e = compile_err(src);
        assert_eq!(e.diagnostics()[0].span.line, line, "{e}");
        assert!(e.diagnostics()[0].message.contains("exactly one parameter, `dt: float`"), "{e}");
    }

    // 9. Return type or value return (including decorated `frame`).
    for (src, line) in [
        ("@server_system\nfunc a(dt: float) -> float:\n    return dt\n", 2),
        ("@client_system\nfunc b(dt: float) -> int:\n    return 1\n", 2),
        ("@hybrid_system\nfunc c(dt: float) -> None:\n    pass\n", 2),
        ("@server_system\nfunc frame(dt: float) -> float:\n    return dt\n", 2),
        ("@server_system\nfunc d(dt: float):\n    return 1\n", 3),
        ("@client_system\nfunc e(dt: float):\n    if dt > 0.0:\n        return dt\n", 4),
    ] {
        let e = compile_err(src);
        assert!(e.diagnostics().iter().any(|d| d.span.line == line && d.message.contains("must return no value")), "{e}");
    }

    // 10. Non-ASCII export name and length limit.
    let e = compile_err("@server_system\nfunc güncelle(dt: float):\n    pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 2);
    assert!(e.diagnostics()[0].message.contains("not an ASCII identifier"), "{e}");

    let e = compile_err("@server_system\n@script\nclass OyuncuŞ:\n    pass\n");
    assert_eq!(e.diagnostics()[0].span.line, 3);
    assert!(e.diagnostics()[0].message.contains("not an ASCII identifier"), "{e}");

    let long_name = "a".repeat(MAX_SYSTEM_EXPORT_LEN + 1);
    let e = compile_err(&format!("@server_system\nfunc {long_name}(dt: float):\n    pass\n"));
    assert!(e.diagnostics()[0].message.contains(&format!("at most {MAX_SYSTEM_EXPORT_LEN}")), "{e}");

    let mut too_many = String::new();
    for i in 0..=MAX_SYSTEMS {
        too_many.push_str(&format!("@server_system\nfunc s{i}(dt: float):\n    pass\n"));
    }
    let e = compile_err(&too_many);
    assert!(e.diagnostics().iter().any(|d| d.message.contains(&format!("at most {MAX_SYSTEMS} systems"))), "{e}");
}

struct NoopReplHost;

impl ReplHost for NoopReplHost {
    fn session_dict(&mut self) -> u64 {
        abi::NULL
    }
    fn intern_str(&mut self, _s: &str) -> u64 {
        abi::NULL
    }
}

#[test]
fn standalone_and_repl_reject_side_decorators() {
    let (_, ix) = common::api();

    let e = compile_standalone("@server_system\nfunc tick(dt: float):\n    pass\n", "t.buke", &ix).err().unwrap();
    assert_eq!(e.diagnostics().len(), 1, "{e}");
    assert!(e.diagnostics()[0].message.contains("`@server_system` system `tick`"), "{e}");

    // Decorated `frame` and `@script` each report once (no duplicate error).
    let e = compile_standalone("@hybrid_system\nfunc frame(dt: float):\n    pass\n", "t.buke", &ix).err().unwrap();
    assert_eq!(e.diagnostics().len(), 1, "{e}");
    assert!(e.diagnostics()[0].message.contains("`@hybrid_system` system `frame`"), "{e}");

    let e = compile_standalone("@client_system\n@script\nclass C:\n    pass\n", "t.buke", &ix).err().unwrap();
    assert_eq!(e.diagnostics().len(), 1, "{e}");
    assert!(e.diagnostics()[0].message.contains("`@client_system` system `C`"), "{e}");

    let mut repl = ReplCompiler::new(&ix);
    let mut host = NoopReplHost;
    let e = repl.compile_input("@server_system\nfunc tick(dt: float):\n    pass\n", &mut host).err().unwrap();
    assert!(e.diagnostics()[0].message.contains("`@server_system` is not supported in the REPL"), "{e}");
}

#[test]
fn semantic_analysis_records_and_formats_side_decorators() {
    let (_, ix) = common::api();
    let src = "@server_system\nfunc tick(dt: float):\n    pass\n@client_system\n@script\nclass Cam:\n    pass\n";
    let sem = analysis::analyze_module(src, &ix, None);
    assert!(sem.diagnostics.is_empty(), "{:?}", sem.diagnostics);

    let tick = sem.index.module_decl("tick").expect("tick decl");
    assert_eq!(tick.side, Some(CompiledSide::Server));
    assert_eq!(sem.index.format_decl_header(tick), "@server_system func tick(dt: float)");

    let cam_id = *sem.index.script_by_name.get("Cam").expect("Cam script");
    let cam = sem.index.decl(sem.index.class(cam_id).unwrap().decl).unwrap();
    assert_eq!(cam.side, Some(CompiledSide::Client));
    assert_eq!(sem.index.format_decl_header(cam), "@client_system @script class Cam");

    // Syntax fallback path also preserves side headers when another statement has a parse error.
    let broken = "@hybrid_system\nfunc tick(dt: float):\n    pass\nvar = \n";
    let sem_broken = analysis::analyze_module(broken, &ix, None);
    let tick_broken = sem_broken.index.module_decl("tick").expect("tick fallback decl");
    assert_eq!(tick_broken.side, Some(CompiledSide::Hybrid));
    assert_eq!(sem_broken.index.format_decl_header(tick_broken), "@hybrid_system func tick(dt: float)");
}
