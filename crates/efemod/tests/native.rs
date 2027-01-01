//! Format 3 package tests: mixed embedded/external native libraries, manifest/descriptor
//! validation, external-library byte checking, format 1/2 compatibility, and mutation fuzzing.

use std::collections::BTreeMap;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

use efemod::container;
use efemod::native::{
    AbiExports, ExternalLibraryError, HashAlgorithm, LibraryLocation, MAX_NATIVE_DESCRIPTOR_BYTES, MAX_NATIVE_LIB_BYTES,
    NATIVE_DESCRIPTOR_ENTRY, NativeDescriptor, NativeManifest, NativePlatform, PlatformEntry, blake3_hex, validate_library_filename,
    verify_external_library,
};
use efemod::{Manifest, Package, PackageError, ReadLimits, Role, Side, SystemDecl, SystemKind, Version};
use efevm::{ApiType, FieldDesc, FuncType, FunctionBuilder, Interface, ModuleBuilder, Param, Prim, Provide, StructDesc, ValType};

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WIN: &str = "x86_64-pc-windows-msvc";
const LINUX_PATH: &str = "native/x86_64-unknown-linux-gnu/libfastmath.so";
const WIN_FILE: &str = "fastmath.dll";

const LINUX_BYTES: &[u8] = b"\x7fELF-fake-linux-library-for-format3-tests";
const WIN_BYTES: &[u8] = b"MZ-fake-windows-library-for-format3-tests";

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

