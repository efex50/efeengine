//! Tests for Büke typed calls, Büke `engine.native` glue, reloads/rollback, and folder holes 1 & 2.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use efemod::native::efe_native_abi::types::{ApiType as NApi, ParamDesc};
use efemod::native::efe_native_abi::wire::{CallValue, encode_call_input};
use efemod::native::{HashAlgorithm, LibraryLocation, NativeDescriptor, NativeManifest, NativePlatform, blake3_hex};
use efemod::{Manifest, Package, ReadLimits, Version, inspect_mod, inspect_package};
use efevm::{FuncType, FunctionBuilder, ModuleBuilder, ValType};

use super::super::external_provider::ProviderError;
use super::super::load::LoadInput;
use super::super::packages::{
    ApprovalPolicy, ApprovedDependency, ConsentDecision, NativeMode, PresetPolicy, approve_mod, load_approved_mod,
};
use super::super::types::{Grant, LogLevel, ModError};
use super::{
    FactoryRef, MockFactory, MockMode, NativePlatformEntry, TEST_TARGET, approve, build_stub_module, fn_desc, headless, make_single_pkg,
    pack_native_mod, rich_descriptor,
};
use crate::engine::LoadError;

#[cfg(feature = "buke")]
#[test]
fn buke_typed_import_and_glue_load_call_unload_reload() {
    const LIB: &[u8] = b"mock-buke-lib";
    let emb_path = format!("native/{TEST_TARGET}/libnat.so");
    let desc = rich_descriptor("nat", "1.0.0", LibraryLocation::Embedded { path: emb_path }, LIB);
    let pkg = pack_native_mod(&desc, LIB, &build_stub_module(&desc));

    let mut e = headless();
    let factory = Arc::new(MockFactory::new());
    e.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&factory))));
    let c = approve(&e, &pkg, Grant::default(), Vec::new());
    let nat_id = load_approved_mod(&mut e, &pkg, &c).unwrap();

    // Dependent Büke game script calling typed imports `nat.str_len` and `nat.add_scalars`.
    let buke_caller = r#"
from engine import log, world
from nat import str_len, add_scalars

var ran: int = 0

func frame(dt: float):
    if ran == 0:
        ran = 1
        var ent: Entity = world.spawn()
        var n: int = str_len("hello")
        var s: int = add_scalars(2, 3, 4.0, 5.0, true, ent)
        log.info(f"buke_res={n}:{s > 15}")
"#;
    let index = e.api_index();
    let compiled = buke::compile_with(buke_caller, "caller.buke", &index, &buke::CompileOptions::default()).unwrap();
    e.scripting_mut().install_buke_game("buke_caller", &compiled).unwrap();
    e.run_frames(1, 0.016);
    assert!(
        e.scripting().log_lines().any(|l| l.text.contains("buke_res=5:true")),
        "logs: {:?}",
        e.scripting().log_lines().collect::<Vec<_>>()
    );
    assert_eq!(e.scripting().external_provider_stats(nat_id).unwrap().calls, 2);

    // Büke glue mod calling its own native part via `engine.native.{loaded,unload,load,call}`.
    let glue_src = r#"
from engine import log, native

var step: int = 0

func frame(dt: float):
    if step == 0:
        step = 1
        var was: bool = native.loaded()
        var dropped: bool = native.unload()
        var now: bool = native.loaded()
        var reloaded: bool = native.load()
        var again: bool = native.load()
        var inp: bytes = bytes(15)
        var out: bytes = bytes(32)
        inp[0] = 1
        inp[8] = 6
        inp[9] = 1
        inp[10] = 0
        inp[11] = 0
        inp[12] = 0
        inp[13] = 97
        inp[14] = 0
        log.info(f"glue={was}:{dropped}:{now}:{reloaded}:{again}")
    elif step == 1:
        step = 2
        var inp: bytes = bytes(15)
        inp[0] = 1
        inp[8] = 6
        inp[9] = 2
        inp[13] = 104
        inp[14] = 105
        var out: bytes = bytes(32)
        var n: int = native.call("str_len", inp, out)
        log.info(f"glue_call={n}:{out[0]}:{out[8]}:{out[9]}")
    elif step == 2:
        step = 3
        native.unload()
        var inp: bytes = bytes(15)
        inp[0] = 1
        inp[8] = 6
        inp[9] = 2
        inp[13] = 104
        inp[14] = 105
        var out: bytes = bytes(32)
        native.call("str_len", inp, out)
