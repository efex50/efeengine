//! C11 header mod (`include/efe_native.h`) and faulty ABI v1 fixture tests.
//!
//! Skips loudly if no C compiler is installed.

#[path = "support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::Path;

use efe_native_abi::types::{ApiType as NApi, ParamDesc};
use efe_native_abi::wire::{CallValue, encode_call_input};
use efe_native_abi::{LibraryLocation, MODULE_FLAG_STATEFUL, NativeDescriptor};
use efe_native_host::{NativeHost, NativeHostConfig, NativeHostPlugin};
use efeengine_core::efemod::native::{NativePlatform, blake3_hex};
use efeengine_core::efemod::{Dependency, Manifest, Package, ReadLimits, Version};
use efeengine_core::mods::{ApprovedLibrarySource, ExternalProviderFactory, Grant, LoadInput, ProviderError, load_approved_mod};

fn cmod_desc(location: LibraryLocation, lib_bytes: &[u8]) -> NativeDescriptor {
    let layouts = vec![support::make_vec3_layout()];
    let fns = vec![
        support::make_fn(
            0,
            "add_i32",
            "Add two i32 values.",
            vec![ParamDesc::new("a", NApi::I32), ParamDesc::new("b", NApi::I32)],
            vec![ParamDesc::new("out", NApi::I32)],
            &layouts,
        ),
        support::make_fn(
            1,
            "scale_vec",
            "Scale Point3 in place and return sum.",
            vec![ParamDesc::new("v", NApi::Struct("Point3".into())), ParamDesc::new("factor", NApi::F32)],
            vec![ParamDesc::new("sum", NApi::F32)],
            &layouts,
        ),
        support::make_fn(
            2,
            "xor_bytes",
            "XOR bytes in place and return length.",
            vec![ParamDesc::new("data", NApi::Bytes), ParamDesc::new("key", NApi::I32)],
            vec![ParamDesc::new("len", NApi::I32)],
            &layouts,
        ),
        support::make_fn(
            3,
            "str_len",
            "Return UTF-8 byte length.",
            vec![ParamDesc::new("s", NApi::Str)],
            vec![ParamDesc::new("len", NApi::I32)],
            &layouts,
        ),
    ];
    support::make_descriptor("cmod", "1.0.0", MODULE_FLAG_STATEFUL, layouts, fns, location, lib_bytes, support::host_target_str())
}

fn badmod_desc(lib_bytes: &[u8]) -> (NativeDescriptor, NativePlatform) {
    let target = support::host_target_str();
    let path = format!("native/{target}/libbadmod.so");
    let fns = vec![support::make_fn(
        0,
        "op",
        "Fault test export.",
        vec![ParamDesc::new("x", NApi::I32)],
        vec![ParamDesc::new("y", NApi::I32)],
        &[],
    )];
    let desc =
        support::make_descriptor("badmod", "1.0.0", 0, vec![], fns, LibraryLocation::Embedded { path: path.clone() }, lib_bytes, target);
    let plat = NativePlatform {
        target: target.into(),
        library: LibraryLocation::Embedded { path },
        hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
        hash: blake3_hex(lib_bytes),
        size: lib_bytes.len() as u64,
    };
    (desc, plat)
}

