//! Comprehensive tests for package D0: capability catalog, approval validation, persistence
//! codec, hash binding, preset isolation, distinct "not approved" vs "no native loader" errors,
//! and all 9 load paths listed in section 4.3 ("All load paths").

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use efemod::native::{HashAlgorithm, LibraryLocation, NativeManifest, NativePlatform, blake3_hex};
use efemod::{Dependency, Manifest, NATIVE_WARNING, Package, ReadLimits, ShaderPermission, Version, VersionReq, inspect_mod};
use efevm::{FuncType, FunctionBuilder, ModuleBuilder, ValType};

use super::capabilities::{NATIVE_PERMISSION, RiskLevel, capability_catalog, capability_info};
use super::consent::{
    ApprovalPolicy, ApprovedDependency, BoundConsent, ConsentDecision, ConsentError, MAX_CONSENT_BYTES, NativeMode, approve_mod,
    load_approved_mod,
};
use super::{ModSource, PresetPolicy};
use crate::engine::config::EngineConfig;
use crate::engine::scripting::load::{LoadInput, ModBody, ModItem};
use crate::engine::scripting::types::{Grant, ModError};
use crate::engine::{Engine, LoadError};
use crate::mods::ModRequest;

const TARGET: &str = "x86_64-unknown-linux-gnu";

fn make_module(imports: &[(&str, &str)]) -> Vec<u8> {
    let mut mb = ModuleBuilder::new();
    for &(ns, name) in imports {
        mb.import(ns, name, FuncType::new([], []));
    }
    let mut fb = FunctionBuilder::new(1);
    fb.ret(0);
    let f = mb.add_func(FuncType::new([ValType::F32], []), fb);
    mb.export_func("frame", f);
    mb.finish().unwrap().encode()
}

fn script_pkg(id: &str, version: Version, desc: Option<&str>, deps: Vec<Dependency>, ns: &[&str]) -> Vec<u8> {
    let mut m = Manifest::new(id, version);
    m.description = desc.map(str::to_string);
    m.dependencies = deps;
    m.permissions.namespaces = ns.iter().map(|s| (*s).to_string()).collect();
    let imports: Vec<(&str, &str)> = ns.iter().map(|s| (*s, "f")).collect();
    Package::write(&m, &make_module(&imports), &BTreeMap::new()).unwrap()
}

