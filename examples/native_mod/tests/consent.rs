#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeMap;

use efeengine_core::efevm::{FuncType, FunctionBuilder, ModuleBuilder, ValType};
use efeengine_core::mods::consent_request::{Choice, ConsentState};
use efeengine_core::mods::consent_store::{ConsentStore, Revocation, revoke_to_fallback};
use efeengine_core::prelude::{Engine, EngineConfig};
use efemod::native::{HashAlgorithm, LibraryLocation, NativeManifest, NativePlatform, blake3_hex};
use efemod::{Manifest, Package, Version};
use native_mod::launcher;

const GAME: &str = "native_mod";
const TARGET: &str = "x86_64-unknown-linux-gnu";

fn package() -> Vec<u8> {
    let mut builder = ModuleBuilder::new();
    let mut frame = FunctionBuilder::new(1);
    frame.ret(0);
    let id = builder.add_func(FuncType::new([ValType::F32], []), frame);
    builder.export_func("frame", id);
    let module = builder.finish().unwrap().encode();
    let bytes = b"this library must never be opened for the fallback";
    let hash = blake3_hex(bytes);
    let path = format!("native/{TARGET}/libconsent.so");
    let json = serde_json::json!({
        "abi": 1, "id": "reviewed", "version": "1.0.0", "flags": 0, "layouts": [], "functions": [],
        "platforms": [{
            "target": TARGET, "library": {"mode": "embedded", "path": path}, "hash_algorithm": "blake3",
            "hash": hash, "size": bytes.len(), "exports": [],
            "abi_exports": {"describe": "efe_native_describe_v1", "create": "efe_native_create_v1",
                "destroy": "efe_native_destroy_v1", "call": "efe_native_call_v1"}
        }]
    });
    let descriptor = serde_json::to_vec(&json).unwrap();
    let mut manifest = Manifest::new("reviewed", Version::new(1, 0, 0));
    manifest.permissions.native = true;
    manifest.native = Some(NativeManifest {
        abi: 1,
        required: false,
        has_fallback: true,
        descriptor_hash: blake3_hex(&descriptor),
        platforms: vec![NativePlatform {
            target: TARGET.into(),
            library: LibraryLocation::Embedded { path: path.clone() },
            hash_algorithm: HashAlgorithm::Blake3,
            hash,
            size: bytes.len() as u64,
        }],
    });
    Package::write_with_native(&manifest, &module, None, &BTreeMap::new(), Some((&descriptor, &BTreeMap::from([(path, bytes.to_vec())]))))
        .unwrap()
}

#[test]
fn launcher_persists_a_fallback_for_a_fresh_headless_game() {
    let root = std::env::current_dir().unwrap().join(format!("native-mod-consent-test-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let package_path = root.join("reviewed.efmod");
    let store_path = root.join("approvals.json");
    std::fs::write(&package_path, package()).unwrap();
    let mut launcher_store = ConsentStore::new(GAME);
    let request = launcher::review(&package_path, &launcher_store).unwrap();
    assert_eq!(request.view().state, ConsentState::NeverAsked);
    launcher::answer(&package_path, &store_path, &mut launcher_store, &request, Choice::Fallback).unwrap();

    let mut game_store = ConsentStore::new(GAME);
    let mut game = Engine::with_config(EngineConfig { title: GAME.into(), ..EngineConfig::headless() }).unwrap();
    game_store.load_file(&store_path).unwrap();
    assert_eq!(launcher::review(&package_path, &game_store).unwrap().view().state, ConsentState::Approved);
    game.set_mod_policy(game_store.approval_policy());
    let module = game.load(&package_path).unwrap().id();
    game.run_frames(2, 1.0 / 60.0);
    assert_eq!(game.scripting().native_selection(module).unwrap().backend.as_str(), "efvm_fallback");

    let fallback = game_store.get("reviewed").unwrap().clone();
    game_store.revoke_file(&store_path, "reviewed").unwrap();
    let result = revoke_to_fallback(&mut game, &mut game_store, "reviewed", &package(), &fallback).unwrap();
    assert!(matches!(result, Revocation::Fallback));
    game.run_frames(2, 1.0 / 60.0);
    assert_eq!(game.scripting().native_selection(module).unwrap().backend.as_str(), "efvm_fallback");
    assert!(result.warning().contains("cannot be undone"));
    assert!(game_store.get("reviewed").is_none());
    let mut next = ConsentStore::new(GAME);
    next.load_file(&store_path).unwrap();
    assert_eq!(launcher::review(&package_path, &next).unwrap().view().state, ConsentState::NeverAsked);

    std::fs::remove_file(&package_path).unwrap();
    std::fs::remove_file(&store_path).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn a_damaged_mod_does_not_hide_the_others() {
    let root = std::env::current_dir().unwrap().join(format!("native-mod-damaged-test-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let (damaged, good) = (root.join("a.efmod"), root.join("b.efmod"));
    std::fs::write(&damaged, b"not a package").unwrap();
    std::fs::write(&good, package()).unwrap();
    let (requests, refused) = launcher::review_all(launcher::packages(&root).unwrap(), &ConsentStore::new(GAME));
    assert_eq!(requests.iter().map(|(path, _)| path).collect::<Vec<_>>(), [&good]);
    assert!(refused.len() == 1 && refused[0].starts_with("a.efmod: "), "{refused:?}");
    std::fs::remove_file(&damaged).unwrap();
    std::fs::remove_file(&good).unwrap();
    std::fs::remove_dir(root).unwrap();
}
