//! The browser client of `tests/web/run.mjs`. The page calls `start`, then `step` every frame.

#[cfg(target_family = "wasm")]
mod websocket_game;

#[cfg(target_family = "wasm")]
mod web {
    use std::cell::RefCell;

    use efeengine_core::engine::Engine;
    use efeengine_core::prelude::*;
    use efeengine_multiplayer::transport::websocket::WebSocketClient;
    use efeengine_multiplayer::*;
    use wasm_bindgen::prelude::*;

    use super::websocket_game::{self, Move};

    thread_local! {
        static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    }

    fn with_engine<T>(f: impl FnOnce(&mut Engine) -> T) -> Result<T, JsValue> {
        ENGINE.with_borrow_mut(|e| e.as_mut().map(f).ok_or_else(|| JsValue::from_str("not started")))
    }

    #[wasm_bindgen]
    pub fn start(url: &str) -> Result<(), JsValue> {
        let transport = WebSocketClient::connect(url).map_err(|e| JsValue::from_str(&e.to_string()))?;
        let mut engine = websocket_game::engine();
        engine
            .add_plugin(MultiplayerPlugin::<Move>::client(transport, Config::default()))
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        websocket_game::register(&mut engine);
        ENGINE.set(Some(engine));
        Ok(())
    }

    /// Run one frame that is `dt` seconds after the previous one.
    #[wasm_bindgen]
    pub fn step(dt: f64) -> Result<(), JsValue> {
        with_engine(|e| e.run_frames(1, dt))
    }

    #[wasm_bindgen]
    pub fn input(x: f32) -> Result<(), JsValue> {
        with_engine(|e| {
            e.insert_resource(LocalInput(Move(vec2(x, 0.0))));
        })
    }

    #[wasm_bindgen]
    pub fn status() -> Result<String, JsValue> {
        with_engine(|e| format!("{:?}", e.resources().get::<ClientSession<Move>>().expect("session").status()))
    }

    /// `[avatar x, mirror x, spinner x, replicated entities]`; NaN for what is not there yet.
    #[wasm_bindgen]
    pub fn view() -> Result<Vec<f64>, JsValue> {
        with_engine(|e| {
            let avatar = e.resources().get::<ClientSession<Move>>().expect("session").avatar();
            let (mut own, mut mirror, mut spinner, mut count) = (f64::NAN, f64::NAN, f64::NAN, 0.0);
            for (entity, t, _) in e.world().query::<(Entity, &Transform, &NetId)>().iter() {
                count += 1.0;
                let x = f64::from(t.position.x);
                if Some(entity) == avatar {
                    own = x;
                } else if t.position.y < 0.0 {
                    mirror = x;
                } else {
                    spinner = x;
                }
            }
            vec![own, mirror, spinner, count]
        })
    }
}
