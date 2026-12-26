//! Lower-level registry state, frame snapshots and weak feedback channel shared between
//! `shader::registry` and external renderers without introducing module cycles.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};

use crate::contract::MaterialHandle;

use super::types::{ShaderAccess, ShaderCapabilities, ShaderId, ShaderKind, ShaderOwner, ShaderParams, ShaderStatus, TrustLevel};
use super::validate::ValidatedShader;

/// One active shader handed to the renderer for a frame.
#[derive(Clone, Debug)]
pub struct ShaderDraw {
    pub id: ShaderId,
    pub revision: u64,
    pub source: Arc<ValidatedShader>,
    pub params: ShaderParams,
}

/// Snapshot produced by [`ShaderRegistry::snapshot`](super::ShaderRegistry::snapshot).
#[derive(Clone, Debug, Default)]
pub struct ShaderFrame {
    /// Sorted by `(order, stable_owner_name, local_name)`.
    pub effects: Vec<ShaderDraw>,
    /// Keyed by standalone `MaterialHandle::id`.
    pub materials: BTreeMap<u32, ShaderDraw>,
    /// Weak channel back to the originating [`ShaderRegistry`](super::ShaderRegistry).
    pub(crate) reporter: Option<ShaderReporter>,
}

impl ShaderFrame {
    /// Clone the weak feedback channel back to the originating registry, if present.
    pub fn reporter(&self) -> Option<ShaderReporter> {
        self.reporter.clone()
    }
}

pub(super) struct ShaderEntry {
    pub(super) id: ShaderId,
    pub(super) revision: u64,
    pub(super) owner: ShaderOwner,
    pub(super) stable_owner: String,
    pub(super) name: String,
    pub(super) trust: TrustLevel,
    pub(super) granted: ShaderAccess,
    pub(super) kind: ShaderKind,
    pub(super) source: Arc<ValidatedShader>,
    pub(super) params: ShaderParams,
    pub(super) param_count: usize,
    pub(super) material: Option<MaterialHandle>,
    pub(super) enabled: bool,
    pub(super) status: ShaderStatus,
    /// Last renderer-reported outcome (`Ready`, `Pipeline` or `Unsupported`) for `revision`.
    pub(super) prepared: Option<ShaderStatus>,
    /// Missing permission set already emitted as a denial report for this registration.
    pub(super) reported_denial: Option<ShaderAccess>,
}

impl ShaderEntry {
    pub(super) fn is_authorized(&self) -> bool {
        self.granted.contains(self.source.required_access())
    }

    pub(super) fn visible_in_snapshot(&self, supported: bool, caps: ShaderCapabilities) -> bool {
        supported
            && self.enabled
            && self.is_authorized()
            && !matches!(self.status, ShaderStatus::Pipeline | ShaderStatus::Unsupported | ShaderStatus::Denied)
            && match self.kind {
                ShaderKind::Effect { .. } => caps.scene,
                ShaderKind::Material => caps.scene && self.material.is_some_and(|h| h.id != 0),
                ShaderKind::Compute => false,
            }
    }

    pub(super) fn to_draw(&self) -> ShaderDraw {
        ShaderDraw { id: self.id, revision: self.revision, source: Arc::clone(&self.source), params: self.params }
    }
}

pub(super) struct RegistryState {
    pub(super) next_id: u64,
    pub(super) supported: bool,
    pub(super) capabilities: ShaderCapabilities,
    pub(super) entries: HashMap<ShaderId, ShaderEntry>,
    pub(super) by_owner_name: HashMap<(ShaderOwner, String), ShaderId>,
    pub(super) by_material: HashMap<u32, ShaderId>,
    pub(super) reports: Vec<String>,
    pub(super) dirty: bool,
    pub(super) cached_frame: Arc<ShaderFrame>,
}

impl Default for RegistryState {
    fn default() -> Self {
        Self {
            next_id: 1,
            supported: true,
            // Standalone registries retain 3D scene support for existing callers and tests.
            capabilities: ShaderCapabilities { scene: true, sprite: false },
            entries: HashMap::new(),
            by_owner_name: HashMap::new(),
            by_material: HashMap::new(),
            reports: Vec::new(),
            dirty: false,
            cached_frame: Arc::new(ShaderFrame::default()),
        }
    }
}

impl RegistryState {
    pub(super) fn kind_supported(&self, kind: ShaderKind) -> bool {
        self.supported
            && match kind {
                ShaderKind::Effect { .. } | ShaderKind::Material => self.capabilities.scene,
                ShaderKind::Compute => false,
            }
    }
}

/// Weak feedback channel carried in [`ShaderFrame`] so renderers can report compilation results
/// and purge removed shaders without owning a strong reference cycle to the registry.
#[doc(hidden)]
#[derive(Clone)]
pub struct ShaderReporter(pub(super) Weak<Mutex<RegistryState>>);

impl fmt::Debug for ShaderReporter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ShaderReporter")
    }
}

impl ShaderReporter {
    /// Report a renderer compilation outcome (`Ready`, `Pipeline` or `Unsupported`) for `(id, revision)`.
    #[doc(hidden)]
    pub fn report_status(&self, id: ShaderId, revision: u64, status: ShaderStatus) -> bool {
        if !matches!(status, ShaderStatus::Ready | ShaderStatus::Pipeline | ShaderStatus::Unsupported) {
            return false;
        }
        let Some(inner) = self.0.upgrade() else { return false };
        let mut state = lock_state(&inner);
        report_status_in(&mut state, id, revision, status)
    }

    /// Return whether `(id, revision)` is still the live registration in the registry.
    #[doc(hidden)]
    pub fn is_live(&self, id: ShaderId, revision: u64) -> bool {
        let Some(inner) = self.0.upgrade() else { return false };
        let state = lock_state(&inner);
        state.entries.get(&id).is_some_and(|e| e.revision == revision)
    }
}

// Never blocks in the OS: a contended std `Mutex` waits with `Atomics.wait`, which throws on
// the browser main thread. Sections only update small in-memory maps; never validate, log or
// call wgpu while holding this lock.
pub(super) fn lock_state(inner: &Mutex<RegistryState>) -> MutexGuard<'_, RegistryState> {
    loop {
        match inner.try_lock() {
            Ok(g) => return g,
            Err(TryLockError::Poisoned(e)) => return e.into_inner(),
            Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
}

pub(super) fn report_status_in(state: &mut RegistryState, id: ShaderId, revision: u64, status: ShaderStatus) -> bool {
    let supported = state.supported;
    let caps = state.capabilities;
    let kind_ok = state.entries.get(&id).is_some_and(|e| state.kind_supported(e.kind));
    let Some(entry) = state.entries.get_mut(&id) else {
        return false;
    };
    if entry.revision != revision || !entry.is_authorized() {
        return false;
    }
    if !kind_ok && status == ShaderStatus::Ready {
        return false;
    }
    let was_visible = entry.visible_in_snapshot(supported, caps);
    entry.prepared = Some(status);
    if entry.enabled && kind_ok {
        entry.status = status;
    }
    let now_visible = entry.visible_in_snapshot(supported, caps);
    if was_visible != now_visible {
        state.dirty = true;
    }
    true
}