"#;
    let glue_path = format!("native/{TEST_TARGET}/libglue.so");
    const GLUE_LIB: &[u8] = b"mock-glue-lib";
    let mut glue_desc = rich_descriptor("glue", "1.0.0", LibraryLocation::Embedded { path: glue_path.clone() }, GLUE_LIB);
    glue_desc.functions.truncate(2);
    glue_desc.finalize().unwrap();
    let mut e2 = headless();
    let f2 = Arc::new(MockFactory::new());
    e2.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&f2))));
    let glue_idx = e2.api_index();
    let glue_compiled =
        buke::compile_with(glue_src, "glue.buke", &glue_idx, &buke::CompileOptions { mod_id: Some("glue".into()) }).unwrap();
    let glue_mod_bytes = glue_compiled.module.encode();
    let digest = *blake3::hash(&glue_mod_bytes).as_bytes();
    let roots = glue_compiled.metadata.encode_v2(Some(digest));
    let desc_bytes = glue_desc.to_json().into_bytes();
    let mut glue_manifest = Manifest::new("glue", Version::new(1, 0, 0));
    glue_manifest.permissions.native = true;
    glue_manifest.permissions.namespaces = vec!["engine.log".into(), "engine.native".into()];
    glue_manifest.native = Some(NativeManifest {
        abi: 1,
        required: true,
        has_fallback: false,
        descriptor_hash: blake3_hex(&desc_bytes),
        platforms: vec![NativePlatform {
            target: TEST_TARGET.into(),
            library: LibraryLocation::Embedded { path: glue_path.clone() },
            hash_algorithm: HashAlgorithm::Blake3,
            hash: blake3_hex(GLUE_LIB),
            size: GLUE_LIB.len() as u64,
        }],
    });
    let mut emb = BTreeMap::new();
    emb.insert(glue_path, GLUE_LIB.to_vec());
    let glue_pkg =
        Package::write_with_native(&glue_manifest, &glue_mod_bytes, Some(&roots), &BTreeMap::new(), Some((&desc_bytes, &emb))).unwrap();
    let glue_grant = Grant { namespaces: vec!["engine.log".into(), "engine.native".into()], ..Grant::default() };
    let glue_consent = approve(&e2, &glue_pkg, glue_grant, Vec::new());
    e2.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted().with("engine.native")).with_approval(glue_consent));
    let glue_id = e2.load_input(LoadInput::Package { label: "glue.efmod", bytes: &glue_pkg }).unwrap().id();

    // Frame 1: loaded -> unload (drops state!) -> not loaded -> load (fresh state) -> already loaded.
    let drops_before = f2.drops.load(Ordering::SeqCst);
    e2.run_frames(1, 0.016);
    assert!(
        e2.scripting().log_lines().any(|l| l.text.contains("glue=true:true:false:true:false")),
        "logs: {:?}",
        e2.scripting().log_lines().collect::<Vec<_>>()
    );
    assert_eq!(f2.drops.load(Ordering::SeqCst), drops_before + 1);
    assert!(e2.scripting().external_provider_loaded(glue_id));

    // Frame 2: call `str_len("hi")` via `engine.native.call` -> writes encoded output frame (13 bytes: result_count=1, tag=0, len=2).
    let expected_wire = encode_call_input(&[CallValue::Str("hi".into())]).unwrap();
    assert_eq!(expected_wire.len(), 15);
    e2.run_frames(1, 0.016);
    assert!(
        e2.scripting().log_lines().any(|l| l.text.contains("glue_call=13:1:0:2")),
        "logs: {:?}",
        e2.scripting().log_lines().collect::<Vec<_>>()
    );

    // Frame 3: unload drops provider, subsequent call traps cleanly (never a stale pointer).
    let drops_before = f2.drops.load(Ordering::SeqCst);
    e2.run_frames(1, 0.016);
    assert!(!e2.scripting().external_provider_loaded(glue_id));
    assert_eq!(f2.drops.load(Ordering::SeqCst), drops_before + 1);
    assert!(e2.scripting().log_lines().any(|l| l.level == LogLevel::Error && l.text.contains("unloaded")));
    assert!(e2.scripting().external_provider_stats(glue_id).unwrap().refused >= 1);

    // Non-native mod granted `engine.native` still cannot call `engine.native.load()`.
    let non_nat_src = "from engine import native\nfunc frame(dt: float):\n    native.load()\n";
    let mut e3 = headless();
    e3.set_mod_policy(PresetPolicy::restricted().with("engine.native"));
    let non_nat_c =
        buke::compile_with(non_nat_src, "nn.buke", &e3.api_index(), &buke::CompileOptions { mod_id: Some("nn".into()) }).unwrap();
    let nn_bytes = non_nat_c.module.encode();
    let nn_roots = non_nat_c.metadata.encode_v2(Some(*blake3::hash(&nn_bytes).as_bytes()));
    let mut nn_m = Manifest::new("nn", Version::new(1, 0, 0));
    nn_m.permissions.namespaces = vec!["engine.native".into()];
    let nn_pkg = Package::write_with_roots(&nn_m, &nn_bytes, Some(&nn_roots), &BTreeMap::new()).unwrap();
    e3.load_input(LoadInput::Package { label: "nn.efmod", bytes: &nn_pkg }).unwrap();
    e3.run_frames(1, 0.016);
    assert!(e3.scripting().log_lines().any(|l| l.level == LogLevel::Error && l.text.contains("no approved native part")));
}

