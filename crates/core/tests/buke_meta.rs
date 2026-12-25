//! Runtime metadata (`BKRM` v2) on its way through packages: it round-trips, it is bound to its
//! module, B2 packages with v1 root maps still run, and a bad file never replaces a live module.
#![cfg(all(feature = "buke", feature = "efa"))]

use efeengine_core::buke;
use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efa::asm::MemSource;
use efeengine_core::efa::mod_folder::{BuildLimits, BuiltMod, build_mod};
use efeengine_core::efemod::Package;
use efeengine_core::mods::{Grant, LoadInput, Loaded, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ModuleId, ScriptBackend};

/// Collects several times per frame while a global list holds strings: only right root maps
/// keep `keep[9]` alive.
const CHURN: &str = "\
var keep: List[str] = []
func init():
    for i in 0..10:
        keep.push(\"k\" + str(i))
func frame(dt: float):
    for i in 0..20000:
        var s := \"x\" + str(i)
    print(\"TAG \" + keep[9])
";

fn engine() -> Engine {
    let cfg = EngineConfig { script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() }, ..EngineConfig::headless() };
    let mut e = Engine::with_config(cfg).expect("headless engine");
    e.scripting_mut().set_backend(ScriptBackend::Interpreter, JitConfig::default());
    e.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant { budget: 2_000_000_000, ..Default::default() }));
    e
}

fn build(tag: &str) -> BuiltMod {
    let files = MemSource::new()
        .with("mod.toml", "[mod]\nid = \"hold\"\nversion = \"1.0.0\"\n\n[build]\nentry = \"src/main.buke\"\n")
        .with("src/main.buke", &CHURN.replace("TAG", tag));
    build_mod(&files, Some(&engine().api_index()), &[], &BuildLimits::default()).unwrap_or_else(|err| panic!("{err}"))
}

fn package(built: &BuiltMod, roots: Option<&[u8]>) -> Vec<u8> {
    Package::write_with_roots(&built.manifest, &built.module.encode(), roots, &built.assets).expect("write")
}

fn count(e: &Engine, line: &str) -> usize {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Info && l.text == line).count()
}

fn load(e: &mut Engine, bytes: &[u8]) -> Result<ModuleId, String> {
    match e.load_input(LoadInput::Package { label: "hold", bytes }) {
        Ok(Loaded::Package(id)) => Ok(id),
        Ok(other) => panic!("a package, got {other:?}"),
        Err(err) => Err(err.to_string()),
    }
}

#[test]
fn packed_metadata_roundtrip() {
    let built = build("v2");
    let raw = built.roots.as_deref().expect("module.roots");
    let sent = buke::metadata::decode(raw).expect("decode");
    assert_eq!(sent.version, buke::metadata::META_VERSION_V2);

    let mut e = engine();
    let id = load(&mut e, &package(&built, Some(raw))).unwrap();
    assert_eq!(*e.scripting().buke_meta(id).expect("installed metadata"), sent.meta);
    e.run_frames(3, 1.0 / 60.0);
    assert_eq!(count(&e, "[hold] v2 k9"), 3);
    let st = e.scripting().buke_stats(id).expect("a heap");
    assert!(st.collections > 0 && st.skipped_collections == 0, "{st:?}");
}

#[test]
fn mismatched_metadata_rejected() {
    let (a, b) = (build("a"), build("bb"));
    let raw = a.roots.as_deref().unwrap();
    let meta = buke::metadata::decode(raw).unwrap().meta;
    let mut e = engine();
    // the metadata of another module, no digest at all, and a truncated file
    for (roots, needle) in [
        (b.roots.clone().unwrap(), "digest mismatch"),
        (meta.encode_v2(None), "missing module digest"),
        (raw[..raw.len() / 2].to_vec(), "invalid module.roots"),
    ] {
        let err = load(&mut e, &package(&a, Some(&roots))).unwrap_err();
        assert!(err.contains(needle), "expected `{needle}` in `{err}`");
        assert_eq!(e.scripting().module_id("hold"), None, "nothing stays loaded");
    }
    load(&mut e, &package(&a, Some(raw))).expect("the right file still loads");
}

