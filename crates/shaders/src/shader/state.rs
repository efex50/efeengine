//! Lower-level registry state, frame snapshots and weak feedback channel shared between
//! `shader::registry` and external renderers without introducing module cycles.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};

use efeengine_core::prelude::TextureHandle;

use crate::contract::{BlendMode, MaterialHandle};

use super::textures::MAX_SPRITE_TEXTURES;
use super::types::{ShaderAccess, ShaderCapabilities, ShaderId, ShaderKind, ShaderOwner, ShaderParams, ShaderStatus, TrustLevel};
use super::validate::ValidatedShader;

/// One active shader handed to the renderer for a frame.
#[derive(Clone, Debug)]
pub struct ShaderDraw {
    pub id: ShaderId,
    pub revision: u64,
    pub source: Arc<ValidatedShader>,
    pub params: ShaderParams,
    /// Blend mode for [`ShaderKind::Material`](super::ShaderKind::Material) shaders (always `Opaque` for other kinds).
    pub blend: BlendMode,
    /// Bound texture handles for [`ShaderKind::Sprite`](super::ShaderKind::Sprite) slots
    /// (`TextureHandle::NONE` = white fallback).
    pub textures: [TextureHandle; MAX_SPRITE_TEXTURES],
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

/// Instance geometry and free parameters for one submitted sprite shader quad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteQuad {
    /// World-space quad centre `(x, y)`.
    pub center: [f32; 2],
    /// Full world-space dimensions `(width, height)`.
    pub size: [f32; 2],
    /// Counterclockwise rotation in radians.
    pub radians: f32,
    /// 2D draw layer (ascending `i32`; drawn after sprites and quad batches of the same layer).
    pub layer: i32,
    /// Straight-alpha linear RGBA tint.
    pub color: [f32; 4],
    /// Free per-instance data vector 0.
    pub data0: [f32; 4],
    /// Free per-instance data vector 1.
    pub data1: [f32; 4],
}

/// One queued sprite shader draw command bound to the registration and activation that accepted it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteCommand {
    /// Target sprite shader identifier.
    pub id: ShaderId,
    /// Shader revision at submission time.
    pub revision: u64,
    /// Monotonic activation serial at submission time (bumped on each disabled-to-enabled transition).
    pub activation: u64,
    /// Owner recorded for per-window area accounting and deterministic ordering.
    pub owner: ShaderOwner,
    /// Submitted quad parameters.
    pub quad: SpriteQuad,
}

/// Immutable per-frame snapshot of active sprite shaders and surviving draw commands.
#[derive(Clone, Debug, Default)]
pub struct SpriteShaderFrame {
    /// Frame number supplied to [`SpriteSubmissions::reset`](super::SpriteSubmissions::reset).
    pub frame: u64,
    /// Enabled, authorized pending and ready sprite shaders, including those without commands.
    pub active: BTreeMap<ShaderId, ShaderDraw>,
    /// Validated commands surviving extraction.
    pub commands: Vec<SpriteCommand>,
}

/// Per-owner sprite quad queue and accepted quota counter for one frame.
pub(super) struct OwnerSubmissions {
    pub(super) stable_owner: String,
    // Monotonic until `SubmissionState::reset` so disable/enable churn cannot bypass per-owner caps.
    pub(super) accepted: usize,
    pub(super) commands: Vec<SpriteCommand>,
}

#[derive(Default)]
pub(super) struct SubmissionState {
    pub(super) frame: u64,
    pub(super) open: bool,
    // Monotonic until `reset` so disable/unload churn cannot bypass the global cap within a frame.
    pub(super) total_accepted: usize,
    pub(super) by_owner: HashMap<ShaderOwner, OwnerSubmissions>,
}

impl SubmissionState {
    pub(super) fn reset(&mut self, frame: u64) {
        self.frame = frame;
        self.open = false;
        self.total_accepted = 0;
        self.by_owner.clear();
    }

    pub(super) fn purge_shader(&mut self, owner: ShaderOwner, id: ShaderId) {
        if let Some(bucket) = self.by_owner.get_mut(&owner) {
            bucket.commands.retain(|cmd| cmd.id != id);
        }
    }

