//! Thread-safe, browser-safe shader registry (design sections 2, 5, 7 and 9).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};

use efeengine_core::scripting::ModuleId;

use crate::components::MaterialHandle;

use super::frame::{ShaderDraw, ShaderFrame};
use super::types::{
    MAX_ERROR_BYTES, MAX_QUEUED_REPORTS, ShaderAccess, ShaderDesc, ShaderError, ShaderId, ShaderKind, ShaderLimits, ShaderOwner,
    ShaderParams, ShaderStatus, TrustLevel, check_name, truncate_utf8,
};
use super::validate::{ValidatedShader, validate_shader_with_limits};

/// Shared registry of plugin and mod shaders. Cloning shares the same underlying state.
#[derive(Clone)]
pub struct ShaderRegistry {
    inner: Arc<Mutex<RegistryState>>,
    limits: ShaderLimits,
}

impl Default for ShaderRegistry {
    fn default() -> Self {
        Self::with_limits(ShaderLimits::default())
    }
}

struct ShaderEntry {
    id: ShaderId,
    revision: u64,
    owner: ShaderOwner,
    stable_owner: String,
    name: String,
    trust: TrustLevel,
    granted: ShaderAccess,
    kind: ShaderKind,
    source: Arc<ValidatedShader>,
    params: ShaderParams,
    param_count: usize,
    material: Option<MaterialHandle>,
    enabled: bool,
    status: ShaderStatus,
    /// Last renderer-reported outcome (`Ready`, `Pipeline` or `Unsupported`) for `revision`.
    prepared: Option<ShaderStatus>,
    /// Missing permission set already emitted as a denial report for this registration.
    reported_denial: Option<ShaderAccess>,
}

impl ShaderEntry {
    fn is_authorized(&self) -> bool {
        self.granted.contains(self.source.required_access())
    }

    fn visible_in_snapshot(&self, supported: bool) -> bool {
        supported
            && self.enabled
            && self.is_authorized()
            && !matches!(self.kind, ShaderKind::Compute)
            && !matches!(self.status, ShaderStatus::Pipeline | ShaderStatus::Unsupported | ShaderStatus::Denied)
            && match self.kind {
                ShaderKind::Effect { .. } => true,
                ShaderKind::Material => self.material.is_some_and(|h| h.id != 0),
                ShaderKind::Compute => false,
            }
    }

    fn to_draw(&self) -> ShaderDraw {
        ShaderDraw { id: self.id, revision: self.revision, source: Arc::clone(&self.source), params: self.params }
    }
}

struct RegistryState {
    next_id: u64,
    supported: bool,
    entries: HashMap<ShaderId, ShaderEntry>,
    by_owner_name: HashMap<(ShaderOwner, String), ShaderId>,
    by_material: HashMap<u32, ShaderId>,
    reports: Vec<String>,
    dirty: bool,
    cached_frame: Arc<ShaderFrame>,
}

impl Default for RegistryState {
    fn default() -> Self {
        Self {
            next_id: 1,
            supported: true,
            entries: HashMap::new(),
            by_owner_name: HashMap::new(),
            by_material: HashMap::new(),
            reports: Vec::new(),
            dirty: false,
            cached_frame: Arc::new(ShaderFrame::default()),
        }
    }
}

/// Weak feedback channel carried in [`ShaderFrame`] so the renderer can report compilation
/// results and purge removed shaders without owning a strong reference cycle to the registry.
#[derive(Clone)]
pub(crate) struct ShaderReporter(Weak<Mutex<RegistryState>>);

impl fmt::Debug for ShaderReporter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ShaderReporter")
    }
}

impl ShaderReporter {
    pub(crate) fn report_status(&self, id: ShaderId, revision: u64, status: ShaderStatus) -> bool {
        if !matches!(status, ShaderStatus::Ready | ShaderStatus::Pipeline | ShaderStatus::Unsupported) {
            return false;
        }
        let Some(inner) = self.0.upgrade() else { return false };
        let mut state = lock_state(&inner);
        report_status_in(&mut state, id, revision, status)
    }

    pub(crate) fn is_live(&self, id: ShaderId, revision: u64) -> bool {
        let Some(inner) = self.0.upgrade() else { return false };
        let state = lock_state(&inner);
        state.entries.get(&id).is_some_and(|e| e.revision == revision)
    }
}

