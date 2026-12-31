//! End-to-end tests with real Rust SDK (`efe-native`) cdylibs, Büke & EFA callers,
//! interpreter vs JIT parity, reload/interface checks, staging modes, and constructor markers.

#[path = "support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use efe_native_abi::types::{ApiType as NApi, ParamDesc};
use efe_native_abi::wire::{CallValue, encode_call_input};
use efe_native_abi::{LibraryLocation, MODULE_FLAG_STATEFUL, NativeDescriptor};
use efe_native_host::{NativeHost, NativeHostConfig, NativeHostPlugin, StagingMode};
use efeengine_core::efa::asm::{AsmOptions, assemble_with};
use efeengine_core::efemod::native::{NativePlatform, blake3_hex};
use efeengine_core::efemod::{Dependency, Manifest, Package, Version};
use efeengine_core::efevm::api::ApiIndex;
use efeengine_core::mods::{
    ApprovalPolicy, ApprovedLibrarySource, DirSource, Grant, LoadInput, PresetPolicy, ProviderError, load_approved_mod,
};
use efeengine_core::scripting::{JitConfig, ScriptBackend};

const RUST_MOD_V1: &str = r#"
use efe_native::{NativeStruct, export, module, trap};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, NativeStruct)]
struct Point3 {
    x: f32,
    y: f32,
    z: f32,
}

struct State {
    count: i32,
}

fn init_state() -> State {
    State { count: 10 }
}

#[export(state, doc = "Add two i32 values.")]
fn add_i32(_st: &State, a: i32, b: i32) -> i32 {
    a + b
}

#[export(state_mut, doc = "Scale Point3 in place and return sum.")]
fn scale_vec(_st: &mut State, v: &mut Point3, factor: f32) -> f32 {
    v.x *= factor;
    v.y *= factor;
    v.z *= factor;
    v.x + v.y + v.z
}

#[export(state_mut, doc = "XOR bytes in place and return length.")]
fn xor_bytes(_st: &mut State, data: &mut [u8], key: i32) -> i32 {
    for b in data.iter_mut() {
        *b ^= key as u8;
    }
    data.len() as i32
}

#[export(state, doc = "Return UTF-8 byte length.")]
fn str_len(_st: &State, s: &str) -> i32 {
    s.len() as i32
}

#[export(state_mut, doc = "Increment instance counter and return new value.")]
fn inc_counter(st: &mut State, delta: i32) -> i32 {
    st.count += delta;
    st.count
}

#[export(state_mut, doc = "Panic for containment testing.")]
fn do_panic(_st: &mut State) -> i32 {
    panic!("intentional rust mod panic");
}

#[export(state_mut, doc = "Trap for containment testing.")]
fn do_trap(_st: &mut State) -> i32 {
    trap("intentional rust mod trap");
}

module!(
    "rustmod",
    "1.0.0",
    state = State,
    init = init_state,
    exports = [add_i32, scale_vec, xor_bytes, str_len, inc_counter, do_panic, do_trap]
);
"#;

const RUST_MOD_RELOAD_V1: &str = r#"
use efe_native::{export, module};
struct State;
fn init_state() -> State { State }
#[export(state, doc = "Compute value.")]
fn compute(_st: &State, x: i32) -> i32 { x + 10 }
module!("rmod", "1.0.0", state = State, init = init_state, exports = [compute]);
"#;

const RUST_MOD_RELOAD_V2: &str = r#"
use efe_native::{export, module};
struct State;
fn init_state() -> State { State }
#[export(state, doc = "Compute value.")]
fn compute(_st: &State, x: i32) -> i32 { x + 1000 }
module!("rmod", "1.0.0", state = State, init = init_state, exports = [compute]);
"#;

const RUST_MOD_RELOAD_V3_ALIAS: &str = r#"
use efe_native::{export, module};
struct State;
fn init_state() -> State { State }
#[export(state, doc = "Compute bool.")]
fn compute(_st: &State, x: bool) -> bool { !x }
module!("rmod", "1.0.0", state = State, init = init_state, exports = [compute]);
"#;

fn rust_v1_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| support::build_rust_cdylib("rustmod_v1", RUST_MOD_V1))
}