fn native_pkg(
    id: &str,
    version: Version,
    lib_bytes: &[u8],
    required: bool,
    has_fallback: bool,
    desc: Option<&str>,
    deps: Vec<Dependency>,
) -> Vec<u8> {
    let lib_path = format!("native/{TARGET}/lib{id}.so");
    let desc_json = format!(
        "{{\n  \"abi\": 1,\n  \"id\": \"{id}\",\n  \"version\": \"{version}\",\n  \"flags\": 0,\n  \"layouts\": [],\n  \"functions\": [],\n  \"platforms\": [\n    {{\n      \"target\": \"{TARGET}\",\n      \"library\": {{\"mode\": \"embedded\", \"path\": \"{lib_path}\"}},\n      \"hash_algorithm\": \"blake3\",\n      \"hash\": \"{}\",\n      \"size\": {},\n      \"abi_exports\": {{\"describe\": \"efe_native_describe_v1\", \"create\": \"efe_native_create_v1\", \"destroy\": \"efe_native_destroy_v1\", \"call\": \"efe_native_call_v1\"}},\n      \"exports\": []\n    }}\n  ]\n}}\n",
        blake3_hex(lib_bytes),
        lib_bytes.len()
    );
    let desc_bytes = desc_json.into_bytes();
    let mut m = Manifest::new(id, version);
    m.description = desc.map(str::to_string);
    m.dependencies = deps;
    m.permissions.native = true;
    m.native = Some(NativeManifest {
        abi: 1,
        required,
        has_fallback,
        descriptor_hash: blake3_hex(&desc_bytes),
        platforms: vec![NativePlatform {
            target: TARGET.into(),
            library: LibraryLocation::Embedded { path: lib_path.clone() },
            hash_algorithm: HashAlgorithm::Blake3,
            hash: blake3_hex(lib_bytes),
            size: lib_bytes.len() as u64,
        }],
    });
    let mut embedded = BTreeMap::new();
    embedded.insert(lib_path, lib_bytes.to_vec());
    Package::write_with_native(&m, &make_module(&[]), None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap()
}

fn approve_native(bytes: &[u8], game_id: &str, deps: Vec<ApprovedDependency>) -> BoundConsent {
    let ins = inspect_mod(bytes, &ReadLimits::HARD).unwrap();
    approve_mod(
        &ins,
        ConsentDecision {
            game_id: game_id.to_string(),
            grant: Grant::default(),
            native_mode: NativeMode::InProcess,
            native_target: Some(TARGET.into()),
            dependencies: deps,
            user_provided: false,
        },
    )
    .unwrap()
}

fn headless() -> Engine {
    Engine::with_config(EngineConfig::headless()).unwrap()
}

fn reason_of(err: &ModError) -> &str {
    match err {
        ModError::Denied { reason, .. } => reason.as_str(),
        ModError::ReloadFailed { cause, .. } => cause.as_str(),
        other => panic!("expected Denied or ReloadFailed, got {other:?}"),
    }
}

type SharedItems = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

struct SharedSource {
    items: SharedItems,
    dirty: Arc<Mutex<Vec<String>>>,
}

impl ModSource for SharedSource {
    fn list(&mut self) -> Vec<ModItem> {
        self.items
            .lock()
            .unwrap()
            .iter()
            .map(|(label, bytes)| ModItem { label: label.clone(), body: ModBody::Package(bytes.clone()), user_provided: false })
            .collect()
    }

    fn changed(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.dirty.lock().unwrap())
    }
}

#[test]
fn capability_catalog_covers_known_permissions_and_warns_plainly_on_native() {
    let cat = capability_catalog();
    for &ns in PresetPolicy::known_namespaces() {
        assert!(cat.iter().any(|c| c.id == ns), "missing catalog entry for `{ns}`");
    }
    for &sp in ShaderPermission::ALL {
        assert!(cat.iter().any(|c| c.id == sp.name()), "missing catalog entry for `{}`", sp.name());
    }
    assert_eq!(capability_info("jit").unwrap().risk, RiskLevel::EngineOnly);
    let native = capability_info(NATIVE_PERMISSION).expect("native capability entry");
    assert_eq!(native.risk, RiskLevel::Dangerous);
    assert_eq!(native.description, NATIVE_WARNING);
    assert!(native.description.contains("same access to the computer as the game"));
    assert!(capability_info("native:foo").is_none());
}

