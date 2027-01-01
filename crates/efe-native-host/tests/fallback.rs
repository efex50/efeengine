//! End-to-end package D5 (N3 portable fallback) tests with a real Rust source compiled to BOTH
//! an ABI v1 native `cdylib` and a `wasm32-unknown-unknown` EFVM fallback.
//!
//! Covers:
//! - exact parity between `InProcess` native and EFVM fallback (`WasmOnly`, `Off`, `NoLoaderFallback`,
//!   `MissingTargetFallback`) across scalars (`i32`, `i64`, `f32`, `f64`, `bool`, `entity`),
//!   structs (`&Point3`, `&mut Point3` writeback), and slices/strings (`str`, `&mut [u8]` writeback);
//! - reload from library (`InProcess`) -> fallback (`WasmOnly`) -> back to library (`InProcess`)
//!   with zero double-mapping and identical caller imports;
//! - optional native mod without library and without fallback trapping with a readable message;
//! - required native refusal, missing/changed external library refusing silent fallback, and
//!   ordinary sandboxed script permissions / `user_provided` JIT stripping on fallback.

#[path = "support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

use efe_native_abi::LibraryLocation;
use efe_native_abi::types::{ApiType as NApi, ParamDesc};
use efe_native_host::{NativeHost, NativeHostPlugin};
use efeengine_core::efa::asm::{AsmOptions, MemSource, assemble_with};
use efeengine_core::efa::mod_folder::{BuildLimits, build_mod};
use efeengine_core::efemod::native::{NativeManifest, NativePlatform, blake3_hex};
use efeengine_core::efemod::{Dependency, Manifest, Package, ReadLimits, Version, inspect_mod};
use efeengine_core::mods::{
    ApprovalPolicy, ConsentDecision, Grant, LoadInput, ModBody, ModItem, ModSource, NativeBackend, NativeMode, NativeSelectionReason,
    PresetPolicy, approve_mod,
};
use efeengine_core::prelude::Engine;

const PORTABLE_MOD_RS: &str = r#"
#![cfg_attr(target_arch = "wasm32", no_std)]

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(target_arch = "wasm32"), derive(efe_native::NativeStruct))]
pub struct Point3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

fn add_i32_impl(a: i32, b: i32) -> i32 { a.wrapping_add(b) }
fn mul_i64_impl(a: i64, b: i64) -> i64 { a.wrapping_mul(b) }
fn mix_f64_impl(a: f64, b: f64) -> f64 { a * 2.5 + b }
fn xor_bool_impl(a: bool, b: bool) -> bool { a ^ b }
fn bump_entity_impl(e: u64) -> u64 { e.wrapping_add(7) }
fn dot_impl(a: &Point3, b: &Point3) -> f32 { a.x * b.x + a.y * b.y + a.z * b.z }
fn scale_pt_impl(p: &mut Point3, k: f32) -> f32 {
    p.x *= k;
    p.y *= k;
    p.z *= k;
    p.x + p.y + p.z
}
fn sum_str_impl(s: &[u8]) -> i32 {
    let mut acc: i32 = 0;
    let mut i = 0;
    while i < s.len() {
        acc = acc.wrapping_add(s[i] as i32);
        i += 1;
    }
    acc
}
fn xor_bytes_impl(buf: &mut [u8], key: i32) -> i32 {
    let k = key as u8;
    let mut acc: i32 = 0;
    let mut i = 0;
    while i < buf.len() {
        buf[i] ^= k;
        acc = acc.wrapping_add(buf[i] as i32);
        i += 1;
    }
    acc
}

#[cfg(not(target_arch = "wasm32"))]
mod native_exports {
    use efe_native::{Entity, export, module};
    use super::*;

    #[export(doc = "Add two i32 values.")]
    fn add_i32(a: i32, b: i32) -> i32 { add_i32_impl(a, b) }

    #[export(doc = "Multiply two i64 values.")]
    fn mul_i64(a: i64, b: i64) -> i64 { mul_i64_impl(a, b) }

    #[export(doc = "Mix two f64 values.")]
    fn mix_f64(a: f64, b: f64) -> f64 { mix_f64_impl(a, b) }

    #[export(doc = "XOR two booleans.")]
    fn xor_bool(a: bool, b: bool) -> bool { xor_bool_impl(a, b) }