#[test]
fn native_reload_same_interface_switches_incompatible_refused_and_rollback_works() {
    const LIB1: &[u8] = b"mock-reload-v1";
    const LIB2: &[u8] = b"mock-reload-v2";
    const LIB3: &[u8] = b"mock-reload-v3";

    let (_d1, pkg_v1) = make_single_pkg("np", LIB1, NApi::I32, NApi::I32, "f");
    let (_d2, pkg_v2_same) = make_single_pkg("np", LIB2, NApi::I32, NApi::I32, "f");
    // Same lowered VM slot (`I32`) as `f(i32) -> i32`, different semantic `ApiType` (`bool`)!
    let (_d3, pkg_v3_diff) = make_single_pkg("np", LIB3, NApi::Bool, NApi::Bool, "f");

    let mut e = headless();
    let factory = Arc::new(MockFactory::new());
    e.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&factory))));

    let c1 = approve(&e, &pkg_v1, Grant::default(), Vec::new());
    let c2 = approve(&e, &pkg_v2_same, Grant::default(), Vec::new());
    let c3 = approve(&e, &pkg_v3_diff, Grant::default(), Vec::new());

    // Load v1, then dependent importing `np.f(i32) -> i32`.
    let id1 = load_approved_mod(&mut e, &pkg_v1, &c1).unwrap();
    let mut dep_mb = ModuleBuilder::new();
    dep_mb.import("np", "f", FuncType::new([ValType::I32], [ValType::I32]));
    let mut dep_m = Manifest::new("dep", Version::new(1, 0, 0));
    dep_m.dependencies.push(efemod::Dependency { id: "np".into(), req: "^1.0.0".parse::<efemod::VersionReq>().unwrap() });
    let dep_pkg = Package::write(&dep_m, &dep_mb.finish().unwrap().encode(), &BTreeMap::new()).unwrap();
    let dep_id = e.load_input(LoadInput::Package { label: "dep.efmod", bytes: &dep_pkg }).unwrap().id();
    assert!(e.scripting().is_loaded(dep_id));

    // In-place reload with same interface switches provider and drops old one.
    let drops_before = factory.drops.load(Ordering::SeqCst);
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(c2.clone()));
    let b2 = e.scripting_mut().read_built("np.efmod", &pkg_v2_same).unwrap();
    let mut res = crate::engine::resources::Resources::new();
    e.scripting_mut().reload_package_parsed(id1.0 as usize, b2, &mut res).unwrap();
    assert_eq!(factory.drops.load(Ordering::SeqCst), drops_before + 1);
    assert_eq!(e.scripting().package(id1).unwrap().hash, blake3_hex(&pkg_v2_same));

    // In-place reload with lowered-slot-aliasing `i32` <-> `bool` is refused before anything changes!
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(c3.clone()));
    let b3 = e.scripting_mut().read_built("np.efmod", &pkg_v3_diff).unwrap();
    let drops_before = factory.drops.load(Ordering::SeqCst);
    let err = e.scripting_mut().reload_package_parsed(id1.0 as usize, b3, &mut res).unwrap_err();
    assert!(err.to_string().contains("different typed signature") || err.to_string().contains("signature mismatch"), "{err}");
    assert_eq!(factory.drops.load(Ordering::SeqCst), drops_before + 1); // candidate provider dropped, live unchanged!
    assert_eq!(e.scripting().package(id1).unwrap().hash, blake3_hex(&pkg_v2_same));
    assert!(e.scripting().external_provider_loaded(id1));

    // `reload_mod_input` (`swap_mods`) with lowered-slot-aliasing `i32` <-> `bool` refuses before unloading!
    let drops_before = factory.drops.load(Ordering::SeqCst);
    let err = e.reload_mod_input(LoadInput::Package { label: "np.efmod", bytes: &pkg_v3_diff }).unwrap_err();
    assert!(err.to_string().contains("different typed signature"), "{err}");
    assert_eq!(factory.drops.load(Ordering::SeqCst), drops_before);
    assert_eq!(e.scripting().package(id1).unwrap().hash, blake3_hex(&pkg_v2_same));

    // `reload_mod_input` rollback when dependent restore fails (or new prepare fails): v1 stays intact!
    *factory.fail_prepare.lock().unwrap() = Some(ProviderError::PrepareFailed("swap boom".into()));
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(c1.clone()));
    let err = e.reload_mod_input(LoadInput::Package { label: "np.efmod", bytes: &pkg_v1 }).unwrap_err();
    assert!(matches!(err, LoadError::Mod(ModError::ReloadFailed { restored: true, .. })), "{err:?}");
    assert!(e.scripting().package(id1).is_some_and(|p| p.hash == blake3_hex(&pkg_v2_same)));
    assert!(e.scripting().external_provider_loaded(id1));
    *factory.fail_prepare.lock().unwrap() = None;

    // Mid-swap rollback: v4 (version 2.0.0) passes preflight and loads, then `dep` (^1.0.0) fails
    // to reload against 2.0.0 -> v4 is unloaded (provider dropped) and v2 is restored with its
    // saved approval even though ApprovalPolicy now holds v4's consent!
    let mut d4 = rich_descriptor("np", "2.0.0", LibraryLocation::Embedded { path: format!("native/{TEST_TARGET}/libnp.so") }, LIB1);
    d4.functions.truncate(1);
    d4.functions[0] = fn_desc(0, "f", "Test fn.", vec![ParamDesc::new("x", NApi::I32)], vec![ParamDesc::new("y", NApi::I32)], &[]);
    d4.layouts.clear();
    d4.finalize().unwrap();
    let pkg_v4_ok = pack_native_mod(&d4, LIB1, &build_stub_module(&d4));
    let c4 = approve(&e, &pkg_v4_ok, Grant::default(), Vec::new());
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(c4));
    let drops_before = factory.drops.load(Ordering::SeqCst);
    let err = e.reload_mod_input(LoadInput::Package { label: "np.efmod", bytes: &pkg_v4_ok }).unwrap_err();
    assert!(matches!(err, LoadError::Mod(ModError::ReloadFailed { restored: true, .. })), "{err:?}");
    let restored_id = e.scripting().module_id("np").unwrap();
    assert_eq!(e.scripting().package(restored_id).unwrap().hash, blake3_hex(&pkg_v2_same));
    assert!(e.scripting().external_provider_loaded(restored_id));
    assert!(e.scripting().is_loaded(e.scripting().module_id("dep").unwrap()));
    // Old v2 provider dropped on unload + new v4 provider dropped on rollback = >= 2 drops.
    assert!(factory.drops.load(Ordering::SeqCst) >= drops_before + 2);
    let _ = ApprovedDependency { id: "np".into(), version: "1.0.0".into(), package_hash: [0u8; 32] };
}