#[test]
fn legacy_b2_package_runs() {
    let built = build("old");
    let v1 = buke::metadata::decode(built.roots.as_deref().unwrap()).unwrap().meta.roots.encode();
    let mut e = engine();
    let id = load(&mut e, &package(&built, Some(&v1))).unwrap();
    assert!(e.scripting().buke_meta(id).is_none(), "v1 has root maps only");
    e.run_frames(3, 1.0 / 60.0);
    assert_eq!(count(&e, "[hold] old k9"), 3);
    let st = e.scripting().buke_stats(id).unwrap();
    assert!(st.collections > 0 && st.skipped_collections == 0, "{st:?}");

    // without any `module.roots` it runs too; its collections are skipped
    let mut e = engine();
    let id = load(&mut e, &package(&built, None)).unwrap();
    e.run_frames(1, 1.0 / 60.0);
    assert_eq!(count(&e, "[hold] old k9"), 1);
    let st = e.scripting().buke_stats(id).unwrap();
    assert!(st.collections == 0 && st.skipped_collections > 0, "{st:?}");
}

#[test]
fn failed_reload_keeps_the_old_module() {
    let (old, new) = (build("old"), build("new"));
    let mut e = engine();
    load(&mut e, &package(&old, old.roots.as_deref())).unwrap();
    e.run_frames(1, 1.0 / 60.0);

    // new code with the old code's metadata
    let bad = package(&new, old.roots.as_deref());
    let err = e.reload_mod_input(LoadInput::Package { label: "hold", bytes: &bad }).unwrap_err().to_string();
    assert!(err.contains("digest mismatch"), "{err}");
    e.run_frames(2, 1.0 / 60.0);
    assert_eq!((count(&e, "[hold] old k9"), count(&e, "[hold] new k9")), (3, 0));
    let id = e.scripting().module_id("hold").expect("still loaded");
    assert!(e.scripting().buke_meta(id).is_some(), "the old module has its metadata");

    let good = package(&new, new.roots.as_deref());
    e.reload_mod_input(LoadInput::Package { label: "hold", bytes: &good }).unwrap_or_else(|err| panic!("{err}"));
    e.run_frames(1, 1.0 / 60.0);
    assert_eq!(count(&e, "[hold] new k9"), 1);
}

/// Whatever happens to the file, checking it against the module returns; it never panics.
#[test]
fn damaged_metadata_never_panics() {
    use buke::metadata::{decode, validate_decoded_for_module};
    let built = build("x");
    let raw = built.roots.clone().unwrap();
    let digest = decode(&raw).unwrap().module_digest;
    let check = |bytes: &[u8]| match decode(bytes) {
        Ok(d) => validate_decoded_for_module(&d, &built.module, digest, true, buke::abi::META_REQUIRED_FUNCS).is_ok(),
        Err(_) => false,
    };
    assert!(check(&raw));
    for cut in 0..raw.len() {
        assert!(!check(&raw[..cut]), "a file cut at {cut} was accepted");
    }
    for i in 0..raw.len() {
        for bit in 0..8 {
            let mut m = raw.clone();
            m[i] ^= 1 << bit;
            check(&m);
        }
    }
}

/// A module that uses boxed values cannot run on root maps alone: every way in refuses it.
#[test]
fn value_functions_need_v2_metadata() {
    use efeengine_core::efevm::ModuleBuilder;
    let api = engine().api_index();
    let ty = api.function("buke", "get_attr").expect("registered").func_type();
    let mut mb = ModuleBuilder::new();
    mb.import("buke", "get_attr", ty);
    let module = mb.finish().unwrap();
    let mut e = engine();
    let err = e.load_module("plain", &module.encode()).unwrap_err().to_string();
    assert!(err.contains("buke.get_attr") && err.contains("v2"), "{err}");

    let built = build("x");
    let v1 = buke::abi::RootMaps::default().encode();
    for roots in [None, Some(&v1[..])] {
        let bytes = Package::write_with_roots(&built.manifest, &module.encode(), roots, &built.assets).unwrap();
        let err = load(&mut e, &bytes).unwrap_err();
        assert!(err.contains("requires BKRM v2"), "{err}");
    }
}