#[test]
fn c_header_mod_end_to_end_via_efa_and_buke() {
    let Some(cc) = support::find_cc() else {
        return;
    };
    let target = support::host_target_str();
    let dir = support::unique_temp_dir("cmod-e2e");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample_c.c");
    let so = dir.join("libcmod.so");
    support::compile_c_lib(cc, &src, &so, &[]);
    let bytes = std::fs::read(&so).expect("read cmod");

    let desc = cmod_desc(LibraryLocation::Embedded { path: format!("native/{target}/libcmod.so") }, &bytes);
    let pkg = support::pack_native_mod(&desc, &bytes);

    let mut engine = support::headless();
    engine.add_plugin(NativeHostPlugin::new()).expect("add NativeHostPlugin");
    let consent = support::approve_for(&engine, &pkg, target, Grant::default());
    let id = load_approved_mod(&mut engine, &pkg, &consent).expect("load C mod");
    assert!(engine.scripting().external_provider_loaded(id));

    let dep_idx = Package::read(&pkg, &ReadLimits::HARD).expect("read pkg").index();
    let host_idx = engine.api_index();
    let merged = efeengine_core::efevm::api::ApiIndex::merge(&[&host_idx, &dep_idx]).expect("merge");
    let efa_src = r#"
import engine.log.info
import cmod.add_i32
import cmod.str_len

s_abcd db "abcd"
msg_ok db "cmod_efa=ok"
done resb 4

export fn frame(dt: f32) {
    reg d, s, n, ok1, ok2
    i32.load d, done, 0
    br_if d, end
    const.i32 d, 1
    i32.store d, done, 0
    call cmod.add_i32(40, 2) -> s
    call cmod.str_len(s_abcd, 4) -> n
    i32.eq ok1, s, 42
    i32.eq ok2, n, 4
    i32.and ok1, ok1, ok2
    br_ifz ok1, end
    call engine.log.info(msg_ok, 11)
end:
    ret
}
"#;
    let opts = efeengine_core::efa::asm::AsmOptions { api: Some(&merged), max_use_depth: None, max_nesting: None };
    let efa_mod = efeengine_core::efa::asm::assemble_with(efa_src, "cmod_caller.efa", &opts).unwrap_or_else(|d| panic!("efa: {d}"));
    let mut m = Manifest::new("cmod_caller", Version::new(1, 0, 0));
    m.permissions.namespaces = vec!["engine.log".into(), "cmod".into()];
    m.dependencies.push(Dependency { id: "cmod".into(), req: "^1.0.0".parse().expect("req") });
    let caller_pkg = Package::write(&m, &efa_mod.encode(), &BTreeMap::new()).expect("write caller");
    engine.set_mod_policy(efeengine_core::mods::ApprovalPolicy::new(efeengine_core::mods::PresetPolicy::restricted().with("engine.log")));
    engine.load_input(LoadInput::Package { label: "cmod_caller.efmod", bytes: &caller_pkg }).expect("load caller");

    let buke_src = r#"
from engine import log
from cmod import Point3, scale_vec, xor_bytes
var done: int = 0
func frame(dt: float):
    if done == 0:
        done = 1
        var v: Point3 = Point3(2.0, 3.0, 4.0)
        var s: float = scale_vec(v, 3.0)
        var b: bytes = bytes(2)
        b[0] = 0x55
        b[1] = 0xaa
        var l: int = xor_bytes(b, 0xff)
        log.info(f"cmod_buke={v.x}:{v.y}:{v.z}:{s}:{b[0]}:{b[1]}:{l}")
"#;
    engine.load_buke("cmod_buke", buke_src).expect("load buke");

    engine.run_frames(1, 0.016);
    let logs: Vec<String> = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    assert!(logs.iter().any(|l| l.contains("cmod_efa=ok")), "logs: {logs:?}");
    assert!(logs.iter().any(|l| l.contains("cmod_buke=6.0:9.0:12.0:27.0:170:85:2")), "logs: {logs:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn faulty_c_abi_variants_are_rejected_safely() {
    let Some(cc) = support::find_cc() else {
        return;
    };
    let target = support::host_target_str();
    let dir = support::unique_temp_dir("badmods");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bad_mods.c");
    let host = NativeHost::new(NativeHostConfig::default());
    let inp = encode_call_input(&[CallValue::I32(1)]).expect("encode");
    let mut out = vec![0u8; efe_native_abi::MAX_CALL_OUTPUT_BYTES as usize];

    let build = |mode: i32, extra: &[(&str, String)]| -> Vec<u8> {
        let so = dir.join(format!("bad_{mode}.so"));
        let mut defs = vec![("MODE", mode.to_string())];
        defs.extend(extra.iter().cloned());
        support::compile_c_lib(cc, &src, &so, &defs);
        std::fs::read(&so).expect("read bad so")
    };

    // 1: wrong ABI version from describe
    let b = build(1, &[]);
    let (d, p) = badmod_desc(&b);
    let err = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .err()
        .unwrap();
    assert!(matches!(err, ProviderError::DescriptorMismatch(ref m) if m.contains("ABI version")), "{err:?}");

    // 2: oversized descriptor size (> 64 KiB)
    let b = build(2, &[]);
    let (d, p) = badmod_desc(&b);
    let err = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .err()
        .unwrap();
    assert!(matches!(err, ProviderError::DescriptorMismatch(ref m) if m.contains("outside allowed range")), "{err:?}");

    // 3: bad magic bytes in descriptor
    let b = build(3, &[]);
    let (d, p) = badmod_desc(&b);
    let err = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .err()
        .unwrap();
    assert!(matches!(err, ProviderError::DescriptorMismatch(_)), "{err:?}");

    // 4: describe lies about written length (> buffer capacity)
    let b = build(4, &[]);
    let (d, p) = badmod_desc(&b);
    let err = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .err()
        .unwrap();
    assert!(matches!(err, ProviderError::DescriptorMismatch(ref m) if m.contains("invalid written length")), "{err:?}");

    // 5: call reports output length > MAX_CALL_OUTPUT_BYTES
    let b = build(5, &[]);
    let (d, p) = badmod_desc(&b);
    let mut prov = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .expect("open 5");
    let err = prov.call(0, &inp, &mut out).expect_err("bad output length");
    assert!(matches!(err, ProviderError::BadOutput(ref m) if m.contains("exceeding buffer capacity")), "{err:?}");

    // 6: call returns internal error status
    let b = build(6, &[]);
    let (d, p) = badmod_desc(&b);
    let mut prov = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .expect("open 6");
    let err = prov.call(0, &inp, &mut out).expect_err("internal error");
    assert!(matches!(err, ProviderError::Status { code: 10, .. }), "{err:?}");

    // 7: call returns trap status
    let b = build(7, &[]);
    let (d, p) = badmod_desc(&b);
    let mut prov = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .expect("open 7");
    let err = prov.call(0, &inp, &mut out).expect_err("trap");
    assert!(matches!(err, ProviderError::Trap(_)), "{err:?}");

    // 8: create fails
    let b = build(8, &[]);
    let (d, p) = badmod_desc(&b);
    let err = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .err()
        .unwrap();
    assert!(matches!(err, ProviderError::PrepareFailed(ref m) if m.contains("create")), "{err:?}");

    // 9: create returns Ok with handle 0
    let b = build(9, &[]);
    let (d, p) = badmod_desc(&b);
    let err = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .err()
        .unwrap();
    assert!(matches!(err, ProviderError::PrepareFailed(ref m) if m.contains("zero state handle")), "{err:?}");

    // 10: missing ABI exports
    let b = build(10, &[]);
    let (d, p) = badmod_desc(&b);
    let err = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .err()
        .unwrap();
    assert!(matches!(err, ProviderError::PrepareFailed(ref m) if m.contains("missing symbol")), "{err:?}");

    // 11: BufferTooSmall from call is NOT retried
    let count_file = dir.join("calls.txt");
    let b = build(11, &[("CALL_COUNT_PATH", format!("\"{}\"", count_file.display()))]);
    let (d, p) = badmod_desc(&b);
    let mut prov = host
        .prepare(&support::make_request(&d, &p, target, *blake3::hash(&b).as_bytes(), ApprovedLibrarySource::Embedded(&b)))
        .expect("open 11");
    let err = prov.call(0, &inp, &mut out).expect_err("buffer too small");
    assert!(matches!(err, ProviderError::BadOutput(ref m) if m.contains("not retried")), "{err:?}");
    assert_eq!(std::fs::read_to_string(&count_file).expect("read count"), "1", "call_v1 must never be retried");

    // 12: descriptor mismatch vs approved manifest is caught BEFORE create_v1 (reuse mode 5 with wrong mod id)
    let b_mismatch = build(5, &[]);
    let (mut bad_d, bad_p) = badmod_desc(&b_mismatch);
    bad_d.id = "other_mod".into();
    let err = host
        .prepare(&support::make_request(
            &bad_d,
            &bad_p,
            target,
            *blake3::hash(&b_mismatch).as_bytes(),
            ApprovedLibrarySource::Embedded(&b_mismatch),
        ))
        .err()
        .unwrap();
    assert!(matches!(err, ProviderError::DescriptorMismatch(ref m) if m.contains("mod id mismatch")), "{err:?}");

    let _ = std::fs::remove_dir_all(&dir);
}
