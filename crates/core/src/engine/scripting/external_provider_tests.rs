//! Tests for the D3 external-provider seam using a safe mock provider (no libraries, no `unsafe`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use efemod::native::efe_native_abi::types::{
    ApiType as NApi, FieldDesc as NField, FunctionDesc, LayoutDesc, ParamDesc, Prim as NPrim, compute_layout_hash, compute_signature_hash,
};
use efemod::native::efe_native_abi::wire::{CallOutput, CallValue, Writeback, decode_call_input, encode_call_output};
use efemod::native::efe_native_abi::{AbiExports, MAX_CALL_OUTPUT_BYTES};
use efemod::native::{HashAlgorithm, LibraryLocation, NativeDescriptor, NativeManifest, NativePlatform, blake3_hex};
use efemod::{Dependency, Manifest, Package, ReadLimits, Version, VersionReq, inspect_mod};
use efevm::{
    ApiType as VApi, FieldDesc as VField, FuncType, FunctionBuilder, Interface, ModuleBuilder, Param, Prim as VPrim, Provide, StructDesc,
    ValType,
};

use super::external_provider::{ApprovedLibrarySource, ApprovedProviderRequest, ExternalProvider, ExternalProviderFactory, ProviderError};
use super::load::{DirSource, LoadInput, ModBody, ModItem, ModSource};
use super::packages::{ApprovalPolicy, ConsentDecision, NativeMode, PresetPolicy, approve_mod, load_approved_mod};
use super::types::{Grant, LogLevel, ModError};
use crate::engine::config::EngineConfig;
use crate::engine::{Engine, LoadError};

#[cfg(feature = "efa")]
mod glue_and_holes;

const TEST_TARGET: &str = "x86_64-unknown-linux-gnu";

#[derive(Clone, Debug)]
struct RecordedReq {
    mod_id: String,
    mod_version: String,
    target: String,
    package_hash: [u8; 32],
    approved_library_hash: [u8; 32],
    embedded_len: Option<usize>,
    external_dir: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug)]
enum MockMode {
    Normal,
    Trap,
    BadOutputLength,
    BadWritebackLen,
    BadWritebackHash,
    BadWritebackBool,
    BadResultType,
    WritebackOnStr,
    TrailingBytes,
    UnorderedWritebacks,
    ExtraResultOnVoid,
    MissingResult,
    MutateAllAndTrap,
}

struct MockProvider {
    desc: NativeDescriptor,
    mode: Arc<Mutex<MockMode>>,
    calls: Arc<AtomicUsize>,
    drops: Arc<AtomicUsize>,
    state: i32,
}

impl Drop for MockProvider {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

fn write_encoded(out: &mut [u8], payload: &[u8]) -> Result<usize, ProviderError> {
    if payload.len() > out.len() {
        return Err(ProviderError::BadOutput("mock output overflow".into()));
    }
    out[..payload.len()].copy_from_slice(payload);
    Ok(payload.len())
}

impl ExternalProvider for MockProvider {
    fn descriptor(&self) -> &NativeDescriptor {
        &self.desc
    }