fn rustmod_desc(location: LibraryLocation, lib_bytes: &[u8]) -> NativeDescriptor {
    let vec3 = support::make_vec3_layout();
    let layouts = vec![vec3];
    let fns = vec![
        support::make_fn(
            0,
            "add_i32",
            "Add two i32 values.",
            vec![ParamDesc::new("a", NApi::I32), ParamDesc::new("b", NApi::I32)],
            vec![ParamDesc::new("result", NApi::I32)],
            &layouts,
        ),
        support::make_fn(
            1,
            "scale_vec",
            "Scale Point3 in place and return sum.",
            vec![ParamDesc::new("v", NApi::Struct("Point3".into())), ParamDesc::new("factor", NApi::F32)],
            vec![ParamDesc::new("result", NApi::F32)],
            &layouts,
        ),
        support::make_fn(
            2,
            "xor_bytes",
            "XOR bytes in place and return length.",
            vec![ParamDesc::new("data", NApi::Bytes), ParamDesc::new("key", NApi::I32)],
            vec![ParamDesc::new("result", NApi::I32)],
            &layouts,
        ),
        support::make_fn(
            3,
            "str_len",
            "Return UTF-8 byte length.",
            vec![ParamDesc::new("s", NApi::Str)],
            vec![ParamDesc::new("result", NApi::I32)],
            &layouts,
        ),
        support::make_fn(
            4,
            "inc_counter",
            "Increment instance counter and return new value.",
            vec![ParamDesc::new("delta", NApi::I32)],
            vec![ParamDesc::new("result", NApi::I32)],
            &layouts,
        ),
        support::make_fn(5, "do_panic", "Panic for containment testing.", vec![], vec![ParamDesc::new("result", NApi::I32)], &layouts),
        support::make_fn(6, "do_trap", "Trap for containment testing.", vec![], vec![ParamDesc::new("result", NApi::I32)], &layouts),
    ];
    support::make_descriptor("rustmod", "1.0.0", MODULE_FLAG_STATEFUL, layouts, fns, location, lib_bytes, support::host_target_str())
}

fn compile_efa_caller_pkg(caller_id: &str, dep_id: &str, dep_pkg: &[u8], src: &str) -> Vec<u8> {
    let dep = efeengine_core::efemod::Package::read(dep_pkg, &efeengine_core::efemod::ReadLimits::HARD).expect("read dep");
    let dep_idx = dep.index();
    let host_idx = support::headless().api_index();
    let merged = ApiIndex::merge(&[&host_idx, &dep_idx]).expect("merge api");
    let opts = AsmOptions { api: Some(&merged), max_use_depth: None, max_nesting: None };
    let module = assemble_with(src, "caller.efa", &opts).unwrap_or_else(|d| panic!("efa assemble failed: {d}"));
    let mut m = Manifest::new(caller_id, Version::new(1, 0, 0));
    m.permissions.namespaces = vec!["engine.log".into(), dep_id.into()];
    m.dependencies.push(Dependency { id: dep_id.into(), req: "^1.0.0".parse().expect("req") });
    Package::write(&m, &module.encode(), &BTreeMap::new()).expect("write caller pkg")
}

fn single_fn_desc(id: &str, param_ty: NApi, ret_ty: NApi, lib_bytes: &[u8]) -> NativeDescriptor {
    let fns = vec![support::make_fn(
        0,
        "compute",
        "Compute value.",
        vec![ParamDesc::new("x", param_ty)],
        vec![ParamDesc::new("result", ret_ty)],
        &[],
    )];
    let target = support::host_target_str();
    let path = format!("native/{target}/lib{id}.so");
    support::make_descriptor(id, "1.0.0", MODULE_FLAG_STATEFUL, vec![], fns, LibraryLocation::Embedded { path }, lib_bytes, target)
}

