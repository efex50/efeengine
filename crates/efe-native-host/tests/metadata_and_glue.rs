//! Request-metadata validation tests and end-to-end `engine.native` Büke glue tests.

#[path = "support/mod.rs"]
mod support;

use std::collections::BTreeMap;

use efe_native_abi::types::{ApiType as NApi, ParamDesc};
use efe_native_abi::{LibraryLocation, MODULE_FLAG_STATEFUL};
use efe_native_host::{NativeHost, NativeHostConfig, NativeHostPlugin};
use efeengine_core::buke::{CompileOptions, compile_with};
use efeengine_core::efemod::native::{NativeManifest, NativePlatform, blake3_hex};
use efeengine_core::efemod::{Manifest, Package, ReadLimits, Version, inspect_mod};
use efeengine_core::mods::{
    ApprovalPolicy, ApprovedLibrarySource, ConsentDecision, ExternalProviderFactory, Grant, LoadInput, NativeMode, PresetPolicy,
    ProviderError, approve_mod,
};

const GLUE_RUST_MOD: &str = r#"
use efe_native::{export, module};

struct State {
    count: i32,
}

fn init_state() -> State {
    State { count: 10 }
}

#[export(state_mut, doc = "Increment instance counter and return new value.")]
fn inc_counter(st: &mut State, delta: i32) -> i32 {
    st.count += delta;
    st.count
}

module!("gluemod", "1.0.0", state = State, init = init_state, exports = [inc_counter]);
"#;

#[test]
fn rejects_mod_id_version_and_missing_descriptor_platform_before_opening() {
    let target = support::host_target_str();
    let fake_elf = vec![0x7f, b'E', b'L', b'F', 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 62, 0];
    let path = format!("native/{target}/libmeta.so");
    let fns = vec![support::make_fn(0, "op", "Op.", vec![ParamDesc::new("x", NApi::I32)], vec![ParamDesc::new("result", NApi::I32)], &[])];
    let desc =
        support::make_descriptor("meta", "1.0.0", 0, vec![], fns, LibraryLocation::Embedded { path: path.clone() }, &fake_elf, target);
    let plat = NativePlatform {
        target: target.into(),
        library: LibraryLocation::Embedded { path },
        hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
        hash: blake3_hex(&fake_elf),
        size: fake_elf.len() as u64,
    };
    let host = NativeHost::new(NativeHostConfig::default());
    let hash = *blake3::hash(&fake_elf).as_bytes();

    // 1. mod_id mismatch between request and descriptor.
    let mut req = support::make_request(&desc, &plat, target, hash, ApprovedLibrarySource::Embedded(&fake_elf));
    req.mod_id = "other";
    let err = host.prepare(&req).err().expect("mod id mismatch must fail");
    assert!(matches!(err, ProviderError::InvalidRequest(ref m) if m.contains("mod id mismatch")), "{err:?}");

    // 2. mod_version mismatch between request and descriptor.
    let mut req = support::make_request(&desc, &plat, target, hash, ApprovedLibrarySource::Embedded(&fake_elf));
    req.mod_version = "2.0.0";
    let err = host.prepare(&req).err().expect("mod version mismatch must fail");
    assert!(matches!(err, ProviderError::InvalidRequest(ref m) if m.contains("mod version mismatch")), "{err:?}");

    // 3. descriptor omits platform entry for the approved target.
    let mut desc_no_plat = desc.clone();
    desc_no_plat.platforms.clear();
    let req = support::make_request(&desc_no_plat, &plat, target, hash, ApprovedLibrarySource::Embedded(&fake_elf));
    let err = host.prepare(&req).err().expect("missing descriptor platform must fail");
    assert!(matches!(err, ProviderError::InvalidRequest(ref m) if m.contains("no platform entry")), "{err:?}");
    assert!(!host.is_image_mapped(target, hash));
}