    fn call(&mut self, function: u32, input: &[u8], output: &mut [u8]) -> Result<usize, ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mode = *self.mode.lock().unwrap();
        let decoded = decode_call_input(input).map_err(|e| ProviderError::BadInput(e.to_string()))?;
        let fn_name = self.desc.functions.iter().find(|f| f.id == function).map_or("", |f| f.name.as_str());
        match mode {
            MockMode::Trap | MockMode::MutateAllAndTrap => return Err(ProviderError::Trap("mock trap".into())),
            MockMode::BadOutputLength => return Ok((MAX_CALL_OUTPUT_BYTES as usize) + 1),
            MockMode::BadWritebackLen => {
                let bytes = encode_call_output(&CallOutput {
                    result: None,
                    writebacks: vec![Writeback::Bytes { param_index: 0, bytes: vec![1, 2] }],
                })
                .unwrap();
                return write_encoded(output, &bytes);
            }
            MockMode::BadWritebackHash => {
                let bytes = encode_call_output(&CallOutput {
                    result: Some(CallValue::Bool(true)),
                    writebacks: vec![Writeback::Struct { param_index: 0, layout_hash: 0xDEAD_BEEF, bytes: vec![0; 8] }],
                })
                .unwrap();
                return write_encoded(output, &bytes);
            }
            MockMode::BadWritebackBool => {
                let mut raw = vec![0u8; 8];
                raw[4] = 2;
                let hash = self.desc.layouts[0].layout_hash;
                let bytes = encode_call_output(&CallOutput {
                    result: Some(CallValue::Bool(true)),
                    writebacks: vec![Writeback::Struct { param_index: 0, layout_hash: hash, bytes: raw }],
                })
                .unwrap();
                return write_encoded(output, &bytes);
            }
            MockMode::BadResultType => {
                let bytes = encode_call_output(&CallOutput { result: Some(CallValue::F32(1.5)), writebacks: Vec::new() }).unwrap();
                return write_encoded(output, &bytes);
            }
            MockMode::WritebackOnStr => {
                let bytes = encode_call_output(&CallOutput {
                    result: Some(CallValue::I32(1)),
                    writebacks: vec![Writeback::Bytes { param_index: 0, bytes: b"nope".to_vec() }],
                })
                .unwrap();
                return write_encoded(output, &bytes);
            }
            MockMode::TrailingBytes => {
                let mut bytes = encode_call_output(&CallOutput { result: Some(CallValue::I32(7)), writebacks: Vec::new() }).unwrap();
                bytes.push(0xAA);
                return write_encoded(output, &bytes);
            }
            MockMode::UnorderedWritebacks => {
                // Valid first writeback followed by invalid/unordered second writeback -> zero bytes copied.
                let mut bytes = encode_call_output(&CallOutput { result: None, writebacks: Vec::new() }).unwrap();
                bytes[4..8].copy_from_slice(&2u32.to_le_bytes());
                bytes.extend_from_slice(&1u32.to_le_bytes());
                bytes.push(7);
                bytes.extend_from_slice(&4u32.to_le_bytes());
                bytes.extend_from_slice(&[9, 9, 9, 9]);
                bytes.extend_from_slice(&0u32.to_le_bytes());
                bytes.push(7);
                bytes.extend_from_slice(&4u32.to_le_bytes());
                bytes.extend_from_slice(&[8, 8, 8, 8]);
                return write_encoded(output, &bytes);
            }
            MockMode::ExtraResultOnVoid => {
                let bytes = encode_call_output(&CallOutput { result: Some(CallValue::I32(1)), writebacks: Vec::new() }).unwrap();
                return write_encoded(output, &bytes);
            }
            MockMode::MissingResult => {
                let bytes = encode_call_output(&CallOutput { result: None, writebacks: Vec::new() }).unwrap();
                return write_encoded(output, &bytes);
            }
            MockMode::Normal => {}
        }

        let out = match fn_name {
            "add_scalars" => {
                let (
                    CallValue::I32(a),
                    CallValue::I64(b),
                    CallValue::F32(c),
                    CallValue::F64(d),
                    CallValue::Bool(flag),
                    CallValue::Entity(e),
                ) = (&decoded.args[0], &decoded.args[1], &decoded.args[2], &decoded.args[3], &decoded.args[4], &decoded.args[5])
                else {
                    return Err(ProviderError::BadInput("unexpected scalar types".into()));
                };
                self.state += 1;
                let base = i64::from(*a) + *b + (*c as i64) + (*d as i64) + (*e as i64) + i64::from(self.state);
                let res = if *flag { base } else { -base };
                CallOutput { result: Some(CallValue::I64(res)), writebacks: Vec::new() }
            }
            "str_len" => {
                let CallValue::Str(s) = &decoded.args[0] else {
                    return Err(ProviderError::BadInput("expected str".into()));
                };
                CallOutput { result: Some(CallValue::I32(s.len() as i32)), writebacks: Vec::new() }
            }
            "fill_pair" => {
                let (CallValue::Bytes(a), CallValue::Bytes(b)) = (&decoded.args[0], &decoded.args[1]) else {
                    return Err(ProviderError::BadInput("expected bytes pair".into()));
                };
                let mut oa = a.clone();
                oa.fill(0x11);
                let mut ob = b.clone();
                ob.fill(0x22);
                CallOutput {
                    result: None,
                    writebacks: vec![Writeback::Bytes { param_index: 0, bytes: oa }, Writeback::Bytes { param_index: 1, bytes: ob }],
                }
            }
            "bump_pair" => {
                let CallValue::Struct { layout_hash, bytes } = &decoded.args[0] else {
                    return Err(ProviderError::BadInput("expected struct".into()));
                };
                let mut next = bytes.clone();
                let v = i32::from_le_bytes(next[0..4].try_into().unwrap());
                next[0..4].copy_from_slice(&(v + 10).to_le_bytes());
                next[4] = u8::from(next[4] == 0);
                CallOutput {
                    result: Some(CallValue::Bool(next[4] != 0)),
                    writebacks: vec![Writeback::Struct { param_index: 0, layout_hash: *layout_hash, bytes: next }],
                }
            }
            "noop_i32" => {
                let CallValue::I32(v) = decoded.args[0] else {
                    return Err(ProviderError::BadInput("expected i32".into()));
                };
                CallOutput { result: Some(CallValue::I32(v + 100)), writebacks: Vec::new() }
            }
            "noop_bool" => {
                let CallValue::Bool(v) = decoded.args[0] else {
                    return Err(ProviderError::BadInput("expected bool".into()));
                };
                CallOutput { result: Some(CallValue::Bool(!v)), writebacks: Vec::new() }
            }
            _ => return Err(ProviderError::Status { code: 3, message: format!("unknown fn `{fn_name}`") }),
        };
        let encoded = encode_call_output(&out).map_err(|e| ProviderError::BadOutput(e.to_string()))?;
        write_encoded(output, &encoded)
    }
}

