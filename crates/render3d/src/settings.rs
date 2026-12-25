//! What the game configures, and what the renderer reports back.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use crate::contract::{FrameSettings, Render3DStats};

/// Resource: change it at any time. The starting value is
/// [`Render3DPlugin::settings`](crate::Render3DPlugin).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Render3DSettings {
    pub frame: FrameSettings,
    /// Cap on the decoded models the asset store keeps.
    pub max_asset_bytes: u64,
}

impl Default for Render3DSettings {
    fn default() -> Self {
        Self { frame: FrameSettings::default(), max_asset_bytes: 512 << 20 }
    }
}

/// Resource: whether 3D is being drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Render3DStatus {
    /// Graphics are not up yet (or there is no window: headless).
    #[default]
    Pending,
    Ready,
    /// This graphics mode cannot draw 3D (SDL).
    Unavailable(&'static str),
    /// The renderer could not set itself up or draw.
    Failed(String),
}

#[derive(Debug, Default)]
struct Shared {
    status: Render3DStatus,
    stats: BTreeMap<u32, Render3DStats>,
}

/// The channel from the renderer (which the engine owns) back to the plugin and the game. A
/// resource; clones share the data.
#[derive(Clone, Debug, Default)]
pub struct Diagnostics(Arc<Mutex<Shared>>);

impl Diagnostics {
    // Never blocks in the OS: a contended std `Mutex` waits with `Atomics.wait`, which throws on
    // the browser main thread. The sections are a few copies long.
    fn lock(&self) -> MutexGuard<'_, Shared> {
        loop {
            match self.0.try_lock() {
                Ok(g) => return g,
                Err(TryLockError::Poisoned(e)) => return e.into_inner(),
                Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
            }
        }
    }

    pub fn status(&self) -> Render3DStatus {
        self.lock().status.clone()
    }

    pub fn set_status(&self, status: Render3DStatus) {
        self.lock().status = status;
    }

    /// What the last draw of `window` did.
    pub fn stats(&self, window: u32) -> Option<Render3DStats> {
        self.lock().stats.get(&window).copied()
    }

    pub fn publish(&self, window: u32, stats: Render3DStats) {
        self.lock().stats.insert(window, stats);
    }
}
