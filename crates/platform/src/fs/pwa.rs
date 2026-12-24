//! The installed, offline backend: chosen only when the controlling service worker confirms that it
//! holds a complete build, whose files are then read from Cache Storage. Display mode and
//! installability do not matter.
//!
//! Handshake (the service worker's side): on `{type:"efe-build-info", protocol:1}` with a port, post
//! `{type:"efe-build-info", protocol:1, complete:true, cache:<Cache Storage name>, build_hash}` to
//! the port. The named cache holds the files and `asset-manifest.json` under their scope URLs.

use super::browser::{efePwaHandshake, js_error};
use crate::Result;

pub(super) const PROTOCOL: u32 = 1;

pub(super) struct Build {
    pub(super) cache: String,
    pub(super) hash: String,
}

/// `None` without a controller, an answer in time, or a complete build: use the plain web backend.
pub(super) async fn detect(timeout_ms: u32) -> Result<Option<Build>> {
    let reply = efePwaHandshake(PROTOCOL, f64::from(timeout_ms)).await.map_err(|e| js_error("fs.pwa", e))?;
    if reply.is_null() {
        return Ok(None);
    }
    let reply = js_sys::Array::from(&reply);
    let text = |i| reply.get(i).as_string().unwrap_or_default();
    Ok(Some(Build { cache: text(0), hash: text(1) }))
}