struct MockFactory {
    requests: Arc<Mutex<Vec<RecordedReq>>>,
    runtime_desc: Arc<Mutex<Option<NativeDescriptor>>>,
    fail_prepare: Arc<Mutex<Option<ProviderError>>>,
    mode: Arc<Mutex<MockMode>>,
    calls: Arc<AtomicUsize>,
    drops: Arc<AtomicUsize>,
}

impl MockFactory {
    fn new() -> Self {
        Self {
            requests: Arc::new(Mutex::new(Vec::new())),
            runtime_desc: Arc::new(Mutex::new(None)),
            fail_prepare: Arc::new(Mutex::new(None)),
            mode: Arc::new(Mutex::new(MockMode::Normal)),
            calls: Arc::new(AtomicUsize::new(0)),
            drops: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl ExternalProviderFactory for MockFactory {
    fn prepare(&self, req: &ApprovedProviderRequest<'_>) -> Result<Box<dyn ExternalProvider>, ProviderError> {
        let (embedded_len, external_dir) = match req.source {
            ApprovedLibrarySource::Embedded(b) => (Some(b.len()), None),
            ApprovedLibrarySource::ExternalDir(p) => (None, Some(p.to_path_buf())),
        };
        self.requests.lock().unwrap().push(RecordedReq {
            mod_id: req.mod_id.to_string(),
            mod_version: req.mod_version.to_string(),
            target: req.target.to_string(),
            package_hash: req.package_hash,
            approved_library_hash: req.approved_library_hash,
            embedded_len,
            external_dir,
        });
        if let Some(err) = self.fail_prepare.lock().unwrap().clone() {
            return Err(err);
        }
        let desc = self.runtime_desc.lock().unwrap().clone().unwrap_or_else(|| {
            let mut d = req.descriptor.clone();
            d.platforms.clear();
            d
        });
        Ok(Box::new(MockProvider {
            desc,
            mode: Arc::clone(&self.mode),
            calls: Arc::clone(&self.calls),
            drops: Arc::clone(&self.drops),
            state: 0,
        }))
    }
}

fn flag_pair_layout() -> LayoutDesc {
    let mut lay = LayoutDesc {
        name: "FlagPair".into(),
        size: 8,
        align: 4,
        fields: vec![NField::new("value", 0, NPrim::I32, 1), NField::new("ok", 4, NPrim::Bool, 1)],
        layout_hash: 0,
    };
    lay.layout_hash = compute_layout_hash(&lay);
    lay
}

fn flag_pair_vm() -> StructDesc {
    StructDesc {
        name: "FlagPair".into(),
        size: 8,
        align: 4,
        fields: vec![VField::new("value", 0, VPrim::I32, 1), VField::new("ok", 4, VPrim::Bool, 1)],
        doc: String::new(),
        owner: String::new(),
        component: None,
        readonly: false,
    }
}

fn fn_desc(id: u32, name: &str, doc: &str, params: Vec<ParamDesc>, results: Vec<ParamDesc>, layouts: &[LayoutDesc]) -> FunctionDesc {
    let mut f = FunctionDesc { id, name: name.into(), doc: doc.into(), params, results, flags: 0, signature_hash: 0 };
    f.signature_hash = compute_signature_hash(&f, layouts).unwrap();
    f
}

fn rich_descriptor(id: &str, version: &str, lib: LibraryLocation, lib_bytes: &[u8]) -> NativeDescriptor {
    let layouts = vec![flag_pair_layout()];
    let functions = vec![
        fn_desc(
            0,
            "add_scalars",
            "Sum scalars.",
            vec![
                ParamDesc::new("a", NApi::I32),
                ParamDesc::new("b", NApi::I64),
                ParamDesc::new("c", NApi::F32),
                ParamDesc::new("d", NApi::F64),
                ParamDesc::new("flag", NApi::Bool),
                ParamDesc::new("ent", NApi::Entity),
            ],
            vec![ParamDesc::new("sum", NApi::I64)],
            &layouts,
        ),
        fn_desc(1, "str_len", "String length.", vec![ParamDesc::new("s", NApi::Str)], vec![ParamDesc::new("len", NApi::I32)], &layouts),
        fn_desc(
            2,
            "fill_pair",
            "Fill two byte buffers.",
            vec![ParamDesc::new("a", NApi::Bytes), ParamDesc::new("b", NApi::Bytes)],
            Vec::new(),
            &layouts,
        ),
        fn_desc(
            3,
            "bump_pair",
            "Increment value and flip bool.",
            vec![ParamDesc::new("p", NApi::Struct("FlagPair".into()))],
            vec![ParamDesc::new("ok", NApi::Bool)],
            &layouts,
        ),
    ];
    let mut desc = NativeDescriptor {
        abi: 1,
        id: id.into(),
        version: version.into(),
        flags: 0,
        layouts,
        functions,
        platforms: vec![NativePlatformEntry(lib, lib_bytes).into()],
    };
    desc.finalize().unwrap();
    desc
}

struct NativePlatformEntry<'a>(LibraryLocation, &'a [u8]);

impl From<NativePlatformEntry<'_>> for efemod::native::PlatformEntry {
    fn from(v: NativePlatformEntry<'_>) -> Self {
        Self {
            target: TEST_TARGET.into(),
            library: v.0,
            hash_algorithm: HashAlgorithm::Blake3,
            hash: blake3_hex(v.1),
            size: Some(v.1.len() as u64),
            abi_exports: AbiExports::default(),
            exports: Vec::new(),
        }
    }
}

fn to_vm_api(t: &NApi) -> VApi {
    match t {
        NApi::I32 => VApi::I32,
        NApi::I64 => VApi::I64,
        NApi::F32 => VApi::F32,
        NApi::F64 => VApi::F64,
        NApi::Bool => VApi::Bool,
        NApi::Entity => VApi::Entity,
        NApi::Str => VApi::Str,
        NApi::Bytes => VApi::Bytes,
        NApi::Struct(s) => VApi::Struct(s.clone()),
    }
}

fn build_stub_module(desc: &NativeDescriptor) -> Vec<u8> {
    let mut mb = ModuleBuilder::new();
    let structs: Vec<StructDesc> = if desc.layouts.is_empty() { Vec::new() } else { vec![flag_pair_vm()] };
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
    mb.finish().unwrap().encode()
}

fn pack_native_mod(desc: &NativeDescriptor, lib_bytes: &[u8], module_bytes: &[u8]) -> Vec<u8> {
    let desc_bytes = desc.to_json().into_bytes();
    let plat = &desc.platforms[0];
    let mut manifest = Manifest::new(&desc.id, desc.version.parse::<Version>().unwrap());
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
    Package::write_with_native(&manifest, module_bytes, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap()
}

fn approve(
    engine: &Engine,
    pkg_bytes: &[u8],
    grant: Grant,
    deps: Vec<super::packages::ApprovedDependency>,
) -> super::packages::BoundConsent {
    let ins = inspect_mod(pkg_bytes, &ReadLimits::HARD).unwrap();
    approve_mod(
        &ins,
        ConsentDecision {
            game_id: engine.scripting().registry().game().to_string(),
            grant,
            native_mode: NativeMode::InProcess,
            native_target: Some(TEST_TARGET.into()),
            dependencies: deps,
            user_provided: false,
        },
    )
    .unwrap()
}

fn headless() -> Engine {
    Engine::with_config(EngineConfig::headless()).unwrap()
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("efe-d3-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn make_single_pkg(id: &str, lib_bytes: &'static [u8], param_ty: NApi, ret_ty: NApi, name: &str) -> (NativeDescriptor, Vec<u8>) {
    let path = format!("native/{TEST_TARGET}/lib{id}.so");
    let mut desc = NativeDescriptor {
        abi: 1,
        id: id.into(),
        version: "1.0.0".into(),
        flags: 0,
        layouts: Vec::new(),
        functions: vec![fn_desc(0, name, "Test fn.", vec![ParamDesc::new("x", param_ty)], vec![ParamDesc::new("y", ret_ty)], &[])],
        platforms: vec![NativePlatformEntry(LibraryLocation::Embedded { path }, lib_bytes).into()],
    };
    desc.finalize().unwrap();
    let stub = build_stub_module(&desc);
    let pkg = pack_native_mod(&desc, lib_bytes, &stub);
    (desc, pkg)
}

#[test]
fn embedded_and_external_location_rules_and_atomic_prepare() {
    const LIB: &[u8] = b"mock-native-lib-v1";
    let emb_path = format!("native/{TEST_TARGET}/libnat.so");
    let desc_emb = rich_descriptor("nat", "1.0.0", LibraryLocation::Embedded { path: emb_path }, LIB);
    let pkg_emb = pack_native_mod(&desc_emb, LIB, &build_stub_module(&desc_emb));

    // Without a factory, behavior stays identical ("this build has no native loader").
    let mut e_no_factory = headless();
    let c_no = approve(&e_no_factory, &pkg_emb, Grant::default(), Vec::new());
    let err = load_approved_mod(&mut e_no_factory, &pkg_emb, &c_no).unwrap_err();
    assert!(matches!(err, ModError::Denied { ref reason, .. } if reason.contains("this build has no native loader")), "{err:?}");
    assert_eq!(e_no_factory.scripting().external_count, 0);

    // Prepare failure commits nothing (no slot, no registry namespace, no function).
    let mut e = headless();
    let factory = Arc::new(MockFactory::new());
    *factory.fail_prepare.lock().unwrap() = Some(ProviderError::PrepareFailed("boom".into()));
    e.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&factory))));
    let c = approve(&e, &pkg_emb, Grant::default(), Vec::new());
    let err = load_approved_mod(&mut e, &pkg_emb, &c).unwrap_err();
    assert!(err.to_string().contains("boom"), "{err}");
    assert!(e.api_index().namespace("nat").is_none());
    assert_eq!(e.scripting().external_count, 0);

    // Runtime descriptor mismatch drops provider and commits nothing; doc-only diff succeeds.
    *factory.fail_prepare.lock().unwrap() = None;
    let mut bad_desc = desc_emb.clone();
    bad_desc.platforms.clear();
    bad_desc.functions[1].params[0].name = "renamed".into();
    bad_desc.functions[1].signature_hash = compute_signature_hash(&bad_desc.functions[1], &bad_desc.layouts).unwrap();
    *factory.runtime_desc.lock().unwrap() = Some(bad_desc);
    let drops_before = factory.drops.load(Ordering::SeqCst);
    let err = load_approved_mod(&mut e, &pkg_emb, &c).unwrap_err();
    assert!(err.to_string().contains("signature mismatch"), "{err}");
    assert_eq!(factory.drops.load(Ordering::SeqCst), drops_before + 1);
    assert!(e.api_index().namespace("nat").is_none());

    let mut doc_desc = desc_emb.clone();
    doc_desc.platforms.clear();
    doc_desc.functions[0].doc = "Different non-semantic doc.".into();
    *factory.runtime_desc.lock().unwrap() = Some(doc_desc);
    let id = load_approved_mod(&mut e, &pkg_emb, &c).unwrap();
    assert!(e.scripting().external_provider_loaded(id));
    assert_eq!(e.scripting().external_count, 1);
    let req = factory.requests.lock().unwrap().last().unwrap().clone();
    assert_eq!(req.mod_id, "nat");
    assert_eq!(req.mod_version, "1.0.0");
    assert_eq!(req.target, TEST_TARGET);
    assert_eq!(req.embedded_len, Some(LIB.len()));
    assert_eq!(req.external_dir, None);
    assert_eq!(req.approved_library_hash, *blake3::hash(LIB).as_bytes());
    assert_eq!(req.package_hash, *blake3::hash(&pkg_emb).as_bytes());

    // External library: plain bytes fail without calling factory.
    let desc_ext = rich_descriptor("extnat", "1.0.0", LibraryLocation::External { file: "libextnat.so".into() }, LIB);
    let pkg_ext = pack_native_mod(&desc_ext, LIB, &build_stub_module(&desc_ext));
    let mut e_ext = headless();
    let f_ext = Arc::new(MockFactory::new());
    e_ext.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&f_ext))));
    let c_ext = approve(&e_ext, &pkg_ext, Grant::default(), Vec::new());
    let err = load_approved_mod(&mut e_ext, &pkg_ext, &c_ext).unwrap_err();
    assert!(err.to_string().contains("libextnat.so") && err.to_string().contains("plain bytes"), "{err}");
    assert!(f_ext.requests.lock().unwrap().is_empty());

    // External library via Engine::load(path) passes parent folder.
    let dir = temp_dir("ext-load");
    let efmod = dir.join("extnat.efmod");
    std::fs::write(&efmod, &pkg_ext).unwrap();
    e_ext.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(c_ext.clone()));
    let loaded = e_ext.load(&efmod).unwrap().id();
    assert!(e_ext.scripting().external_provider_loaded(loaded));
    let req = f_ext.requests.lock().unwrap().last().unwrap().clone();
    assert_eq!(req.external_dir.as_deref(), Some(dir.as_path()));
    assert_eq!(req.embedded_len, None);

    // External library via DirSource also passes folder.
    let mut e_dir = headless();
    let f_dir = Arc::new(MockFactory::new());
    e_dir.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&f_dir))));
    e_dir.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(c_ext));
    e_dir.add_mod_source(DirSource::new(&dir));
    let report = e_dir.load_mods();
    assert_eq!(report.loaded.len(), 1, "{:?}", report.failed);
    assert_eq!(f_dir.requests.lock().unwrap().last().unwrap().external_dir.as_deref(), Some(dir.as_path()));

    // Custom ModSource without package_dir fails clearly for external library.
    struct BytesOnlySource(Vec<u8>);
    impl ModSource for BytesOnlySource {
        fn list(&mut self) -> Vec<ModItem> {
            vec![ModItem { label: "extnat.efmod".into(), body: ModBody::Package(self.0.clone()), user_provided: false }]
        }
    }
    let mut e_mem = headless();
    let f_mem = Arc::new(MockFactory::new());
    e_mem.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&f_mem))));
    let c_mem = approve(&e_mem, &pkg_ext, Grant::default(), Vec::new());
    e_mem.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(c_mem));
    e_mem.add_mod_source(BytesOnlySource(pkg_ext));
    let rep = e_mem.load_mods();
    assert_eq!(rep.failed.len(), 1);
    assert!(rep.failed[0].1.to_string().contains("plain bytes"), "{:?}", rep.failed);
    assert!(f_mem.requests.lock().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

struct FactoryRef(Arc<MockFactory>);

impl ExternalProviderFactory for FactoryRef {
    fn prepare(&self, req: &ApprovedProviderRequest<'_>) -> Result<Box<dyn ExternalProvider>, ProviderError> {
        self.0.prepare(req)
    }
}

#[test]
fn typed_calls_copy_validate_output_account_budget_and_track_stats() {
    const LIB: &[u8] = b"mock-typed-calls";
    let emb_path = format!("native/{TEST_TARGET}/libnat.so");
    let desc = rich_descriptor("nat", "1.0.0", LibraryLocation::Embedded { path: emb_path }, LIB);
    let pkg = pack_native_mod(&desc, LIB, &build_stub_module(&desc));

    let mut e = headless();
    let factory = Arc::new(MockFactory::new());
    e.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&factory))));
    let c = approve(&e, &pkg, Grant::default(), Vec::new());
    let nat_id = load_approved_mod(&mut e, &pkg, &c).unwrap();

    // Caller module invoking all 4 provides from EFA-lowered EFVM imports.
    let mut mb = ModuleBuilder::new();
    mb.memory(1, Some(1));
    let f_add = mb.import(
        "nat",
        "add_scalars",
        FuncType::new([ValType::I32, ValType::I64, ValType::F32, ValType::F64, ValType::I32, ValType::I64], [ValType::I64]),
    );
    let f_str = mb.import("nat", "str_len", FuncType::new([ValType::I64, ValType::I64], [ValType::I32]));
    let f_fill = mb.import("nat", "fill_pair", FuncType::new([ValType::I64, ValType::I64, ValType::I64, ValType::I64], []));
    let f_bump = mb.import("nat", "bump_pair", FuncType::new([ValType::I64], [ValType::I32]));

    // Helper global results stored at memory[200..].
    let mut fb = FunctionBuilder::new(8);
    // add_scalars(2, 3, 4.0, 5.0, true, 6) -> 2+3+4+5+6+state(1) = 21
    fb.const_i32(0, 2);
    fb.const_i64(1, 3);
    fb.const_f32(2, 4.0);
    fb.const_f64(3, 5.0);
    fb.const_i32(4, 1);
    fb.const_i64(5, 6);
    fb.call(f_add, 0);
    // save at mem[200]
    fb.const_i64(6, 200);
    fb.store(efevm::Op::I64Store, 0, 6, 0);
    // str_len("hello" at mem[0..5]) -> 5 saved at mem[208]
    fb.const_i64(0, 0);
    fb.const_i64(1, 5);
    fb.call(f_str, 0);
    fb.const_i64(6, 208);
    fb.store(efevm::Op::I32Store, 0, 6, 0);
    // overlapping fill_pair(mem[16..24], mem[20..28]) -> left-to-right means [16..20]=0x11, [20..28]=0x22
    fb.const_i64(0, 16);
    fb.const_i64(1, 8);
    fb.const_i64(2, 20);
    fb.const_i64(3, 8);
    fb.call(f_fill, 0);
    // bump_pair(mem[64]) -> value 7 -> 17, ok false -> true, returns 1 at mem[212]
    fb.const_i64(0, 64);
    fb.call(f_bump, 0);
    fb.const_i64(6, 212);
    fb.store(efevm::Op::I32Store, 0, 6, 0);
    fb.ret(0);
    let run_id = mb.add_func(FuncType::new([], []), fb);
    mb.export_func("go", run_id);

    // Fault tester: fill_pair(mem[16..24], mem[20..28]) -> used with Trap / BadWritebackLen / UnorderedWritebacks.
    let mut fb2 = FunctionBuilder::new(4);
    fb2.const_i64(0, 16);
    fb2.const_i64(1, 8);
    fb2.const_i64(2, 20);
    fb2.const_i64(3, 8);
    fb2.call(f_fill, 0);
    fb2.ret(0);
    let fault_fill = mb.add_func(FuncType::new([], []), fb2);
    mb.export_func("fault_fill", fault_fill);

    let mut fb3 = FunctionBuilder::new(2);
    fb3.const_i64(0, 64);
    fb3.call(f_bump, 0);
    fb3.ret(0);
    let fault_bump = mb.add_func(FuncType::new([], []), fb3);
    mb.export_func("fault_bump", fault_bump);

    let mut fb4 = FunctionBuilder::new(2);
    fb4.const_i64(0, 32);
    fb4.const_i64(1, 2);
    fb4.call(f_str, 0);
    fb4.ret(0);
    let bad_utf8 = mb.add_func(FuncType::new([], []), fb4);
    mb.export_func("bad_utf8", bad_utf8);

    // Frame export that runs nothing (lets us check calls_this_frame reset across frames).
    let mut fb5 = FunctionBuilder::new(1);
    fb5.ret(0);
    let frame_id = mb.add_func(FuncType::new([ValType::F32], []), fb5);
    mb.export_func("frame", frame_id);

    let caller = e.load_mod(&mb.finish().unwrap().encode(), super::mods::ModOptions::new("caller").allow("nat")).unwrap();
    let inst = e.scripting_mut().modules[caller.0 as usize].instance.as_mut().unwrap();
    inst.memory_mut().write(0, b"hello").unwrap();
    inst.memory_mut().write(16, &[0xAA; 12]).unwrap();
    inst.memory_mut().write(32, &[0xFF, 0xFE]).unwrap();
    let mut pair = [0u8; 8];
    pair[0..4].copy_from_slice(&7i32.to_le_bytes());
    pair[4] = 0;
    inst.memory_mut().write(64, &pair).unwrap();

    // Execute `go` directly using a lane host.
    let mut host =
        super::host::ScriptHost::lane(Arc::new(super::host::FrameView::empty()), 0, Arc::from([(0u32, 0u32), (0u32, 1u32)]), 2, false);
    host.slots.extend(e.scripting_mut().modules.drain(..).map(Some));
    host.run_export(caller, "go", &[]).unwrap();

    // Verify results + left-to-right overlapping writeback.
    let cslot = host.slots[1].as_ref().unwrap();
    let mem = cslot.instance.as_ref().unwrap().memory();
    let mut b8 = [0u8; 8];
    mem.read(200, &mut b8).unwrap();
    assert_eq!(i64::from_le_bytes(b8), 21);
    let mut b4 = [0u8; 4];
    mem.read(208, &mut b4).unwrap();
    assert_eq!(i32::from_le_bytes(b4), 5);
    mem.read(212, &mut b4).unwrap();
    assert_eq!(i32::from_le_bytes(b4), 1);
    let mut overlap = [0u8; 12];
    mem.read(16, &mut overlap).unwrap();
    assert_eq!(&overlap[0..4], &[0x11; 4]);
    assert_eq!(&overlap[4..12], &[0x22; 8]);
    let mut after_pair = [0u8; 8];
    mem.read(64, &mut after_pair).unwrap();
    assert_eq!(i32::from_le_bytes(after_pair[0..4].try_into().unwrap()), 17);
    assert_eq!(after_pair[4], 1);

    // Check accounting matches `1 + (arg_bytes_in + arg_bytes_out) / 256` and stats updated.
    assert!(host.slots[0].as_ref().unwrap().provider_measurement.is_none());
    let stats = host.slots[0].as_ref().unwrap().external.as_ref().unwrap().stats;
    assert_eq!(stats.calls, 4);
    assert_eq!(stats.calls_this_frame, 4);
    assert_eq!(stats.arg_bytes_in, 5 + 16 + 8);
    assert_eq!(stats.arg_bytes_out, 16 + 8);
    assert_eq!(stats.budget_units, 4); // each call has < 256 bytes so 1 unit each
    assert_eq!(stats.refused, 0);
    assert!(stats.bytes_in > 0 && stats.bytes_out > 0);

    // Verify invalid UTF-8 and every bad output / trap leave caller memory completely untouched!
    let prev_refused = stats.refused;
    host.slots[0].as_mut().unwrap().provider_measurement = Some(Default::default());
    assert!(host.run_export(caller, "bad_utf8", &[]).is_err());

    let cmem = host.slots[1].as_mut().unwrap().instance.as_mut().unwrap().memory_mut();
    cmem.write(16, &[0xCC; 12]).unwrap();
    for m in
        [MockMode::Trap, MockMode::BadOutputLength, MockMode::BadWritebackLen, MockMode::UnorderedWritebacks, MockMode::ExtraResultOnVoid]
    {
        *factory.mode.lock().unwrap() = m;
        assert!(host.run_export(caller, "fault_fill", &[]).is_err(), "expected error for {m:?}");
        let mut check = [0u8; 12];
        host.slots[1].as_ref().unwrap().instance.as_ref().unwrap().memory().read(16, &mut check).unwrap();
        assert_eq!(check, [0xCC; 12], "partial write happened for {m:?}");
    }

    let cmem = host.slots[1].as_mut().unwrap().instance.as_mut().unwrap().memory_mut();
    cmem.write(64, &pair).unwrap();
    for m in
        [MockMode::BadWritebackHash, MockMode::BadWritebackBool, MockMode::BadResultType, MockMode::MissingResult, MockMode::TrailingBytes]
    {
        *factory.mode.lock().unwrap() = m;
        assert!(host.run_export(caller, "fault_bump", &[]).is_err(), "expected error for {m:?}");
        let mut check = [0u8; 8];
        host.slots[1].as_ref().unwrap().instance.as_ref().unwrap().memory().read(64, &mut check).unwrap();
        assert_eq!(check, pair, "partial write happened for {m:?}");
    }

    // Out-of-budget refuses before calling the provider.
    *factory.mode.lock().unwrap() = MockMode::Normal;
    host.slots[0].as_mut().unwrap().remaining = 0;
    let calls_before = factory.calls.load(Ordering::SeqCst);
    assert!(host.run_export(caller, "fault_bump", &[]).is_err());
    assert_eq!(factory.calls.load(Ordering::SeqCst), calls_before);

    let after_stats = host.slots[0].as_ref().unwrap().external.as_ref().unwrap().stats;
    assert!(after_stats.refused >= prev_refused + 12, "{after_stats:?}");

    // Return slots to engine and verify calls_this_frame resets on next frame.
    let s0 = host.slots[0].take().unwrap();
    let s1 = host.slots[1].take().unwrap();
    e.scripting_mut().modules.push(s0);
    e.scripting_mut().modules.push(s1);
    e.run_frames(1, 0.016);
    assert_eq!(e.scripting().external_provider_stats(nat_id).unwrap().calls_this_frame, 0);
    let measured = e.scripting().provider_stats().into_iter().find(|row| row.module == nat_id).unwrap();
    assert_eq!(measured.calls, measured.refused_calls);
    assert!(measured.refused_calls >= 12);
    assert!(measured.total_time >= measured.max_call_time);
    assert_eq!(measured.last_error, Some("Provider call refused or failed"));
    assert_eq!(measured.backend, Some(super::NativeBackend::InProcess));
    assert!(e.scripting().log_lines().all(|l| l.level != LogLevel::Error || !l.text.contains("nat")));

    let _ = (
        MockMode::WritebackOnStr,
        MockMode::MutateAllAndTrap,
        Dependency { id: String::new(), req: "^1.0.0".parse::<VersionReq>().unwrap() },
        LoadError::CompilerDisabled,
        LoadInput::Efvm { name: "", bytes: &[] },
    );
}