#[test]
fn buke_engine_native_glue_unloads_state_and_keeps_image_mapped() {
    let target = support::host_target_str();
    let lib = support::build_rust_cdylib("gluemod_v1", GLUE_RUST_MOD);
    let lib_hash = *blake3::hash(&lib).as_bytes();
    let lib_path = format!("native/{target}/libgluemod.so");
    let fns = vec![support::make_fn(
        0,
        "inc_counter",
        "Increment instance counter and return new value.",
        vec![ParamDesc::new("delta", NApi::I32)],
        vec![ParamDesc::new("result", NApi::I32)],
        &[],
    )];
    let desc = support::make_descriptor(
        "gluemod",
        "1.0.0",
        MODULE_FLAG_STATEFUL,
        vec![],
        fns,
        LibraryLocation::Embedded { path: lib_path.clone() },
        &lib,
        target,
    );

    let glue_src = r#"
from engine import log, native

var step: int = 0

func frame(dt: float):
    if step == 0:
        step = 1
        var inp: bytes = bytes(13)
        inp[0] = 1
        inp[8] = 0
        inp[9] = 5
        var out: bytes = bytes(32)
        var n1: int = native.call("inc_counter", inp, out)
        var unloaded: bool = native.unload()
        var after_unload: bool = native.loaded()
        var reloaded: bool = native.load()
        var out2: bytes = bytes(32)
        var n2: int = native.call("inc_counter", inp, out2)
        log.info(f"glue={n1}:{out[9]}:{unloaded}:{after_unload}:{reloaded}:{n2}:{out2[9]}")
"#;

    let mut engine = support::headless();
    engine.add_plugin(NativeHostPlugin::new()).expect("add NativeHostPlugin");
    let host = engine.resources().get::<NativeHost>().expect("NativeHost resource").clone();
    let api_idx = engine.api_index();
    let compiled = compile_with(glue_src, "gluemod.buke", &api_idx, &CompileOptions { mod_id: Some("gluemod".into()) })
        .expect("compile Büke glue mod");
    let mod_bytes = compiled.module.encode();
    let digest = *blake3::hash(&mod_bytes).as_bytes();
    let roots = compiled.metadata.encode_v2(Some(digest));
    let desc_bytes = desc.to_json().into_bytes();

    let mut manifest = Manifest::new("gluemod", Version::new(1, 0, 0));
    manifest.permissions.native = true;
    manifest.permissions.namespaces = vec!["engine.log".into(), "engine.native".into()];
    manifest.native = Some(NativeManifest {
        abi: 1,
        required: true,
        has_fallback: false,
        descriptor_hash: blake3_hex(&desc_bytes),
        platforms: vec![NativePlatform {
            target: target.into(),
            library: LibraryLocation::Embedded { path: lib_path.clone() },
            hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
            hash: blake3_hex(&lib),
            size: lib.len() as u64,
        }],
    });
    let mut embedded = BTreeMap::new();
    embedded.insert(lib_path, lib.clone());
    let pkg = Package::write_with_native(&manifest, &mod_bytes, Some(&roots), &BTreeMap::new(), Some((&desc_bytes, &embedded)))
        .expect("pack glue mod");

    let inspection = inspect_mod(&pkg, &ReadLimits::HARD).expect("inspect glue mod");
    let consent = approve_mod(
        &inspection,
        ConsentDecision {
            game_id: engine.scripting().registry().game().to_string(),
            grant: Grant { namespaces: vec!["engine.log".into(), "engine.native".into()], ..Grant::default() },
            native_mode: NativeMode::InProcess,
            native_target: Some(target.into()),
            dependencies: Vec::new(),
            user_provided: false,
        },
    )
    .expect("approve glue mod");

    engine.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted().with("engine.native")).with_approval(consent));
    let id = engine.load_input(LoadInput::Package { label: "gluemod.efmod", bytes: &pkg }).expect("load glue mod").id();
    let count_before = host.stats().count;
    assert!(host.is_image_mapped(target, lib_hash));

    engine.run_frames(1, 0.016);
    assert!(engine.scripting().external_provider_loaded(id));
    // Re-loading after unload reuses the pinned image and resets instance state back to 10 -> 15.
    assert_eq!(host.stats().count, count_before);
    assert!(
        engine.scripting().log_lines().any(|l| l.text.contains("glue=13:15:true:false:true:13:15")),
        "logs: {:?}",
        engine.scripting().log_lines().collect::<Vec<_>>()
    );
}
