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
scratch 64

export struct Vec3 {
    x: f32
    y: f32
    z: f32
}

provide dot(a: &Vec3, b: &Vec3) -> (result: f32) = dot_impl, "Return the dot product."

export fn dot_impl(a: i64, b: i64) -> f32 {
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
    assert_eq!(inst.call("dot_impl", &[0, 0], &mut (), 1000).unwrap(), vec![0u64]);

    let evil_toml = stub_toml().replace("fastmath.efnative.json", "../evil.efnative.json");
    let src_evil = MemSource::new().with("mod.toml", &evil_toml);
    assert!(build_mod(&src_evil, None, &[], &BuildLimits::default()).unwrap_err().contains("must stay inside"));
}

#[cfg(feature = "wasm")]
mod wasm_fallback_tests {
    use super::*;

    fn push_leb(out: &mut Vec<u8>, mut v: u32) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn section(id: u8, body: &[u8], out: &mut Vec<u8>) {
        out.push(id);
        push_leb(out, body.len() as u32);
        out.extend_from_slice(body);
    }

    fn name_bytes(s: &str, out: &mut Vec<u8>) {
        push_leb(out, s.len() as u32);
        out.extend_from_slice(s.as_bytes());
    }

    fn custom_provide_section(fn_name: &str, export: &str, params: &[(&str, u8, Option<&str>)], results: &[(&str, u8)]) -> Vec<u8> {
        let mut rec = Vec::new();
        name_bytes(fn_name, &mut rec);
        name_bytes(export, &mut rec);
        name_bytes("doc", &mut rec);
        push_leb(&mut rec, params.len() as u32);
        for (pn, code, st) in params {
            name_bytes(pn, &mut rec);
            rec.push(*code);
            if let Some(sn) = st {
                name_bytes(sn, &mut rec);
            }
        }
        push_leb(&mut rec, results.len() as u32);
        for (rn, code) in results {
            name_bytes(rn, &mut rec);
            rec.push(*code);
        }
        let mut payload = vec![0u8]; // kind 0 = func
        push_leb(&mut payload, rec.len() as u32);
        payload.extend_from_slice(&rec);
        payload
    }

    fn custom_scratch_section(size: u32) -> Vec<u8> {
        let mut body = Vec::new();
        push_leb(&mut body, size);
        let mut payload = vec![2u8]; // kind 2 = scratch
        push_leb(&mut payload, body.len() as u32);
        payload.extend_from_slice(&body);
        payload
    }

    /// Minimal wasm module: memory(1), immutable i32 global `efe_scratch = 64`,
    /// `efe_provide_dot(i32, i32) -> f32` computing `a.x * b.x + a.y * b.y + a.z * b.z`,
    /// and optional extra custom section `efe.provide`.
    fn dot_wasm(dot_result_ty: u8, provide_sec: Option<&[u8]>) -> Vec<u8> {
        let mut w = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
        // Type section: 1 type (i32, i32) -> dot_result_ty
        section(1, &[1, 0x60, 2, 0x7f, 0x7f, 1, dot_result_ty], &mut w);
        // Function section: 1 func of type 0
        section(3, &[1, 0], &mut w);
        // Memory section: 1 memory, min 1 page
        section(5, &[1, 0x00, 1], &mut w);
        // Global section: 1 immutable i32 global = 64
        section(6, &[1, 0x7f, 0x00, 0x41, 0xc0, 0x00, 0x0b], &mut w);
        // Export section: memory, efe_scratch, efe_provide_dot
        let mut exp = vec![3];
        name_bytes("memory", &mut exp);
        exp.extend_from_slice(&[0x02, 0]);
        name_bytes("efe_scratch", &mut exp);
        exp.extend_from_slice(&[0x03, 0]);
        name_bytes("efe_provide_dot", &mut exp);
        exp.extend_from_slice(&[0x00, 0]);
        section(7, &exp, &mut w);
        // Code section
        let body: Vec<u8> = if dot_result_ty == 0x7d {
            // f32: return a.x * b.x + a.y * b.y + a.z * b.z
            vec![
                0x00, // 0 locals
                0x20, 0x00, 0x2a, 0x02, 0x00, 0x20, 0x01, 0x2a, 0x02, 0x00, 0x94, 0x20, 0x00, 0x2a, 0x02, 0x04, 0x20, 0x01, 0x2a, 0x02,
                0x04, 0x94, 0x92, 0x20, 0x00, 0x2a, 0x02, 0x08, 0x20, 0x01, 0x2a, 0x02, 0x08, 0x94, 0x92, 0x0b,
            ]
        } else {
            // i32 dummy
            vec![0x00, 0x41, 0x00, 0x0b]
        };
        let mut code = vec![1];
        push_leb(&mut code, body.len() as u32);
        code.extend_from_slice(&body);
        section(10, &code, &mut w);
        if let Some(ps) = provide_sec {
            let mut cust = Vec::new();
            name_bytes("efe.provide", &mut cust);
            cust.extend_from_slice(ps);
            section(0, &cust, &mut w);
        }
        w
    }

