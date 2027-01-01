use efeengine_core::efemod::{Manifest, ModInspection, Version};
use efeengine_core::mods::{Grant, consent_request::ConsentContext, consent_store::ConsentStore};

use super::*;

fn script_request() -> ConsentRequest {
    let inspection = ModInspection {
        manifest: Manifest::new("test_mod", Version::new(1, 0, 0)),
        package_hash: [0; 32],
        imports: Vec::new(),
        provides: Vec::new(),
        systems: Vec::new(),
        components: Vec::new(),
        native: None,
        warnings: Vec::new(),
    };
    ConsentStore::new("test")
        .request(
            &inspection,
            ConsentContext {
                game_id: "test",
                source: "Test",
                native_target: None,
                native_host_mode: None,
                browser: false,
                grant: Grant::default(),
                dependencies: &[],
                user_provided: true,
            },
        )
        .unwrap()
}

#[test]
fn escape_closes_once_with_no_decision_and_next_mod_can_open() {
    let mut screen = ModConsent::default();
    screen.open(script_request()).unwrap();
    assert!(screen.open(script_request()).is_err());
    screen.input(true, 0, false, false);
    assert!(screen.take_reply().unwrap().choice.is_none());
    assert!(screen.take_reply().is_none());
    screen.open(script_request()).unwrap();
    screen.input(false, 0, false, false);
    screen.input(false, 0, true, true);
    assert_eq!(screen.take_reply().unwrap().choice, Some(Choice::Deny));
}

#[test]
fn held_enter_never_confirms_the_warning() {
    let mut screen = ModConsent::default();
    screen.open(script_request()).unwrap();
    let open = screen.open.as_mut().unwrap();
    open.actions = vec![Action::Select(ConsentChoice::AllowNative)];
    screen.input(false, 0, false, false);
    screen.input(false, 0, true, true);
    screen.input(false, 1, true, true);
    screen.act(Action::Confirm);
    assert!(screen.take_reply().is_none());
    screen.input(false, 0, false, false);
    screen.input(false, 0, true, true);
    assert!(matches!(screen.take_reply().unwrap().choice, Some(Choice::Native(_))));
}

#[test]
fn every_label_has_a_default_and_an_override() {
    let mut labels = ConsentLabels::default();
    for &key in TextKey::ALL {
        assert!(!labels.get(key).trim().is_empty());
        labels.set(key, "translation");
        assert_eq!(labels.get(key), "translation");
    }
}