#[test]
fn rust_sdk_embedded_and_external_with_buke_and_efa() {
    let target = support::host_target_str();
    let lib = rust_v1_bytes();
    let emb_path = format!("native/{target}/librustmod.so");
    let desc_emb = rustmod_desc(LibraryLocation::Embedded { path: emb_path }, lib);
    let pkg_emb = support::pack_native_mod(&desc_emb, lib);

    let mut engine = support::headless();
    engine.add_plugin(NativeHostPlugin::new()).expect("add NativeHostPlugin");
    let host = engine.resources().get::<NativeHost>().expect("NativeHost resource").clone();
    let consent = support::approve_for(&engine, &pkg_emb, target, Grant::default());
    let mod_id = load_approved_mod(&mut engine, &pkg_emb, &consent).expect("load embedded rust mod");
    assert!(engine.scripting().external_provider_loaded(mod_id));
    let stats_after_first = host.stats();
    assert!(host.is_image_mapped(target, *blake3::hash(lib).as_bytes()));

    // Büke caller exercising scalars, str, bytes writeback, Point3 struct writeback, and stateful counter.
    let buke_src = r#"
from engine import log
from rustmod import Point3, add_i32, scale_vec, xor_bytes, str_len, inc_counter

var done: int = 0

func frame(dt: float):
    if done == 0:
        done = 1
        var s: int = add_i32(19, 23)
        var v: Point3 = Point3(1.0, 2.0, 3.0)
        var vsum: float = scale_vec(v, 2.0)
        var buf: bytes = bytes(3)
        buf[0] = 0x10
        buf[1] = 0x20
        buf[2] = 0x30
        var blen: int = xor_bytes(buf, 0x0f)
        var slen: int = str_len("hello")
        var c1: int = inc_counter(5)
        var c2: int = inc_counter(7)
        log.info(f"buke={s}:{v.x}:{v.y}:{v.z}:{vsum}:{buf[0]}:{buf[1]}:{buf[2]}:{blen}:{slen}:{c1}:{c2}")
"#;
    engine.load_buke("buke_rust_caller", buke_src).expect("load buke");

    // EFA caller calling the same native provider.
    let efa_src = r#"
import engine.log.info
import rustmod.add_i32
import rustmod.inc_counter

msg_ok db "efa=ok"
done resb 4

export fn frame(dt: f32) {
    reg d, a, c, ok1, ok2
    i32.load d, done, 0
    br_if d, end
    const.i32 d, 1
    i32.store d, done, 0
    call rustmod.add_i32(100, 23) -> a
    call rustmod.inc_counter(1) -> c
    i32.eq ok1, a, 123
    i32.eq ok2, c, 23
    i32.and ok1, ok1, ok2
    br_ifz ok1, end
    call engine.log.info(msg_ok, 6)
end:
    ret
}
"#;
    let efa_pkg = compile_efa_caller_pkg("efa_rust_caller", "rustmod", &pkg_emb, efa_src);
    engine.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted().with("engine.log")));
    engine.load_input(LoadInput::Package { label: "efa_rust_caller.efmod", bytes: &efa_pkg }).expect("load efa caller");
    engine.run_frames(1, 0.016);

    let logs: Vec<String> = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    assert!(logs.iter().any(|l| l.contains("buke=42:2.0:4.0:6.0:12.0:31:47:63:3:5:15:22")), "missing expected Büke result; logs: {logs:?}");
    assert!(logs.iter().any(|l| l.contains("efa=ok")), "missing expected EFA result; logs: {logs:?}");

    // External library beside `.efmod` + PrivateDir staging mode (verifies 0o700 dir & 0o500 file on Unix).
    let ext_dir = support::unique_temp_dir("ext-rust");
    let staging_dir = support::unique_temp_dir("staging-rust");
    let ext_name = "librustmod_ext.so";
    let desc_ext = rustmod_desc(LibraryLocation::External { file: ext_name.into() }, lib);
    let pkg_ext = support::pack_native_mod(&desc_ext, lib);
    std::fs::write(ext_dir.join(ext_name), lib).expect("write external .so");
    std::fs::write(ext_dir.join("rustmod.efmod"), &pkg_ext).expect("write external .efmod");

    let mut ext_engine = support::headless();
    ext_engine
        .add_plugin(NativeHostPlugin::with_config(NativeHostConfig {
            staging_dir: Some(staging_dir.clone()),
            staging_mode: StagingMode::PrivateDir,
            ..NativeHostConfig::default()
        }))
        .expect("add NativeHostPlugin");
    let ext_host = ext_engine.resources().get::<NativeHost>().expect("NativeHost").clone();
    let ext_consent = support::approve_for(&ext_engine, &pkg_ext, target, Grant::default());
    ext_engine.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(ext_consent.clone()));
    let ext_id = ext_engine.load(ext_dir.join("rustmod.efmod")).expect("load external via path").id();
    assert!(ext_engine.scripting().external_provider_loaded(ext_id));
    // Same image bytes MUST NOT be mapped a second time!
    assert_eq!(ext_host.stats().count, stats_after_first.count);

    // Explicitly exercise PrivateDir staging on a distinct image in
    // `private_dir_staging_creates_owner_only_dir_and_read_exec_file` below.

    // Also test DirSource load path.
    let mut dir_engine = support::headless();
    dir_engine
        .add_plugin(NativeHostPlugin::with_config(NativeHostConfig {
            staging_dir: Some(staging_dir.clone()),
            staging_mode: StagingMode::PrivateDir,
            ..NativeHostConfig::default()
        }))
        .expect("add NativeHostPlugin");
    dir_engine.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(ext_consent));
    dir_engine.add_mod_source(DirSource::new(&ext_dir));
    let rep = dir_engine.load_mods();
    assert_eq!(rep.loaded.len(), 1, "DirSource failed: {:?}", rep.failed);

    // Verify logical unload destroys instance state while image stays mapped.
    let ext_platform = NativePlatform {
        target: target.into(),
        library: LibraryLocation::External { file: ext_name.into() },
        hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
        hash: blake3_hex(lib),
        size: lib.len() as u64,
    };
    let req = support::make_request(
        &desc_ext,
        &ext_platform,
        target,
        *blake3::hash(lib).as_bytes(),
        ApprovedLibrarySource::ExternalDir(&ext_dir),
    );
    let mut inst = efeengine_core::mods::ExternalProviderFactory::prepare(&ext_host, &req).expect("prepare direct");
    let mut out = vec![0u8; efe_native_abi::MAX_CALL_OUTPUT_BYTES as usize];
    let inp = encode_call_input(&[CallValue::I32(5)]).expect("encode");
    let n = inst.call(4, &inp, &mut out).expect("inc 5");
    assert_eq!(efe_native_abi::decode_call_output(&out[..n]).expect("decode").result, Some(CallValue::I32(15)));
    let n2 = inst.call(4, &inp, &mut out).expect("inc 5 again");
    assert_eq!(efe_native_abi::decode_call_output(&out[..n2]).expect("decode").result, Some(CallValue::I32(20)));
    // Drop performs logical unload: image stays mapped; new instance starts back at 10!
    drop(inst);
    assert!(ext_host.is_image_mapped(target, *blake3::hash(lib).as_bytes()));
    let mut inst2 = efeengine_core::mods::ExternalProviderFactory::prepare(&ext_host, &req).expect("re-prepare");
    let n3 = inst2.call(4, &inp, &mut out).expect("inc fresh");
    assert_eq!(efe_native_abi::decode_call_output(&out[..n3]).expect("decode").result, Some(CallValue::I32(15)));
    assert_eq!(ext_host.stats().count, stats_after_first.count);

    let _ = std::fs::remove_dir_all(&ext_dir);
    let _ = std::fs::remove_dir_all(&staging_dir);
}