#[test]
fn approve_mod_enforces_mode_target_game_deps_namespaces_and_user_provided_jit() {
    let f1 = script_pkg("scr", Version::new(1, 0, 0), None, Vec::new(), &["engine.log"]);
    let f1_ins = inspect_mod(&f1, &ReadLimits::HARD).unwrap();

    // Script-only mod cannot request InProcess native mode.
    assert!(matches!(
        approve_mod(
            &f1_ins,
            ConsentDecision {
                game_id: String::new(),
                grant: Grant { namespaces: vec!["engine.log".into()], ..Grant::default() },
                native_mode: NativeMode::InProcess,
                native_target: Some(TARGET.into()),
                dependencies: Vec::new(),
                user_provided: false,
            }
        ),
        Err(ConsentError::NotNative { .. })
    ));

    // Script-only mod missing required namespace fails.
    assert!(matches!(
        approve_mod(
            &f1_ins,
            ConsentDecision {
                game_id: String::new(),
                grant: Grant::default(),
                native_mode: NativeMode::Off,
                native_target: None,
                dependencies: Vec::new(),
                user_provided: false,
            }
        ),
        Err(ConsentError::MissingNamespace { .. })
    ));

    // user_provided always strips JIT.
    let consent = approve_mod(
        &f1_ins,
        ConsentDecision {
            game_id: String::new(),
            grant: Grant { namespaces: vec!["engine.log".into()], jit: true, ..Grant::default() },
            native_mode: NativeMode::Off,
            native_target: None,
            dependencies: Vec::new(),
            user_provided: true,
        },
    )
    .unwrap();
    assert!(!consent.grant.jit);

    // Required native mod rejects NativeMode::Off; optional without fallback rejects Off; optional with fallback accepts Off.
    let req_nat = native_pkg("reqn", Version::new(1, 0, 0), b"lib1", true, false, None, Vec::new());
    let opt_nofb = native_pkg("optn", Version::new(1, 0, 0), b"lib1", false, false, None, Vec::new());
    let opt_fb = native_pkg("optfb", Version::new(1, 0, 0), b"lib1", false, true, None, Vec::new());
    let mk_off = || ConsentDecision {
        game_id: String::new(),
        grant: Grant::default(),
        native_mode: NativeMode::Off,
        native_target: None,
        dependencies: Vec::new(),
        user_provided: false,
    };
    assert!(matches!(approve_mod(&inspect_mod(&req_nat, &ReadLimits::HARD).unwrap(), mk_off()), Err(ConsentError::NativeRequired { .. })));
    assert!(matches!(approve_mod(&inspect_mod(&opt_nofb, &ReadLimits::HARD).unwrap(), mk_off()), Err(ConsentError::NativeRequired { .. })));
    let fb_consent = approve_mod(&inspect_mod(&opt_fb, &ReadLimits::HARD).unwrap(), mk_off()).unwrap();
    assert_eq!(fb_consent.native_mode, NativeMode::Off);
    assert!(fb_consent.native_library_hash.is_none());

    // Unknown target rejected.
    let err = approve_mod(
        &inspect_mod(&req_nat, &ReadLimits::HARD).unwrap(),
        ConsentDecision {
            game_id: String::new(),
            grant: Grant::default(),
            native_mode: NativeMode::InProcess,
            native_target: Some("aarch64-apple-darwin".into()),
            dependencies: Vec::new(),
            user_provided: false,
        },
    )
    .unwrap_err();
    assert!(matches!(err, ConsentError::UnknownNativeTarget { .. }));

    // Dependency pinning enforced.
    let with_dep = native_pkg(
        "depn",
        Version::new(1, 0, 0),
        b"lib1",
        true,
        false,
        None,
        vec![Dependency { id: "base".into(), req: "^1.0".parse::<VersionReq>().unwrap() }],
    );
    let dep_ins = inspect_mod(&with_dep, &ReadLimits::HARD).unwrap();
    assert!(matches!(
        approve_mod(
            &dep_ins,
            ConsentDecision {
                game_id: String::new(),
                grant: Grant::default(),
                native_mode: NativeMode::InProcess,
                native_target: Some(TARGET.into()),
                dependencies: Vec::new(),
                user_provided: false,
            }
        ),
        Err(ConsentError::DependencyMismatch { .. })
    ));
}

