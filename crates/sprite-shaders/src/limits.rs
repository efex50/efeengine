//! Sprite shader renderer budgets, GPU size limits and diagnostics snapshots.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

/// Maximum new sprite shader pipeline compilations started per frame.
pub const MAX_NEW_PIPELINE_JOBS_PER_FRAME: usize = 2;

/// Maximum sprite shader pipeline compilation jobs allowed in flight simultaneously.
pub const MAX_IN_FLIGHT_PIPELINE_JOBS: usize = 8;

/// Maximum cached pipeline variants kept per `(ShaderId, revision)`.
pub const MAX_CACHED_VARIANTS_PER_SHADER: usize = 4;

/// Maximum visible projected quad area per owner per window, in viewport equivalents.
pub const MAX_OWNER_VIEWPORT_AREAS: f64 = 2.0;

/// Maximum visible projected quad area globally per window, in viewport equivalents.
pub const MAX_GLOBAL_VIEWPORT_AREAS: f64 = 8.0;

/// Maximum combined GPU buffer bytes for sprite shader camera, parameter and instance buffers,
/// excluding driver pipeline objects.
pub const MAX_SPRITE_BUFFER_BYTES: u64 = 1024 * 1024;

/// Initial capacity (in instances) of the sprite shader instance buffer.
pub(crate) const INITIAL_INSTANCE_CAPACITY: usize = 256;

/// Size in bytes of the camera uniform buffer (`mat4x4<f32>`).
pub(crate) const CAMERA_BYTES: u64 = 64;

/// Per-window statistics recorded for the most recent sprite shader render pass.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowSpriteStats {
    /// Quads uploaded and drawn in this window's pass.
    pub drawn_quads: usize,
    /// Instanced draw calls recorded in this window's pass.
    pub draw_calls: usize,
    /// Quads dropped because the projected screen-space bounding box exceeded the owner or global area cap.
    pub dropped_area: usize,
    /// Quads dropped because GPU buffer allocation failed or hit the buffer budget.
    pub dropped_budget: usize,
    /// Quads skipped because their projected box was empty, non-finite or behind the camera.
    pub culled_empty: usize,
    /// Total projected pixel area charged against the global window budget.
    pub area_used: f64,
    /// Global projected pixel area budget for this window (`8 * width * height`).
    pub area_budget: f64,
}

/// Point-in-time snapshot of [`SpriteShaderDiagnostics`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiagnosticsSnapshot {
    /// Error from shared GPU resource creation or buffer budget exhaustion, if the extra pass is paused.
    pub shared_error: Option<String>,
    /// Number of compiled sprite render pipeline variants cached on the active device.
    pub pipeline_count: usize,
    /// Number of pipeline compilation jobs currently in flight.
    pub pending_jobs: usize,
    /// Number of live `(id, revision)` pairs latched as failed (`ShaderStatus::Pipeline`).
    pub failed_count: usize,
    /// Total bytes allocated for sprite shader camera, parameter and instance GPU buffers.
    pub buffer_bytes: u64,
    /// Most recent draw statistics keyed by window id (`0` = main window).
    pub windows: BTreeMap<u32, WindowSpriteStats>,
}

/// Thread-safe, browser-safe diagnostics handle shared between [`crate::SpriteShaderPlugin`] and
/// [`crate::ShaderSpriteRenderer`].
#[derive(Clone, Debug, Default)]
pub struct SpriteShaderDiagnostics(Arc<Mutex<DiagnosticsSnapshot>>);

impl SpriteShaderDiagnostics {
    /// Create an empty diagnostics handle.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clone the latest diagnostics snapshot.
    pub fn snapshot(&self) -> DiagnosticsSnapshot {
        lock_unblocked(&self.0).clone()
    }

    /// Replace the stored snapshot after device recreation.
    pub(crate) fn clear(&self) {
        *lock_unblocked(&self.0) = DiagnosticsSnapshot::default();
    }

    /// Update the renderer-wide counts and optionally record one window's stats.
    pub(crate) fn update(
        &self,
        shared_error: Option<String>,
        pipeline_count: usize,
        pending_jobs: usize,
        failed_count: usize,
        buffer_bytes: u64,
        window: Option<(u32, WindowSpriteStats)>,
    ) {
        let mut guard = lock_unblocked(&self.0);
        guard.shared_error = shared_error;
        guard.pipeline_count = pipeline_count;
        guard.pending_jobs = pending_jobs;
        guard.failed_count = failed_count;
        guard.buffer_bytes = buffer_bytes;
        if let Some((id, stats)) = window {
            guard.windows.insert(id, stats);
        }
    }
}

/// Never blocks in the OS: a contended `std::sync::Mutex::lock` calls `Atomics.wait`, which throws
/// on the browser main thread. Sections only touch small in-memory structs.
pub(crate) fn lock_unblocked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    loop {
        match mutex.try_lock() {
            Ok(guard) => return guard,
            Err(TryLockError::Poisoned(err)) => return err.into_inner(),
            Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
}