    #[export(doc = "Advance entity bits by 7.")]
    fn bump_entity(e: Entity) -> Entity { Entity(bump_entity_impl(e.0)) }

    #[export(doc = "Dot product of two Point3 values.")]
    fn dot(a: &Point3, b: &Point3) -> f32 { dot_impl(a, b) }

    #[export(doc = "Scale Point3 in place and return sum.")]
    fn scale_pt(p: &mut Point3, k: f32) -> f32 { scale_pt_impl(p, k) }

    #[export(doc = "Sum UTF-8 bytes of str.")]
    fn sum_str(s: &str) -> i32 { sum_str_impl(s.as_bytes()) }

    #[export(doc = "XOR byte slice in place and return byte sum.")]
    fn xor_bytes(buf: &mut [u8], key: i32) -> i32 { xor_bytes_impl(buf, key) }

    module!(
        "portmath",
        "1.0.0",
        exports = [add_i32, mul_i64, mix_f64, xor_bool, bump_entity, dot, scale_pt, sum_str, xor_bytes]
    );
}

#[cfg(target_arch = "wasm32")]
mod wasm_fallback {
    use core::panic::PanicInfo;
    use core::slice;
    use super::*;

    #[repr(C, align(8))]
    pub struct Scratch([u8; 4096]);

