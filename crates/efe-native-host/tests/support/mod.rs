//! Shared test helpers for `efe-native-host` integration tests.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use efe_native_abi::types::{
    ApiType as NApi, FieldDesc as NField, FunctionDesc, LayoutDesc, ParamDesc, Prim as NPrim, compute_layout_hash, compute_signature_hash,
};
use efe_native_abi::{AbiExports, HashAlgorithm, LibraryLocation, NativeDescriptor, PlatformEntry, PlatformExport};
use efeengine_core::efemod::native::{NativeManifest, NativePlatform, blake3_hex};
use efeengine_core::efemod::{Manifest, Package, ReadLimits, Version, inspect_mod};
use efeengine_core::efevm::{
    ApiType as VApi, FieldDesc as VField, FunctionBuilder, Interface, ModuleBuilder, Param, Prim as VPrim, Provide, StructDesc,
};
use efeengine_core::mods::{ApprovedProviderRequest, BoundConsent, ConsentDecision, Grant, NativeMode, approve_mod};
use efeengine_core::prelude::{Engine, EngineConfig};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn unique_temp_dir(label: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("efe-d4-{label}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

pub fn host_target_str() -> &'static str {
    efe_native_host::host_target().expect("tests run on a supported desktop host")
}

pub fn headless() -> Engine {
    Engine::with_config(EngineConfig::headless()).expect("create headless engine")
}

pub fn find_cc() -> Option<&'static str> {
    for candidate in ["cc", "gcc", "clang"] {
        if let Ok(out) = Command::new(candidate).arg("--version").output()
            && out.status.success()
        {
            return Some(candidate);
        }
    }
    eprintln!("SKIPPED: no C compiler (cc/gcc/clang) found in PATH; C fixture tests did not run");
    None
}