#[test]
fn writeback_targeting_input_only_str_is_refused_with_zero_writes() {
    const LIB: &[u8] = b"mock-str-wb";
    let emb_path = format!("native/{TEST_TARGET}/libnat.so");
    let desc = rich_descriptor("nat", "1.0.0", LibraryLocation::Embedded { path: emb_path }, LIB);
    let pkg = pack_native_mod(&desc, LIB, &build_stub_module(&desc));

    let mut e = headless();
    let factory = Arc::new(MockFactory::new());
    *factory.mode.lock().unwrap() = MockMode::WritebackOnStr;
    e.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&factory))));
    let c = approve(&e, &pkg, Grant::default(), Vec::new());
    let nat_id = load_approved_mod(&mut e, &pkg, &c).unwrap();

    let mut mb = ModuleBuilder::new();
    mb.memory(1, Some(1));
    let f = mb.import("nat", "str_len", FuncType::new([ValType::I64, ValType::I64], [ValType::I32]));
    let mut fb = FunctionBuilder::new(2);
    fb.const_i64(0, 0);
    fb.const_i64(1, 3);
    fb.call(f, 0);
    fb.ret(0);
    let go = mb.add_func(FuncType::new([], []), fb);
    mb.export_func("go", go);
    let caller = e.load_mod(&mb.finish().unwrap().encode(), super::super::mods::ModOptions::new("c").allow("nat")).unwrap();
    e.scripting_mut().modules[caller.0 as usize].instance.as_mut().unwrap().memory_mut().write(0, b"abc").unwrap();

    let mut host = super::super::host::ScriptHost::lane(
        Arc::new(super::super::host::FrameView::empty()),
        0,
        Arc::from([(0u32, 0u32), (0u32, 1u32)]),
        2,
        false,
    );
    host.slots.extend(e.scripting_mut().modules.drain(..).map(Some));
    assert!(host.run_export(caller, "go", &[]).is_err());
    let mut check = [0u8; 3];
    host.slots[1].as_ref().unwrap().instance.as_ref().unwrap().memory().read(0, &mut check).unwrap();
    assert_eq!(&check, b"abc");
    assert_eq!(host.slots[0].as_ref().unwrap().external.as_ref().unwrap().stats.refused, 1);
    let _ = nat_id;
}

