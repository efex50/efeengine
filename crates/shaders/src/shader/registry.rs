//! Thread-safe, browser-safe shader registry (design sections 2, 5, 7 and 9).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use efeengine_core::prelude::TextureHandle;
use efeengine_core::scripting::ModuleId;

use crate::contract::{BlendMode, MaterialHandle};
use crate::scopes::truncate_utf8;

use super::state::{
    OwnerSubmissions, RegistryState, ShaderDraw, ShaderEntry, ShaderFrame, ShaderReporter, SpriteCommand, SpriteQuad, SpriteShaderFrame,
    lock_state, report_status_in,
};
use super::textures::MAX_SPRITE_TEXTURES;
use super::types::{
    MAX_ERROR_BYTES, MAX_GLOBAL_ACTIVE_SPRITES, MAX_GLOBAL_SPRITE_QUADS, MAX_OWNER_ACTIVE_SPRITES, MAX_OWNER_SPRITE_QUADS,
    MAX_QUEUED_REPORTS, ShaderAccess, ShaderCapabilities, ShaderDesc, ShaderError, ShaderId, ShaderKind, ShaderLimits, ShaderOwner,
    ShaderParams, ShaderStatus, TrustLevel, check_name,
};
use super::validate::{ValidatedShader, validate_shader_with_limits};

const MAX_SPRITE_DIM: f32 = 65_536.0;
const MAX_SPRITE_COORD: f32 = 16_777_216.0;
const MAX_SPRITE_DATA: f32 = 1e6;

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

impl ShaderRegistry {
    /// Construct a registry with custom validation and activation limits.
    pub fn with_limits(limits: ShaderLimits) -> Self {
        Self { inner: Arc::new(Mutex::new(RegistryState::default())), limits }
    }

    pub(crate) fn with_empty_capabilities() -> Self {
        let reg = Self::default();
        reg.lock().capabilities = ShaderCapabilities::default();
        reg
    }

    /// Return the limits configured for this registry.
    pub const fn limits(&self) -> ShaderLimits {
        self.limits
    }

    /// Union renderer capabilities into this registry.
    pub fn add_capabilities(&self, caps: ShaderCapabilities) {
        let mut state = self.lock();
        state.capabilities.scene |= caps.scene;
        state.capabilities.sprite |= caps.sprite;
    }