    #[unsafe(no_mangle)]
    pub static mut efe_scratch: Scratch = Scratch([0; 4096]);

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_add_i32(a: i32, b: i32) -> i32 { add_i32_impl(a, b) }

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_mul_i64(a: i64, b: i64) -> i64 { mul_i64_impl(a, b) }

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_mix_f64(a: f64, b: f64) -> f64 { mix_f64_impl(a, b) }

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_xor_bool(a: i32, b: i32) -> i32 { xor_bool_impl(a != 0, b != 0) as i32 }

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_bump_entity(e: u64) -> u64 { bump_entity_impl(e) }

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_dot(a: *const Point3, b: *const Point3) -> f32 {
        unsafe { dot_impl(&*a, &*b) }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_scale_pt(p: *mut Point3, k: f32) -> f32 {
        unsafe { scale_pt_impl(&mut *p, k) }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_sum_str(ptr: *const u8, len: usize) -> i32 {
        let s = if len == 0 { &[] } else { unsafe { slice::from_raw_parts(ptr, len) } };
        sum_str_impl(s)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_xor_bytes(ptr: *mut u8, len: usize, key: i32) -> i32 {
        let buf = if len == 0 { &mut [] } else { unsafe { slice::from_raw_parts_mut(ptr, len) } };
        xor_bytes_impl(buf, key)
    }

    #[panic_handler]
    fn panic(_info: &PanicInfo<'_>) -> ! {
        core::arch::wasm32::unreachable()
    }
}
"#;

struct BuiltPair {
    native_bytes: Vec<u8>,
    wasm_bytes: Vec<u8>,
}

fn portable_pair() -> &'static BuiltPair {
    static PAIR: OnceLock<BuiltPair> = OnceLock::new();
    PAIR.get_or_init(|| {
        let work = support::unique_temp_dir("portmath-src");
        let efe_native_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../efe-native");
        let cargo_toml = format!(
            "[package]\nname = \"portmath\"\nversion = \"1.0.0\"\nedition = \"2024\"\npublish = false\n\n\
             [lib]\npath = \"src/lib.rs\"\ncrate-type = [\"cdylib\"]\n\n\
             [target.'cfg(not(target_arch = \"wasm32\"))'.dependencies]\nefe-native = {{ path = \"{}\" }}\n\n\
             [profile.dev]\npanic = \"unwind\"\n\n\
             [profile.release]\npanic = \"unwind\"\n\n\
             [workspace]\n",
            efe_native_dir.display()
        );
        std::fs::create_dir_all(work.join("src")).expect("create src dir");
        std::fs::write(work.join("Cargo.toml"), cargo_toml).expect("write Cargo.toml");
        std::fs::write(work.join("src/lib.rs"), PORTABLE_MOD_RS).expect("write src/lib.rs");

        let target_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/efe-native-host-fixtures");

        let out_nat = Command::new("cargo")
            .args(["build", "--offline", "-j", "2", "--lib", "--manifest-path"])
            .arg(work.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target_dir)
            .output()
            .expect("build native cdylib");
        assert!(out_nat.status.success(), "native build failed: {}", String::from_utf8_lossy(&out_nat.stderr));

        let out_wasm = Command::new("cargo")
            .args(["build", "--offline", "--release", "-j", "2", "--lib", "--target", "wasm32-unknown-unknown", "--manifest-path"])
            .arg(work.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target_dir)
            .env("RUSTFLAGS", "-C panic=abort -C link-arg=--export=efe_scratch")
            .output()
            .expect("build wasm fallback");
        assert!(out_wasm.status.success(), "wasm build failed: {}", String::from_utf8_lossy(&out_wasm.stderr));

        let lib_file = if cfg!(target_os = "macos") {
            "libportmath.dylib"
        } else if cfg!(target_os = "windows") {
            "portmath.dll"
        } else {
            "libportmath.so"
        };
        let native_bytes = std::fs::read(target_dir.join("debug").join(lib_file)).expect("read native cdylib");
        let wasm_bytes = std::fs::read(target_dir.join("wasm32-unknown-unknown/release/portmath.wasm")).expect("read wasm fallback");
        let _ = std::fs::remove_dir_all(&work);
        BuiltPair { native_bytes, wasm_bytes }
    })
}

fn portable_descriptor(target: &str, location: LibraryLocation, lib_bytes: &[u8]) -> efe_native_abi::NativeDescriptor {
    let pt = support::make_vec3_layout();
    let layouts = vec![pt];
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
            "mul_i64",
            "Multiply two i64 values.",
            vec![ParamDesc::new("a", NApi::I64), ParamDesc::new("b", NApi::I64)],
            vec![ParamDesc::new("result", NApi::I64)],
            &layouts,
        ),
        support::make_fn(
            2,
            "mix_f64",
            "Mix two f64 values.",
            vec![ParamDesc::new("a", NApi::F64), ParamDesc::new("b", NApi::F64)],
            vec![ParamDesc::new("result", NApi::F64)],
            &layouts,
        ),
        support::make_fn(
            3,
            "xor_bool",
            "XOR two booleans.",
            vec![ParamDesc::new("a", NApi::Bool), ParamDesc::new("b", NApi::Bool)],
            vec![ParamDesc::new("result", NApi::Bool)],
            &layouts,
        ),
        support::make_fn(
            4,
            "bump_entity",
            "Advance entity bits by 7.",
            vec![ParamDesc::new("e", NApi::Entity)],
            vec![ParamDesc::new("result", NApi::Entity)],
            &layouts,
        ),
        support::make_fn(
            5,
            "dot",
            "Dot product of two Point3 values.",
            vec![ParamDesc::new("a", NApi::Struct("Point3".into())), ParamDesc::new("b", NApi::Struct("Point3".into()))],
            vec![ParamDesc::new("result", NApi::F32)],
            &layouts,
        ),
        support::make_fn(
            6,
            "scale_pt",
            "Scale Point3 in place and return sum.",
            vec![ParamDesc::new("p", NApi::Struct("Point3".into())), ParamDesc::new("k", NApi::F32)],
            vec![ParamDesc::new("result", NApi::F32)],
            &layouts,
        ),
        support::make_fn(
            7,
            "sum_str",
            "Sum UTF-8 bytes of str.",
            vec![ParamDesc::new("s", NApi::Str)],
            vec![ParamDesc::new("result", NApi::I32)],
            &layouts,
        ),
        support::make_fn(
            8,
            "xor_bytes",
            "XOR byte slice in place and return byte sum.",
            vec![ParamDesc::new("buf", NApi::Bytes), ParamDesc::new("key", NApi::I32)],
            vec![ParamDesc::new("result", NApi::I32)],
            &layouts,
        ),
    ];
    support::make_descriptor("portmath", "1.0.0", 0, layouts, fns, location, lib_bytes, target)
}