#[test]
fn budget_formula_matches_provides_for_large_slices() {
    const LIB: &[u8] = b"mock-large-budget";
    let emb_path = format!("native/{TEST_TARGET}/libnat.so");
    let desc = rich_descriptor("nat", "1.0.0", LibraryLocation::Embedded { path: emb_path }, LIB);
    let pkg = pack_native_mod(&desc, LIB, &build_stub_module(&desc));

    let mut e = headless();
    let factory = Arc::new(MockFactory::new());
    e.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&factory))));
    let c = approve(&e, &pkg, Grant::default(), Vec::new());
    load_approved_mod(&mut e, &pkg, &c).unwrap();

    let mut mb = ModuleBuilder::new();
    mb.memory(1, Some(1));
    let f = mb.import("nat", "fill_pair", FuncType::new([ValType::I64, ValType::I64, ValType::I64, ValType::I64], []));
    let mut fb = FunctionBuilder::new(4);
    fb.const_i64(0, 0);
    fb.const_i64(1, 200);
    fb.const_i64(2, 200);
    fb.const_i64(3, 200);
    fb.call(f, 0);
    fb.ret(0);
    let go = mb.add_func(FuncType::new([], []), fb);
    mb.export_func("go", go);
    let caller = e.load_mod(&mb.finish().unwrap().encode(), super::super::mods::ModOptions::new("c").allow("nat")).unwrap();

    let mut host = super::super::host::ScriptHost::lane(
        Arc::new(super::super::host::FrameView::empty()),
        0,
        Arc::from([(0u32, 0u32), (0u32, 1u32)]),
        2,
        false,
    );
    host.slots.extend(e.scripting_mut().modules.drain(..).map(Some));
    host.run_export(caller, "go", &[]).unwrap();
    // arg_bytes_in = 400, arg_bytes_out = 400 -> units = 1 + 800 / 256 = 4.
    let stats = host.slots[0].as_ref().unwrap().external.as_ref().unwrap().stats;
    assert_eq!(stats.arg_bytes_in, 400);
    assert_eq!(stats.arg_bytes_out, 400);
    assert_eq!(stats.budget_units, 4);
}

