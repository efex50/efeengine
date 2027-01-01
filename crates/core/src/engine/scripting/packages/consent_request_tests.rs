use super::*;
use crate::mods::consent_request::{
    AnswerError, Choice, ChoiceUnavailable, ConsentChange, ConsentChoice, ConsentContext, ConsentPermission, ConsentState,
    NativeRiskAccepted, RiskLevel as RequestRisk, consent_plain_text,
};
use crate::mods::consent_store::ConsentStore;

fn context() -> ConsentContext<'static> {
    ConsentContext {
        game_id: "test",
        source: "Local mods",
        native_target: Some(TARGET),
        native_host_mode: None,
        browser: false,
        grant: Grant::default(),
        dependencies: &[],
        user_provided: true,
    }
}

fn reason(view: &crate::mods::consent_request::ConsentView, choice: ConsentChoice) -> Option<ChoiceUnavailable> {
    view.options.iter().find(|option| option.choice == choice).unwrap().unavailable
}

#[test]
fn options_are_bound_to_content_and_host() {
    use ChoiceUnavailable::*;
    use ConsentChoice::*;
    let store = ConsentStore::new("test");
    let ver = Version::new(1, 0, 0);
    let bytes = native_pkg("fastmath", ver.clone(), b"library", false, true, None, vec![]);
    let inspected = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();
    let request = store.request(&inspected, context()).unwrap();
    assert_eq!(request.view().libraries[0].digest, request.view().libraries[0].full_digest[..12]);
    assert_eq!(reason(request.view(), RunScript), Some(NativePackage));
    assert_eq!(reason(request.view(), Deny), None);
    assert_eq!(reason(request.view(), RunFallback), None);
    assert_eq!(reason(request.view(), AllowNative), None);
    assert!(request.answer(Choice::Deny, &bytes, &context(), None).unwrap().approval().is_none());
    assert_eq!(request.answer(Choice::Fallback, &bytes, &context(), None).unwrap().approval().unwrap().native_mode, NativeMode::WasmOnly);
    let choice = Choice::Native(NativeRiskAccepted::player_confirmed());
    assert_eq!(request.answer(choice, &bytes, &context(), None).unwrap().approval().unwrap().native_mode, NativeMode::InProcess);
    assert_eq!(request.answer(choice, b"changed", &context(), None).unwrap_err(), AnswerError::ContentChanged);
    for wrong in
        [ConsentContext { game_id: "another", ..context() }, ConsentContext { native_target: Some("aarch64-apple-darwin"), ..context() }]
    {
        assert_eq!(request.answer(choice, &bytes, &wrong, None).unwrap_err(), AnswerError::HostChanged);
    }

    for (ctx, want) in [
        (ConsentContext { browser: true, ..context() }, Browser),
        (ConsentContext { native_target: None, ..context() }, HostDisabled),
        (ConsentContext { native_host_mode: Some(NativeMode::WasmOnly), ..context() }, HostDisabled),
        (ConsentContext { native_target: Some("aarch64-apple-darwin"), ..context() }, MissingTarget),
    ] {
        let request = store.request(&inspected, ctx).unwrap();
        assert_eq!(reason(request.view(), AllowNative), Some(want));
    }
    for (required, fallback, want) in [(true, true, NativeRequired), (false, false, NoFallback)] {
        let bytes = native_pkg("fastmath", ver.clone(), b"library", required, fallback, None, vec![]);
        let inspected = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();
        let request = store.request(&inspected, context()).unwrap();
        assert_eq!(reason(request.view(), RunFallback), Some(want));
        assert_eq!(request.answer(Choice::Fallback, &bytes, &context(), None).unwrap_err(), AnswerError::Unavailable);
    }
    let bytes = script_pkg("ordinary", ver.clone(), None, vec![], &[]);
    let inspected = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();
    let request = store.request(&inspected, context()).unwrap();
    assert_eq!(reason(request.view(), AllowNative), Some(ScriptOnly));
    assert_eq!(reason(request.view(), RunFallback), Some(ScriptOnly));
    assert_eq!(reason(request.view(), RunScript), None);
    assert!(request.answer(Choice::Script, &bytes, &context(), None).unwrap().approval().is_some());

    let bytes = script_pkg("ordinary", ver, None, vec![], &["unknown"]);
    let inspected = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();
    let request = store.request(&inspected, context()).unwrap();
    assert_eq!(reason(request.view(), RunScript), Some(Policy));
}