fn mixed_descriptor(id: &str, version: &str) -> NativeDescriptor {
    let mut desc = NativeDescriptor {
        abi: 1,
        id: id.into(),
        version: version.into(),
        flags: 0,
        layouts: vec![vec3_layout()],
        functions: vec![dot_func()],
        platforms: vec![
            PlatformEntry {
                target: WIN.into(),
                library: LibraryLocation::External { file: WIN_FILE.into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: blake3_hex(WIN_BYTES),
                size: Some(WIN_BYTES.len() as u64),
                abi_exports: AbiExports::default(),
                exports: Vec::new(),
            },
            PlatformEntry {
                target: LINUX.into(),
                library: LibraryLocation::Embedded { path: LINUX_PATH.into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: blake3_hex(LINUX_BYTES),
                size: Some(LINUX_BYTES.len() as u64),
                abi_exports: AbiExports::default(),
                exports: Vec::new(),
            },
        ],
    };
    desc.finalize().expect("valid descriptor");
    desc
}

fn native_manifest_for(desc_bytes: &[u8], required: bool, has_fallback: bool) -> NativeManifest {
    NativeManifest {
        abi: 1,
        required,
        has_fallback,
        descriptor_hash: blake3_hex(desc_bytes),
        platforms: vec![
            NativePlatform {
                target: WIN.into(),
                library: LibraryLocation::External { file: WIN_FILE.into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: blake3_hex(WIN_BYTES),
                size: WIN_BYTES.len() as u64,
            },
            NativePlatform {
                target: LINUX.into(),
                library: LibraryLocation::Embedded { path: LINUX_PATH.into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: blake3_hex(LINUX_BYTES),
                size: LINUX_BYTES.len() as u64,
            },
        ],
    }
}

fn stub_module(wrong_ret: bool, wrong_align: bool) -> Vec<u8> {
    let mut mb = ModuleBuilder::new();
    let res_api = if wrong_ret { ApiType::F64 } else { ApiType::F32 };
    let res_val = if wrong_ret { ValType::F64 } else { ValType::F32 };
    let mut fb = FunctionBuilder::new(2);
    fb.unreachable();
    let f = mb.add_func(FuncType::new([ValType::I64, ValType::I64], [res_val]), fb);
    mb.export_func("efe_provide_dot", f);
    mb.memory(1, Some(1));
    let align = if wrong_align { 8 } else { 4 };
    let size = if wrong_align { 16 } else { 12 };
    mb.interface(Interface {
        structs: vec![StructDesc {
            name: "Vec3".into(),
            size,
            align,
            fields: vec![FieldDesc::new("x", 0, Prim::F32, 1), FieldDesc::new("y", 4, Prim::F32, 1), FieldDesc::new("z", 8, Prim::F32, 1)],
            doc: String::new(),
            owner: String::new(),
            component: None,
            readonly: false,
        }],
        provides: vec![Provide {
            name: "dot".into(),
            func: f,
            doc: "Return the dot product.".into(),
            params: vec![Param::new("a", ApiType::Struct("Vec3".into())), Param::new("b", ApiType::Struct("Vec3".into()))],
            results: vec![Param::new("result", res_api)],
        }],
        events: Vec::new(),
        scratch: Some((0, 64)),
    });
    mb.finish().expect("valid stub").encode()
}

fn mixed_fixture() -> (Manifest, Vec<u8>, Vec<u8>, BTreeMap<String, Vec<u8>>) {
    let desc = mixed_descriptor("fastmath", "1.0.0");
    let desc_bytes = desc.to_json().into_bytes();
    let mut manifest = Manifest::new("fastmath", Version::new(1, 0, 0));
    manifest.permissions.native = true;
    manifest.native = Some(native_manifest_for(&desc_bytes, false, false));
    let mut embedded = BTreeMap::new();
    embedded.insert(LINUX_PATH.into(), LINUX_BYTES.to_vec());
    let module = stub_module(false, false);
    (manifest, module, desc_bytes, embedded)
}

fn man_err(text: &str) -> String {
    match Manifest::from_json(text) {
        Err(PackageError::Manifest(m)) => m,
        other => panic!("expected Manifest error, got {other:?}"),
    }
}

#[test]
fn format3_mixed_embedded_and_external_round_trips_deterministically() {
    let (manifest, module, desc_bytes, embedded) = mixed_fixture();
    assert_eq!(manifest.format_version(), 3);
    assert_eq!(Manifest::from_json(&manifest.to_json()).unwrap(), manifest);

    let mut assets = BTreeMap::new();
    assets.insert("readme.txt".into(), b"hello".to_vec());

    let bytes1 = Package::write_with_native(&manifest, &module, None, &assets, Some((&desc_bytes, &embedded))).unwrap();
    let bytes2 = Package::write_with_native(&manifest, &module, None, &assets, Some((&desc_bytes, &embedded))).unwrap();
    assert_eq!(bytes1, bytes2, "format 3 writer must be deterministic");

    let pkg = Package::read(&bytes1, &ReadLimits::default()).unwrap();
    assert_eq!(pkg.manifest, manifest);
    assert_eq!(pkg.manifest.format_version(), 3);
    assert!(pkg.manifest.permissions.native);
    assert_eq!(pkg.assets, assets);
    assert!(pkg.ignored.is_empty());

    let np = pkg.native.expect("native payload present");
    assert_eq!(np.descriptor_bytes, desc_bytes);
    assert_eq!(np.embedded_bytes(LINUX_PATH), Some(LINUX_BYTES));
    assert_eq!(np.embedded.len(), 1, "external library must not be embedded");
    assert_eq!(np.descriptor.functions.len(), 1);
    assert_eq!(np.descriptor.functions[0].name, "dot");
    assert_eq!(np.platform(LINUX).unwrap().exports.len(), 1);
    assert_eq!(np.platform(WIN).unwrap().exports.len(), 1);
}

#[test]
fn format3_allows_systems_and_native_together() {
    let (mut manifest, module_bytes, desc_bytes, embedded) = mixed_fixture();
    let mut mb = ModuleBuilder::new();
    let mut fb = FunctionBuilder::new(1);
    fb.ret(0);
    let tick = mb.add_func(FuncType::new([ValType::F32], []), fb);
    mb.export_func("tick", tick);
    let module = mb.finish().unwrap().encode();
    let _ = module_bytes;

    manifest.systems.push(SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Server });
    assert_eq!(manifest.format_version(), 3);
    assert!(Side::Server.runs_on(Some(Role::Server)));

    let pkg_bytes = Package::write_with_native(&manifest, &module, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap();
    let pkg = Package::read(&pkg_bytes, &ReadLimits::default()).unwrap();
    assert_eq!(pkg.manifest.systems.len(), 1);
    assert!(pkg.native.is_some());
}

#[test]
fn format3_unknown_top_level_key_ignored_but_nested_keys_are_strict() {
    let (manifest, _, _, _) = mixed_fixture();
    let with_top = manifest.to_json().replace("  \"api_version\": 1,", "  \"api_version\": 1,\n  \"future_note\": \"ignored\",");
    assert_eq!(Manifest::from_json(&with_top).unwrap(), manifest);

    let bad_native_key = manifest.to_json().replace("\"abi\": 1,", "\"abi\": 1, \"extra\": true,");
    assert!(man_err(&bad_native_key).contains("unknown key"), "{bad_native_key}");

    let bad_plat_key = manifest.to_json().replace("\"mode\": \"external\",", "\"mode\": \"external\", \"path\": \"native/x/a.dll\",");
    assert!(man_err(&bad_plat_key).contains("unknown key"), "{bad_plat_key}");

    let bad_emb_key = manifest.to_json().replace("\"mode\": \"embedded\",", "\"mode\": \"embedded\", \"file\": \"libfastmath.so\",");
    assert!(man_err(&bad_emb_key).contains("unknown key"), "{bad_emb_key}");
}

#[test]
fn manifest_rejects_invalid_native_permissions_and_version_combinations() {
    let (manifest, _, _, _) = mixed_fixture();
    let f3_no_perm = manifest.to_json().replace("  \"permissions\": {\n    \"native\": true\n  },\n", "");
    assert!(man_err(&f3_no_perm).starts_with("permissions.native:"));

    let f3_false_perm = manifest.to_json().replace("\"native\": true", "\"native\": false");
    assert!(man_err(&f3_false_perm).starts_with("permissions.native:"));

    let f1_perm = "{\n  \"format\": \"efmod\",\n  \"format_version\": 1,\n  \"id\": \"a\",\n  \"version\": \"1.0.0\",\n  \"permissions\": { \"native\": true }\n}\n";
    assert!(man_err(f1_perm).starts_with("permissions.native:"));

    let f2_perm = "{\n  \"format\": \"efmod\",\n  \"format_version\": 2,\n  \"id\": \"a\",\n  \"version\": \"1.0.0\",\n  \"permissions\": { \"native\": true },\n  \"systems\": [{ \"export\": \"t\", \"kind\": \"frame\", \"side\": \"Server\" }]\n}\n";
    assert!(man_err(f2_perm).starts_with("permissions.native:"));

    let f1_native =
        "{\n  \"format\": \"efmod\",\n  \"format_version\": 1,\n  \"id\": \"a\",\n  \"version\": \"1.0.0\",\n  \"native\": {}\n}\n";
    assert!(man_err(f1_native).starts_with("native:"));

    let mut bad = Manifest::new("a", Version::new(1, 0, 0));
    bad.permissions.native = true;
    assert!(bad.validate().is_err());

    let f3_empty_sys = manifest.to_json().replace("  \"native\":", "  \"systems\": [],\n  \"native\":");
    assert!(man_err(&f3_empty_sys).starts_with("systems:"));
}

#[test]
fn manifest_rejects_bad_filenames_case_collisions_duplicates_abi_and_limits() {
    for bad_name in [
        "",
        ".",
        "..",
        "../a.dll",
        "sub/a.so",
        "sub\\a.so",
        "C:a.dll",
        "/a.so",
        "CON.dll",
        "con .dll",
        "NUL.so",
        "COM1.dylib",
        "CONIN$.dll",
        "CONOUT$.so",
        "a.dll ",
        "a.dll.",
        "a.exe",
        "a.txt",
        ".so",
        "a\0.so",
        "a\u{202e}lld.so",
    ] {
        assert!(validate_library_filename(bad_name).is_err(), "should reject filename {bad_name:?}");
    }
    for ok_name in ["fastmath.dll", "libfastmath.so", "libfastmath.dylib", "FASTMATH.DLL"] {
        assert!(validate_library_filename(ok_name).is_ok(), "should accept filename {ok_name:?}");
    }

    let (base, _, _, _) = mixed_fixture();

    // Case-insensitive duplicate platform target.
    let mut dup_target = base.clone();
    dup_target.native.as_mut().unwrap().platforms[1].target = WIN.to_ascii_uppercase();
    assert!(dup_target.validate().is_err());

    // Case-insensitive external filename collision.
    let mut case_ext = base.clone();
    let plats = &mut case_ext.native.as_mut().unwrap().platforms;
    plats[1].library = LibraryLocation::External { file: "FASTMATH.DLL".into() };
    assert!(case_ext.validate().is_err());

    // Empty platforms.
    let mut empty_plat = base.clone();
    empty_plat.native.as_mut().unwrap().platforms.clear();
    assert!(empty_plat.validate().is_err());

    // Bad ABI.
    let mut bad_abi = base.clone();
    bad_abi.native.as_mut().unwrap().abi = 2;
    assert!(bad_abi.validate().is_err());

    // Size 0 and oversized.
    let mut zero_size = base.clone();
    zero_size.native.as_mut().unwrap().platforms[0].size = 0;
    assert!(zero_size.validate().is_err());

    let mut huge_size = base.clone();
    huge_size.native.as_mut().unwrap().platforms[0].size = MAX_NATIVE_LIB_BYTES + 1;
    assert!(matches!(huge_size.validate(), Err(PackageError::TooLarge { .. })));

    // Bad descriptor hash (uppercase and short).
    let mut bad_dhash = base.clone();
    bad_dhash.native.as_mut().unwrap().descriptor_hash = blake3_hex(b"x").to_ascii_uppercase();
    assert!(bad_dhash.validate().is_err());
    bad_dhash.native.as_mut().unwrap().descriptor_hash = "abcd".into();
    assert!(bad_dhash.validate().is_err());
}

#[test]
fn verify_external_library_names_file_and_both_hashes() {
    let (manifest, _, _, _) = mixed_fixture();
    let native = manifest.native.unwrap();
    let ext = native.platform(WIN).unwrap();
    let emb = native.platform(LINUX).unwrap();

    assert!(verify_external_library(ext, WIN_BYTES).is_ok());

    // Wrong bytes of the same length.
    let mut tampered = WIN_BYTES.to_vec();
    tampered[0] ^= 0xFF;
    let err = verify_external_library(ext, &tampered).unwrap_err();
    let msg = err.to_string();
    assert!(matches!(err, ExternalLibraryError::HashMismatch { .. }), "{err:?}");
    assert!(msg.contains(WIN_FILE) && msg.contains(&ext.hash) && msg.contains(&blake3_hex(&tampered)), "{msg}");

    // Wrong bytes of a different length also report filename and both hashes.
    let other = b"totally-different-bytes";
    let err = verify_external_library(ext, other).unwrap_err();
    let msg = err.to_string();
    assert!(matches!(err, ExternalLibraryError::HashMismatch { .. }), "{err:?}");
    assert!(msg.contains(WIN_FILE) && msg.contains(&ext.hash) && msg.contains(&blake3_hex(other)), "{msg}");

    // Empty bytes.
    let err = verify_external_library(ext, b"").unwrap_err();
    assert!(matches!(err, ExternalLibraryError::BadSize { .. }), "{err:?}");

    // Embedded entry rejected.
    let err = verify_external_library(emb, LINUX_BYTES).unwrap_err();
    assert!(matches!(err, ExternalLibraryError::NotExternal { .. }), "{err:?}");

    // Bad filename rejected.
    let mut bad_ext = ext.clone();
    bad_ext.library = LibraryLocation::External { file: "../evil.dll".into() };
    let err = verify_external_library(&bad_ext, WIN_BYTES).unwrap_err();
    assert!(matches!(err, ExternalLibraryError::BadFileName { .. }), "{err:?}");
}

#[test]
fn package_read_rejects_descriptor_library_and_module_mismatches() {
    let (manifest, module, desc_bytes, embedded) = mixed_fixture();
    let json = manifest.to_json();
    let lim = ReadLimits::default();

    // Missing descriptor.
    let b = container::write(&[("manifest.json", json.as_bytes()), ("module.efvm", &module), (LINUX_PATH, LINUX_BYTES)]);
    assert!(matches!(Package::read(&b, &lim), Err(PackageError::Missing(NATIVE_DESCRIPTOR_ENTRY))));

    // Descriptor hash mismatch.
    let altered = String::from_utf8(desc_bytes.clone()).unwrap().replace("Return the dot product.", "Altered doc.");
    let b = container::write(&[
        ("manifest.json", json.as_bytes()),
        ("module.efvm", &module),
        (NATIVE_DESCRIPTOR_ENTRY, altered.as_bytes()),
        (LINUX_PATH, LINUX_BYTES),
    ]);
    let err = Package::read(&b, &lim).unwrap_err().to_string();
    assert!(err.contains("descriptor_hash") && err.contains(&blake3_hex(&desc_bytes)), "{err}");

    // Descriptor id mismatch.
    let other_desc = mixed_descriptor("other_mod", "1.0.0").to_json().into_bytes();
    let mut m_id = manifest.clone();
    m_id.native.as_mut().unwrap().descriptor_hash = blake3_hex(&other_desc);
    let b = container::write(&[
        ("manifest.json", m_id.to_json().as_bytes()),
        ("module.efvm", &module),
        (NATIVE_DESCRIPTOR_ENTRY, &other_desc),
        (LINUX_PATH, LINUX_BYTES),
    ]);
    assert!(Package::read(&b, &lim).unwrap_err().to_string().contains("id mismatch"));

    // Missing embedded library.
    let b = container::write(&[("manifest.json", json.as_bytes()), ("module.efvm", &module), (NATIVE_DESCRIPTOR_ENTRY, &desc_bytes)]);
    assert!(Package::read(&b, &lim).unwrap_err().to_string().contains("missing embedded"));

    // Tampered embedded library reports path and both hashes.
    let mut bad_lib = LINUX_BYTES.to_vec();
    bad_lib[0] ^= 1;
    let b = container::write(&[
        ("manifest.json", json.as_bytes()),
        ("module.efvm", &module),
        (NATIVE_DESCRIPTOR_ENTRY, &desc_bytes),
        (LINUX_PATH, &bad_lib),
    ]);
    let err = Package::read(&b, &lim).unwrap_err().to_string();
    assert!(err.contains(LINUX_PATH) && err.contains(&blake3_hex(LINUX_BYTES)) && err.contains(&blake3_hex(&bad_lib)), "{err}");

    // Undeclared extra entry under native/.
    let b = container::write(&[
        ("manifest.json", json.as_bytes()),
        ("module.efvm", &module),
        (NATIVE_DESCRIPTOR_ENTRY, &desc_bytes),
        (LINUX_PATH, LINUX_BYTES),
        ("native/evil.so", b"sneaky"),
    ]);
    assert!(Package::read(&b, &lim).unwrap_err().to_string().contains("undeclared native entry"));

    // Module interface signature and layout mismatches.
    let bad_ret_bytes =
        Package::write_with_native(&manifest, &stub_module(true, false), None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap();
    assert!(Package::read(&bad_ret_bytes, &lim).unwrap_err().to_string().contains("signature does not match"));

    let bad_align_bytes =
        Package::write_with_native(&manifest, &stub_module(false, true), None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap();
    assert!(Package::read(&bad_align_bytes, &lim).unwrap_err().to_string().contains("struct layout"));
}

#[test]
#[cfg_attr(miri, ignore = "compresses 256 KiB, very slow when interpreted")]
fn package_read_rejects_an_oversized_descriptor() {
    let (manifest, module, _, _) = mixed_fixture();
    let json = manifest.to_json();
    let lim = ReadLimits::default();
    let big_desc = vec![b' '; MAX_NATIVE_DESCRIPTOR_BYTES as usize + 1];
    let b = container::write(&[
        ("manifest.json", json.as_bytes()),
        ("module.efvm", &module),
        (NATIVE_DESCRIPTOR_ENTRY, &big_desc),
        (LINUX_PATH, LINUX_BYTES),
    ]);
    assert!(matches!(Package::read(&b, &lim), Err(PackageError::TooLarge { .. })));
}

#[test]
fn mutated_format3_packages_never_panic() {
    let (manifest, module, desc_bytes, embedded) = mixed_fixture();
    let valid = Package::write_with_native(&manifest, &module, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap();
    let lim = ReadLimits::default();

    // Every truncation length.
    // Miri interprets every read and write of a package, which takes minutes: a few cases there.
    for len in (0..valid.len()).step_by(if cfg!(miri) { 97 } else { 1 }) {
        let _ = Package::read(&valid[..len], &lim);
    }

    // Deterministic pseudo-random byte mutations across the whole archive and manifest/descriptor JSON.
    let mut seed: u64 = 0xD2_F0_43_A7_19_88_33_11;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for _ in 0..if cfg!(miri) { 20 } else { 250 } {
        let mut buf = valid.clone();
        let flips = 1 + (next() as usize % 6);
        for _ in 0..flips {
            let idx = next() as usize % buf.len();
            buf[idx] ^= (next() as u8) | 1;
        }
        let _ = Package::read(&buf, &lim);
    }

    // Mutate inside manifest.json and native/descriptor.json inside valid containers.
    let mjson = manifest.to_json().into_bytes();
    for _ in 0..if cfg!(miri) { 4 } else { 120 } {
        let mut mj = mjson.clone();
        let idx = next() as usize % mj.len();
        mj[idx] = (next() as u8).max(1);
        let mut dj = desc_bytes.clone();
        let didx = next() as usize % dj.len();
        dj[didx] = (next() as u8).max(1);
        let b = container::write(&[
            ("manifest.json", &mj),
            ("module.efvm", &module),
            (NATIVE_DESCRIPTOR_ENTRY, &dj),
            (LINUX_PATH, LINUX_BYTES),
        ]);
        let _ = Package::read(&b, &lim);
    }
}

#[test]
fn fallback_module_must_match_descriptor_exactly() {
    let (mut manifest, valid_module, desc_bytes, embedded) = mixed_fixture();
    manifest.native.as_mut().unwrap().has_fallback = true;
    let lim = ReadLimits::default();

    // Valid fallback passes Package::read.
    let ok = Package::write_with_native(&manifest, &valid_module, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap();
    let pkg = Package::read(&ok, &lim).expect("exact fallback matches");
    assert!(pkg.manifest.native.as_ref().unwrap().has_fallback);

    // Module with no section 13 interface fails.
    let mut mb = ModuleBuilder::new();
    let mut fb = FunctionBuilder::new(0);
    fb.ret(0);
    let f = mb.add_func(FuncType::new([], []), fb);
    mb.export_func("noop", f);
    let no_iface = mb.finish().unwrap().encode();
    let bytes = Package::write_with_native(&manifest, &no_iface, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap();
    assert!(Package::read(&bytes, &lim).unwrap_err().to_string().contains("missing its section 13 interface"));

    // Missing export (empty interface) fails.
    let mut mb = ModuleBuilder::new();
    mb.interface(Interface::default());
    let empty_iface = mb.finish().unwrap().encode();
    let bytes = Package::write_with_native(&manifest, &empty_iface, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap();
    assert!(Package::read(&bytes, &lim).unwrap_err().to_string().contains("missing struct layout `Vec3`"));

    // Wrong param name fails.
    let build_with = |param_name: &str, result_name: &str, extra_fn: bool, extra_struct: bool| -> Vec<u8> {
        let mut mb = ModuleBuilder::new();
        let mut fb = FunctionBuilder::new(2);
        fb.unreachable();
        let f = mb.add_func(FuncType::new([ValType::I64, ValType::I64], [ValType::F32]), fb);
        mb.export_func("efe_provide_dot", f);
        let mut structs = vec![StructDesc {
            name: "Vec3".into(),
            size: 12,
            align: 4,
            fields: vec![FieldDesc::new("x", 0, Prim::F32, 1), FieldDesc::new("y", 4, Prim::F32, 1), FieldDesc::new("z", 8, Prim::F32, 1)],
            doc: String::new(),
            owner: String::new(),
            component: None,
            readonly: false,
        }];
        if extra_struct {
            structs.push(StructDesc {
                name: "Extra".into(),
                size: 4,
                align: 4,
                fields: vec![FieldDesc::new("v", 0, Prim::I32, 1)],
                doc: String::new(),
                owner: String::new(),
                component: None,
                readonly: false,
            });
        }
        let mut provides = vec![Provide {
            name: "dot".into(),
            func: f,
            doc: "Return the dot product.".into(),
            params: vec![Param::new(param_name, ApiType::Struct("Vec3".into())), Param::new("b", ApiType::Struct("Vec3".into()))],
            results: vec![Param::new(result_name, ApiType::F32)],
        }];
        if extra_fn {
            let mut efb = FunctionBuilder::new(0);
            efb.unreachable();
            let ef = mb.add_func(FuncType::new([], []), efb);
            mb.export_func("efe_provide_extra", ef);
            provides.push(Provide { name: "extra".into(), func: ef, doc: "Extra function.".into(), params: vec![], results: vec![] });
        }
        mb.memory(1, Some(1));
        mb.interface(Interface { structs, provides, events: Vec::new(), scratch: Some((0, 64)) });
        mb.finish().unwrap().encode()
    };

    for (mod_bytes, needle) in [
        (build_with("lhs", "result", false, false), "name mismatch"),
        (build_with("a", "out", false, false), "name mismatch"),
        (build_with("a", "result", true, false), "unexpected function `extra`"),
        (build_with("a", "result", false, true), "unexpected struct layout `Extra`"),
        (stub_module(true, false), "type mismatch"),
        (stub_module(false, true), "fallback struct layout `Vec3`"),
    ] {
        let bytes = Package::write_with_native(&manifest, &mod_bytes, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap();
        let err = Package::read(&bytes, &lim).unwrap_err().to_string();
        assert!(err.contains(needle), "expected `{needle}` in `{err}`");
    }
}