#[test]
fn rust_sdk_panic_and_trap_become_provider_errors() {
    let target = support::host_target_str();
    let lib = rust_v1_bytes();
    let emb_path = format!("native/{target}/librustmod.so");
    let desc = rustmod_desc(LibraryLocation::Embedded { path: emb_path.clone() }, lib);
    let platform = NativePlatform {
        target: target.into(),
        library: LibraryLocation::Embedded { path: emb_path },
        hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
        hash: blake3_hex(lib),
        size: lib.len() as u64,
    };
    let host = NativeHost::new(NativeHostConfig::default());
    let req = support::make_request(&desc, &platform, target, *blake3::hash(lib).as_bytes(), ApprovedLibrarySource::Embedded(lib));

    let mut p1 = efeengine_core::mods::ExternalProviderFactory::prepare(&host, &req).expect("prepare p1");
    let inp = encode_call_input(&[]).expect("encode");
    let mut out = vec![0u8; efe_native_abi::MAX_CALL_OUTPUT_BYTES as usize];
    let err_panic = p1.call(5, &inp, &mut out).expect_err("panic must return error");
    assert!(matches!(err_panic, ProviderError::Trap(ref m) if m.contains("panic")), "unexpected: {err_panic:?}");
    // Slot is poisoned after panic: subsequent call fails with InvalidState.
    let err_poison = p1.call(0, &encode_call_input(&[CallValue::I32(1), CallValue::I32(2)]).expect("enc"), &mut out).expect_err("poisoned");
    assert!(matches!(err_poison, ProviderError::InvalidState(_)), "unexpected: {err_poison:?}");

    let mut p2 = efeengine_core::mods::ExternalProviderFactory::prepare(&host, &req).expect("prepare p2");
    let err_trap = p2.call(6, &inp, &mut out).expect_err("trap must return error");
    assert!(matches!(err_trap, ProviderError::Trap(ref m) if m.contains("trapped")), "unexpected: {err_trap:?}");
}

