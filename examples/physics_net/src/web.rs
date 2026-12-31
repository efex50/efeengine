//! The browser client: `?server=ws://host:port&name=alice`. The page calls [`main`].

use efeengine_core::prelude::*;
use efeengine_multiplayer::{ClientSession, client_system, register_systems};
use efeengine_net_physics::{CharacterInput3d, CharacterMotor3d, CharacterPresenter3d};

use crate::client::{Options, WINDOW, setup};
use crate::{JumpFx, Player, PushBox};

const LOG_EVERY: f64 = 0.5;

#[derive(Default)]
struct Logged(f64);

fn options() -> Options {
    let location = web_sys::window().expect("window").location();
    let query = location.search().ok().and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok());
    let param = |name: &str| query.as_ref().and_then(|q| q.get(name)).filter(|v| !v.is_empty());
    let server = param("server").unwrap_or_else(|| {
        let host = location.hostname().unwrap_or_else(|_| "127.0.0.1".into());
        format!("ws://{host}:7778")
    });
    Options { transport: "ws".into(), connect: server, name: param("name").unwrap_or_default(), bot: false, seconds: 0.0 }
}

#[client_system(stage = PostUpdate)]
pub fn log_view(cx: &mut Ctx<'_>) {
    let now = cx.time.elapsed();
    let Some(logged) = cx.resources.get_mut::<Logged>() else { return };
    if now - logged.0 < LOG_EVERY {
        return;
    }
    logged.0 = now;
    let Some((status, avatar, stats)) = cx.resources.get::<ClientSession<CharacterInput3d>>().map(|s| (s.status(), s.avatar(), s.stats()))
    else {
        return;
    };
    let jumps = cx.resources.get::<JumpFx>().map_or(0, |f| f.count);
    let snaps = cx.resources.get::<CharacterPresenter3d>().map_or(0, |p| p.snaps());
    let players: Vec<String> = cx
        .world
        .query::<(Entity, &CharacterMotor3d, &Player)>()
        .iter()
        .map(|(e, m, p)| {
            format!(
                "{}:{}:{:.2},{:.2},{:.2}:{}",
                p.slot,
                p.teleports,
                m.position[0],
                m.position[1],
                m.position[2],
                u8::from(Some(e) == avatar)
            )
        })
        .collect();
    let boxes: Vec<String> = cx
        .world
        .query::<(&Transform3D, &PushBox)>()
        .iter()
        .map(|(t, b)| format!("{}:{:.2},{:.2},{:.2}", b.index, t.position[0], t.position[1], t.position[2]))
        .collect();
    global_info(&format!(
        "physics_net view status={status:?} jumps={jumps} corrections={} snaps={snaps} players={} boxes={}",
        stats.corrections,
        players.join(";"),
        boxes.join(";"),
    ));
}

#[main]
fn main() {
    let options = options();
    global_info(&format!("physics_net server={}", options.connect));
    let mut engine = Engine::with_config(EngineConfig { size: WINDOW, ..EngineConfig::new("physics net") }).expect("engine");
    if let Err(e) = setup(&mut engine, &options, false) {
        panic!("physics_net: {e}");
    }
    engine.insert_resource(Logged::default());
    register_systems!(&mut engine, [log_view]);
    engine.game_loop();
}
