//! Pure package inspection tests (package D0): formats 1/2/3, mixed embedded/external native
//! platforms, requests, events, provides, systems, components, warnings, request_hash sensitivity,
//! and boundedness / never-panic behavior.

use std::collections::BTreeMap;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

use efemod::native::{
    AbiExports, HashAlgorithm, LibraryLocation, NativeDescriptor, NativeManifest, NativePlatform, PlatformEntry, blake3_hex,
};
use efemod::{
    Dependency, Manifest, NATIVE_WARNING, Package, PackageError, ReadLimits, Side, SystemDecl, SystemKind, Version, VersionReq,
    WarningKind, inspect_mod,
};
use efevm::api::json::Value;
use efevm::{ApiType, FieldDesc, FuncType, FunctionBuilder, Interface, ModuleBuilder, Param, Prim, Provide, StructDesc, ValType};

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WIN: &str = "x86_64-pc-windows-msvc";
const LINUX_PATH: &str = "native/x86_64-unknown-linux-gnu/libfastmath.so";
const WIN_FILE: &str = "fastmath.dll";
const LINUX_BYTES: &[u8] = b"\x7fELF-inspect-test-linux";
const WIN_BYTES: &[u8] = b"MZ-inspect-test-windows";

fn vec3_layout() -> efe_native_abi::types::LayoutDesc {
    let mut lay = efe_native_abi::types::LayoutDesc {
        name: "Vec3".into(),
        size: 12,
        align: 4,
        fields: vec![
            efe_native_abi::types::FieldDesc::new("x", 0, efe_native_abi::types::Prim::F32, 1),
            efe_native_abi::types::FieldDesc::new("y", 4, efe_native_abi::types::Prim::F32, 1),
            efe_native_abi::types::FieldDesc::new("z", 8, efe_native_abi::types::Prim::F32, 1),
        ],
        layout_hash: 0,
    };
    lay.layout_hash = efe_native_abi::compute_layout_hash(&lay);
    lay
}

fn dot_func() -> efe_native_abi::types::FunctionDesc {
    efe_native_abi::types::FunctionDesc {
        id: 0,
        name: "dot".into(),
        doc: "Return the dot product.".into(),
        params: vec![
            efe_native_abi::types::ParamDesc::new("a", efe_native_abi::types::ApiType::Struct("Vec3".into())),
            efe_native_abi::types::ParamDesc::new("b", efe_native_abi::types::ApiType::Struct("Vec3".into())),
        ],
        results: vec![efe_native_abi::types::ParamDesc::new("result", efe_native_abi::types::ApiType::F32)],
        flags: 0,
        signature_hash: 0,
    }
}

