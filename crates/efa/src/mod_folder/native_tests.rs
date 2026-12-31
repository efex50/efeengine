//! Tests for `[native]` in `mod.toml`, native descriptor resolution, and EFVM stub generation.

use efemod::native::efe_native_abi;
use efemod::native::{blake3_hex, AbiExports, HashAlgorithm, LibraryLocation, NativeDescriptor, PlatformEntry};
use efevm::{CallError, Imports, Instance, Limits, Trap};

use crate::asm::MemSource;
use crate::mod_folder::{build_mod, read_mod_toml, BuildLimits};

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WIN: &str = "x86_64-pc-windows-msvc";
const LINUX_PATH: &str = "native/x86_64-unknown-linux-gnu/libfastmath.so";
const WIN_FILE: &str = "fastmath.dll";
const LINUX_BYTES: &[u8] = b"\x7fELF-native-stub-test-linux";
const WIN_BYTES: &[u8] = b"MZ-native-stub-test-win";

fn sample_descriptor(include_win_size: bool) -> String {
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
    let mut desc = NativeDescriptor {
        abi: 1,
        id: "fastmath".into(),
        version: "1.0.0".into(),
        flags: 0,
        layouts: vec![lay],
        functions: vec![efe_native_abi::types::FunctionDesc {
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
        }],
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
                size: include_win_size.then_some(WIN_BYTES.len() as u64),
                abi_exports: AbiExports::default(),
                exports: Vec::new(),
            },
        ],
    };
    desc.finalize().unwrap();
    desc.to_json()
}

fn stub_toml() -> &'static str {
    r#"[mod]
id = "fastmath"
version = "1.0.0"

[permissions]
native = true

[native]
descriptor = "fastmath.efnative.json"
required = false
"#
}

#[test]
fn rejects_invalid_native_mod_toml() {
    // Missing explicit [permissions] native = true.
    let no_perm = "[mod]\nid = \"fastmath\"\nversion = \"1.0.0\"\n[native]\ndescriptor = \"d.efnative.json\"\n";
    assert!(read_mod_toml(no_perm).unwrap_err().contains("native = true"));

    // Permission without [native] table.
    let perm_only = "[mod]\nid = \"fastmath\"\nversion = \"1.0.0\"\n[permissions]\nnative = true\n";
    assert!(read_mod_toml(perm_only).unwrap_err().contains("[native]"));

    // Unknown key in [native].
    let bad_key = format!("{}\nfoo = 1\n", stub_toml());
    assert!(read_mod_toml(&bad_key).unwrap_err().contains("unknown key `foo`"));

    // Unknown key in [[native.library]].
    let bad_lib_key = format!("{}\n[[native.library]]\ntarget = \"{LINUX}\"\nfile = \"a.so\"\nblake3 = \"abc\"\n", stub_toml());
    assert!(read_mod_toml(&bad_lib_key).unwrap_err().contains("unknown key `blake3`"));

    // Duplicate [[native.library]] target (case-insensitive).
    let dup_target = format!(
        "{}\n[[native.library]]\ntarget = \"{LINUX}\"\nfile = \"a.so\"\n[[native.library]]\ntarget = \"{}\"\nfile = \"b.so\"\n",
        stub_toml(),
        LINUX.to_ascii_uppercase()
    );
    assert!(read_mod_toml(&dup_target).unwrap_err().contains("duplicate target"));

    // [native] fallback combined with explicit [build] entry.
    let both = format!("{}\nfallback = \"src/fb.efa\"\n[build]\nentry = \"src/main.efa\"\n", stub_toml());
    assert!(read_mod_toml(&both).unwrap_err().contains("fallback"));
}

#[test]
fn builds_native_stub_with_mixed_embedded_and_external_libraries() {
    let desc = sample_descriptor(true);
    let src = MemSource::new().with("mod.toml", stub_toml()).with("fastmath.efnative.json", &desc).with_bytes(LINUX_PATH, LINUX_BYTES);

    let built = build_mod(&src, None, &[], &BuildLimits::default()).expect("build stub native mod");
    assert_eq!(built.manifest.format_version(), 3);
    assert!(built.manifest.permissions.native);
    let nm = built.manifest.native.as_ref().unwrap();
    assert!(!nm.required);
    assert!(!nm.has_fallback);
    assert_eq!(nm.platforms.len(), 2);

    let bn = built.native.as_ref().unwrap();
    assert_eq!(bn.embedded.len(), 1);
    assert_eq!(bn.embedded.get(LINUX_PATH).map(Vec::as_slice), Some(LINUX_BYTES));

    // Execute the generated stub function: it must trap deterministically with Trap::Unreachable.
    let imports: Imports<()> = Imports::new();
    let mut inst = Instance::new(&built.module, &imports, Limits::default()).unwrap();
    let err = inst.call("efe_provide_dot", &[0, 0], &mut (), 1000).unwrap_err();
    assert!(matches!(err, CallError::Trap { trap: Trap::Unreachable, .. }), "{err:?}");
}

