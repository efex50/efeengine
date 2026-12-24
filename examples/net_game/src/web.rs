//! The browser client: `?server=ws://host:port&name=alice`. The page calls [`main`].

use efeengine_core::prelude::*;
use efeengine_multiplayer::{ClientSession, client_system, register_systems};

use crate::address::default_server;
use crate::client::{Options, WINDOW, setup};
use crate::{Coin, Input, Player};

/// Seconds between two console lines.
const LOG_EVERY: f64 = 0.5;

#[derive(Default)]
struct Logged(f64);

/// `server` and `name` from the page's address; see [`default_server`] for the fallback.
fn options() -> Options {
    let location = web_sys::window().expect("window").location();
    let query = location.search().ok().and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok());
    let param = |name: &str| query.as_ref().and_then(|q| q.get(name)).filter(|v| !v.is_empty());
    let server = param("server").unwrap_or_else(|| {
        let part = |value: Result<String, _>| value.unwrap_or_default();
        default_server(&part(location.protocol()), &part(location.host()), &part(location.hostname()), &part(location.pathname()))
    });
    Options { transport: "ws".into(), connect: server, name: param("name").unwrap_or_default(), bot: false, until_coins: 0, seconds: 0.0 }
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
    register_systems!(&mut engine, [log_view]);
    engine.game_loop();
}
