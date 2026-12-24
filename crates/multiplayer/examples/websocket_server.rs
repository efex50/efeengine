//! The server of the browser test (`tests/web/run.mjs`). Prints its URL, then runs until killed.
//! Arguments: the `Origin` headers to accept.

mod websocket_game;

#[cfg(not(target_family = "wasm"))]
fn main() {
    use std::time::{Duration, Instant};

    use efeengine_core::prelude::*;
    use efeengine_multiplayer::transport::websocket::{WebSocketConfig, WebSocketServer};
    use efeengine_multiplayer::*;
    use websocket_game::{DT, Move};

    let origins: Vec<String> = std::env::args().skip(1).collect();
    let config = WebSocketConfig { allowed_origins: (!origins.is_empty()).then_some(origins), ..Default::default() };
    let transport = WebSocketServer::bind("127.0.0.1:0".parse().expect("address"), config).expect("bind");
    let url = format!("ws://{}/", transport.local_addr().expect("address"));

    let mut engine = websocket_game::engine();
    engine.add_plugin(MultiplayerPlugin::<Move>::server(transport, Config::default())).expect("plugin");
    websocket_game::register(&mut engine);
    engine.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(),))).expect("on_join");
    let mirror = engine.world_mut().spawn((Transform { position: vec2(0.0, -100.0), ..Default::default() }, Replicated));
    let spinner = engine.world_mut().spawn((Transform { position: vec2(0.0, 100.0), ..Default::default() }, Replicated));
    println!("{url}");

    let mut next = Instant::now();
    loop {
        engine.run_frames(1, DT);
        let avatar = {
            let session = engine.resources().get::<ServerSession<Move>>().expect("session");
            session.clients().next().and_then(|peer| session.avatar(peer))
        };
        let world = engine.world_mut();
        if let Some(x) = avatar.and_then(|a| world.get::<&Transform>(a).ok().map(|t| t.position.x))
            && let Ok(mut t) = world.get::<&mut Transform>(mirror)
        {
            t.position.x = x;
        }
        if let Ok(mut t) = world.get::<&mut Transform>(spinner) {
            t.position.x = (t.position.x + 1.0) % 100.0;
        }
        next += Duration::from_secs_f64(DT);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}

#[cfg(target_family = "wasm")]
fn main() {}