#[test]
fn builds_native_mod_with_external_present_and_rejects_bad_hash_or_missing_size() {
    // External absent and size omitted fails cleanly.
    let desc_no_size = sample_descriptor(false);
    let src =
        MemSource::new().with("mod.toml", stub_toml()).with("fastmath.efnative.json", &desc_no_size).with_bytes(LINUX_PATH, LINUX_BYTES);
    let err = build_mod(&src, None, &[], &BuildLimits::default()).unwrap_err();
    assert!(err.contains(WIN_FILE) && err.contains("size"), "{err}");

    // External present with wrong hash fails naming the file and both hashes.
    let src_bad = MemSource::new()
        .with("mod.toml", stub_toml())
        .with("fastmath.efnative.json", &desc_no_size)
        .with_bytes(LINUX_PATH, LINUX_BYTES)
        .with_bytes(WIN_FILE, b"wrong-win-bytes");
    let err = build_mod(&src_bad, None, &[], &BuildLimits::default()).unwrap_err();
    assert!(err.contains(WIN_FILE) && err.contains(&blake3_hex(WIN_BYTES)) && err.contains(&blake3_hex(b"wrong-win-bytes")), "{err}");

    // External present with matching bytes passes without embedding it.
    let src_ok = MemSource::new()
        .with("mod.toml", stub_toml())
        .with("fastmath.efnative.json", &desc_no_size)
        .with_bytes(LINUX_PATH, LINUX_BYTES)
        .with_bytes(WIN_FILE, WIN_BYTES);
    let built = build_mod(&src_ok, None, &[], &BuildLimits::default()).unwrap();
    assert_eq!(built.native.unwrap().embedded.len(), 1);
}

#[test]
fn builds_native_mod_with_efa_fallback_and_rejects_path_traversal() {
    let desc = sample_descriptor(true);
    let toml = format!("{}\nfallback = \"src/fallback.efa\"\n", stub_toml());
    let fallback_efa = r#"
export fn dot(a: i64, b: i64) -> f32 {
    ret 0.0
}
"#;
    let src = MemSource::new()
        .with("mod.toml", &toml)
        .with("fastmath.efnative.json", &desc)
        .with("src/fallback.efa", fallback_efa)
        .with_bytes(LINUX_PATH, LINUX_BYTES);

    let built = build_mod(&src, None, &[], &BuildLimits::default()).unwrap();
    assert!(built.manifest.native.unwrap().has_fallback);
    let imports: Imports<()> = Imports::new();
    let mut inst = Instance::new(&built.module, &imports, Limits::default()).unwrap();
    assert_eq!(inst.call("dot", &[0, 0], &mut (), 1000).unwrap(), vec![0u64]);

    let evil_toml = stub_toml().replace("fastmath.efnative.json", "../evil.efnative.json");
    let src_evil = MemSource::new().with("mod.toml", &evil_toml);
    assert!(build_mod(&src_evil, None, &[], &BuildLimits::default()).unwrap_err().contains("must stay inside"));
}

#[cfg(feature = "buke")]
#[test]
fn builds_native_mod_with_buke_glue_and_server_system() {
    let desc = sample_descriptor(true);
    let toml = format!("{}\n[build]\nentry = \"src/glue.buke\"\n", stub_toml());
    let glue = "@server_system\nfunc tick(dt: float):\n    pass\n";
    let src = MemSource::new()
        .with("mod.toml", &toml)
        .with("fastmath.efnative.json", &desc)
        .with("src/glue.buke", glue)
        .with_bytes(LINUX_PATH, LINUX_BYTES);

    let built = build_mod(&src, None, &[], &BuildLimits::default()).unwrap();
    assert_eq!(built.manifest.format_version(), 3);
    assert_eq!(built.manifest.systems.len(), 1);
    assert_eq!(built.manifest.systems[0].export, "tick");
    assert!(built.roots.is_some());
    assert!(!built.manifest.native.unwrap().has_fallback);
}