fn pack_portable(target: &str, embedded_mode: bool, required: bool, with_fallback: bool) -> (Vec<u8>, Vec<u8>) {
    let pair = portable_pair();
    let lib_file = if cfg!(target_os = "macos") {
        "libportmath.dylib"
    } else if cfg!(target_os = "windows") {
        "portmath.dll"
    } else {
        "libportmath.so"
    };
    let lib_path = format!("native/{target}/{lib_file}");
    let loc = if embedded_mode {
        LibraryLocation::Embedded { path: lib_path.clone() }
    } else {
        LibraryLocation::External { file: lib_file.into() }
    };
    let desc = portable_descriptor(target, loc, &pair.native_bytes);
    let desc_json = desc.to_json();
    let mut mod_toml = format!(
        "[mod]\nid = \"portmath\"\nversion = \"1.0.0\"\n\n[permissions]\nnative = true\n\n[native]\ndescriptor = \"portmath.efnative.json\"\nrequired = {required}\n"
    );
    if with_fallback {
        mod_toml.push_str("fallback = \"portmath.wasm\"\n\n[build]\nscratch = 4096\n");
    }
    let mut src = MemSource::new().with("mod.toml", &mod_toml).with("portmath.efnative.json", &desc_json);
    if embedded_mode {
        src = src.with_bytes(&lib_path, &pair.native_bytes);
    } else {
        src = src.with_bytes(lib_file, &pair.native_bytes);
    }
    if with_fallback {
        src = src.with_bytes("portmath.wasm", &pair.wasm_bytes);
    }
    let built = build_mod(&src, None, &[], &BuildLimits::default()).expect("build portable mod");
    let module_bytes = built.module.encode();
    let bn = built.native.expect("native payload");
    let pkg =
        Package::write_with_native(&built.manifest, &module_bytes, None, &BTreeMap::new(), Some((&bn.descriptor_bytes, &bn.embedded)))
            .expect("write format 3 pkg");
    (pkg, pair.native_bytes.clone())
}

const CALLER_EFA: &str = r#"
import engine.log.info
import portmath.add_i32
import portmath.mul_i64
import portmath.mix_f64
import portmath.xor_bool
import portmath.bump_entity
import portmath.dot
import portmath.scale_pt
import portmath.sum_str
import portmath.xor_bytes

pt_a dd 0x3f800000, 0x40000000, 0x40400000
pt_b dd 0x40800000, 0x40a00000, 0x40c00000
s_abc db "abc"
buf_raw db 10, 20, 30
msg_ok db "portmath ok"
msg_fail db "portmath FAIL"
done resb 4

export fn frame(dt: f32) {
    reg d, r_add, r_mul, r_mix, r_bool, r_ent, r_dot, r_scale, r_str, r_xor
    reg p_x, p_y, p_z, b0, b1, b2, ok, t, k, c2, c4, c6, c12, c32, c6i, c7i, c42i, c100i, c107i, c65, c20d, c15d
    i32.load d, done, 0
    br_if d, end
    const.i32 d, 1
    i32.store d, done, 0

    const.f32 c2, 2.0
    const.f32 c4, 4.0
    const.f32 c6, 6.0
    const.f32 c12, 12.0
    const.f32 c32, 32.0
    const.f32 k, 2.0
    const.i64 c6i, 6
    const.i64 c7i, 7
    const.i64 c42i, 42
    const.i64 c100i, 100
    const.i64 c107i, 107
    const.f64 c20d, 2.0
    const.f64 c15d, 1.5
    const.f64 c65, 6.5

    call portmath.add_i32(19, 23) -> r_add
    call portmath.mul_i64(c6i, c7i) -> r_mul
    call portmath.mix_f64(c20d, c15d) -> r_mix
    call portmath.xor_bool(1, 0) -> r_bool
    call portmath.bump_entity(c100i) -> r_ent
    call portmath.dot(pt_a, pt_b) -> r_dot
    call portmath.scale_pt(pt_a, k) -> r_scale
    call portmath.sum_str(s_abc, 3) -> r_str
    call portmath.xor_bytes(buf_raw, 3, 255) -> r_xor

    f32.load p_x, pt_a, 0
    f32.load p_y, pt_a, 4
    f32.load p_z, pt_a, 8
    i32.load8_u b0, buf_raw, 0
    i32.load8_u b1, buf_raw, 1
    i32.load8_u b2, buf_raw, 2

    i32.eq ok, r_add, 42
    i64.eq t, r_mul, c42i
    i32.and ok, ok, t
    f64.eq t, r_mix, c65
    i32.and ok, ok, t
    i32.eq t, r_bool, 1
    i32.and ok, ok, t
    i64.eq t, r_ent, c107i
    i32.and ok, ok, t
    f32.eq t, r_dot, c32
    i32.and ok, ok, t
    f32.eq t, r_scale, c12
    i32.and ok, ok, t
    f32.eq t, p_x, c2
    i32.and ok, ok, t
    f32.eq t, p_y, c4
    i32.and ok, ok, t
    f32.eq t, p_z, c6
    i32.and ok, ok, t
    i32.eq t, r_str, 294
    i32.and ok, ok, t
    i32.eq t, b0, 245
    i32.and ok, ok, t
    i32.eq t, b1, 235
    i32.and ok, ok, t
    i32.eq t, b2, 225
    i32.and ok, ok, t
    i32.eq t, r_xor, 705
    i32.and ok, ok, t

    br_ifz ok, fail
    call engine.log.info(msg_ok, 11)
    ret
fail:
    call engine.log.info(msg_fail, 13)
end:
    ret
}
"#;