#[test]
fn bound_consent_codec_round_trips_and_rejects_malformed_input_without_panicking() {
    let base = script_pkg("base", Version::new(1, 2, 0), None, Vec::new(), &[]);
    let bytes = native_pkg(
        "natmod",
        Version::new(1, 0, 0),
        b"library-bytes",
        true,
        false,
        None,
        vec![Dependency { id: "base".into(), req: "^1.0".parse::<VersionReq>().unwrap() }],
    );
    let consent = approve_native(
        &bytes,
        "mygame",
        vec![ApprovedDependency { id: "base".into(), version: "1.2.0".into(), package_hash: *blake3::hash(&base).as_bytes() }],
    );
    let encoded = consent.encode().unwrap();
    assert!(encoded.contains("\"format_version\": 1"));
    assert!(encoded.contains("\"native_mode\": \"in_process\""));
    assert!(!encoded.contains("/home") && !encoded.contains("user") && !encoded.contains("path"));
    let decoded = BoundConsent::decode(encoded.as_bytes()).unwrap();
    assert_eq!(decoded, consent);
    assert_eq!(decoded.encode().unwrap(), encoded);

    // Reject unsupported versions, unknown keys, duplicate keys, helper/wasm modes, bad hashes, oversized, invalid UTF-8.
    let bad_inputs: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"{".to_vec(),
        vec![0xff, 0xfe, 0x00],
        vec![b' '; MAX_CONSENT_BYTES + 1],
        encoded.replace("\"format_version\": 1", "\"format_version\": 2").into_bytes(),
        encoded.replace("\"format_version\": 1", "\"format_version\": 1, \"path\": \"/tmp/a.efmod\"").into_bytes(),
        encoded.replace("\"format_version\": 1", "\"format_version\": 1, \"format_version\": 1").into_bytes(),
        encoded.replace("\"in_process\"", "\"helper\"").into_bytes(),
        encoded.replace("\"in_process\"", "\"wasm_only\"").into_bytes(),
        encoded.replace(&format!("\"{TARGET}\""), "null").into_bytes(),
        encoded.replace("\"package_hash\": \"", "\"package_hash\": \"A").into_bytes(),
        encoded.replace("\"natmod\"", "\"BAD-ID\"").into_bytes(),
        format!("{encoded} trailing").into_bytes(),
        encoded.as_bytes()[..encoded.len() / 2].to_vec(),
    ];
    for input in bad_inputs {
        assert!(BoundConsent::decode(&input).is_err(), "expected decode failure for {:?}", String::from_utf8_lossy(&input));
    }

    // Off mode must not carry target or library hash.
    let mut bad_off = consent.clone();
    bad_off.native_mode = NativeMode::Off;
    assert!(bad_off.encode().is_err());
}