#[test]
fn interpreter_and_jit_produce_identical_results() {
    let target = support::host_target_str();
    let lib = rust_v1_bytes();
    let desc = rustmod_desc(LibraryLocation::Embedded { path: format!("native/{target}/librustmod.so") }, lib);
    let pkg = support::pack_native_mod(&desc, lib);

    let efa_src = r#"
import engine.log.info
import rustmod.add_i32
import rustmod.inc_counter
import rustmod.str_len

s_efevm db "efevm"
msg_ok db "parity=42:5:13"
done resb 4

export fn frame(dt: f32) {
    reg d, a, b, c, ok, tmp
    i32.load d, done, 0
    br_if d, end
    const.i32 d, 1
    i32.store d, done, 0
    call rustmod.add_i32(17, 25) -> a
    call rustmod.str_len(s_efevm, 5) -> b
    call rustmod.inc_counter(3) -> c
    i32.eq ok, a, 42
    i32.eq tmp, b, 5
    i32.and ok, ok, tmp
    i32.eq tmp, c, 13
    i32.and ok, ok, tmp
    br_ifz ok, end
    call engine.log.info(msg_ok, 14)
end:
    ret
}
"#;
    let caller_pkg = compile_efa_caller_pkg("parity_caller", "rustmod", &pkg, efa_src);

    let run_once = |backend: ScriptBackend, jit: bool| -> Vec<String> {
        let mut e = support::headless();
        e.scripting_mut().set_backend(backend, JitConfig::default());
        e.add_plugin(NativeHostPlugin::new()).expect("add NativeHostPlugin");
        let c_nat = support::approve_for(&e, &pkg, target, Grant::default());
        let _ = load_approved_mod(&mut e, &pkg, &c_nat).expect("load native");
        e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted().jit(jit).with("engine.log")));
        let cid = e.load_input(LoadInput::Package { label: "parity_caller.efmod", bytes: &caller_pkg }).expect("load caller").id();
        assert_eq!(e.scripting().runs_on_jit(cid), jit, "expected runs_on_jit={jit}");
        e.run_frames(1, 0.016);
        e.scripting().log_lines().map(|l| l.text.clone()).collect()
    };

    let interp_logs = run_once(ScriptBackend::Interpreter, false);
    let jit_logs = run_once(ScriptBackend::Jit, true);
    assert!(interp_logs.iter().any(|l| l.contains("parity=42:5:13")), "interp logs: {interp_logs:?}");
    assert!(jit_logs.iter().any(|l| l.contains("parity=42:5:13")), "jit logs: {jit_logs:?}");
}

