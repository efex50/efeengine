//! The installed, offline backend: chosen only when the controlling service worker confirms that it
//! holds a complete build, whose files are then read from Cache Storage. Display mode and
//! installability do not matter.
//!
//! Handshake (`templates/web/sw.js`, also used by `pwa.js`): on `{type:"efe-hello", variant}` with
//! a port, the worker posts `{build, complete, cache}` of the page's own build to it. `complete`
//! covers the common files and those of `variant`, the wasm package asking ("mt" or "st"). `cache`
//! names the Cache Storage that holds the files and `asset-manifest.json` under their scope URLs.

use super::browser::{efePwaHandshake, js_error};
use crate::Result;

const VARIANT: &str = if cfg!(target_feature = "atomics") { "mt" } else { "st" };

pub(super) struct Build {
    pub(super) cache: String,
    pub(super) hash: String,
}

/// `None` without a controller, an answer in time, or a complete copy of `expected` (any build
/// when `None`): use the plain web backend.
pub(super) async fn detect(timeout_ms: u32, expected: Option<&str>) -> Result<Option<Build>> {
    let reply = efePwaHandshake(f64::from(timeout_ms), VARIANT).await.map_err(|e| js_error("fs.pwa", e))?;
    if reply.is_null() {
        return Ok(None);
    }
    let reply = js_sys::Array::from(&reply);
    let text = |i| reply.get(i).as_string().unwrap_or_default();
    let build = Build { cache: text(0), hash: text(1) };
    if expected.is_some_and(|e| e != build.hash) {
        log::warn!("the service worker holds build {}, the page runs another: not using it", build.hash);
        return Ok(None);
    }
    Ok(Some(build))
}
