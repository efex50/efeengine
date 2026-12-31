//! The browser client: `?server=ws://host:port&name=alice` (local), or
//! `?server=ws://host:port&issuer=http://host:port&room=1&name=alice` (ticket admission).
//! The page calls [`main`].

use efeengine_core::prelude::wasm_bindgen::JsCast;
use efeengine_core::prelude::*;
use efeengine_multiplayer::{ClientSession, client_system, register_systems};

use crate::address::default_server;
use crate::admission::{DEFAULT_ROOM_ID, has_query_secret};
use crate::client::{Options, WINDOW, setup};
use crate::hud::{Board, Message};
use crate::{Coin, Input, Player};

/// Seconds between two console lines.
const LOG_EVERY: f64 = 0.5;

#[derive(Default)]
struct Logged(f64);

/// `server`, `issuer`, `room` and `name` from the page's address; see [`default_server`] for the fallback.
/// Refuses secret-bearing query parameters such as `ticket=` or `token=`.
fn options() -> Options {
    let location = web_sys::window().expect("window").location();
    let search = location.search().unwrap_or_default();
    if has_query_secret(&search) {
        panic!("net_game: credentials must not be passed in URL query parameters; use ?issuer=URL instead");
    }
    let query = web_sys::UrlSearchParams::new_with_str(&search).ok();
    let param = |name: &str| query.as_ref().and_then(|q| q.get(name)).filter(|v| !v.is_empty());
    let server = param("server").unwrap_or_else(|| {
        let part = |value: Result<String, _>| value.unwrap_or_default();
        default_server(&part(location.protocol()), &part(location.host()), &part(location.hostname()), &part(location.pathname()))
    });
    let issuer = param("issuer");
    let room_id = param("room").and_then(|v| v.parse::<u64>().ok()).filter(|&id| id > 0).unwrap_or(DEFAULT_ROOM_ID);
    let transport = if issuer.is_some() { "admitted-ws" } else { "ws" };
    Options {
        transport: transport.into(),
        connect: server,
        name: param("name").unwrap_or_default(),
        bot: false,
        until_coins: 0,
        seconds: 0.0,
        issuer,
        room_id,
    }
}

/// What the canvas shows, as text: for the browser's console and `tests/web/run.mjs`.
#[client_system(stage = PostUpdate)]
pub fn log_view(cx: &mut Ctx<'_>) {
    let now = cx.time.elapsed();
    let Some(logged) = cx.resources.get_mut::<Logged>() else { return };
    if now - logged.0 < LOG_EVERY {
        return;
    }
    logged.0 = now;
    let Some((status, avatar, stats)) = cx.resources.get::<ClientSession<Input>>().map(|s| (s.status(), s.avatar(), s.stats())) else {
        return;
    };
    let players: Vec<String> = cx
        .world
        .query::<(Entity, &Transform, &Player)>()
        .iter()
        .map(|(e, t, p)| {
            let own = u8::from(Some(e) == avatar);
            format!("{}:{}:{:.1}:{:.1}:{own}", p.display_name(), p.score, t.position.x, t.position.y)
        })
        .collect();
    let coins: Vec<String> =
        cx.world.query::<(&Transform, &Coin)>().iter().map(|(t, _)| format!("{:.1}:{:.1}", t.position.x, t.position.y)).collect();
    global_info(&format!(
        "net_game view status={status:?} corrections={} players={} coins={}",
        stats.corrections,
        players.join(","),
        coins.join(",")
    ));
}

/// What the UI tree cannot say: list and live-region roles, and that the HUD's boxes let the
/// pointer through to the canvas, where the game's touches and clicks are read (only the button
/// takes them).
#[client_system(stage = PostUpdate, order = order::LATE + 25)]
pub fn describe_hud(cx: &mut Ctx<'_>) {
    if !cx.res_changed::<Board>() && !cx.res_changed::<Message>() {
        return;
    }
    let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
    if document.get_element_by_id("net_game-hud").is_none()
        && let (Some(head), Ok(style)) = (document.head(), document.create_element("style"))
    {
        style.set_id("net_game-hud");
        style.set_text_content(Some(
            "[data-efui-layer] .efui-c-hud-pass, [data-efui-layer] .efui-c-hud-pass .efui:not(button) \
             { pointer-events: none !important; user-select: none; -webkit-user-select: none; }\n\
             [data-efui-layer] .efui-c-hud-rank, [data-efui-layer] .efui-c-hud-score \
             { white-space: nowrap; flex-shrink: 0; }\n\
             [data-efui-layer] .efui-c-hud-score { min-width: max-content; }\n\
             [data-efui-layer] .efui-c-hud-name \
             { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }",
        ));
        let _ = head.append_child(&style);
    }
    let set = |class: &str, attributes: &[(&str, &str)]| {
        let Ok(found) = document.query_selector_all(&format!("[data-efui-layer] .efui-c-{class}")) else { return };
        for i in 0..found.length() {
            let Some(element) = found.item(i).and_then(|n| n.dyn_into::<web_sys::Element>().ok()) else { continue };
            for (name, value) in attributes {
                let _ = element.set_attribute(name, value);
            }
        }
    };
    set("hud-list", &[("role", "list"), ("aria-label", "Leaderboard")]);
    set("hud-row", &[("role", "listitem"), ("aria-current", "false")]);
    set("hud-own", &[("aria-current", "true")]);
    set("hud-divider", &[("aria-hidden", "true")]);
    set("hud-live", &[("role", "status"), ("aria-live", "polite")]);
}

#[main]
fn main() {
    let options = options();
    global_info(&format!("net_game server={}", options.connect));
    let mut engine = Engine::with_config(EngineConfig { size: WINDOW, ..EngineConfig::new("net game") }).expect("engine");
    // the page shows a panic as its error screen
    if let Err(e) = setup(&mut engine, &options, false) {
        panic!("net_game: {e}");
    }
    engine.insert_resource(Logged::default());
    register_systems!(&mut engine, [log_view, describe_hud]);
    engine.game_loop();
}
