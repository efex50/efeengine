//! Native game window and a separate launcher view of the public request model.

use std::path::PathBuf;

use efeengine_core::mods::consent_request::{Choice, ConsentChoice, ConsentRequest, NativeRiskAccepted, consent_plain_text};
use efeengine_core::mods::consent_store::{ConsentStore, revoke_loaded_consent};
use efeengine_core::prelude::*;
use efeengine_ui::mod_consent::{ModConsent, ModConsentPlugin};
use efeengine_ui::view::{El, UiView, button, column, scroll, text};
use efeengine_ui::{Edges, Size, UiPlugin};

use crate::{GAME, launcher, start_caller};

struct Session {
    paths: Vec<PathBuf>,
    ids: Vec<String>,
    selected: usize,
    store_path: PathBuf,
    store: ConsentStore,
    custom: bool,
    request: Option<ConsentRequest>,
    warning: bool,
    status: String,
    running: Option<String>,
}

#[derive(Clone)]
enum Action {
    Select(usize),
    Review,
    Pick(ConsentChoice),
    Confirm,
    Back,
    Revoke,
}

fn view(session: &Session) -> El<Action> {
    let mut panel = column().width(Size::Fill).height(Size::Fill).padding(Edges::all(12.0)).gap(5.0);
    if session.custom {
        panel = panel.child(text("Mod launcher").font_size(25.0).bold(true));
        for (index, id) in session.ids.iter().enumerate() {
            panel = panel.child(button(id).bold(index == session.selected).on_click(Action::Select(index)));
        }
    }
    if !session.status.is_empty() {
        panel = panel.child(text(&session.status));
    }
    if session.running.is_some() {
        panel = panel.child(button("Revoke approval").key("revoke").on_click(Action::Revoke));
    }
    if session.warning {
        return panel
            .child(text(efeengine_core::efemod::NATIVE_WARNING).bold(true))
            .child(button("Back").on_click(Action::Back))
            .child(button("Confirm native access").on_click(Action::Confirm));
    }
    if let Some(request) = &session.request {
        let view = request.view();
        let mut details = column()
            .width(Size::Fill)
            .child(text(format!("{} ({}) · {}", view.name, view.id, view.version)).bold(true))
            .child(text(&view.source));
        for permission in &view.permissions {
            details = details.child(text(format!("{:?} · {} · {}", permission.risk, permission.default_title, permission.default_text)));
        }
        for option in &view.options {
            let title = match option.choice {
                ConsentChoice::Deny => "Deny",
                ConsentChoice::RunScript => "Run script",
                ConsentChoice::RunFallback => "Run fallback",
                ConsentChoice::AllowNative => "Allow native library",
            };
            if option.unavailable.is_none() {
                details = details.child(button(title).on_click(Action::Pick(option.choice)));
            }
        }
        panel = panel.child(scroll().height(Size::Fill).width(Size::Fill).child(details));
    } else {
        panel = panel.child(button("Review permissions").on_click(Action::Review));
    }
    panel
}

fn select(engine: &mut Engine, index: usize) -> Result<(), String> {
    let session = engine.resources().get::<Session>().expect("launcher initialized");
    let Some(path) = session.paths.get(index) else { return Ok(()) };
    let request = launcher::review(path, &session.store)?;
    let custom = session.custom;
    let remembered = request.remembered().is_some() && !custom && std::env::var_os("EFE_CAPTURE").is_none();
    drop(session);
    let session = engine.resources_mut().get_mut::<Session>().expect("launcher initialized");
    session.selected = index;
    session.warning = false;
    if remembered {
        return load(engine);
    }
    if custom {
        session.request = Some(request);
    } else {
        engine
            .resources_mut()
            .get_mut::<ModConsent>()
            .expect("consent plugin")
            .open(request)
            .map_err(|_| "finish the current consent decision first".to_owned())?;
    }
    Ok(())
}

fn load(engine: &mut Engine) -> Result<(), String> {
    let session = engine.resources().get::<Session>().expect("launcher initialized");
    let path = session.paths[session.selected].clone();
    let policy = session.store.approval_policy();
    let previous = session.running.clone();
    drop(session);
    if let Some(previous) = previous
        && let Some(id) = engine.scripting().module_id(&previous)
    {
        engine.unload_module_and_dependents(id).map_err(|e| e.to_string())?;
        engine.resources_mut().get_mut::<Session>().expect("launcher initialized").running = None;
    }
    engine.set_mod_policy(policy);
    let id = engine.load(&path).map_err(|e| e.to_string())?.id();
    let mod_id =
        engine.scripting().modules().into_iter().find(|module| module.id == id).map(|module| module.name).ok_or("loaded mod id missing")?;
    let result = engine
        .scripting()
        .native_selection(id)
        .map_or_else(|| "Script running".to_owned(), |s| format!("{} · {}", s.backend.as_str(), s.reason.as_str()));
    let session = engine.resources_mut().get_mut::<Session>().expect("launcher initialized");
    session.running = Some(mod_id.clone());
    session.status = result;
    session.request = None;
    if mod_id == "fastmath" {
        start_caller(engine)?;
    }
    Ok(())
}