#[test]
fn display_text_is_bounded_plain_and_keeps_identity() {
    let bytes = script_pkg("real_id", Version::new(1, 0, 0), None, vec![], &["unknown"]);
    let mut inspected = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();
    let store = ConsentStore::new("test");
    inspected.manifest.name = Some(format!("\u{202e}\u{200b}\u{2066}\u{061c}\n<b>{}", "x".repeat(1024 * 1024)));
    let request = store.request(&inspected, context()).unwrap();
    assert_eq!(request.view().id, "real_id");
    assert!(request.view().name.starts_with("<b>"));
    assert!(request.view().name.ends_with('…'));
    assert_eq!(request.view().name.chars().count(), 160);
    let [ConsentPermission { risk, id, .. }] = request.view().permissions.as_slice() else { panic!() };
    assert_eq!((*risk, id.as_str()), (RequestRisk::High, "unknown"));
    assert_eq!(consent_plain_text("\n\u{200d}\u{200f}"), "—");
    inspected.manifest.name = Some("another_mod_id".into());
    let request = store.request(&inspected, context()).unwrap();
    assert_eq!((request.view().name.as_str(), request.view().id.as_str()), ("another_mod_id", "real_id"));
}

#[test]
fn changes_include_content_library_version_permission_and_dependency() {
    let ver = Version::new(1, 0, 0);
    let bytes = native_pkg("fastmath", ver.clone(), b"original", false, true, None, vec![]);
    let inspected = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();
    let mut store = ConsentStore::new("test");
    let request = store.request(&inspected, context()).unwrap();
    let answer = request.answer(Choice::Fallback, &bytes, &context(), None).unwrap();
    store.save(answer).unwrap();
    assert_eq!(store.request(&inspected, context()).unwrap().view().state, ConsentState::Approved);

    let content = native_pkg("fastmath", ver.clone(), b"original", false, true, Some("new description"), vec![]);
    let library = native_pkg("fastmath", ver.clone(), b"replacement", false, true, None, vec![]);
    let version = native_pkg("fastmath", Version::new(2, 0, 0), b"original", false, true, None, vec![]);
    let dep = Dependency { id: "other".into(), req: "*".parse::<VersionReq>().unwrap() };
    let dep_bytes = native_pkg("fastmath", ver, b"original", false, true, None, vec![dep]);
    let deps = [ApprovedDependency { id: "other".into(), version: "1.0.0".into(), package_hash: [8; 32] }];
    for (pkg, supplied, check) in [(content, &[][..], 0), (library, &[][..], 1), (version, &[][..], 2), (dep_bytes, &deps[..], 3)] {
        let fresh = inspect_mod(&pkg, &ReadLimits::HARD).unwrap();
        let request = store.request(&fresh, ConsentContext { dependencies: supplied, ..context() }).unwrap();
        assert_eq!(request.view().state, ConsentState::ChangedSinceApproval);
        assert!(request.view().changes.iter().any(|change| match check {
            0 => matches!(change, ConsentChange::Package),
            1 => matches!(change, ConsentChange::Library),
            2 => matches!(change, ConsentChange::Version(old) if old == "1.0.0"),
            3 => matches!(change, ConsentChange::Dependency(dep) if dep.id == "other"),
            _ => false,
        }));
    }
    let mut new = inspected.clone();
    new.manifest.permissions.shader.loops = true;
    new.manifest.permissions.budget = Some(1000);
    let request = store.request(&new, context()).unwrap();
    assert_eq!(request.view().state, ConsentState::ChangedSinceApproval);
    assert!(request.view().changes.contains(&ConsentChange::PermissionAdded("shader.loops".into())));
    assert!(request.view().changes.contains(&ConsentChange::Limits));
}