fn build_format3(required: bool, has_fallback: bool, description: Option<&str>, shader_loops: bool, unused_ns: bool) -> Vec<u8> {
    let mut desc = NativeDescriptor {
        abi: 1,
        id: "fastmath".into(),
        version: "1.2.3".into(),
        flags: 0,
        layouts: vec![vec3_layout()],
        functions: vec![dot_func()],
        platforms: vec![
            PlatformEntry {
                target: LINUX.into(),
                library: LibraryLocation::Embedded { path: LINUX_PATH.into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: blake3_hex(LINUX_BYTES),
                size: Some(LINUX_BYTES.len() as u64),
                abi_exports: AbiExports::default(),
                exports: Vec::new(),
            },
            PlatformEntry {
                target: WIN.into(),
                library: LibraryLocation::External { file: WIN_FILE.into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: blake3_hex(WIN_BYTES),
                size: Some(WIN_BYTES.len() as u64),
                abi_exports: AbiExports::default(),
                exports: Vec::new(),
            },
        ],
    };
    desc.finalize().unwrap();
    let desc_bytes = desc.to_json().into_bytes();

    let mut manifest = Manifest::new("fastmath", Version::new(1, 2, 3));
    manifest.description = description.map(str::to_string);
    manifest.permissions.native = true;
    manifest.permissions.shader.loops = shader_loops;
    manifest.permissions.namespaces = vec!["engine.log".into(), "engine.math".into()];
    if unused_ns {
        manifest.permissions.namespaces.push("engine.unused".into());
    }
    manifest.dependencies = vec![Dependency { id: "base".into(), req: "^1.0".parse::<VersionReq>().unwrap() }];
    manifest.systems = vec![SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Server }];
    manifest.meta = Some(Value::Obj(vec![(
        "component".into(),
        Value::Arr(vec![Value::Obj(vec![
            ("name".into(), Value::Str("Boost".into())),
            (
                "fields".into(),
                Value::Arr(vec![Value::Obj(vec![("name".into(), Value::Str("value".into())), ("type".into(), Value::Str("f32".into()))])]),
            ),
        ])]),
    )]));
    manifest.native = Some(NativeManifest {
        abi: 1,
        required,
        has_fallback,
        descriptor_hash: blake3_hex(&desc_bytes),
        platforms: vec![
            NativePlatform {
                target: LINUX.into(),
                library: LibraryLocation::Embedded { path: LINUX_PATH.into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: blake3_hex(LINUX_BYTES),
                size: LINUX_BYTES.len() as u64,
            },
            NativePlatform {
                target: WIN.into(),
                library: LibraryLocation::External { file: WIN_FILE.into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: blake3_hex(WIN_BYTES),
                size: WIN_BYTES.len() as u64,
            },
        ],
    });

    let mut mb = ModuleBuilder::new();
    mb.memory(1, None);
    mb.import("engine.log", "info", FuncType::new([], []));
    mb.import("base", "helper", FuncType::new([], []));
    mb.import("buke", "nop", FuncType::new([], []));
    mb.event_ref("engine.math", "changed", None);
    mb.event_ref("fastmath", "own_ev", None);
    let mut fb_dot = FunctionBuilder::new(2);
    fb_dot.unreachable();
    let f_dot = mb.add_func(FuncType::new([ValType::I64, ValType::I64], [ValType::F32]), fb_dot);
    let mut fb_tick = FunctionBuilder::new(1);
    fb_tick.ret(0);
    let f_tick = mb.add_func(FuncType::new([ValType::F32], []), fb_tick);
    mb.export_func("tick", f_tick);
    mb.interface(Interface {
        structs: vec![StructDesc {
            name: "Vec3".into(),
            size: 12,
            align: 4,
            fields: vec![FieldDesc::new("x", 0, Prim::F32, 1), FieldDesc::new("y", 4, Prim::F32, 1), FieldDesc::new("z", 8, Prim::F32, 1)],
            doc: "3D vector".into(),
            owner: "fastmath".into(),
            component: None,
            readonly: false,
        }],
        provides: vec![Provide {
            name: "dot".into(),
            func: f_dot,
            doc: "Return the dot product.".into(),
            params: vec![
                Param { name: "a".into(), ty: ApiType::Struct("Vec3".into()) },
                Param { name: "b".into(), ty: ApiType::Struct("Vec3".into()) },
            ],
            results: vec![Param { name: "result".into(), ty: ApiType::F32 }],
        }],
        events: Vec::new(),
        scratch: Some((0, 64)),
    });
    let module = mb.finish().unwrap().encode();
    let mut embedded = BTreeMap::new();
    embedded.insert(LINUX_PATH.into(), LINUX_BYTES.to_vec());
    Package::write_with_native(&manifest, &module, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap()
}

fn build_script_package(id: &str, ns: &[&str], systems: Vec<SystemDecl>, meta: Option<Value>) -> Vec<u8> {
    let mut manifest = Manifest::new(id, Version::new(1, 0, 0));
    manifest.permissions.namespaces = ns.iter().map(|s| (*s).to_string()).collect();
    manifest.systems = systems;
    manifest.meta = meta;
    let mut mb = ModuleBuilder::new();
    for n in ns {
        mb.import(n, "call", FuncType::new([], []));
    }
    let mut fb = FunctionBuilder::new(1);
    fb.ret(0);
    let f = mb.add_func(FuncType::new([ValType::F32], []), fb);
    mb.export_func("frame", f);
    let module = mb.finish().unwrap().encode();
    Package::write(&manifest, &module, &BTreeMap::new()).unwrap()
}

#[test]
fn inspects_format3_mixed_platforms_imports_provides_systems_and_warnings() {
    let bytes = build_format3(false, false, Some("Fast math"), true, true);
    let ins = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();

    assert_eq!(ins.manifest.id, "fastmath");
    assert_eq!(ins.package_hash, *blake3::hash(&bytes).as_bytes());
    assert_eq!(ins.package_hash_hex(), blake3_hex(&bytes));

    // Imports exclude the mod's own event namespace and mark exempt / dependency namespaces.
    let ns_names: Vec<&str> = ins.imports.iter().map(|i| i.namespace.as_str()).collect();
    assert_eq!(ns_names, vec!["base", "buke", "engine.log", "engine.math"]);
    assert!(ins.imports[0].covered_by_dependency);
    assert!(!ins.imports[0].exempt);
    assert!(ins.imports[1].exempt);
    assert_eq!(ins.imports[2].functions, vec!["info"]);
    assert_eq!(ins.imports[3].events, vec!["changed"]);

    assert_eq!(ins.provides.len(), 1);
    assert_eq!(ins.provides[0].name, "dot");
    assert_eq!(ins.provides[0].params, vec![("a".into(), "&Vec3".into()), ("b".into(), "&Vec3".into())]);
    assert_eq!(ins.provides[0].results, vec![("result".into(), "f32".into())]);

    assert_eq!(ins.systems, vec![SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Server }]);
    assert_eq!(ins.components.len(), 1);
    assert_eq!(ins.components[0].name, "Boost");

    let nat = ins.native.as_ref().expect("format 3 native inspection");
    assert_eq!(nat.abi, 1);
    assert!(!nat.required);
    assert!(!nat.has_fallback);
    let linux = nat.platform(LINUX).unwrap();
    assert_eq!(linux.library, LibraryLocation::Embedded { path: LINUX_PATH.into() });
    assert_eq!(linux.size, LINUX_BYTES.len() as u64);
    assert_eq!(linux.hash, blake3_hex(LINUX_BYTES));
    assert_eq!(linux.exports.len(), 1);
    assert_eq!(linux.exports[0].name, "dot");
    assert_eq!(linux.exports[0].doc, "Return the dot product.");
    assert_eq!(linux.exports[0].params.len(), 2);

    let win = nat.platform(WIN).unwrap();
    assert_eq!(win.library, LibraryLocation::External { file: WIN_FILE.into() });
    assert_eq!(win.size, WIN_BYTES.len() as u64);
    assert_eq!(win.hash, blake3_hex(WIN_BYTES));
    assert_eq!(win.exports.len(), 1);

    let kinds: Vec<WarningKind> = ins.warnings.iter().map(|w| w.kind).collect();
    assert!(kinds.contains(&WarningKind::NativeCode));
    assert!(kinds.contains(&WarningKind::ExternalNativeLibrary));
    assert!(kinds.contains(&WarningKind::NativeMissingFallback));
    assert!(kinds.contains(&WarningKind::ShaderLoops));
    assert!(kinds.contains(&WarningKind::UnusedRequestedNamespace));
    assert!(ins.warnings.iter().any(|w| w.kind == WarningKind::NativeCode && w.message == NATIVE_WARNING));
    assert!(NATIVE_WARNING.contains("same access to the computer as the game"));
}

#[test]
fn request_hash_tracks_capabilities_and_is_stable_across_doc_changes() {
    let a = build_format3(true, false, Some("Doc A"), false, false);
    let b = build_format3(true, false, Some("Doc B"), false, false);
    let c = build_format3(true, false, Some("Doc A"), true, false);
    let d = build_format3(true, false, Some("Doc A"), false, true);

    let ia = inspect_mod(&a, &ReadLimits::HARD).unwrap();
    let ib = inspect_mod(&b, &ReadLimits::HARD).unwrap();
    let ic = inspect_mod(&c, &ReadLimits::HARD).unwrap();
    let id = inspect_mod(&d, &ReadLimits::HARD).unwrap();

    // Changing only description changes package_hash, not request_hash.
    assert_ne!(ia.package_hash, ib.package_hash);
    assert_eq!(ia.request_hash(), ib.request_hash());
    // Changing requested shader loops or namespaces changes both hashes.
    assert_ne!(ia.request_hash(), ic.request_hash());
    assert_ne!(ia.request_hash(), id.request_hash());
}

#[test]
fn inspects_script_only_packages_and_warns_on_invalid_components() {
    let bad_meta = Value::Obj(vec![("component".into(), Value::Str("not-an-array".into()))]);
    let bytes = build_script_package(
        "demo",
        &["engine.log"],
        vec![SystemDecl { export: "frame".into(), kind: SystemKind::Frame, side: Side::Client }],
        Some(bad_meta),
    );
    let ins = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();
    assert!(ins.native.is_none());
    assert_eq!(ins.systems.len(), 1);
    assert!(ins.components.is_empty());
    assert!(ins.warnings.iter().any(|w| w.kind == WarningKind::InvalidComponents));
    assert!(!ins.warnings.iter().any(|w| w.kind == WarningKind::NativeCode));
}

#[test]
fn inspect_mod_enforces_limits_and_never_panics_on_bad_input() {
    let bytes = build_format3(true, false, None, false, false);
    let tight = ReadLimits { file_size: (bytes.len() - 1) as u64, ..ReadLimits::HARD };
    assert!(matches!(inspect_mod(&bytes, &tight), Err(PackageError::TooLarge { .. })));

    let cases: &[&[u8]] = &[b"", b"7z", b"not-a-package", &bytes[..bytes.len() / 2]];
    for case in cases {
        assert!(inspect_mod(case, &ReadLimits::HARD).is_err());
    }
    let mut flipped = bytes.clone();
    flipped[bytes.len() - 1] ^= 0xff;
    assert!(inspect_mod(&flipped, &ReadLimits::HARD).is_err());
}