#[test]
fn hole1_native_folder_consent_checks_request_target_and_library_hash() {
    const LIB: &[u8] = b"mock-folder-lib";
    let emb_path = format!("native/{TEST_TARGET}/libnat.so");
    let mut desc = NativeDescriptor {
        abi: 1,
        id: "fmod".into(),
        version: "1.0.0".into(),
        flags: 0,
        layouts: Vec::new(),
        functions: vec![fn_desc(0, "noop", "Noop.", vec![ParamDesc::new("x", NApi::I32)], vec![ParamDesc::new("y", NApi::I32)], &[])],
        platforms: vec![NativePlatformEntry(LibraryLocation::Embedded { path: emb_path.clone() }, LIB).into()],
    };
    desc.finalize().unwrap();
    let desc_json = desc.to_json();
    let toml = "[mod]\nid = \"fmod\"\nversion = \"1.0.0\"\n[permissions]\nnative = true\n[native]\ndescriptor = \"d.efnative.json\"\nrequired = true\n";
    let src = efa::asm::MemSource::new().with("mod.toml", toml).with("d.efnative.json", &desc_json).with_bytes(&emb_path, LIB);

    let mut e = headless();
    let (_m, hash_hex) = super::super::Scripting::peek_folder(&src).unwrap();
    let folder_hash = *blake3::Hash::from_hex(&hash_hex).unwrap().as_bytes();
    let stub = build_stub_module(&desc);
    let pkg = pack_native_mod(&desc, LIB, &stub);
    let ins = inspect_package(&Package::read(&pkg, &ReadLimits::HARD).unwrap(), folder_hash);
    let good = approve_mod(
        &ins,
        ConsentDecision {
            game_id: e.scripting().registry().game().to_string(),
            grant: Grant::default(),
            native_mode: NativeMode::InProcess,
            native_target: Some(TEST_TARGET.into()),
            dependencies: Vec::new(),
            user_provided: false,
        },
    )
    .unwrap();

    // Wrong request hash with matching folder hash fails as approval invalid (NOT "no native loader").
    let mut bad_req = good.clone();
    bad_req.request_hash = [0x11; 32];
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(bad_req));
    let err = e.scripting_mut().build_folder("fmod", &src, &[], None).err().expect("expected error");
    assert!(err.to_string().contains("request hash mismatch"), "{err}");

    // Wrong target with matching folder hash fails as approval invalid.
    let mut bad_target = good.clone();
    bad_target.native_target = Some("aarch64-apple-darwin".into());
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(bad_target));
    let err = e.scripting_mut().build_folder("fmod", &src, &[], None).err().expect("expected error");
    assert!(err.to_string().contains("no native library for target"), "{err}");

    // Wrong library hash with matching folder hash fails as approval invalid.
    let mut bad_lib = good.clone();
    bad_lib.native_library_hash = Some([0x22; 32]);
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(bad_lib));
    let err = e.scripting_mut().build_folder("fmod", &src, &[], None).err().expect("expected error");
    assert!(err.to_string().contains("native library hash mismatch"), "{err}");

    // Valid approval without factory hits refuse_format3; with factory loads cleanly!
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(good));
    let err = e.scripting_mut().build_folder("fmod", &src, &[], None).err().expect("expected error");
    assert!(err.to_string().contains("this build has no native loader"), "{err}");

    let factory = Arc::new(MockFactory::new());
    e.scripting_mut().set_external_provider_factory(Box::new(FactoryRef(Arc::clone(&factory))));
    let id = e.load_input(LoadInput::Folder { label: "fmod", files: &src, assets: &[] }).unwrap().id();
    assert!(e.scripting().external_provider_loaded(id));
}