#[test]
fn reload_new_version_and_refuse_interface_change() {
    let target = support::host_target_str();
    let v1_lib = support::build_rust_cdylib("rmod_v1", RUST_MOD_RELOAD_V1);
    let v2_lib = support::build_rust_cdylib("rmod_v2", RUST_MOD_RELOAD_V2);
    let v3_lib = support::build_rust_cdylib("rmod_v3", RUST_MOD_RELOAD_V3_ALIAS);

    let d1 = single_fn_desc("rmod", NApi::I32, NApi::I32, &v1_lib);
    let d2 = single_fn_desc("rmod", NApi::I32, NApi::I32, &v2_lib);
    let d3 = single_fn_desc("rmod", NApi::Bool, NApi::Bool, &v3_lib);

    let pkg1 = support::pack_native_mod(&d1, &v1_lib);
    let pkg2 = support::pack_native_mod(&d2, &v2_lib);
    let pkg3 = support::pack_native_mod(&d3, &v3_lib);

    let caller_src = r#"
import engine.log.info
import rmod.compute

msg15 db "val=15"
msg1005 db "val=1005"

export fn frame(dt: f32) {
    reg v, ok
    call rmod.compute(5) -> v
    i32.eq ok, v, 15
    br_if ok, log15
    i32.eq ok, v, 1005
    br_if ok, log1005
    ret
log15:
    call engine.log.info(msg15, 6)
    ret
log1005:
    call engine.log.info(msg1005, 8)
    ret
}
"#;
    let caller_pkg = compile_efa_caller_pkg("rmod_caller", "rmod", &pkg1, caller_src);

    let mut e = support::headless();
    e.add_plugin(NativeHostPlugin::new()).expect("add NativeHostPlugin");
    let host = e.resources().get::<NativeHost>().expect("NativeHost").clone();
    let c1 = support::approve_for(&e, &pkg1, target, Grant::default());
    let c2 = support::approve_for(&e, &pkg2, target, Grant::default());
    let c3 = support::approve_for(&e, &pkg3, target, Grant::default());

    let id = load_approved_mod(&mut e, &pkg1, &c1).expect("load v1");
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted().with("engine.log")));
    e.load_input(LoadInput::Package { label: "rmod_caller.efmod", bytes: &caller_pkg }).expect("load caller");
    e.run_frames(1, 0.016);
    assert!(e.scripting().log_lines().any(|l| l.text.contains("val=15")));
    let count_v1 = host.stats().count;

    // Reload to v2 (same interface, new image): succeeds and runs v2 logic.
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(c2));
    e.reload_mod_input(LoadInput::Package { label: "rmod.efmod", bytes: &pkg2 }).expect("reload v2");
    assert_eq!(host.stats().count, count_v1 + 1);
    e.run_frames(1, 0.016);
    assert!(e.scripting().log_lines().any(|l| l.text.contains("val=1005")));

    // Attempt reload to v3 (lowered-slot-aliasing `i32` <-> `bool`): refused before switching!
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(c3));
    let err = e.reload_mod_input(LoadInput::Package { label: "rmod.efmod", bytes: &pkg3 }).expect_err("interface change refused");
    assert!(err.to_string().contains("different typed signature"), "unexpected: {err}");
    assert!(e.scripting().external_provider_loaded(e.scripting().module_id("rmod").unwrap_or(id)));
    // Wait: v3 image must not even have been mapped because dependent signature check rejected it before swap!
    assert_eq!(host.stats().count, count_v1 + 1);
}