fn commit(engine: &mut Engine, request: ConsentRequest, choice: Choice) -> Result<(), String> {
    let session = engine.resources_mut().get_mut::<Session>().expect("launcher initialized");
    launcher::answer(&session.paths[session.selected], &session.store_path, &mut session.store, &request, choice)?;
    session.warning = false;
    session.request = None;
    if choice == Choice::Deny {
        if session.running.as_deref() == Some(request.view().id.as_str()) {
            let removed = session.running.take().expect("running mod matched");
            session.status = "Mod denied".into();
            let _ = session;
            if let Some(id) = engine.scripting().module_id(&removed) {
                engine.unload_module_and_dependents(id).map_err(|e| e.to_string())?;
            }
            let policy = engine.resources().get::<Session>().expect("launcher initialized").store.approval_policy();
            engine.set_mod_policy(policy);
        } else {
            session.status = "Mod denied".into();
        }
        return Ok(());
    }
    load(engine)
}

fn action(engine: &mut Engine, action: Action) -> Result<(), String> {
    let session = engine.resources_mut().get_mut::<Session>().expect("launcher initialized");
    match action {
        Action::Select(index) => select(engine, index),
        Action::Review => {
            let selected = session.selected;
            select(engine, selected)
        }
        Action::Back => {
            session.warning = false;
            Ok(())
        }
        Action::Pick(ConsentChoice::AllowNative) => {
            session.warning = true;
            Ok(())
        }
        Action::Pick(choice) => {
            let choice = match choice {
                ConsentChoice::Deny => Choice::Deny,
                ConsentChoice::RunScript => Choice::Script,
                ConsentChoice::RunFallback => Choice::Fallback,
                ConsentChoice::AllowNative => unreachable!("handled above"),
            };
            let request = session.request.clone().ok_or("no open request")?;
            commit(engine, request, choice)
        }
        Action::Confirm if session.warning => {
            let request = session.request.clone().ok_or("no open request")?;
            commit(engine, request, Choice::Native(NativeRiskAccepted::player_confirmed()))
        }
        Action::Confirm => Ok(()),
        Action::Revoke => {
            let Some(id) = session.running.clone() else { return Ok(()) };
            let persisted = session.store.revoke_file(&session.store_path, &id);
            let mut store = session.store.clone();
            let result = revoke_loaded_consent(engine, &mut store, &id).map_err(|e| e.to_string())?;
            let session = engine.resources_mut().get_mut::<Session>().expect("launcher initialized");
            session.store = store;
            session.status = match persisted {
                Ok(_) => result.warning().into(),
                Err(error) => format!("{} Could not save revocation: {}", result.warning(), consent_plain_text(&error.to_string())),
            };
            session.running = None;
            Ok(())
        }
    }
}

fn status(engine: &mut Engine, result: Result<(), String>) {
    if let Err(error) = result {
        engine.resources_mut().get_mut::<Session>().expect("launcher initialized").status = consent_plain_text(&error);
    }
}

fn update(cx: &mut Ctx) {
    if let Some(reply) = cx.resources.get_mut::<ModConsent>().and_then(ModConsent::take_reply) {
        if let Some(choice) = reply.choice {
            cx.commands.engine_task(move |engine| {
                let result = commit(engine, reply.request, choice);
                status(engine, result);
            });
        }
    } else if let Some(action) = cx.events::<Action>().iter().next().cloned() {
        cx.commands.engine_task(move |engine| {
            let result = self::action(engine, action);
            status(engine, result);
        });
    }
}

/// Starts the game with the standard dialog or with the custom launcher view.
pub fn run(paths: Vec<PathBuf>, custom: bool) -> Result<(), String> {
    if paths.is_empty() {
        return Err("no .efmod packages in this folder".into());
    }
    let store_path = launcher::store_path()?;
    let mut store = ConsentStore::new(GAME);
    let mut messages: Vec<String> = store.load_file(&store_path).err().map(|error| error.to_string()).into_iter().collect();
    let (requests, refused) = launcher::review_all(paths, &store);
    messages.extend(refused);
    let status_text = messages.join("\n");
    if requests.is_empty() {
        return Err(status_text);
    }
    let (paths, ids) = requests.into_iter().map(|(path, request)| (path, request.view().id.clone())).unzip();
    let mut engine = Engine::with_config(EngineConfig { size: (640, 360), ..EngineConfig::new(GAME) }).map_err(|e| e.to_string())?;
    engine.add_plugin(efe_native_host::NativeHostPlugin::new()).map_err(|e| e.to_string())?;
    engine.add_plugin(UiPlugin::new()).map_err(|e| e.to_string())?;
    if !custom {
        engine.add_plugin(ModConsentPlugin).map_err(|e| e.to_string())?;
    }
    engine.insert_resource(Session {
        paths,
        ids,
        selected: 0,
        store_path,
        store,
        custom,
        request: None,
        warning: false,
        status: status_text,
        running: None,
    });
    engine.add_plugin(UiView::new("launcher", view)).map_err(|e| e.to_string())?;
    engine.add_system(Stage::Update, update);
    select(&mut engine, 0)?;
    engine.game_loop();
    Ok(())
}
