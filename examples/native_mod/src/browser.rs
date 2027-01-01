//! Browser build of the same consent screen and portable mod.

use std::sync::{Arc, Mutex};

use efeengine_core::mods::LoadInput;
use efeengine_core::mods::consent_request::consent_plain_text;
use efeengine_core::mods::consent_store::ConsentStore;
use efeengine_core::prelude::*;
use efeengine_platform::fs::{self, Key, UserStorage};
use efeengine_ui::UiPlugin;
use efeengine_ui::mod_consent::{ModConsent, ModConsentPlugin};
use wasm_bindgen::prelude::wasm_bindgen;

use crate::{GAME, context, inspect, start_caller};

type PendingWrite = Arc<Mutex<Option<Result<ConsentStore, String>>>>;

struct Browser {
    bytes: Arc<[u8]>,
    storage: Arc<dyn UserStorage>,
    key: Key,
    store: ConsentStore,
    pending: Option<PendingWrite>,
    backend: Option<String>,
}

fn output(status: &str, message: &str) {
    if let Some(element) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id("out")) {
        element.set_text_content(Some(message));
        let _ = element.set_attribute("data-status", status);
    }
}

fn load(engine: &mut Engine, bytes: &[u8], store: &ConsentStore) -> Result<(), String> {
    engine.set_mod_policy(store.approval_policy());
    let id = engine.load_input(LoadInput::Package { label: "fastmath.efmod", bytes }).map_err(|e| e.to_string())?.id();
    let selection = engine.scripting().native_selection(id).ok_or("expected a native package with fallback")?;
    let backend = format!("backend: {} ({})", selection.backend.as_str(), selection.reason.as_str());
    engine.resources_mut().get_mut::<Browser>().expect("browser state").backend = Some(backend);
    start_caller(engine)
}

fn update(cx: &mut Ctx) {
    let reply = cx.resources.get_mut::<ModConsent>().and_then(ModConsent::take_reply);
    let browser = cx.resources.get_mut::<Browser>().expect("browser state");
    if let Some(reply) = reply {
        let Some(choice) = reply.choice else {
            output("closed", "Review closed");
            return;
        };
        let answer = match reply.request.answer(choice, &browser.bytes, &context("Browser download", false), None) {
            Ok(answer) => answer,
            Err(error) => {
                output("fail", &error.to_string());
                return;
            }
        };
        let pending: PendingWrite = Arc::new(Mutex::new(None));
        browser.pending = Some(Arc::clone(&pending));
        let mut store = browser.store.clone();
        let storage = Arc::clone(&browser.storage);
        let key = browser.key.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let result = store.save_at(storage.as_ref(), &key, answer).await.map(|()| store).map_err(|e| e.to_string());
            *pending.lock().expect("browser write lock") = Some(result);
        });
    }
    let completed = browser.pending.as_ref().and_then(|pending| pending.lock().expect("browser write lock").take());
    if let Some(completed) = completed {
        browser.pending = None;
        match completed {
            Ok(store) => {
                browser.store = store.clone();
                if store.get("fastmath").is_none() {
                    output("denied", "Mod denied");
                    return;
                }
                let bytes = Arc::clone(&browser.bytes);
                cx.commands.engine_task(move |engine| {
                    if let Err(error) = load(engine, &bytes, &store) {
                        output("fail", &consent_plain_text(&error));
                    }
                });
            }
            Err(error) => output("fail", &consent_plain_text(&error)),
        }
    }
    if let Some(backend) = &browser.backend
        && let Some(line) = cx.scripting.log_lines().find(|line| line.text.contains("fastmath dot="))
    {
        output("pass", &format!("{backend}\n{}", line.text));
        browser.backend = None;
    }
}

/// Starts the browser UI with the package that the page downloaded.
#[wasm_bindgen]
pub async fn start_fastmath(bytes: Vec<u8>) -> Result<(), String> {
    let inspection = inspect(&bytes)?;
    fs::web::boot(fs::web::BootConfig::new(GAME), |_| {}).await.map_err(|e| e.to_string())?;
    let storage = fs::mount(GAME, None).map_err(|e| e.to_string())?.user;
    let key = Key::parse("config/mod-consent.json").map_err(|e| e.to_string())?;
    let mut store = ConsentStore::new(GAME);
    if let Err(error) = store.load_at(storage.as_ref(), &key).await {
        output("review", &consent_plain_text(&error.to_string()));
    }
    let request = store.request(&inspection, context("Browser download", false)).map_err(|e| e.to_string())?;
    let mut engine = Engine::with_config(EngineConfig::new(GAME)).map_err(|e| e.to_string())?;
    engine.add_plugin(UiPlugin::new()).map_err(|e| e.to_string())?;
    engine.add_plugin(ModConsentPlugin).map_err(|e| e.to_string())?;
    engine.add_system(Stage::Update, update);
    let bytes: Arc<[u8]> = bytes.into();
    engine.insert_resource(Browser { bytes: Arc::clone(&bytes), storage, key, store: store.clone(), pending: None, backend: None });
    if request.remembered().is_some() {
        load(&mut engine, &bytes, &store)?;
    } else {
        engine.resources_mut().get_mut::<ModConsent>().expect("consent plugin").open(request).map_err(|_| "dialog already open")?;
    }
    engine.game_loop();
    Ok(())
}
