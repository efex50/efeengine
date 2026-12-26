//! Immutable published sprite shader frame shared between `Stage::RenderExtract` and the renderer.

use std::sync::{Arc, Mutex};

use efeengine_shaders::SpriteShaderFrame;

use crate::limits::lock_unblocked;

/// Cloneable resource holding the current frame's immutable [`SpriteShaderFrame`].
///
/// Uses a browser-safe `try_lock` loop so the main thread never invokes `Atomics.wait` on wasm32.
/// Published once per frame in `Stage::RenderExtract` and read by every window without draining.
#[derive(Clone, Debug, Default)]
pub struct PublishedSpriteFrame(Arc<Mutex<Arc<SpriteShaderFrame>>>);

impl PublishedSpriteFrame {
    /// Create a handle containing an empty frame.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the published snapshot with `frame`.
    pub fn set(&self, frame: Arc<SpriteShaderFrame>) {
        *lock_unblocked(&self.0) = frame;
    }

    /// Clone the current immutable snapshot handle.
    pub fn get(&self) -> Arc<SpriteShaderFrame> {
        Arc::clone(&lock_unblocked(&self.0))
    }

    /// Clear the published snapshot to an empty frame without allocating when already empty.
    pub fn clear(&self) {
        let mut guard = lock_unblocked(&self.0);
        if guard.frame != 0 || !guard.active.is_empty() || !guard.commands.is_empty() {
            *guard = Arc::new(SpriteShaderFrame::default());
        }
    }
}