pub fn compile_c_lib(cc: &str, src: &Path, out: &Path, defines: &[(&str, String)]) {
    let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("../efe-native/include");
    let mut cmd = Command::new(cc);
    cmd.args(["-std=c11", "-Wall", "-Wextra", "-shared", "-fPIC"]);
    cmd.arg(format!("-I{}", include.display()));
    for (k, v) in defines {
        cmd.arg(format!("-D{k}={v}"));
    }
    cmd.arg(src).arg("-o").arg(out);
    let output = cmd.output().expect("run C compiler");
    assert!(
        output.status.success(),
        "C compile failed ({}):\nstdout: {}\nstderr: {}",
        src.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn build_rust_cdylib(crate_name: &str, lib_rs: &str) -> Vec<u8> {
    let work = unique_temp_dir(&format!("rust-{crate_name}"));
    let efe_native_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../efe-native");
    let cargo_toml = format!(
        "[package]\nname = \"{crate_name}\"\nversion = \"1.0.0\"\nedition = \"2024\"\npublish = false\n\n\
         [lib]\npath = \"src/lib.rs\"\ncrate-type = [\"cdylib\"]\n\n\
         [dependencies]\nefe-native = {{ path = \"{}\" }}\n\n\
         [profile.dev]\npanic = \"unwind\"\n\n\
         [workspace]\n",
        efe_native_dir.display()
    );
    std::fs::create_dir_all(work.join("src")).expect("create src dir");
    std::fs::write(work.join("Cargo.toml"), cargo_toml).expect("write Cargo.toml");
    std::fs::write(work.join("src/lib.rs"), lib_rs).expect("write src/lib.rs");

    let target_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/efe-native-host-fixtures");
    let output = Command::new("cargo")
        .args(["build", "--offline", "-j", "2", "--lib", "--manifest-path"])
        .arg(work.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .output()
        .expect("run cargo build for fixture cdylib");
    assert!(
        output.status.success(),
        "cargo build failed for {crate_name}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let lib_file = if cfg!(target_os = "macos") {
        format!("lib{crate_name}.dylib")
    } else if cfg!(target_os = "windows") {
        format!("{crate_name}.dll")
    } else {
        format!("lib{crate_name}.so")
    };
    let bytes = std::fs::read(target_dir.join("debug").join(lib_file)).expect("read compiled fixture cdylib");
    let _ = std::fs::remove_dir_all(&work);
    bytes
}

fn to_vm_prim(p: NPrim) -> VPrim {
    match p {
        NPrim::U8 => VPrim::U8,
        NPrim::I8 => VPrim::I8,
        NPrim::U16 => VPrim::U16,
        NPrim::I16 => VPrim::I16,
        NPrim::U32 => VPrim::U32,
        NPrim::I32 => VPrim::I32,
        NPrim::U64 => VPrim::U64,
        NPrim::I64 => VPrim::I64,
        NPrim::F32 => VPrim::F32,
        NPrim::F64 => VPrim::F64,
        NPrim::Bool => VPrim::Bool,
        NPrim::Entity => VPrim::Entity,
    }
}

fn to_vm_api(ty: &NApi) -> VApi {
    match ty {
        NApi::I32 => VApi::I32,
        NApi::I64 => VApi::I64,
        NApi::F32 => VApi::F32,
        NApi::F64 => VApi::F64,
        NApi::Bool => VApi::Bool,
        NApi::Entity => VApi::Entity,
        NApi::Str => VApi::Str,
        NApi::Bytes => VApi::Bytes,
        NApi::Struct(name) => VApi::Struct(name.clone()),
    }
}

pub fn make_vec3_layout() -> LayoutDesc {
    let mut lay = LayoutDesc {
        name: "Point3".into(),
        size: 12,
        align: 4,
        fields: vec![
            NField { name: "x".into(), offset: 0, ty: NPrim::F32, count: 1 },
            NField { name: "y".into(), offset: 4, ty: NPrim::F32, count: 1 },
            NField { name: "z".into(), offset: 8, ty: NPrim::F32, count: 1 },
        ],
        layout_hash: 0,
    };
    lay.layout_hash = compute_layout_hash(&lay);
    lay
}

pub fn make_fn(id: u32, name: &str, doc: &str, params: Vec<ParamDesc>, results: Vec<ParamDesc>, layouts: &[LayoutDesc]) -> FunctionDesc {
    let mut f = FunctionDesc { id, name: name.into(), doc: doc.into(), params, results, flags: 0, signature_hash: 0 };
    f.signature_hash = compute_signature_hash(&f, layouts).expect("compute signature hash");
    f
}

pub fn make_descriptor(
    id: &str,
    version: &str,
    flags: u32,
    layouts: Vec<LayoutDesc>,
    functions: Vec<FunctionDesc>,
    location: LibraryLocation,
    lib_bytes: &[u8],
    target: &str,
) -> NativeDescriptor {
    let exports = functions.iter().map(|f| PlatformExport { id: f.id, name: f.name.clone(), signature_hash: f.signature_hash }).collect();
    let mut desc = NativeDescriptor {
        abi: 1,
        id: id.into(),
        version: version.into(),
        flags,
        layouts,
        functions,
        platforms: vec![PlatformEntry {
            target: target.into(),
            library: location,
            hash_algorithm: HashAlgorithm::Blake3,
            hash: blake3_hex(lib_bytes),
            size: Some(lib_bytes.len() as u64),
            abi_exports: AbiExports::default(),
            exports,
        }],
    };
    desc.finalize().expect("finalize descriptor");
    desc
}

pub fn build_stub_module(desc: &NativeDescriptor) -> Vec<u8> {
    let mut mb = ModuleBuilder::new();
    let structs: Vec<StructDesc> = desc
        .layouts
        .iter()
        .map(|l| StructDesc {
            name: l.name.clone(),
            size: l.size,
            align: l.align,
            fields: l
                .fields
                .iter()
                .map(|f| VField { name: f.name.clone(), offset: f.offset, ty: to_vm_prim(f.ty), count: f.count, doc: String::new() })
                .collect(),
            doc: String::new(),
            owner: String::new(),
            component: None,
            readonly: false,
        })
        .collect();
    let mut provides = Vec::new();
    for f in &desc.functions {
        let params: Vec<Param> = f.params.iter().map(|p| Param::new(p.name.clone(), to_vm_api(&p.ty))).collect();
        let results: Vec<Param> = f.results.iter().map(|r| Param::new(r.name.clone(), to_vm_api(&r.ty))).collect();
        let dummy = Provide { name: f.name.clone(), func: 0, doc: f.doc.clone(), params, results };
        let sig = dummy.func_type();
        let mut fb = FunctionBuilder::new(sig.params.len() as u16);
        fb.unreachable();
        let idx = mb.add_func(sig, fb);
        provides.push(Provide { func: idx, ..dummy });
    }
    mb.memory(1, Some(1));
    mb.interface(Interface { structs, provides, events: Vec::new(), scratch: Some((0, 4096)) });
    mb.finish().expect("finish stub").encode()
}

pub fn pack_native_mod(desc: &NativeDescriptor, lib_bytes: &[u8]) -> Vec<u8> {
    let module_bytes = build_stub_module(desc);
    pack_native_mod_with_module(desc, lib_bytes, &module_bytes)
}

pub fn pack_native_mod_with_module(desc: &NativeDescriptor, lib_bytes: &[u8], module_bytes: &[u8]) -> Vec<u8> {
    let desc_bytes = desc.to_json().into_bytes();
    let plat = &desc.platforms[0];
    let mut manifest = Manifest::new(&desc.id, desc.version.parse::<Version>().expect("parse version"));
    manifest.permissions.native = true;
    manifest.native = Some(NativeManifest {
        abi: 1,
        required: true,
        has_fallback: false,
        descriptor_hash: blake3_hex(&desc_bytes),
        platforms: vec![NativePlatform {
            target: plat.target.clone(),
            library: plat.library.clone(),
            hash_algorithm: plat.hash_algorithm,
            hash: plat.hash.clone(),
            size: lib_bytes.len() as u64,
        }],
    });
    let mut embedded = BTreeMap::new();
    if let LibraryLocation::Embedded { path } = &plat.library {
        embedded.insert(path.clone(), lib_bytes.to_vec());
    }
    Package::write_with_native(&manifest, module_bytes, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).expect("write format 3 pkg")
}

pub fn approve_for(engine: &Engine, pkg_bytes: &[u8], target: &str, grant: Grant) -> BoundConsent {
    let ins = inspect_mod(pkg_bytes, &ReadLimits::HARD).expect("inspect mod");
    approve_mod(
        &ins,
        ConsentDecision {
            game_id: engine.scripting().registry().game().to_string(),
            grant,
            native_mode: NativeMode::InProcess,
            native_target: Some(target.into()),
            dependencies: Vec::new(),
            user_provided: false,
        },
    )
    .expect("approve mod")
}

pub fn make_request<'a>(
    desc: &'a NativeDescriptor,
    platform: &'a NativePlatform,
    target: &'a str,
    lib_hash: [u8; 32],
    source: efeengine_core::mods::ApprovedLibrarySource<'a>,
) -> ApprovedProviderRequest<'a> {
    ApprovedProviderRequest {
        mod_id: &desc.id,
        mod_version: &desc.version,
        package_hash: [7u8; 32],
        target,
        approved_library_hash: lib_hash,
        platform,
        descriptor: desc,
        source,
    }
}
