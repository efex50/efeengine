//! Ensures no preset grants `native` and the engine refuses format 3 packages cleanly.

use std::collections::BTreeMap;

use efemod::native::{HashAlgorithm, LibraryLocation, NativeManifest, NativePlatform, blake3_hex};
use efemod::{Manifest, Package, Version};
use efevm::{FuncType, FunctionBuilder, ModuleBuilder, ValType};

use super::{Built, ModPolicy, ModRequest, PresetPolicy};
use crate::engine::Engine;
use crate::engine::EngineConfig;
use crate::engine::scripting::load::LoadInput;
use crate::engine::scripting::types::ModError;
use crate::mods::LoadError;

fn format3_package_bytes(id: &str, lib_bytes: &[u8]) -> (Manifest, Vec<u8>) {
    let lib_path = format!("native/x86_64-unknown-linux-gnu/lib{id}.so");
    let desc = format!(
        "{{\n  \"abi\": 1,\n  \"id\": \"{id}\",\n  \"version\": \"1.0.0\",\n  \"flags\": 0,\n  \"layouts\": [],\n  \"functions\": [],\n  \"platforms\": [\n    {{\n      \"target\": \"x86_64-unknown-linux-gnu\",\n      \"library\": {{\"mode\": \"embedded\", \"path\": \"{lib_path}\"}},\n      \"hash_algorithm\": \"blake3\",\n      \"hash\": \"{}\",\n      \"size\": {},\n      \"abi_exports\": {{\"describe\": \"efe_native_describe_v1\", \"create\": \"efe_native_create_v1\", \"destroy\": \"efe_native_destroy_v1\", \"call\": \"efe_native_call_v1\"}},\n      \"exports\": []\n    }}\n  ]\n}}\n",
        blake3_hex(lib_bytes),
        lib_bytes.len()
    );
    let desc_bytes = desc.into_bytes();
    let mut manifest = Manifest::new(id, Version::new(1, 0, 0));
    manifest.permissions.native = true;
    manifest.native = Some(NativeManifest {
        abi: 1,
        required: true,
        has_fallback: false,
        descriptor_hash: blake3_hex(&desc_bytes),
        platforms: vec![NativePlatform {
            target: "x86_64-unknown-linux-gnu".into(),
            library: LibraryLocation::Embedded { path: lib_path.clone() },
            hash_algorithm: HashAlgorithm::Blake3,
            hash: blake3_hex(lib_bytes),
            size: lib_bytes.len() as u64,
        }],
    });
    let mut mb = ModuleBuilder::new();
    let mut fb = FunctionBuilder::new(1);
    fb.ret(0);
    let f = mb.add_func(FuncType::new([ValType::F32], []), fb);
    mb.export_func("frame", f);
    let module = mb.finish().unwrap().encode();
    let mut embedded = BTreeMap::new();
    embedded.insert(lib_path, lib_bytes.to_vec());
    let pkg = Package::write_with_native(&manifest, &module, None, &BTreeMap::new(), Some((&desc_bytes, &embedded))).unwrap();
    (manifest, pkg)
}

fn format1_package_bytes(id: &str) -> Vec<u8> {
    let manifest = Manifest::new(id, Version::new(1, 0, 0));
    let mut mb = ModuleBuilder::new();
    let mut fb = FunctionBuilder::new(1);
    fb.ret(0);
    let f = mb.add_func(FuncType::new([ValType::F32], []), fb);
    mb.export_func("frame", f);
    let module = mb.finish().unwrap().encode();
    Package::write(&manifest, &module, &BTreeMap::new()).unwrap()
}

#[test]
fn no_preset_grants_native_permission() {
    let (manifest, _) = format3_package_bytes("natmod", b"fake-so-bytes");
    let req = ModRequest { manifest: &manifest, imports: &[], events: &[], components: &[] };

    for mut policy in [PresetPolicy::restricted(), PresetPolicy::visual(), PresetPolicy::trusted()] {
        let err = policy.grant(&req).unwrap_err();
        assert!(err.contains("native"), "expected native refusal, got: {err}");
    }

    assert!(PresetPolicy::trusted().with("native").validate().is_err());
    assert!(PresetPolicy::trusted().with("native").grant(&req).is_err());
}

#[test]
fn engine_refuses_format3_without_partial_load_or_replacing_existing_mod() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    engine.set_mod_policy(PresetPolicy::trusted());
    let (manifest, f3_bytes) = format3_package_bytes("natmod", b"fake-so-bytes");

    // check_package refuses format 3.
    let err = engine.scripting_mut().check_package(&f3_bytes).unwrap_err();
    assert!(matches!(err, ModError::Denied { ref reason, .. } if reason.contains("format_version 3")), "{err:?}");

    // load_input refuses format 3 and leaves no loaded module behind.
    let err = engine.load_input(LoadInput::Package { label: "natmod.efmod", bytes: &f3_bytes }).unwrap_err();
    assert!(matches!(err, LoadError::Mod(ModError::Denied { ref reason, .. }) if reason.contains("format_version 3")), "{err:?}");
    assert!(engine.scripting().modules().iter().all(|m| !m.loaded || m.name != manifest.id));

    // Loading a format 1 mod and attempting to reload it with format 3 leaves format 1 intact.
    let f1_bytes = format1_package_bytes("natmod");
    let id = engine.load_input(LoadInput::Package { label: "natmod.efmod", bytes: &f1_bytes }).unwrap().id();
    let err = engine.reload_mod_input(LoadInput::Package { label: "natmod.efmod", bytes: &f3_bytes }).unwrap_err();
    assert!(matches!(err, LoadError::Mod(ModError::Denied { ref reason, .. }) if reason.contains("format_version 3")), "{err:?}");
    assert!(engine.scripting().package(id).is_some_and(|p| p.manifest.format_version() == 1));
    let _ = std::mem::size_of::<Built>();
}

#[cfg(feature = "efa")]
#[test]
fn build_folder_refuses_native_mod_toml() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    let src = efa::asm::MemSource::new().with(
        "mod.toml",
        "[mod]\nid = \"natmod\"\nversion = \"1.0.0\"\n[permissions]\nnative = true\n[native]\ndescriptor = \"d.efnative.json\"\n",
    );
    let err = match engine.scripting_mut().build_folder("natmod", &src, &[], None) {
        Err(e) => e,
        Ok(_) => panic!("expected format 3 folder refusal"),
    };
    assert!(matches!(err, ModError::Denied { ref reason, .. } if reason.contains("format_version 3")), "{err:?}");
}