#[test]
fn hole2_folder_hash_for_wasm_builds_always_includes_native_descriptor_and_libraries() {
    let base_toml = "[mod]\nid = \"wmod\"\nversion = \"1.0.0\"\n[permissions]\nnative = true\n[build]\nwasm = \"mod.wasm\"\n[native]\ndescriptor = \"d.efnative.json\"\nrequired = true\n[[native.library]]\ntarget = \"x86_64-unknown-linux-gnu\"\nfile = \"extra/override.so\"\n";
    let desc_v1 = format!(
        "{{\n  \"abi\": 1,\n  \"id\": \"wmod\",\n  \"version\": \"1.0.0\",\n  \"flags\": 0,\n  \"layouts\": [],\n  \"functions\": [],\n  \"platforms\": [\n    {{\n      \"target\": \"{TEST_TARGET}\",\n      \"library\": {{\"mode\": \"embedded\", \"path\": \"native/{TEST_TARGET}/libw.so\"}},\n      \"hash_algorithm\": \"blake3\",\n      \"hash\": \"{}\",\n      \"size\": 4,\n      \"abi_exports\": {{\"describe\": \"efe_native_describe_v1\", \"create\": \"efe_native_create_v1\", \"destroy\": \"efe_native_destroy_v1\", \"call\": \"efe_native_call_v1\"}},\n      \"exports\": []\n    }},\n    {{\n      \"target\": \"x86_64-pc-windows-msvc\",\n      \"library\": {{\"mode\": \"external\", \"file\": \"w.dll\"}},\n      \"hash_algorithm\": \"blake3\",\n      \"hash\": \"{}\",\n      \"size\": 4,\n      \"abi_exports\": {{\"describe\": \"efe_native_describe_v1\", \"create\": \"efe_native_create_v1\", \"destroy\": \"efe_native_destroy_v1\", \"call\": \"efe_native_call_v1\"}},\n      \"exports\": []\n    }}\n  ]\n}}\n",
        blake3_hex(b"lin1"),
        blake3_hex(b"win1")
    );
    let make = |desc: &str, emb: &[u8], ovr: &[u8], ext: &[u8]| {
        efa::asm::MemSource::new()
            .with("mod.toml", base_toml)
            .with_bytes("mod.wasm", b"\0asm\x01\0\0\0")
            .with("d.efnative.json", desc)
            .with_bytes(&format!("native/{TEST_TARGET}/libw.so"), emb)
            .with_bytes("extra/override.so", ovr)
            .with_bytes("w.dll", ext)
    };
    let h_base = super::super::Scripting::peek_folder(&make(&desc_v1, b"lin1", b"ovr1", b"win1")).unwrap().1;
    let desc_v2 = desc_v1.replace(&blake3_hex(b"win1"), &blake3_hex(b"win2"));
    let h_desc = super::super::Scripting::peek_folder(&make(&desc_v2, b"lin1", b"ovr1", b"win1")).unwrap().1;
    let h_emb = super::super::Scripting::peek_folder(&make(&desc_v1, b"lin2", b"ovr1", b"win1")).unwrap().1;
    let h_ovr = super::super::Scripting::peek_folder(&make(&desc_v1, b"lin1", b"ovr2", b"win1")).unwrap().1;
    let h_ext = super::super::Scripting::peek_folder(&make(&desc_v1, b"lin1", b"ovr1", b"win2")).unwrap().1;

    assert_ne!(h_base, h_desc, "descriptor change must change wasm folder hash");
    assert_ne!(h_base, h_emb, "embedded library change must change wasm folder hash");
    assert_ne!(h_base, h_ovr, "[[native.library]] override change must change wasm folder hash");
    assert_ne!(h_base, h_ext, "folder-present external library change must change wasm folder hash");
}