#[test]
fn custom_policy_closure_cannot_bypass_native_approval_and_hash_changes_invalidate_consent() {
    let mut e = headless();
    // Even a permissive closure returning Ok(Grant::default()) cannot authorize native code.
    e.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant::default()));

    let v1 = native_pkg("nat", Version::new(1, 0, 0), b"lib-v1", true, false, Some("one"), Vec::new());
    let err = e.load_input(LoadInput::Package { label: "nat.efmod", bytes: &v1 }).unwrap_err();
    let LoadError::Mod(ref me) = err else { panic!("expected ModError, got {err:?}") };
    assert!(reason_of(me).contains("not approved") && !reason_of(me).contains("no native loader"), "{err:?}");

    // Script-only mod keeps working with DefaultPolicy / PresetPolicy and no approval record.
    let scr = script_pkg("scr", Version::new(1, 0, 0), None, Vec::new(), &[]);
    let sid = e.load_input(LoadInput::Package { label: "scr.efmod", bytes: &scr }).unwrap().id();
    assert!(e.scripting().is_loaded(sid));

    // Approved script-only mod works via load_approved_mod, and 1-byte metadata change fails.
    let scr2 = script_pkg("scr_app", Version::new(1, 0, 0), Some("a"), Vec::new(), &[]);
    let scr2_changed = script_pkg("scr_app", Version::new(1, 0, 0), Some("b"), Vec::new(), &[]);
    let scr2_ins = inspect_mod(&scr2, &ReadLimits::HARD).unwrap();
    let scr2_consent = approve_mod(
        &scr2_ins,
        ConsentDecision {
            game_id: e.scripting().registry().game().to_string(),
            grant: Grant::default(),
            native_mode: NativeMode::Off,
            native_target: None,
            dependencies: Vec::new(),
            user_provided: false,
        },
    )
    .unwrap();
    let aid = load_approved_mod(&mut e, &scr2, &scr2_consent).unwrap();
    assert!(e.scripting().is_loaded(aid));
    let err = load_approved_mod(&mut e, &scr2_changed, &scr2_consent).unwrap_err();
    assert!(reason_of(&err).contains("package hash mismatch"), "{err:?}");

    // Approved format 3 package reaches refuse_format3 ("this build has no native loader").
    let game_id = e.scripting().registry().game().to_string();
    let c1 = approve_native(&v1, &game_id, Vec::new());
    let err = load_approved_mod(&mut e, &v1, &c1).unwrap_err();
    assert!(reason_of(&err).contains("this build has no native loader") && !reason_of(&err).contains("not approved"), "{err:?}");

    // Optional native with fallback approved as Off loads as the sandboxed EFVM fallback (no native loader needed).
    let opt = native_pkg("opt", Version::new(1, 0, 0), b"lib-opt", false, true, None, Vec::new());
    let opt_c = approve_mod(
        &inspect_mod(&opt, &ReadLimits::HARD).unwrap(),
        ConsentDecision {
            game_id: game_id.clone(),
            grant: Grant::default(),
            native_mode: NativeMode::Off,
            native_target: None,
            dependencies: Vec::new(),
            user_provided: false,
        },
    )
    .unwrap();
    let opt_id = load_approved_mod(&mut e, &opt, &opt_c).unwrap();
    let opt_sel = e.scripting().native_selection(opt_id).expect("native_selection recorded");
    assert_eq!(opt_sel.backend, super::super::NativeBackend::EfvmFallback);
    assert_eq!(opt_sel.reason, super::super::NativeSelectionReason::NativeOff);
    assert!(!e.scripting().external_provider_loaded(opt_id));

    // Changed library with tampered package_hash (matching new archive) still fails LibraryHashMismatch!
    let v2_lib = native_pkg("nat", Version::new(1, 0, 0), b"lib-v2", true, false, Some("one"), Vec::new());
    let v2_ins = inspect_mod(&v2_lib, &ReadLimits::HARD).unwrap();
    let mut forged = c1.clone();
    forged.package_hash = v2_ins.package_hash;
    forged.request_hash = v2_ins.request_hash();
    let err = load_approved_mod(&mut e, &v2_lib, &forged).unwrap_err();
    assert!(reason_of(&err).contains("native library hash mismatch"), "{err:?}");

    // Changed description byte invalidates approval (PackageHashMismatch).
    let v1_desc = native_pkg("nat", Version::new(1, 0, 0), b"lib-v1", true, false, Some("two"), Vec::new());
    let err = load_approved_mod(&mut e, &v1_desc, &c1).unwrap_err();
    assert!(reason_of(&err).contains("package hash mismatch"), "{err:?}");

    // Changed game_id invalidates approval (GameMismatch).
    let wrong_game = approve_native(&v1, "other_game", Vec::new());
    let err = load_approved_mod(&mut e, &v1, &wrong_game).unwrap_err();
    assert!(reason_of(&err).contains("is for game `other_game`"), "{err:?}");
}