    /// Return a weak feedback reporter bound to this registry.
    #[doc(hidden)]
    pub fn reporter(&self) -> ShaderReporter {
        ShaderReporter(Arc::downgrade(&self.inner))
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, RegistryState> {
        lock_state(&self.inner)
    }

    /// Register a trusted plugin shader. Validation runs outside the registry lock.
    pub fn register(&self, plugin: &'static str, desc: ShaderDesc) -> Result<ShaderId, ShaderError> {
        check_name("plugin owner", plugin)?;
        let validated = Arc::new(validate_shader_with_limits(&desc, TrustLevel::Trusted, &self.limits)?);
        let owner = ShaderOwner::Plugin(plugin);
        self.insert_entry(
            owner,
            plugin.to_owned(),
            ShaderAccess::ALL,
            TrustLevel::Trusted,
            desc.params,
            validated,
            desc.name,
            BlendMode::Opaque,
        )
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
        self.insert_entry(owner, stable_name, granted, TrustLevel::Untrusted, desc.params, validated, desc.name, BlendMode::Opaque)
    }

    /// Register an already-validated untrusted mod shader (used by the asset handler commit cache).
    #[cfg(feature = "mods")]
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
        blend: BlendMode,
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
        self.insert_entry(owner, stable_name, granted, TrustLevel::Untrusted, initial_params, validated, name, blend)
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
        blend: BlendMode,
    ) -> Result<ShaderId, ShaderError> {
        let mut params = ShaderParams::default();
        let param_count = initial_params.len();
        params.slots[..param_count].copy_from_slice(&initial_params);

        let key = (owner, name.clone());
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
        let texture_count = validated.texture_count;
        state.by_owner_name.insert(key, id);
        state.entries.insert(
            id,
            ShaderEntry {
                id,
                revision: 1,
                activation: 0,
                owner,
                stable_owner,
                name,
                trust,
                granted,
                kind,
                blend: if matches!(kind, ShaderKind::Material) { blend } else { BlendMode::Opaque },
                source: validated,
                params,
                param_count,
                textures: [TextureHandle::NONE; MAX_SPRITE_TEXTURES],
                texture_count,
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
        let caps = state.capabilities;

        // Compute counts before taking a mutable borrow of the target entry.
        let Some((owner, trust, kind, missing, enabled, status, prepared, activation, had_report, was_visible)) =
            state.entries.get(&id).map(|e| {
                (
                    e.owner,
                    e.trust,
                    e.kind,
                    e.granted.missing(e.source.required_access()),
                    e.enabled,
                    e.status,
                    e.prepared,
                    e.activation,
                    e.reported_denial,
                    e.visible_in_scene_snapshot(supported, caps),
                )
            })
        else {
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
            if enabled {
                state.submissions.purge_shader(owner, id);
            }
            if was_visible {
                state.dirty = true;
            }
            return ShaderStatus::Denied;
        }

        if !state.kind_supported(kind) {
            if let Some(entry) = state.entries.get_mut(&id) {
                entry.enabled = false;
                entry.status = ShaderStatus::Unsupported;
            }
            if enabled {
                state.submissions.purge_shader(owner, id);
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
            ShaderKind::Sprite { .. } => {
                let global_sprites = state.entries.values().filter(|e| e.enabled && matches!(e.kind, ShaderKind::Sprite { .. })).count();
                if global_sprites >= MAX_GLOBAL_ACTIVE_SPRITES {
                    if let Some(entry) = state.entries.get_mut(&id) {
                        entry.status = ShaderStatus::Limit;
                    }
                    return ShaderStatus::Limit;
                }
                let owner_sprites =
                    state.entries.values().filter(|e| e.enabled && e.owner == owner && matches!(e.kind, ShaderKind::Sprite { .. })).count();
                if owner_sprites >= MAX_OWNER_ACTIVE_SPRITES {
                    if let Some(entry) = state.entries.get_mut(&id) {
                        entry.status = ShaderStatus::Limit;
                    }
                    return ShaderStatus::Limit;
                }
            }
            ShaderKind::Material | ShaderKind::Compute => {}
        }

        let Some(next_activation) = activation.checked_add(1) else {
            return ShaderStatus::Limit;
        };
        let next_status = match prepared {
            Some(ShaderStatus::Ready) => ShaderStatus::Ready,
            Some(ShaderStatus::Pipeline) => ShaderStatus::Pipeline,
            Some(ShaderStatus::Unsupported) => ShaderStatus::Unsupported,
            _ => ShaderStatus::Pending,
        };
        let now_visible = if let Some(entry) = state.entries.get_mut(&id) {
            entry.enabled = true;
            entry.activation = next_activation;
            entry.status = next_status;
            entry.visible_in_scene_snapshot(supported, caps)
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
        let caps = state.capabilities;
        let Some(entry) = state.entries.get_mut(&id) else {
            return ShaderStatus::Unknown;
        };
        let owner = entry.owner;
        let was_visible = entry.visible_in_scene_snapshot(supported, caps);
        entry.enabled = false;
        entry.status = ShaderStatus::Disabled;
        state.submissions.purge_shader(owner, id);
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
        let caps = state.capabilities;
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
        let visible = entry.visible_in_scene_snapshot(supported, caps);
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
    #[cfg(feature = "mods")]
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
    #[doc(hidden)]
    pub fn sync_materials(&self, owned: &[(ShaderId, MaterialHandle)]) -> (Vec<ShaderId>, Vec<ShaderId>) {
        let state = self.lock();
        let mut gone = Vec::new();
        for &(id, handle) in owned {
            if !state.entries.get(&id).is_some_and(|e| e.material == Some(handle)) {
                gone.push(id);
            }
        }
        let mut needing = Vec::new();
        if state.supported && state.capabilities.scene {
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
        let caps = state.capabilities;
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
        let was_visible = entry.visible_in_scene_snapshot(supported, caps);
        entry.material = Some(MaterialHandle { id: handle.id });
        let now_visible = entry.visible_in_scene_snapshot(supported, caps);
        if let Some(old_id) = prev {
            state.by_material.remove(&old_id);
        }
        state.by_material.insert(handle.id, id);
        if was_visible || now_visible {
            state.dirty = true;
        }
        true
    }

    /// Set the blend mode of a registered [`ShaderKind::Material`] shader. Returns `false` if
    /// `id` is missing or not a material shader.
    pub fn set_material_blend(&self, id: ShaderId, blend: BlendMode) -> bool {
        let mut state = self.lock();
        let supported = state.supported;
        let caps = state.capabilities;
        let Some(entry) = state.entries.get_mut(&id) else {
            return false;
        };
        if !matches!(entry.kind, ShaderKind::Material) {
            return false;
        }
        if entry.blend == blend {
            return true;
        }
        let visible = entry.visible_in_scene_snapshot(supported, caps);
        entry.blend = blend;
        if visible {
            state.dirty = true;
        }
        true
    }

    /// Look up a registered shader by `(owner, local_name)`.
    pub fn lookup(&self, owner: &ShaderOwner, name: &str) -> Option<ShaderId> {
        let state = self.lock();
        state.by_owner_name.get(&(*owner, name.to_owned())).copied()
    }

    /// Remove one registered shader. Returns `true` if it existed.
    pub fn remove(&self, id: ShaderId) -> bool {
        let mut state = self.lock();
        let supported = state.supported;
        let caps = state.capabilities;
        let Some(entry) = state.entries.remove(&id) else {
            return false;
        };
        state.by_owner_name.remove(&(entry.owner, entry.name.clone()));
        state.submissions.purge_shader(entry.owner, id);
        if let Some(mat) = entry.material {
            state.by_material.remove(&mat.id);
        }
        if entry.visible_in_scene_snapshot(supported, caps) {
            state.dirty = true;
        }
        true
    }

    /// Remove every shader registered by `owner` (including exact mod `generation`). Returns how
    /// many entries were removed.
    pub fn remove_owner(&self, owner: &ShaderOwner) -> usize {
        let mut state = self.lock();
        let supported = state.supported;
        let caps = state.capabilities;
        let ids: Vec<ShaderId> = state.entries.iter().filter(|(_, e)| &e.owner == owner).map(|(&id, _)| id).collect();
        let mut dirty = false;
        for &id in &ids {
            if let Some(entry) = state.entries.remove(&id) {
                state.by_owner_name.remove(&(entry.owner, entry.name.clone()));
                if let Some(mat) = entry.material {
                    state.by_material.remove(&mat.id);
                }
                dirty |= entry.visible_in_scene_snapshot(supported, caps);
            }
        }
        state.submissions.purge_owner(owner);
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
        let caps = state.capabilities;
        state.supported = supported;
        if !supported {
            let mut any_visible = false;
            for entry in state.entries.values_mut() {
                if entry.visible_in_scene_snapshot(was_supported, caps) {
                    any_visible = true;
                }
                if entry.enabled && entry.is_authorized() {
                    entry.enabled = false;
                    entry.status = ShaderStatus::Unsupported;
                }
            }
            state.submissions.purge_all_commands();
            if any_visible {
                state.dirty = true;
            }
        }
    }

    /// Drain queued denial reports so the caller can log them outside the registry lock.
    pub fn drain_reports(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().reports)
    }

    /// Return the sprite quad submission handle sharing this registry's lock.
    pub fn sprite_submissions(&self) -> SpriteSubmissions {
        SpriteSubmissions(self.clone())
    }

    /// Snapshot enabled, authorized pending and ready sprite shaders, including those without
    /// commands. Independent of the cached 3D [`ShaderFrame`].
    pub fn sprite_snapshot(&self) -> BTreeMap<ShaderId, ShaderDraw> {
        self.lock().sprite_snapshot_map()
    }

    /// Snapshot enabled, authorized entries for a frame. Reuses the cached `Arc` when nothing
    /// affecting the frame changed.
    pub fn snapshot(&self) -> Arc<ShaderFrame> {
        let mut state = self.lock();
        if !state.dirty {
            return Arc::clone(&state.cached_frame);
        }

        let supported = state.supported;
        let caps = state.capabilities;
        let mut effects: Vec<(i16, &ShaderEntry)> = Vec::new();
        let mut frame = ShaderFrame::default();

        for entry in state.entries.values() {
            if !entry.visible_in_scene_snapshot(supported, caps) {
                continue;
            }
            match entry.kind {
                ShaderKind::Effect { order } => effects.push((order, entry)),
                ShaderKind::Material => {
                    if let Some(handle) = entry.material {
                        frame.materials.insert(handle.id, entry.to_draw());
                    }
                }
                ShaderKind::Compute | ShaderKind::Sprite { .. } => {}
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

/// Per-frame sprite quad submission queue bound to its [`ShaderRegistry`] and sharing its lock.
#[derive(Clone)]
pub struct SpriteSubmissions(ShaderRegistry);

impl SpriteSubmissions {
    /// Clear queued commands, per-owner and global submission counters, and record `frame`.
    /// Submission remains closed until [`Self::open`].
    pub fn reset(&self, frame: u64) {
        self.0.lock().submissions.reset(frame);
    }

    /// Open the submission window for the current frame.
    pub fn open(&self) {
        self.0.lock().submissions.open = true;
    }

    /// Validate and queue one sprite shader quad for the current frame.
    ///
    /// Invalid commands, foreign/unknown ids, denied/unsupported/disabled/failed shaders and
    /// calls outside the open window consume no quota capacity.
    pub fn submit(&self, id: ShaderId, quad: SpriteQuad) -> ShaderStatus {
        let mut state = self.0.lock();
        if !state.submissions.open {
            return ShaderStatus::BadArgument;
        }
        let Some(entry) = state.entries.get(&id) else {
            return ShaderStatus::Unknown;
        };
        if !matches!(entry.kind, ShaderKind::Sprite { .. }) {
            return ShaderStatus::BadArgument;
        }
        if !entry.is_authorized() {
            return ShaderStatus::Denied;
        }
        if !state.kind_supported(entry.kind) {
            return ShaderStatus::Unsupported;
        }
        if !entry.enabled {
            return ShaderStatus::Disabled;
        }
        if !matches!(entry.status, ShaderStatus::Ready | ShaderStatus::Pending) {
            return entry.status;
        }
        if !valid_sprite_quad(&quad) {
            return ShaderStatus::BadArgument;
        }
        let (owner, revision, activation, status) = (entry.owner, entry.revision, entry.activation, entry.status);
        let new_owner_name = (!state.submissions.by_owner.contains_key(&owner)).then(|| entry.stable_owner.clone());
        if state.submissions.total_accepted >= MAX_GLOBAL_SPRITE_QUADS {
            return ShaderStatus::Limit;
        }
        if state.submissions.by_owner.get(&owner).is_some_and(|b| b.accepted >= MAX_OWNER_SPRITE_QUADS) {
            return ShaderStatus::Limit;
        }
        let bucket = match state.submissions.by_owner.get_mut(&owner) {
            Some(bucket) => bucket,
            None => state.submissions.by_owner.entry(owner).or_insert_with(|| OwnerSubmissions {
                stable_owner: new_owner_name.unwrap_or_default(),
                accepted: 0,
                commands: Vec::new(),
            }),
        };
        bucket.accepted += 1;
        bucket.commands.push(SpriteCommand { id, revision, activation, owner, quad });
        state.submissions.total_accepted += 1;
        status
    }

    /// Close the submission window for the current frame.
    pub fn close(&self) {
        self.0.lock().submissions.open = false;
    }

    /// Close submission, snapshot active sprite shaders, concatenate owners in stable order
    /// `(stable_owner, is_mod, generation, module_id)` while preserving submission order within
    /// each owner, and filter out stale, disabled or removed commands.
    pub fn finish(&self) -> Arc<SpriteShaderFrame> {
        let mut guard = self.0.lock();
        let state = &mut *guard;
        state.submissions.open = false;
        let frame = state.submissions.frame;
        let supported = state.supported;
        let caps = state.capabilities;
        let active = state.sprite_snapshot_map();

        let mut total_cmds = 0usize;
        let mut owners: Vec<(ShaderOwner, &str, Vec<SpriteCommand>)> = state
            .submissions
            .by_owner
            .iter_mut()
            .filter_map(|(&owner, bucket)| {
                let cmds = std::mem::take(&mut bucket.commands);
                if cmds.is_empty() {
                    None
                } else {
                    total_cmds += cmds.len();
                    Some((owner, bucket.stable_owner.as_str(), cmds))
                }
            })
            .collect();
        owners.sort_by(|(owner_a, name_a, _), (owner_b, name_b, _)| owner_sort_key(name_a, owner_a).cmp(&owner_sort_key(name_b, owner_b)));

        let mut commands = Vec::with_capacity(total_cmds);
        for (_, _, cmds) in owners {
            commands.extend(cmds.into_iter().filter(|cmd| {
                state.entries.get(&cmd.id).is_some_and(|entry| {
                    entry.visible_in_sprite_snapshot(supported, caps)
                        && entry.revision == cmd.revision
                        && entry.activation == cmd.activation
                        && entry.owner == cmd.owner
                })
            }));
        }
        Arc::new(SpriteShaderFrame { frame, active, commands })
    }
}

fn owner_sort_key<'a>(stable_owner: &'a str, owner: &ShaderOwner) -> (&'a str, u8, u64, u32) {
    match owner {
        ShaderOwner::Plugin(_) => (stable_owner, 0, 0, 0),
        ShaderOwner::Mod { module, generation } => (stable_owner, 1, *generation, module.0),
    }
}

fn valid_sprite_quad(quad: &SpriteQuad) -> bool {
    let in_range = |v: f32, limit: f32| v.is_finite() && v.abs() <= limit;
    in_range(quad.center[0], MAX_SPRITE_COORD)
        && in_range(quad.center[1], MAX_SPRITE_COORD)
        && quad.size[0].is_finite()
        && quad.size[1].is_finite()
        && quad.size[0] > 0.0
        && quad.size[1] > 0.0
        && quad.size[0] <= MAX_SPRITE_DIM
        && quad.size[1] <= MAX_SPRITE_DIM
        && quad.radians.is_finite()
        && quad.color.iter().all(|&c| (0.0..=1.0).contains(&c))
        && quad.data0.iter().all(|&v| in_range(v, MAX_SPRITE_DATA))
        && quad.data1.iter().all(|&v| in_range(v, MAX_SPRITE_DATA))
}

fn format_denial_report(owner: &ShaderOwner, stable_owner: &str, name: &str, missing: ShaderAccess) -> String {
    let mut perms = Vec::with_capacity(5);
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
    if missing.textures {
        perms.push("shader.textures");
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