fn load_caller_and_run(engine: &mut Engine) -> Vec<String> {
    let api = engine.scripting().registry().index();
    let caller_mod =
        assemble_with(CALLER_EFA, "caller.efa", &AsmOptions { api: Some(&api), ..AsmOptions::default() }).expect("assemble caller.efa");
    let mut m = Manifest::new("caller", Version::new(1, 0, 0));
    m.dependencies.push(Dependency { id: "portmath".into(), req: "^1.0".parse().unwrap() });
    m.permissions.namespaces.push("engine.log".into());
    let caller_pkg = Package::write(&m, &caller_mod.encode(), &BTreeMap::new()).expect("pack caller");
    engine.load_input(LoadInput::Package { label: "caller.efmod", bytes: &caller_pkg }).expect("load caller");
    engine.run_frames(1, 0.016);
    engine.scripting().log_lines().map(|l| l.text.clone()).collect()
}

#[test]
fn native_and_efvm_fallback_produce_identical_results_for_all_abi_types() {
    let target = support::host_target_str();
    let (pkg, _) = pack_portable(target, true, false, true);

    // 1. Approved InProcess native library.
    let mut e_nat = support::headless();
    e_nat.add_plugin(NativeHostPlugin::new()).unwrap();
    let consent = support::approve_for(&e_nat, &pkg, target, Grant::default());
    e_nat.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted().with("engine.log")).with_approval(consent));
    let id = e_nat.load_input(LoadInput::Package { label: "portmath.efmod", bytes: &pkg }).unwrap().id();
    let sel = e_nat.scripting().native_selection(id).unwrap();
    assert_eq!(sel.backend, NativeBackend::InProcess);
    assert_eq!(sel.reason, NativeSelectionReason::ApprovedInProcess);
    let logs = load_caller_and_run(&mut e_nat);
    assert!(logs.iter().any(|l| l.contains("portmath ok")), "in_process logs: {logs:?}");

    // 2. Host WasmOnly (no native approval required).
    let mut e_wasm = support::headless();
    e_wasm.add_plugin(NativeHostPlugin::new()).unwrap();
    e_wasm.scripting_mut().set_native_host_mode(Some(NativeMode::WasmOnly));
    e_wasm.set_mod_policy(PresetPolicy::restricted().with("engine.log"));
    let id = e_wasm.load_input(LoadInput::Package { label: "portmath.efmod", bytes: &pkg }).unwrap().id();
    let sel = e_wasm.scripting().native_selection(id).unwrap();
    assert_eq!(sel.backend, NativeBackend::EfvmFallback);
    assert_eq!(sel.reason, NativeSelectionReason::WasmOnly);
    assert!(!e_wasm.scripting().external_provider_loaded(id));
    let logs = load_caller_and_run(&mut e_wasm);
    assert!(logs.iter().any(|l| l.contains("portmath ok")), "wasm_only logs: {logs:?}");

    // 3. Host Off (no native approval required).
    let mut e_off = support::headless();
    e_off.add_plugin(NativeHostPlugin::new()).unwrap();
    e_off.scripting_mut().set_native_host_mode(Some(NativeMode::Off));
    e_off.set_mod_policy(PresetPolicy::restricted().with("engine.log"));
    let id = e_off.load_input(LoadInput::Package { label: "portmath.efmod", bytes: &pkg }).unwrap().id();
    let sel = e_off.scripting().native_selection(id).unwrap();
    assert_eq!(sel.backend, NativeBackend::EfvmFallback);
    assert_eq!(sel.reason, NativeSelectionReason::NativeOff);
    let logs = load_caller_and_run(&mut e_off);
    assert!(logs.iter().any(|l| l.contains("portmath ok")), "native_off logs: {logs:?}");

    // 4. No loader installed (NoLoaderFallback, no native approval required).
    let mut e_nol = support::headless();
    e_nol.set_mod_policy(PresetPolicy::restricted().with("engine.log"));
    let id = e_nol.load_input(LoadInput::Package { label: "portmath.efmod", bytes: &pkg }).unwrap().id();
    let sel = e_nol.scripting().native_selection(id).unwrap();
    assert_eq!(sel.backend, NativeBackend::EfvmFallback);
    assert_eq!(sel.reason, NativeSelectionReason::NoLoaderFallback);
    let logs = load_caller_and_run(&mut e_nol);
    assert!(logs.iter().any(|l| l.contains("portmath ok")), "no_loader logs: {logs:?}");

    // 5. Missing target on NativeHost (MissingTargetFallback, no native approval required).
    let other_target = if target == "aarch64-apple-darwin" { "x86_64-pc-windows-msvc" } else { "aarch64-apple-darwin" };
    let (other_pkg, _) = pack_portable(other_target, true, false, true);
    let mut e_miss = support::headless();
    e_miss.add_plugin(NativeHostPlugin::new()).unwrap();
    e_miss.set_mod_policy(PresetPolicy::restricted().with("engine.log"));
    let id = e_miss.load_input(LoadInput::Package { label: "portmath.efmod", bytes: &other_pkg }).unwrap().id();
    let sel = e_miss.scripting().native_selection(id).unwrap();
    assert_eq!(sel.backend, NativeBackend::EfvmFallback);
    assert_eq!(sel.reason, NativeSelectionReason::MissingTargetFallback);
    let logs = load_caller_and_run(&mut e_miss);
    assert!(logs.iter().any(|l| l.contains("portmath ok")), "missing_target logs: {logs:?}");
}