#[test]
fn unapproved_hash_changed_target_arch_and_symlink_never_open() {
    let Some(cc) = support::find_cc() else {
        return;
    };
    let target = support::host_target_str();
    let dir = support::unique_temp_dir("ctor-guard");
    let marker = dir.join("ctor_ran.marker");
    let ctor_so = dir.join("libctormark.so");
    let marker_define = format!("\"{}\"", marker.display());
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ctor_marker.c");
    support::compile_c_lib(cc, &src, &ctor_so, &[("MARKER_PATH", marker_define)]);
    let ctor_bytes = std::fs::read(&ctor_so).expect("read ctor so");

    // 1. Unapproved format 3 package: refused, constructor NEVER runs.
    let emb_desc = support::make_descriptor(
        "ctormark",
        "1.0.0",
        0,
        vec![],
        vec![],
        LibraryLocation::Embedded { path: format!("native/{target}/libctormark.so") },
        &ctor_bytes,
        target,
    );
    let emb_pkg = support::pack_native_mod(&emb_desc, &ctor_bytes);
    let mut e = support::headless();
    e.add_plugin(NativeHostPlugin::new()).expect("add NativeHostPlugin");
    let err = e.load_input(LoadInput::Package { label: "ctormark.efmod", bytes: &emb_pkg }).expect_err("unapproved");
    assert!(err.to_string().contains("not approved"), "unexpected: {err}");
    assert!(!marker.exists(), "unapproved library constructor ran!");

    // 2. Hash changed on disk between approval and load: refused naming file and both hashes.
    let fake_good = vec![0x7f, b'E', b'L', b'F', 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 62, 0];
    let pkg_dir = dir.join("pkg");
    std::fs::create_dir_all(&pkg_dir).expect("mkdir pkg");
    let ext_desc = support::make_descriptor(
        "ctormark",
        "1.0.0",
        0,
        vec![],
        vec![],
        LibraryLocation::External { file: "libctormark.so".into() },
        &fake_good,
        target,
    );
    let ext_pkg = support::pack_native_mod(&ext_desc, &fake_good);
    std::fs::write(pkg_dir.join("ctormark.efmod"), &ext_pkg).expect("write efmod");
    // Swap the external file on disk with ctor_marker.so!
    std::fs::write(pkg_dir.join("libctormark.so"), &ctor_bytes).expect("swap lib");
    let consent = support::approve_for(&e, &ext_pkg, target, Grant::default());
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(consent));
    let err = e.load(pkg_dir.join("ctormark.efmod")).expect_err("tampered external file");
    let msg = err.to_string();
    assert!(msg.contains("libctormark.so") && msg.contains(&blake3_hex(&fake_good)) && msg.contains(&blake3_hex(&ctor_bytes)), "{msg}");
    assert!(!marker.exists(), "hash-mismatched library constructor ran!");

    // 3. Wrong target rejected before opening.
    let host = e.resources().get::<NativeHost>().expect("NativeHost").clone();
    let wrong_target = if target.contains("aarch64") { "x86_64-unknown-linux-gnu" } else { "aarch64-unknown-linux-gnu" };
    let wrong_t_desc = support::make_descriptor(
        "ctormark",
        "1.0.0",
        0,
        vec![],
        vec![],
        LibraryLocation::Embedded { path: format!("native/{wrong_target}/libctormark.so") },
        &ctor_bytes,
        wrong_target,
    );
    let wrong_t_plat = NativePlatform {
        target: wrong_target.into(),
        library: LibraryLocation::Embedded { path: format!("native/{wrong_target}/libctormark.so") },
        hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
        hash: blake3_hex(&ctor_bytes),
        size: ctor_bytes.len() as u64,
    };
    let req_t = support::make_request(
        &wrong_t_desc,
        &wrong_t_plat,
        wrong_target,
        *blake3::hash(&ctor_bytes).as_bytes(),
        ApprovedLibrarySource::Embedded(&ctor_bytes),
    );
    let err = efeengine_core::mods::ExternalProviderFactory::prepare(&host, &req_t).err().expect("wrong target");
    assert!(err.to_string().contains("does not match host target"), "{err}");
    assert!(!marker.exists(), "wrong-target library constructor ran!");

    // 4. Wrong binary architecture (even with matching approved hash!) rejected before opening.
    let mut wrong_arch = vec![0u8; 64];
    wrong_arch[..4].copy_from_slice(b"\x7fELF");
    wrong_arch[4] = 2;
    wrong_arch[5] = 1;
    wrong_arch[16..18].copy_from_slice(&3u16.to_le_bytes());
    wrong_arch[18..20].copy_from_slice(&(if cfg!(target_arch = "aarch64") { 62u16 } else { 183u16 }).to_le_bytes());
    let arch_desc = support::make_descriptor(
        "ctormark",
        "1.0.0",
        0,
        vec![],
        vec![],
        LibraryLocation::Embedded { path: format!("native/{target}/libctormark.so") },
        &wrong_arch,
        target,
    );
    let arch_plat = NativePlatform {
        target: target.into(),
        library: LibraryLocation::Embedded { path: format!("native/{target}/libctormark.so") },
        hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
        hash: blake3_hex(&wrong_arch),
        size: wrong_arch.len() as u64,
    };
    let req_arch = support::make_request(
        &arch_desc,
        &arch_plat,
        target,
        *blake3::hash(&wrong_arch).as_bytes(),
        ApprovedLibrarySource::Embedded(&wrong_arch),
    );
    let err = efeengine_core::mods::ExternalProviderFactory::prepare(&host, &req_arch).err().expect("wrong arch");
    assert!(err.to_string().contains("architecture mismatch"), "{err}");

    // 5. Symlink external file pointing outside package dir: rejected, constructor NEVER runs.
    #[cfg(unix)]
    {
        let sym_dir = dir.join("sympkg");
        std::fs::create_dir_all(&sym_dir).expect("mkdir sympkg");
        std::os::unix::fs::symlink(&ctor_so, sym_dir.join("libctormark.so")).expect("create symlink");
        let sym_desc = support::make_descriptor(
            "ctormark",
            "1.0.0",
            0,
            vec![],
            vec![],
            LibraryLocation::External { file: "libctormark.so".into() },
            &ctor_bytes,
            target,
        );
        let sym_plat = NativePlatform {
            target: target.into(),
            library: LibraryLocation::External { file: "libctormark.so".into() },
            hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
            hash: blake3_hex(&ctor_bytes),
            size: ctor_bytes.len() as u64,
        };
        let req_sym = support::make_request(
            &sym_desc,
            &sym_plat,
            target,
            *blake3::hash(&ctor_bytes).as_bytes(),
            ApprovedLibrarySource::ExternalDir(&sym_dir),
        );
        let err = efeengine_core::mods::ExternalProviderFactory::prepare(&host, &req_sym).err().expect("symlink refused");
        assert!(err.to_string().contains("symlink"), "{err}");
        assert!(!marker.exists(), "symlinked library constructor ran!");
    }

    // 6. Positive control: real approved load DOES run the constructor, proving the marker check is live.
    let ok_consent = support::approve_for(&e, &emb_pkg, target, Grant::default());
    let _id = load_approved_mod(&mut e, &emb_pkg, &ok_consent).expect("approved ctor_marker load");
    assert!(marker.exists(), "positive control failed: constructor did not write marker");

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn private_dir_staging_creates_owner_only_dir_and_read_exec_file() {
    use std::os::unix::fs::PermissionsExt;

    let Some(cc) = support::find_cc() else {
        return;
    };
    let target = support::host_target_str();
    let dir = support::unique_temp_dir("privdir-test");
    let staging = dir.join("private_stage");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample_c.c");
    let so = dir.join("libpriv.so");
    support::compile_c_lib(cc, &src, &so, &[("MOD_ID", "\"privmod\"".into()), ("ADD_BIAS", "77".into())]);
    let bytes = std::fs::read(&so).expect("read libpriv");
    let hash_hex = blake3_hex(&bytes);

    let layouts = vec![support::make_vec3_layout()];
    let fns = vec![
        support::make_fn(
            0,
            "add_i32",
            "Add.",
            vec![ParamDesc::new("a", NApi::I32), ParamDesc::new("b", NApi::I32)],
            vec![ParamDesc::new("out", NApi::I32)],
            &layouts,
        ),
        support::make_fn(
            1,
            "scale_vec",
            "Scale.",
            vec![ParamDesc::new("v", NApi::Struct("Point3".into())), ParamDesc::new("factor", NApi::F32)],
            vec![ParamDesc::new("sum", NApi::F32)],
            &layouts,
        ),
        support::make_fn(
            2,
            "xor_bytes",
            "XOR.",
            vec![ParamDesc::new("data", NApi::Bytes), ParamDesc::new("key", NApi::I32)],
            vec![ParamDesc::new("len", NApi::I32)],
            &layouts,
        ),
        support::make_fn(3, "str_len", "Len.", vec![ParamDesc::new("s", NApi::Str)], vec![ParamDesc::new("len", NApi::I32)], &layouts),
    ];
    let path = format!("native/{target}/libprivmod.so");
    let desc = support::make_descriptor(
        "privmod",
        "1.0.0",
        MODULE_FLAG_STATEFUL,
        layouts,
        fns,
        LibraryLocation::Embedded { path: path.clone() },
        &bytes,
        target,
    );
    let plat = NativePlatform {
        target: target.into(),
        library: LibraryLocation::Embedded { path },
        hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
        hash: hash_hex.clone(),
        size: bytes.len() as u64,
    };
    let host = NativeHost::new(NativeHostConfig {
        staging_dir: Some(staging.clone()),
        staging_mode: StagingMode::PrivateDir,
        ..NativeHostConfig::default()
    });
    let req = support::make_request(&desc, &plat, target, *blake3::hash(&bytes).as_bytes(), ApprovedLibrarySource::Embedded(&bytes));
    let mut prov = efeengine_core::mods::ExternalProviderFactory::prepare(&host, &req).expect("load via PrivateDir");
    let inp = encode_call_input(&[CallValue::I32(10), CallValue::I32(13)]).expect("enc");
    let mut out = vec![0u8; efe_native_abi::MAX_CALL_OUTPUT_BYTES as usize];
    let n = prov.call(0, &inp, &mut out).expect("call");
    assert_eq!(efe_native_abi::decode_call_output(&out[..n]).expect("dec").result, Some(CallValue::I32(100)));

    let dir_mode = std::fs::metadata(&staging).expect("dir meta").permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "staging dir must be 0700, got 0{dir_mode:o}");
    let staged_file = staging.join(format!("{hash_hex}.so"));
    let file_mode = std::fs::metadata(&staged_file).expect("file meta").permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o500, "staged image must be 0500, got 0{file_mode:o}");

    let _ = std::fs::remove_dir_all(&dir);
}