    pub(super) fn purge_owner(&mut self, owner: &ShaderOwner) {
        if let Some(bucket) = self.by_owner.get_mut(owner) {
            bucket.commands.clear();
        }
    }

    pub(super) fn purge_all_commands(&mut self) {
        for bucket in self.by_owner.values_mut() {
            bucket.commands.clear();
        }
    }
}

pub(super) struct ShaderEntry {
    pub(super) id: ShaderId,
    pub(super) revision: u64,
    /// Incremented on every disabled-to-enabled transition so re-enable invalidates older commands.
    pub(super) activation: u64,
    pub(super) owner: ShaderOwner,
    pub(super) stable_owner: String,
    pub(super) name: String,
    pub(super) trust: TrustLevel,
    pub(super) granted: ShaderAccess,
    pub(super) kind: ShaderKind,
    pub(super) blend: BlendMode,
    pub(super) source: Arc<ValidatedShader>,
    pub(super) params: ShaderParams,
    pub(super) param_count: usize,
    pub(super) textures: [TextureHandle; MAX_SPRITE_TEXTURES],
    pub(super) texture_count: usize,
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

    /// Whether this entry belongs in the cached 3D [`ShaderFrame`].
    /// Kept separate from [`Self::visible_in_sprite_snapshot`] so sprite changes never dirty 3D snapshots.
    pub(super) fn visible_in_scene_snapshot(&self, supported: bool, caps: ShaderCapabilities) -> bool {
        supported
            && self.enabled
            && self.is_authorized()
            && !matches!(self.status, ShaderStatus::Pipeline | ShaderStatus::Unsupported | ShaderStatus::Denied)
            && match self.kind {
                ShaderKind::Effect { .. } => caps.scene,
                ShaderKind::Material => caps.scene && self.material.is_some_and(|h| h.id != 0),
                ShaderKind::Compute | ShaderKind::Sprite { .. } => false,
            }
    }

    /// Whether this entry belongs in [`SpriteShaderFrame::active`] and [`ShaderRegistry::sprite_snapshot`](super::ShaderRegistry::sprite_snapshot).
    pub(super) fn visible_in_sprite_snapshot(&self, supported: bool, caps: ShaderCapabilities) -> bool {
        supported
            && caps.sprite
            && self.enabled
            && self.is_authorized()
            && matches!(self.kind, ShaderKind::Sprite { .. })
            && matches!(self.status, ShaderStatus::Pending | ShaderStatus::Ready)
    }

    pub(super) fn to_draw(&self) -> ShaderDraw {
        ShaderDraw {
            id: self.id,
            revision: self.revision,
            source: Arc::clone(&self.source),
            params: self.params,
            blend: self.blend,
            textures: self.textures,
        }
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
    pub(super) submissions: SubmissionState,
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
            submissions: SubmissionState::default(),
        }
    }
}

impl RegistryState {
    pub(super) fn kind_supported(&self, kind: ShaderKind) -> bool {
        self.supported
            && match kind {
                ShaderKind::Effect { .. } | ShaderKind::Material => self.capabilities.scene,
                ShaderKind::Sprite { .. } => self.capabilities.sprite,
                ShaderKind::Compute => false,
            }
    }

    pub(super) fn sprite_snapshot_map(&self) -> BTreeMap<ShaderId, ShaderDraw> {
        let mut out = BTreeMap::new();
        for entry in self.entries.values() {
            if entry.visible_in_sprite_snapshot(self.supported, self.capabilities) {
                out.insert(entry.id, entry.to_draw());
            }
        }
        out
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
    let was_visible = entry.visible_in_scene_snapshot(supported, caps);
    let owner = entry.owner;
    entry.prepared = Some(status);
    let purge = entry.enabled && kind_ok && status != ShaderStatus::Ready;
    if entry.enabled && kind_ok {
        entry.status = status;
    }
    let now_visible = entry.visible_in_scene_snapshot(supported, caps);
    if purge {
        state.submissions.purge_shader(owner, id);
    }
    if was_visible != now_visible {
        state.dirty = true;
    }
    true
}
