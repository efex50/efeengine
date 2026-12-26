//! The part of the web boot that must finish before the game starts.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use efeengine_core::cache::{CACHE_STORE_PREFIX, CacheConfig};
use efeengine_platform::{Bytes, fs, fs::Key, fs::UserStorage, time};
use wasm_bindgen::prelude::{JsValue, wasm_bindgen};

use crate::state::Shared;

type Scripts = Option<Vec<(Key, Bytes)>>;

static LOADED: Mutex<Option<(String, Arc<Shared>, Scripts)>> = Mutex::new(None);

pub(crate) fn take_loaded(game_id: &str) -> Option<(Arc<Shared>, Scripts)> {
    let mut loaded = LOADED.try_lock().ok()?;
    loaded.take_if(|(id, ..)| id == game_id).map(|(_, shared, scripts)| (shared, scripts))
}

/// Called by `main.js` after `efePlatformBoot`: loads the saved files so that the game can read
/// them from its first line, and the compiled scripts for the same reason. A page that skips it
/// gets `NotReady` until the saves arrive, and no script cache.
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
    let scripts = prewarm(&*shared.mounts.cache).await;
    if let Ok(mut loaded) = LOADED.try_lock() {
        *loaded = Some((game_id, shared, scripts));
    }
    Ok(())
}

/// The script cache's entries. Best effort: `None` (no cache this time) when they cannot be listed,
/// and an unreadable entry is left out.
async fn prewarm(cache: &dyn UserStorage) -> Scripts {
    let prefix = Key::parse(CACHE_STORE_PREFIX).ok()?;
    let entries = cache.list(Some(&prefix)).ok()?.await.ok()?;
    // The engine keeps the total below its cap; far beyond it, reading is not worth it.
    let total: u64 = entries.iter().filter_map(|e| e.size).sum();
    if total > 2 * CacheConfig::default().max_disk_bytes {
        entries.iter().for_each(|e| drop(cache.delete(&e.key)));
        return Some(Vec::new());
    }
    // Issued together: the store runs them in order without waiting for this task in between.
    let reads: Vec<_> = entries.into_iter().filter_map(|e| Some((cache.read(&e.key).ok()?, e.key))).collect();
    let mut out = Vec::with_capacity(reads.len());
    for (read, key) in reads {
        if let Ok(data) = read.await {
            out.push((key, data));
        }
    }
    Some(out)
}