    #[test]
    fn builds_wasm_fallback_from_descriptor_and_rejects_mismatches() {
        let desc = sample_descriptor(true);
        let wasm_ok = dot_wasm(0x7d, None);

        // Missing [build] scratch when descriptor uses &Vec3 fails clearly.
        let toml_no_scratch = format!("{}\nfallback = \"fastmath.wasm\"\n", stub_toml());
        let src_no_scratch = MemSource::new()
            .with("mod.toml", &toml_no_scratch)
            .with("fastmath.efnative.json", &desc)
            .with_bytes("fastmath.wasm", &wasm_ok)
            .with_bytes(LINUX_PATH, LINUX_BYTES);
        let err = build_mod(&src_no_scratch, None, &[], &BuildLimits::default()).unwrap_err();
        assert!(err.contains("scratch"), "{err}");

        // Valid descriptor-derived wasm fallback (no --api needed for mod-defined Vec3).
        let toml_ok = format!("{}\nfallback = \"fastmath.wasm\"\n[build]\nscratch = 64\n", stub_toml());
        let src_ok = MemSource::new()
            .with("mod.toml", &toml_ok)
            .with("fastmath.efnative.json", &desc)
            .with_bytes("fastmath.wasm", &wasm_ok)
            .with_bytes(LINUX_PATH, LINUX_BYTES);
        let built = build_mod(&src_ok, None, &[], &BuildLimits::default()).expect("valid wasm fallback");
        assert!(built.manifest.native.as_ref().unwrap().has_fallback);
        assert!(built.module.data().interface.as_ref().unwrap().provide("dot").is_some());

        // Wrong wasm export signature (i32 result instead of f32) fails clearly.
        let wasm_bad_ret = dot_wasm(0x7f, None);
        let src_bad_ret = MemSource::new()
            .with("mod.toml", &toml_ok)
            .with("fastmath.efnative.json", &desc)
            .with_bytes("fastmath.wasm", &wasm_bad_ret)
            .with_bytes(LINUX_PATH, LINUX_BYTES);
        let err = build_mod(&src_bad_ret, None, &[], &BuildLimits::default()).unwrap_err();
        assert!(err.contains("dot") && err.contains("efe_provide_dot"), "{err}");

        // efe.provide with wrong export name fails exact descriptor match.
        let mut ps_wrong_name =
            custom_provide_section("dot_other", "efe_provide_dot", &[("a", 8, Some("Vec3")), ("b", 8, Some("Vec3"))], &[("result", 2)]);
        ps_wrong_name.extend_from_slice(&custom_scratch_section(64));
        let wasm_wrong_name = dot_wasm(0x7d, Some(&ps_wrong_name));
        let src_wrong_name = MemSource::new()
            .with("mod.toml", &toml_no_scratch)
            .with("fastmath.efnative.json", &desc)
            .with_bytes("fastmath.wasm", &wasm_wrong_name)
            .with_bytes(LINUX_PATH, LINUX_BYTES);
        let err = build_mod(&src_wrong_name, None, &[], &BuildLimits::default()).unwrap_err();
        assert!(err.contains("missing export `dot`"), "{err}");

        // efe.provide with wrong param name fails exact descriptor match.
        let mut ps_wrong_param =
            custom_provide_section("dot", "efe_provide_dot", &[("lhs", 8, Some("Vec3")), ("b", 8, Some("Vec3"))], &[("result", 2)]);
        ps_wrong_param.extend_from_slice(&custom_scratch_section(64));
        let wasm_wrong_param = dot_wasm(0x7d, Some(&ps_wrong_param));
        let src_wrong_param = MemSource::new()
            .with("mod.toml", &toml_no_scratch)
            .with("fastmath.efnative.json", &desc)
            .with_bytes("fastmath.wasm", &wasm_wrong_param)
            .with_bytes(LINUX_PATH, LINUX_BYTES);
        let err = build_mod(&src_wrong_param, None, &[], &BuildLimits::default()).unwrap_err();
        assert!(err.contains("name mismatch"), "{err}");

        // Descriptor struct disagreeing with caller ApiIndex fails clearly.
        let mut bad_api = efevm::api::ApiIndex::default();
        bad_api.types.push(efevm::api::StructDesc {
            name: "Vec3".into(),
            size: 16,
            align: 4,
            fields: Vec::new(),
            doc: String::new(),
            owner: "game".into(),
            component: None,
            readonly: false,
        });
        let err = build_mod(&src_ok, Some(&bad_api), &[], &BuildLimits::default()).unwrap_err();
        assert!(err.contains("Vec3") && err.contains("disagrees"), "{err}");
    }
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
