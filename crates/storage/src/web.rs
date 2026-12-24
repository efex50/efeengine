//! The part of the web boot that must finish before the game starts.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use efeengine_platform::{fs, time};
use wasm_bindgen::prelude::{JsValue, wasm_bindgen};

use crate::state::Shared;

static LOADED: Mutex<Option<(String, Arc<Shared>)>> = Mutex::new(None);

pub(crate) fn take_loaded(game_id: &str) -> Option<Arc<Shared>> {
    let mut loaded = LOADED.try_lock().ok()?;
    loaded.take_if(|(id, _)| id == game_id).map(|(_, shared)| shared)
}

/// Called by `main.js` after `efePlatformBoot`: loads the saved files so that the game can read
/// them from its first line. A page that skips it gets `NotReady` until they arrive.
#[wasm_bindgen(js_name = efeStorageLoad)]
pub async fn load(game_id: String) -> Result<(), JsValue> {
    let error = |e: efeengine_platform::Error| JsValue::from_str(&e.to_string());
    let shared = Shared::new(fs::mount(&game_id, None).map_err(error)?, None);
    loop {
        shared.poll();
        if shared.is_ready() {
            break;
        }
        time::delay(Duration::from_millis(4)).map_err(error)?.await.map_err(error)?;
    }
    if let Ok(mut loaded) = LOADED.try_lock() {
        *loaded = Some((game_id, shared));
    }
    Ok(())
}