#[test]
fn store_rejects_damage_and_remembers_exact_denials() {
    use crate::mods::consent_store::StoreError;
    let bytes = script_pkg("ordinary", Version::new(1, 0, 0), None, vec![], &[]);
    let changed = script_pkg("ordinary", Version::new(1, 0, 1), None, vec![], &[]);
    let inspected = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();
    let mut store = ConsentStore::new("test");
    let request = store.request(&inspected, context()).unwrap();
    store.save(request.answer(Choice::Script, &bytes, &context(), None).unwrap()).unwrap();
    let encoded = store.encode().unwrap();
    assert_eq!(ConsentStore::open("test", &encoded).unwrap().list().count(), 1);
    let mut corrupt = encoded.clone();
    for i in 0..encoded.len() {
        corrupt[i] ^= 1;
        assert!(store.refresh(&corrupt).is_err(), "accepted byte corruption at {i}");
        assert_eq!(store.list().count(), 0);
        corrupt[i] = encoded[i];
    }
    let future = String::from_utf8(encoded).unwrap().replacen(r#""version":1"#, r#""version":2"#, 1);
    assert!(matches!(store.refresh(future.as_bytes()), Err(StoreError::UnknownVersion(2))));

    store.save(request.answer(Choice::Deny, &bytes, &context(), None).unwrap()).unwrap();
    let mut store = ConsentStore::open("test", &store.encode().unwrap()).unwrap();
    assert_eq!(store.request(&inspected, context()).unwrap().view().state, ConsentState::Denied);
    assert!(store.get("ordinary").is_none());
    let changed = inspect_mod(&changed, &ReadLimits::HARD).unwrap();
    assert_eq!(store.request(&changed, context()).unwrap().view().state, ConsentState::NeverAsked);
    let before = store.revision();
    assert!(store.revoke("ordinary"));
    assert_ne!(store.revision(), before);
    assert_eq!(store.request(&inspected, context()).unwrap().view().state, ConsentState::NeverAsked);
}

#[test]
fn file_store_merges_two_writers_and_preserves_damage() {
    use std::path::PathBuf;
    let path = PathBuf::from(format!("consent-two-writers-{}.json", std::process::id()));
    let mut first = ConsentStore::new("test");
    let mut second = ConsentStore::new("test");
    for (id, store) in [("first", &mut first), ("second", &mut second)] {
        let bytes = script_pkg(id, Version::new(1, 0, 0), None, vec![], &[]);
        let inspected = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();
        let answer = store.request(&inspected, context()).unwrap().answer(Choice::Script, &bytes, &context(), None).unwrap();
        store.save_file(&path, answer).unwrap();
    }
    assert_eq!(second.list().map(|row| row.mod_id.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    first.revoke_file(&path, "first").unwrap();
    second.load_file(&path).unwrap();
    assert_eq!(second.list().map(|row| row.mod_id.as_str()).collect::<Vec<_>>(), ["second"]);
    std::fs::write(&path, b"damaged").unwrap();
    assert!(second.revoke_file(&path, "second").is_err());
    assert_eq!(second.list().count(), 0);
    assert_eq!(std::fs::read(&path).unwrap(), b"damaged");
    let backup = second.archive_invalid_file(&path, ".damaged").unwrap();
    assert_eq!(std::fs::read(&backup).unwrap(), b"damaged");
    assert!(!path.exists());
    std::fs::remove_file(backup).unwrap();
}

#[test]
fn the_normal_loader_requires_consent_and_revocation_unloads() {
    use crate::mods::consent_store::{Revocation, revoke_loaded_consent};
    let bytes = native_pkg("fastmath", Version::new(1, 0, 0), b"unused library", false, true, None, vec![]);
    let inspected = inspect_mod(&bytes, &ReadLimits::HARD).unwrap();
    let mut engine = headless();
    let ctx = ConsentContext { game_id: engine.scripting().registry().game(), native_target: None, ..context() };
    let mut store = ConsentStore::new(ctx.game_id);
    let request = store.request(&inspected, context_for(&ctx)).unwrap();
    let answer = request.answer(Choice::Fallback, &bytes, &ctx, None).unwrap();

    engine.set_mod_policy(store.approval_policy());
    let load = LoadInput::Package { label: "fastmath", bytes: &bytes };
    assert!(engine.load_input(load).unwrap_err().to_string().contains("consent required"));
    store.save(answer).unwrap();
    engine.set_mod_policy(store.approval_policy());
    let id = engine.load_input(LoadInput::Package { label: "fastmath", bytes: &bytes }).unwrap().id();
    assert_eq!(engine.scripting().native_selection(id).unwrap().backend.as_str(), "efvm_fallback");
    assert!(matches!(revoke_loaded_consent(&mut engine, &mut store, "fastmath").unwrap(), Revocation::Unloaded(ids) if ids == [id]));
    assert!(engine.scripting().module_id("fastmath").is_none());
    assert!(store.get("fastmath").is_none());
}

fn context_for<'a>(ctx: &ConsentContext<'a>) -> ConsentContext<'a> {
    ConsentContext { grant: ctx.grant.clone(), ..*ctx }
}

#[cfg(feature = "buke")]
#[test]
fn consent_is_absent_from_the_script_registry_and_buke_imports() {
    let engine = headless();
    assert!(!engine.export_api_index().contains("consent"));
    let attempted = "from engine import consent\n\nfunc frame(dt: float):\n    consent.revoke()\n";
    let error = buke::compile_with(attempted, "untrusted.buke", &engine.api_index(), &buke::CompileOptions::default()).err().unwrap();
    assert!(format!("{error:?}").contains("consent"));
}

#[cfg(feature = "wasm-mods")]
#[test]
fn wasm_mod_cannot_import_consent() {
    let engine = headless();
    let namespace = b"engine.consent";
    let name = b"revoke";
    let mut import = vec![1, namespace.len() as u8];
    import.extend(namespace);
    import.push(name.len() as u8);
    import.extend(name);
    import.extend([0, 0]); // Function import, type index 0.
    let mut wasm = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0".to_vec();
    wasm.extend([2, import.len() as u8]);
    wasm.extend(import);
    let error = efe_wasm::translate(&wasm, &engine.api_index(), &Default::default()).err().unwrap();
    assert!(error.to_string().contains("consent"), "{error}");
}