// Never blocks in the OS: a contended std `Mutex` waits with `Atomics.wait`, which throws on
// the browser main thread. Sections only update small in-memory maps; never validate, log or
// call wgpu while holding this lock.
fn lock_state(inner: &Mutex<RegistryState>) -> MutexGuard<'_, RegistryState> {
    loop {
        match inner.try_lock() {
            Ok(g) => return g,
            Err(TryLockError::Poisoned(e)) => return e.into_inner(),
            Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
}

fn report_status_in(state: &mut RegistryState, id: ShaderId, revision: u64, status: ShaderStatus) -> bool {
    let supported = state.supported;
    let Some(entry) = state.entries.get_mut(&id) else {
        return false;
    };
    if entry.revision != revision || !entry.is_authorized() {
        return false;
    }
    if !supported && status == ShaderStatus::Ready {
        return false;
    }
    let was_visible = entry.visible_in_snapshot(supported);
    entry.prepared = Some(status);
    if entry.enabled && supported && !matches!(entry.kind, ShaderKind::Compute) {
        entry.status = status;
    }
    let now_visible = entry.visible_in_snapshot(supported);
    if was_visible != now_visible {
        state.dirty = true;
    }
    true
}

impl ShaderRegistry {
    pub fn with_limits(limits: ShaderLimits) -> Self {
        Self { inner: Arc::new(Mutex::new(RegistryState::default())), limits }
    }

    pub const fn limits(&self) -> ShaderLimits {
        self.limits
    }

    fn lock(&self) -> MutexGuard<'_, RegistryState> {
        lock_state(&self.inner)
    }

    /// Register a trusted plugin shader. Validation runs outside the registry lock.
    pub fn register(&self, plugin: &'static str, desc: ShaderDesc) -> Result<ShaderId, ShaderError> {
        check_name("plugin owner", plugin)?;
        let validated = Arc::new(validate_shader_with_limits(&desc, TrustLevel::Trusted, &self.limits)?);
        let owner = ShaderOwner::Plugin(plugin);
        self.insert_entry(owner, plugin.to_owned(), ShaderAccess::ALL, TrustLevel::Trusted, desc.params, validated, desc.name)
    }

    /// Register an untrusted mod shader with the loader's owner generation and granted access.
    /// Scripts must never pass `module`, `generation`, `stable_name` or `granted` directly.
    /// Missing stage or loop grants still register; denial happens on `enable`.
    pub fn register_mod(
        &self,
        module: ModuleId,
        generation: u64,
        stable_name: impl Into<String>,
        granted: ShaderAccess,
        desc: ShaderDesc,
    ) -> Result<ShaderId, ShaderError> {
        let stable_name = stable_name.into();
        check_name("mod owner", &stable_name)?;
        let validated = Arc::new(validate_shader_with_limits(&desc, TrustLevel::Untrusted, &self.limits)?);
        let owner = ShaderOwner::Mod { module, generation };
        self.insert_entry(owner, stable_name, granted, TrustLevel::Untrusted, desc.params, validated, desc.name)
    }

    /// Register an already-validated untrusted mod shader (used by the asset handler commit cache).
    #[cfg(feature = "shader-mods")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert_validated_mod(
        &self,
        module: ModuleId,
        generation: u64,
        stable_name: String,
        granted: ShaderAccess,
        initial_params: Vec<[f32; 4]>,
        validated: Arc<ValidatedShader>,
        name: String,
    ) -> Result<ShaderId, ShaderError> {
        check_name("mod owner", &stable_name)?;
        check_name("shader", &name)?;
        if validated.trust != TrustLevel::Untrusted {
            return Err(ShaderError::invalid("mod shader must be validated as untrusted"));
        }
        if initial_params.len() != validated.param_count || initial_params.iter().any(|s| s.iter().any(|v| !v.is_finite())) {
            return Err(ShaderError::invalid("initial params do not match validated shader"));
        }
        let owner = ShaderOwner::Mod { module, generation };
        self.insert_entry(owner, stable_name, granted, TrustLevel::Untrusted, initial_params, validated, name)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_entry(
        &self,
        owner: ShaderOwner,
        stable_owner: String,
        granted: ShaderAccess,
        trust: TrustLevel,
        initial_params: Vec<[f32; 4]>,
        validated: Arc<ValidatedShader>,
        name: String,
    ) -> Result<ShaderId, ShaderError> {
        let mut params = ShaderParams::default();
        let param_count = initial_params.len();
        params.slots[..param_count].copy_from_slice(&initial_params);

        let key = (owner.clone(), name.clone());
        let mut state = self.lock();
        if state.by_owner_name.contains_key(&key) {
            return Err(ShaderError::duplicate(format!("`{name}` is already registered for {owner}")));
        }

        if trust == TrustLevel::Untrusted {
            let mut owner_count = 0usize;
            let mut owner_bytes = 0usize;
            for entry in state.entries.values() {
                if entry.owner == owner {
                    owner_count += 1;
                    owner_bytes = owner_bytes.saturating_add(entry.source.wgsl_bytes);
                }
            }
            if owner_count >= self.limits.max_mod_shaders {
                return Err(ShaderError::Limit {
                    what: "mod shaders",
                    value: owner_count as u64 + 1,
                    limit: self.limits.max_mod_shaders as u64,
                });
            }
            let total_bytes = owner_bytes.saturating_add(validated.wgsl_bytes);
            if total_bytes > self.limits.max_mod_total_wgsl_bytes {
                return Err(ShaderError::Limit {
                    what: "mod total WGSL bytes",
                    value: total_bytes as u64,
                    limit: self.limits.max_mod_total_wgsl_bytes as u64,
                });
            }
        }

        let id_raw = state.next_id;
        state.next_id = state.next_id.checked_add(1).ok_or(ShaderError::Limit { what: "shader ids", value: u64::MAX, limit: u64::MAX })?;
        let id = ShaderId(id_raw);
        let kind = validated.kind;
        state.by_owner_name.insert(key, id);
        state.entries.insert(
            id,
            ShaderEntry {
                id,
                revision: 1,
                owner,
                stable_owner,
                name,
                trust,
                granted,
                kind,
                source: validated,
                params,
                param_count,
                material: None,
                enabled: false,
                status: ShaderStatus::Disabled,
                prepared: None,
                reported_denial: None,
            },
        );
        Ok(id)
    }

    /// Enable a registered shader. Precedence: `Denied` before `Unsupported` before `Limit`.
    pub fn enable(&self, id: ShaderId) -> ShaderStatus {
        let mut state = self.lock();
        let supported = state.supported;

        // Compute counts before taking a mutable borrow of the target entry.
        let Some((owner, trust, kind, missing, enabled, status, prepared, had_report, was_visible)) = state.entries.get(&id).map(|e| {
            (
                e.owner.clone(),
                e.trust,
                e.kind,
                e.granted.missing(e.source.required_access()),
                e.enabled,
                e.status,
                e.prepared,
                e.reported_denial,
                e.visible_in_snapshot(supported),
            )
        }) else {
            return ShaderStatus::Unknown;
        };

        if !missing.is_empty() {
            let mut emit = None;
            if let Some(entry) = state.entries.get_mut(&id) {
                entry.enabled = false;
                entry.status = ShaderStatus::Denied;
                if had_report != Some(missing) {
                    entry.reported_denial = Some(missing);
                    emit = Some(format_denial_report(&entry.owner, &entry.stable_owner, &entry.name, missing));
                }
            }
            if let Some(msg) = emit
                && state.reports.len() < MAX_QUEUED_REPORTS
            {
                state.reports.push(msg);
            }
            if was_visible {
                state.dirty = true;
            }
            return ShaderStatus::Denied;
        }

        if !supported || matches!(kind, ShaderKind::Compute) {
            if let Some(entry) = state.entries.get_mut(&id) {
                entry.enabled = false;
                entry.status = ShaderStatus::Unsupported;
            }
            if was_visible {
                state.dirty = true;
            }
            return ShaderStatus::Unsupported;
        }

        if enabled {
            return status;
        }

        match kind {
            ShaderKind::Effect { .. } => {
                let global_effects = state.entries.values().filter(|e| e.enabled && matches!(e.kind, ShaderKind::Effect { .. })).count();
                if global_effects >= self.limits.max_global_active_effects {
                    if let Some(entry) = state.entries.get_mut(&id) {
                        entry.status = ShaderStatus::Limit;
                    }
                    return ShaderStatus::Limit;
                }
                if trust == TrustLevel::Untrusted {
                    let owner_effects = state
                        .entries
                        .values()
                        .filter(|e| e.enabled && e.owner == owner && matches!(e.kind, ShaderKind::Effect { .. }))
                        .count();
                    if owner_effects >= self.limits.max_mod_active_effects {
                        if let Some(entry) = state.entries.get_mut(&id) {
                            entry.status = ShaderStatus::Limit;
                        }
                        return ShaderStatus::Limit;
                    }
                }
            }
            ShaderKind::Material if trust == TrustLevel::Untrusted => {
                let owner_materials =
                    state.entries.values().filter(|e| e.enabled && e.owner == owner && matches!(e.kind, ShaderKind::Material)).count();
                if owner_materials >= self.limits.max_mod_active_materials {
                    if let Some(entry) = state.entries.get_mut(&id) {
                        entry.status = ShaderStatus::Limit;
                    }
                    return ShaderStatus::Limit;
                }
            }
            ShaderKind::Material | ShaderKind::Compute => {}
        }

        let next_status = match prepared {
            Some(ShaderStatus::Ready) => ShaderStatus::Ready,
            Some(ShaderStatus::Pipeline) => ShaderStatus::Pipeline,
            Some(ShaderStatus::Unsupported) => ShaderStatus::Unsupported,
            _ => ShaderStatus::Pending,
        };
        let now_visible = if let Some(entry) = state.entries.get_mut(&id) {
            entry.enabled = true;
            entry.status = next_status;
            entry.visible_in_snapshot(supported)
        } else {
            return ShaderStatus::Unknown;
        };
        if now_visible != was_visible {
            state.dirty = true;
        }
        next_status
    }

    /// Idempotent disable. Retains cached renderer status for `revision` so re-enabling a ready
    /// shader does not drop back to `Pending`.
    pub fn disable(&self, id: ShaderId) -> ShaderStatus {
        let mut state = self.lock();
        let supported = state.supported;
        let Some(entry) = state.entries.get_mut(&id) else {
            return ShaderStatus::Unknown;
        };
        let was_visible = entry.visible_in_snapshot(supported);
        entry.enabled = false;
        entry.status = ShaderStatus::Disabled;
        if was_visible {
            state.dirty = true;
        }
        ShaderStatus::Disabled
    }

    /// Write one `vec4<f32>` parameter slot. Validates bounds and finiteness; may precede
    /// activation. Returns the shader's current status on success, or `BadArgument` leaving the
    /// previous value untouched.
    pub fn set_param(&self, id: ShaderId, slot: u32, value: [f32; 4]) -> ShaderStatus {
        if value.iter().any(|v| !v.is_finite()) {
            let state = self.lock();
            return if state.entries.contains_key(&id) { ShaderStatus::BadArgument } else { ShaderStatus::Unknown };
        }
        let mut state = self.lock();
        let supported = state.supported;
        let Some(entry) = state.entries.get_mut(&id) else {
            return ShaderStatus::Unknown;
        };
        let idx = slot as usize;
        if idx >= entry.param_count {
            return ShaderStatus::BadArgument;
        }
        let prev = entry.params.slots[idx];
        let changed = prev.iter().zip(value.iter()).any(|(a, b)| a.to_bits() != b.to_bits());
        entry.params.slots[idx] = value;
        let status = entry.status;
        let visible = entry.visible_in_snapshot(supported);
        if changed && visible {
            state.dirty = true;
        }
        status
    }

    /// Pure status query. Never mutates state or emits reports.
    pub fn status(&self, id: ShaderId) -> ShaderStatus {
        self.lock().entries.get(&id).map_or(ShaderStatus::Unknown, |e| e.status)
    }

    /// Standalone material handle bound to `id`, if it is an authorized material with one assigned.
    pub fn material(&self, id: ShaderId) -> Option<MaterialHandle> {
        let state = self.lock();
        let entry = state.entries.get(&id)?;
        if !matches!(entry.kind, ShaderKind::Material) || !entry.is_authorized() {
            return None;
        }
        entry.material
    }

    /// Standalone material handle for `id`, or the status explaining why no handle is available.
    #[cfg(feature = "shader-mods")]
    pub(crate) fn material_status(&self, id: ShaderId) -> Result<MaterialHandle, ShaderStatus> {
        let state = self.lock();
        let Some(entry) = state.entries.get(&id) else {
            return Err(ShaderStatus::Unknown);
        };
        if !matches!(entry.kind, ShaderKind::Material) {
            return Err(ShaderStatus::BadArgument);
        }
        if !entry.is_authorized() {
            return Err(ShaderStatus::Denied);
        }
        if let Some(handle) = entry.material {
            return Ok(handle);
        }
        Err(if entry.status == ShaderStatus::Ready { ShaderStatus::Pending } else { entry.status })
    }

    /// Reconcile plugin-owned fallback material handles against current entries.
    /// Returns `(needing_handle, gone)` with `needing_handle` sorted by id.
    pub(crate) fn sync_materials(&self, owned: &[(ShaderId, MaterialHandle)]) -> (Vec<ShaderId>, Vec<ShaderId>) {
        let state = self.lock();
        let mut gone = Vec::new();
        for &(id, handle) in owned {
            if !state.entries.get(&id).is_some_and(|e| e.material == Some(handle)) {
                gone.push(id);
            }
        }
        let mut needing = Vec::new();
        if state.supported {
            for entry in state.entries.values() {
                if entry.enabled
                    && entry.is_authorized()
                    && matches!(entry.kind, ShaderKind::Material)
                    && entry.material.is_none()
                    && !matches!(entry.status, ShaderStatus::Pipeline | ShaderStatus::Unsupported | ShaderStatus::Denied)
                {
                    needing.push(entry.id);
                }
            }
            needing.sort();
        }
        (needing, gone)
    }

    /// Bind a standalone [`MaterialHandle`] (id != 0) allocated by `Assets3D::add_material` to a
    /// registered material shader. Fails if `id` is missing, not a material, has id 0, or if the
    /// handle is already bound to another shader.
    pub fn set_material(&self, id: ShaderId, handle: MaterialHandle) -> bool {
        if handle.id == 0 {
            return false;
        }
        let mut state = self.lock();
        let supported = state.supported;
        if let Some(&other) = state.by_material.get(&handle.id)
            && other != id
        {
            return false;
        }
        let Some(entry) = state.entries.get_mut(&id) else {
            return false;
        };
        if !matches!(entry.kind, ShaderKind::Material) {
            return false;
        }
        let prev = entry.material.map(|h| h.id);
        if prev == Some(handle.id) {
            return true;
        }
        let was_visible = entry.visible_in_snapshot(supported);
        entry.material = Some(MaterialHandle { id: handle.id });
        let now_visible = entry.visible_in_snapshot(supported);
        if let Some(old_id) = prev {
            state.by_material.remove(&old_id);
        }
        state.by_material.insert(handle.id, id);
        if was_visible || now_visible {
            state.dirty = true;
        }
        true
    }

    /// Look up a registered shader by `(owner, local_name)`.
    pub fn lookup(&self, owner: &ShaderOwner, name: &str) -> Option<ShaderId> {
        let state = self.lock();
        state.by_owner_name.get(&(owner.clone(), name.to_owned())).copied()
    }

    /// Remove one registered shader. Returns `true` if it existed.
    pub fn remove(&self, id: ShaderId) -> bool {
        let mut state = self.lock();
        let supported = state.supported;
        let Some(entry) = state.entries.remove(&id) else {
            return false;
        };
        state.by_owner_name.remove(&(entry.owner.clone(), entry.name.clone()));
        if let Some(mat) = entry.material {
            state.by_material.remove(&mat.id);
        }
        if entry.visible_in_snapshot(supported) {
            state.dirty = true;
        }
        true
    }

    /// Remove every shader registered by `owner` (including exact mod `generation`). Returns how
    /// many entries were removed.
    pub fn remove_owner(&self, owner: &ShaderOwner) -> usize {
        let mut state = self.lock();
        let supported = state.supported;
        let ids: Vec<ShaderId> = state.entries.iter().filter(|(_, e)| &e.owner == owner).map(|(&id, _)| id).collect();
        let mut dirty = false;
        for &id in &ids {
            if let Some(entry) = state.entries.remove(&id) {
                state.by_owner_name.remove(&(entry.owner.clone(), entry.name.clone()));
                if let Some(mat) = entry.material {
                    state.by_material.remove(&mat.id);
                }
                dirty |= entry.visible_in_snapshot(supported);
            }
        }
        if dirty {
            state.dirty = true;
        }
        ids.len()
    }

    /// Renderer feedback for `(id, revision)`. Accepts only `Ready`, `Pipeline` or `Unsupported`;
    /// ignores stale `(id, revision)` reports and never overrides `Denied`.
    pub fn report_status(&self, id: ShaderId, revision: u64, status: ShaderStatus) -> bool {
        if !matches!(status, ShaderStatus::Ready | ShaderStatus::Pipeline | ShaderStatus::Unsupported) {
            return false;
        }
        let mut state = self.lock();
        report_status_in(&mut state, id, revision, status)
    }

    /// Mark whether the active renderer supports custom shaders (`false` for SDL mode).
    pub fn set_supported(&self, supported: bool) {
        let mut state = self.lock();
        if state.supported == supported {
            return;
        }
        let was_supported = state.supported;
        state.supported = supported;
        if !supported {
            let mut any_visible = false;
            for entry in state.entries.values_mut() {
                if entry.visible_in_snapshot(was_supported) {
                    any_visible = true;
                }
                if entry.enabled && entry.is_authorized() {
                    entry.enabled = false;
                    entry.status = ShaderStatus::Unsupported;
                }
            }
            if any_visible {
                state.dirty = true;
            }
        }
    }

    /// Drain queued denial reports so the caller can log them outside the registry lock.
    pub fn drain_reports(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().reports)
    }

    /// Snapshot enabled, authorized entries for a frame. Reuses the cached `Arc` when nothing
    /// affecting the frame changed.
    pub fn snapshot(&self) -> Arc<ShaderFrame> {
        let mut state = self.lock();
        if !state.dirty {
            return Arc::clone(&state.cached_frame);
        }

        let supported = state.supported;
        let mut effects: Vec<(i16, &ShaderEntry)> = Vec::new();
        let mut frame = ShaderFrame::default();

        for entry in state.entries.values() {
            if !entry.visible_in_snapshot(supported) {
                continue;
            }
            match entry.kind {
                ShaderKind::Effect { order } => effects.push((order, entry)),
                ShaderKind::Material => {
                    if let Some(handle) = entry.material {
                        frame.materials.insert(handle.id, entry.to_draw());
                    }
                }
                ShaderKind::Compute => {}
            }
        }

        effects.sort_by(|(order_a, a), (order_b, b)| {
            let is_mod = |owner: &ShaderOwner| u8::from(matches!(owner, ShaderOwner::Mod { .. }));
            (*order_a, a.stable_owner.as_str(), a.name.as_str(), is_mod(&a.owner), a.id).cmp(&(
                *order_b,
                b.stable_owner.as_str(),
                b.name.as_str(),
                is_mod(&b.owner),
                b.id,
            ))
        });
        frame.effects = effects.into_iter().map(|(_, entry)| entry.to_draw()).collect();
        frame.reporter = Some(ShaderReporter(Arc::downgrade(&self.inner)));

        let arc = Arc::new(frame);
        state.cached_frame = Arc::clone(&arc);
        state.dirty = false;
        arc
    }
}

fn format_denial_report(owner: &ShaderOwner, stable_owner: &str, name: &str, missing: ShaderAccess) -> String {
    let mut perms = Vec::with_capacity(4);
    if missing.stages.vertex {
        perms.push("shader.vertex");
    }
    if missing.stages.fragment {
        perms.push("shader.fragment");
    }
    if missing.stages.compute {
        perms.push("shader.compute");
    }
    if missing.loops {
        perms.push("shader.loops");
    }
    let noun = if perms.len() == 1 { "permission" } else { "permissions" };
    let perms_str = perms.join(", ");
    let msg = match owner {
        ShaderOwner::Mod { .. } => format!(
            "mod `{stable_owner}` shader `{name}` denied: missing {noun} {perms_str}; grant it in the game's mod policy (and request it under [permissions.shader] in mod.toml) to enable it"
        ),
        ShaderOwner::Plugin(_) => format!("plugin `{stable_owner}` shader `{name}` denied: missing {noun} {perms_str}"),
    };
    truncate_utf8(&msg, MAX_ERROR_BYTES)
}