#[test]
fn mod_source_and_check_sources_refuse_unapproved_and_changed_native_keeping_running_mod() {
    let mut e = headless();
    let f1 = script_pkg("live", Version::new(1, 0, 0), None, Vec::new(), &[]);
    let f3_a = native_pkg("live", Version::new(1, 0, 1), b"lib-a", true, false, None, Vec::new());
    let f3_b = native_pkg("live", Version::new(1, 0, 1), b"lib-b", true, false, None, Vec::new());
    let game_id = e.scripting().registry().game().to_string();
    let c_a = approve_native(&f3_a, &game_id, Vec::new());

    let items = Arc::new(Mutex::new(vec![("live.efmod".into(), f1.clone())]));
    let dirty = Arc::new(Mutex::new(Vec::new()));
    e.add_mod_source(SharedSource { items: Arc::clone(&items), dirty: Arc::clone(&dirty) });
    e.set_mod_policy(PresetPolicy::trusted());
    let report = e.load_mods();
    assert_eq!(report.loaded.len(), 1);
    let id = report.loaded[0].1;

    // 1. ModSource reload_mods with unapproved format 3 refuses and keeps format 1 running.
    *items.lock().unwrap() = vec![("live.efmod".into(), f3_a.clone())];
    let report = e.reload_mods();
    assert_eq!(report.failed.len(), 1);
    assert!(reason_of(&report.failed[0].1).contains("not approved"), "{:?}", report.failed);
    assert!(e.scripting().package(id).is_some_and(|p| p.manifest.format_version() == 1));

    // 2. ModSource check_sources hot reload with unapproved format 3 refuses and keeps format 1 running.
    dirty.lock().unwrap().push("live.efmod".into());
    e.run_frames(1, 0.3);
    assert!(e.scripting().package(id).is_some_and(|p| p.manifest.format_version() == 1));
    assert!(e.scripting().log_lines().any(|l| l.text.contains("not approved")));

    // 3. ModSource reload_mods with changed format 3 (stale approval for f3_a) refuses with hash mismatch.
    e.set_mod_policy(ApprovalPolicy::new(PresetPolicy::trusted()).with_approval(c_a));
    *items.lock().unwrap() = vec![("live.efmod".into(), f3_b)];
    let report = e.reload_mods();
    assert_eq!(report.failed.len(), 1);
    assert!(reason_of(&report.failed[0].1).contains("package hash mismatch"), "{:?}", report.failed);
    assert!(e.scripting().package(id).is_some_and(|p| p.manifest.format_version() == 1));
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn dir_source_and_package_watcher_refuse_unapproved_and_changed_native_keeping_running_mod() {
    let dir = std::env::temp_dir().join(format!("efe-consent-dir-watch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let f1 = script_pkg("watched", Version::new(1, 0, 0), None, Vec::new(), &[]);
    let f3_a = native_pkg("watched", Version::new(1, 0, 1), b"watch-lib-a", true, false, None, Vec::new());
    let f3_b = native_pkg("watched", Version::new(1, 0, 1), b"watch-lib-b", true, false, None, Vec::new());
    let pkg_path = dir.join("watched.efmod");
    std::fs::write(&pkg_path, &f1).unwrap();

    let mut e = headless();
    let game_id = e.scripting().registry().game().to_string();
    let c_a = approve_native(&f3_a, &game_id, Vec::new());
    e.set_mod_policy(PresetPolicy::trusted());
    e.add_mod_source(crate::mods::DirSource::new(&dir));
    let report = e.load_mods();
    assert_eq!(report.loaded.len(), 1, "{:?}", report.failed);
    let id = report.loaded[0].1;

    // DirSource reload_mods refuses unapproved format 3 and leaves format 1 intact.
    std::fs::write(&pkg_path, &f3_a).unwrap();
    let report = e.reload_mods();
    assert_eq!(report.failed.len(), 1);
    assert!(reason_of(&report.failed[0].1).contains("not approved"), "{:?}", report.failed);
    assert!(e.scripting().package(id).is_some_and(|p| p.manifest.format_version() == 1));

    // Watcher reload refuses unapproved and changed format 3 and leaves format 1 intact.
    let mut e2 = headless();
    std::fs::write(&pkg_path, &f1).unwrap();
    e2.set_mod_policy(PresetPolicy::trusted());
    let wid = e2.load(&pkg_path).unwrap().id();
    e2.watch_package(wid, &pkg_path).unwrap();
    // Unapproved format 3 refused by watcher.
    std::fs::write(&pkg_path, &f3_a).unwrap();
    e2.run_frames(1, 0.3);
    assert!(e2.scripting().package(wid).is_some_and(|p| p.manifest.format_version() == 1));
    assert!(e2.scripting().log_lines().any(|l| l.text.contains("not approved")));
    // Changed format 3 (stale approval for f3_a) refused by watcher with hash mismatch.
    e2.set_mod_policy(ApprovalPolicy::new(PresetPolicy::trusted()).with_approval(c_a));
    std::fs::write(&pkg_path, &f3_b).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    e2.run_frames(1, 0.3);
    assert!(e2.scripting().package(wid).is_some_and(|p| p.manifest.format_version() == 1));
    assert!(e2.scripting().log_lines().any(|l| l.text.contains("package hash mismatch")));

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "efa")]
#[test]
fn folder_and_dependent_rebuild_refuse_unapproved_and_changed_native_keeping_running_mod() {
    let mut e = headless();
    e.set_mod_policy(PresetPolicy::trusted());

    // Direct LoadInput::Folder and reload_mod_input(Folder) refuse unapproved native mod.toml.
    let base_ok = efa::asm::MemSource::new()
        .with("mod.toml", "[mod]\nid = \"base\"\nversion = \"1.0.0\"\n")
        .with("src/main.efa", "export fn main() {\n    ret\n}\n");
    let base_id = e.load_input(LoadInput::Folder { label: "base", files: &base_ok, assets: &[] }).unwrap().id();

    let base_nat = efa::asm::MemSource::new().with(
        "mod.toml",
        "[mod]\nid = \"base\"\nversion = \"1.0.1\"\n[permissions]\nnative = true\n[native]\ndescriptor = \"d.efnative.json\"\n",
    );
    let err = e.reload_mod_input(LoadInput::Folder { label: "base", files: &base_nat, assets: &[] }).unwrap_err();
    assert!(
        matches!(err, LoadError::Mod(ModError::ReloadFailed { restored: true, ref cause, .. }) if cause.contains("not approved")),
        "{err:?}"
    );
    assert!(e.scripting().package(base_id).is_some_and(|p| p.manifest.format_version() == 1));

    // Dependent rebuild: `app` folder depends on `base`; change `app` to declare [native], reload `base`.
    let app_dir = std::env::temp_dir().join(format!("efe-consent-reldep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&app_dir);
    std::fs::create_dir_all(app_dir.join("base/src")).unwrap();
    std::fs::create_dir_all(app_dir.join("app/src")).unwrap();
    std::fs::write(app_dir.join("base/mod.toml"), "[mod]\nid = \"base\"\nversion = \"1.0.0\"\n").unwrap();
    std::fs::write(app_dir.join("base/src/main.efa"), "export fn main() {\n    ret\n}\n").unwrap();
    std::fs::write(app_dir.join("app/mod.toml"), "[mod]\nid = \"app\"\nversion = \"1.0.0\"\n[dependencies]\nbase = \"^1.0\"\n").unwrap();
    std::fs::write(app_dir.join("app/src/main.efa"), "export fn main() {\n    ret\n}\n").unwrap();

    let mut e2 = headless();
    e2.set_mod_policy(PresetPolicy::trusted());
    e2.add_mod_source(crate::mods::DirSource::new(&app_dir));
    let r = e2.load_mods();
    assert_eq!(r.loaded.len(), 2, "{:?}", r.failed);
    let app_id = e2.scripting().module_id("app").unwrap();

    std::fs::write(
        app_dir.join("app/mod.toml"),
        "[mod]\nid = \"app\"\nversion = \"1.0.0\"\n[dependencies]\nbase = \"^1.0\"\n[permissions]\nnative = true\n[native]\ndescriptor = \"d.efnative.json\"\n",
    )
    .unwrap();
    std::fs::write(app_dir.join("base/src/main.efa"), "export fn main() {\n    nop\n    ret\n}\n").unwrap();
    e2.run_frames(1, 0.3);
    assert!(e2.scripting().package(app_id).is_some_and(|p| p.manifest.format_version() == 1));
    assert!(e2.scripting().log_lines().any(|l| l.text.contains("not approved")));

    let _ = std::fs::remove_dir_all(&app_dir);
}

#[test]
fn rollback_and_retained_package_reinstall_enforce_consent_and_restore_previous_versions() {
    // 1. Rollback: base v1 -> v2 succeeds, dependent app v1 -> unapproved format 3 fails -> both restored.
    let base_v1 = script_pkg("base", Version::new(1, 0, 0), None, Vec::new(), &[]);
    let base_v2 = script_pkg("base", Version::new(1, 1, 0), None, Vec::new(), &[]);
    let dep = vec![Dependency { id: "base".into(), req: "^1.0".parse::<VersionReq>().unwrap() }];
    let app_v1 = script_pkg("app", Version::new(1, 0, 0), None, dep.clone(), &[]);
    let app_f3 = native_pkg("app", Version::new(1, 1, 0), b"app-lib", true, false, None, dep);

    let items = Arc::new(Mutex::new(vec![("base.efmod".into(), base_v1.clone()), ("app.efmod".into(), app_v1.clone())]));
    let mut e = headless();
    e.set_mod_policy(PresetPolicy::trusted());
    e.add_mod_source(SharedSource { items: Arc::clone(&items), dirty: Arc::new(Mutex::new(Vec::new())) });
    let r = e.load_mods();
    assert_eq!(r.loaded.len(), 2, "{:?}", r.failed);

    *items.lock().unwrap() = vec![("base.efmod".into(), base_v2.clone()), ("app.efmod".into(), app_f3)];
    let r = e.reload_mods();
    assert!(!r.failed.is_empty());
    assert!(
        r.failed
            .iter()
            .any(|(_, err)| matches!(err, ModError::ReloadFailed { restored: true, cause, .. } if cause.contains("not approved"))),
        "{:?}",
        r.failed
    );
    let base_id = e.scripting().module_id("base").unwrap();
    let app_id = e.scripting().module_id("app").unwrap();
    assert_eq!(e.scripting().package(base_id).unwrap().manifest.version, Version::new(1, 0, 0));
    assert_eq!(e.scripting().package(app_id).unwrap().manifest.version, Version::new(1, 0, 0));

    // 2. Retained-package reinstallation: app is approved pinning base v1's hash; reloading base to v2
    //    forces swap_mods to reinstall retained app, which fails DependencyMismatch and rolls both back.
    let mut e2 = headless();
    let game_id = e2.scripting().registry().game().to_string();
    let app_ins = inspect_mod(&app_v1, &ReadLimits::HARD).unwrap();
    let app_consent = approve_mod(
        &app_ins,
        ConsentDecision {
            game_id,
            grant: Grant::default(),
            native_mode: NativeMode::Off,
            native_target: None,
            dependencies: vec![ApprovedDependency {
                id: "base".into(),
                version: "1.0.0".into(),
                package_hash: *blake3::hash(&base_v1).as_bytes(),
            }],
            user_provided: false,
        },
    )
    .unwrap();
    e2.set_mod_policy(ApprovalPolicy::new(PresetPolicy::trusted()).with_approval(app_consent));
    let app_v1_keep = app_v1.clone();
    let items2 = Arc::new(Mutex::new(vec![("base.efmod".into(), base_v1), ("app.efmod".into(), app_v1)]));
    e2.add_mod_source(SharedSource { items: Arc::clone(&items2), dirty: Arc::new(Mutex::new(Vec::new())) });
    let r = e2.load_mods();
    assert_eq!(r.loaded.len(), 2, "{:?}", r.failed);

    *items2.lock().unwrap() = vec![("base.efmod".into(), base_v2), ("app.efmod".into(), app_v1_keep)];
    let r = e2.reload_mods();
    assert!(
        r.failed.iter().any(
            |(_, err)| matches!(err, ModError::ReloadFailed { restored: true, cause, .. } if cause.contains("dependency `base` mismatch"))
        ),
        "{:?}",
        r.failed
    );
    let base_id = e2.scripting().module_id("base").unwrap();
    let app_id = e2.scripting().module_id("app").unwrap();
    assert_eq!(e2.scripting().package(base_id).unwrap().manifest.version, Version::new(1, 0, 0));
    assert_eq!(e2.scripting().package(app_id).unwrap().manifest.version, Version::new(1, 0, 0));
}

#[path = "consent_request_tests.rs"]
mod requests;