#[test]
fn reload_switches_between_library_and_fallback_and_back() {
    let target = support::host_target_str();
    let (pkg, _) = pack_portable(target, true, false, true);

    let mut engine = support::headless();
    engine.add_plugin(NativeHostPlugin::new()).unwrap();
    let game_id = engine.scripting().registry().game().to_string();
    let ins = inspect_mod(&pkg, &ReadLimits::HARD).unwrap();
    let c_in = approve_mod(
        &ins,
        ConsentDecision {
            game_id: game_id.clone(),
            grant: Grant::default(),
            native_mode: NativeMode::InProcess,
            native_target: Some(target.into()),
            dependencies: Vec::new(),
            user_provided: false,
        },
    )
    .unwrap();
    let c_wasm = approve_mod(
        &ins,
        ConsentDecision {
            game_id,
            grant: Grant::default(),
            native_mode: NativeMode::WasmOnly,
            native_target: None,
            dependencies: Vec::new(),
            user_provided: false,
        },
    )
    .unwrap();

    // Start on InProcess library.
    engine.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted().with("engine.log")).with_approval(c_in.clone()));
    let id1 = engine.load_input(LoadInput::Package { label: "portmath.efmod", bytes: &pkg }).unwrap().id();
    assert_eq!(engine.scripting().native_selection(id1).unwrap().backend, NativeBackend::InProcess);
    assert!(engine.scripting().external_provider_loaded(id1));
    let mapped_after_load = engine.resources().get::<NativeHost>().unwrap().stats().count;
    let logs = load_caller_and_run(&mut engine);
    assert_eq!(logs.iter().filter(|l| l.contains("portmath ok")).count(), 1, "{logs:?}");

    // Reload same .efmod bytes into WasmOnly fallback (dependent caller's state resets on swap and runs again).
    engine.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted().with("engine.log")).with_approval(c_wasm));
    let reloaded = engine.reload_mod_input(LoadInput::Package { label: "portmath.efmod", bytes: &pkg }).unwrap();
    let id2 = reloaded.id();
    assert_eq!(engine.scripting().native_selection(id2).unwrap().backend, NativeBackend::EfvmFallback);
    assert_eq!(engine.scripting().native_selection(id2).unwrap().reason, NativeSelectionReason::WasmOnly);
    assert!(!engine.scripting().external_provider_loaded(id2));
    engine.run_frames(1, 0.016);
    let logs: Vec<String> = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    assert_eq!(logs.iter().filter(|l| l.contains("portmath ok")).count(), 2, "{logs:?}");

    // Reload same .efmod bytes back into InProcess library (image stays pinned, no double mapping).
    engine.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted().with("engine.log")).with_approval(c_in));
    let reloaded_back = engine.reload_mod_input(LoadInput::Package { label: "portmath.efmod", bytes: &pkg }).unwrap();
    let id3 = reloaded_back.id();
    assert_eq!(engine.scripting().native_selection(id3).unwrap().backend, NativeBackend::InProcess);
    assert!(engine.scripting().external_provider_loaded(id3));
    assert_eq!(engine.resources().get::<NativeHost>().unwrap().stats().count, mapped_after_load);
    engine.run_frames(1, 0.016);
    let logs: Vec<String> = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    assert_eq!(logs.iter().filter(|l| l.contains("portmath ok")).count(), 3, "{logs:?}");
}

#[test]
fn optional_stub_traps_readably_and_failures_never_fall_back_silently() {
    let target = support::host_target_str();
    let other_target = if target == "aarch64-apple-darwin" { "x86_64-pc-windows-msvc" } else { "aarch64-apple-darwin" };

    // Optional mod without library for host target and without fallback loads unavailable stub.
    let (stub_pkg, _) = pack_portable(other_target, true, false, false);
    let mut e_stub = support::headless();
    e_stub.add_plugin(NativeHostPlugin::new()).unwrap();
    e_stub.set_mod_policy(PresetPolicy::restricted());
    let id = e_stub.load_input(LoadInput::Package { label: "portmath.efmod", bytes: &stub_pkg }).unwrap().id();
    let sel = e_stub.scripting().native_selection(id).unwrap();
    assert_eq!(sel.backend, NativeBackend::UnavailableStub);
    assert_eq!(sel.reason, NativeSelectionReason::MissingTargetNoFallback);
    e_stub
        .load_buke("caller_stub", "from portmath import add_i32\nfunc frame(dt: float):\n    var _x: int = add_i32(1, 2)\n")
        .expect("load Büke caller");
    e_stub.run_frames(1, 0.016);
    let logs: Vec<String> = e_stub.scripting().log_lines().map(|l| l.text.clone()).collect();
    assert!(
        logs.iter().any(|l| l.contains("unavailable") && l.contains("portmath.add_i32") && l.contains(target)),
        "expected readable unavailable-provider trap, got: {logs:?}"
    );

    // Required mod with missing target refuses even if it carries a fallback.
    let (req_pkg, _) = pack_portable(other_target, true, true, true);
    let mut e_req = support::headless();
    e_req.add_plugin(NativeHostPlugin::new()).unwrap();
    e_req.set_mod_policy(PresetPolicy::restricted());
    let err = e_req.load_input(LoadInput::Package { label: "portmath.efmod", bytes: &req_pkg }).unwrap_err().to_string();
    assert!(err.contains("requires a native library") && err.contains(target), "{err}");

    // Unapproved optional mod WITH matching host library refuses (does not silently fall back).
    let (ext_pkg, ext_lib) = pack_portable(target, false, false, true);
    let dir = support::unique_temp_dir("ext-no-silent-fb");
    let pkg_path = dir.join("portmath.efmod");
    let lib_file = if cfg!(target_os = "macos") {
        "libportmath.dylib"
    } else if cfg!(target_os = "windows") {
        "portmath.dll"
    } else {
        "libportmath.so"
    };
    std::fs::write(&pkg_path, &ext_pkg).unwrap();
    let mut e_unapp = support::headless();
    e_unapp.add_plugin(NativeHostPlugin::new()).unwrap();
    e_unapp.set_mod_policy(PresetPolicy::restricted());
    let err = e_unapp.load(&pkg_path).unwrap_err().to_string();
    assert!(err.contains("not approved"), "{err}");

    // Approved InProcess with MISSING external library refuses (does not fall back to EFVM).
    let consent = support::approve_for(&e_unapp, &ext_pkg, target, Grant::default());
    e_unapp.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(consent.clone()));
    let err = e_unapp.load(&pkg_path).unwrap_err().to_string();
    assert!(err.contains(lib_file), "expected missing file error naming {lib_file}, got: {err}");

    // Approved InProcess with CHANGED external library refuses naming both hashes (does not fall back).
    let mut bad_lib = ext_lib.clone();
    bad_lib[0] ^= 0xff;
    std::fs::write(dir.join(lib_file), &bad_lib).unwrap();
    let err = e_unapp.load(&pkg_path).unwrap_err().to_string();
    assert!(err.contains(&blake3_hex(&ext_lib)) && err.contains(&blake3_hex(&bad_lib)), "{err}");

    // Approved InProcess under host WasmOnly refuses silently downgrading.
    e_unapp.scripting_mut().set_native_host_mode(Some(NativeMode::WasmOnly));
    let err = e_unapp.load(&pkg_path).unwrap_err().to_string();
    assert!(err.contains("refusing to fall back silently"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fallback_keeps_ordinary_permissions_and_user_provided_jit_restriction() {
    struct UserSrc(Vec<u8>);
    impl ModSource for UserSrc {
        fn list(&mut self) -> Vec<ModItem> {
            vec![ModItem { label: "fb_user.efmod".into(), body: ModBody::Package(self.0.clone()), user_provided: true }]
        }
    }

    let target = support::host_target_str();
    let other_target = if target == "aarch64-apple-darwin" { "x86_64-pc-windows-msvc" } else { "aarch64-apple-darwin" };
    let desc = support::make_descriptor(
        "fb_user",
        "1.0.0",
        0,
        vec![],
        vec![],
        LibraryLocation::Embedded { path: format!("native/{other_target}/libfb_user.so") },
        b"fake",
        other_target,
    );
    let desc_bytes = desc.to_json().into_bytes();
    let mut m = Manifest::new("fb_user", Version::new(1, 0, 0));
    m.permissions.native = true;
    m.permissions.namespaces = vec!["engine.world".into()];
    m.native = Some(NativeManifest {
        abi: 1,
        required: false,
        has_fallback: true,
        descriptor_hash: blake3_hex(&desc_bytes),
        platforms: vec![NativePlatform {
            target: other_target.into(),
            library: LibraryLocation::Embedded { path: format!("native/{other_target}/libfb_user.so") },
            hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
            hash: blake3_hex(b"fake"),
            size: 4,
        }],
    });
    let api = support::headless().scripting().registry().index();
    let mod_bytes = assemble_with(
        "import engine.world.tick\nexport fn init() {\n    ret\n}\n",
        "fb.efa",
        &AsmOptions { api: Some(&api), ..AsmOptions::default() },
    )
    .unwrap()
    .encode();
    let mut embedded = BTreeMap::new();
    embedded.insert(format!("native/{other_target}/libfb_user.so"), b"fake".to_vec());
    let pkg = Package::write_with_native(&m, &mod_bytes, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap();

    // Restricted policy denies ungranted `engine.world` even though fallback needs no native approval.
    let mut e1 = support::headless();
    e1.set_mod_policy(PresetPolicy::restricted());
    let err = e1.load_input(LoadInput::Package { label: "fb_user.efmod", bytes: &pkg }).unwrap_err().to_string();
    assert!(err.contains("engine.world"), "expected NotGranted for engine.world, got: {err}");

    // Granting `engine.world` with `jit: true` on a user-provided source still forces `jit == false`.
    let mut e2 = support::headless();
    e2.set_mod_policy(PresetPolicy::restricted().with("engine.world").jit(true));
    e2.add_mod_source(UserSrc(pkg));
    let report = e2.load_mods();
    assert_eq!(report.loaded.len(), 1, "{:?}", report.failed);
    let id = report.loaded[0].1;
    assert_eq!(e2.scripting().native_selection(id).unwrap().backend, NativeBackend::EfvmFallback);
    assert!(!e2.scripting().package(id).unwrap().grant.jit, "user_provided fallback must not get JIT");
}
