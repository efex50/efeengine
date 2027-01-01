//! Preset-based [`ModPolicy`] for choosing a mod permission level in one line.
//!
//! ```ignore
//! use efeengine_core::mods::PresetPolicy;
//!
//! engine.set_mod_policy(
//!     PresetPolicy::visual()
//!         .game("ruin_blade.spells")
//!         .without("engine.input"),
//! );
//! ```
//!
//! Rules enforced by [`PresetPolicy`]:
//! - Never grants more than the package requests in `manifest.permissions`.
//! - Uses explicit namespace allow-lists, so namespaces added later to the engine or plugins are
//!   never granted silently by any preset.
//! - Rejects unknown permission names in `.with(...)` / `.without(...)` (in [`validate`](PresetPolicy::validate)
//!   and on [`grant`](ModPolicy::grant), failing closed with a warning and refusal naming the preset).
//! - Reports refused permissions by name together with the preset that refused them: refused
//!   imported/event namespaces return `Err` (`ModError::Denied`); refused shader permissions and
//!   unimported requested namespaces log a warning without blocking load.
//! - Keeps budget, memory, component, Büke heap, and JIT limits adjustable globally and per mod.
//! - Host file access does not exist for engine mods today (`std.fs` exists only in the standalone
//!   `efescript` CLI host). `engine.mods` reads only the calling mod's own package assets and
//!   `[meta]` table.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use efemod::{ShaderPermission, ShaderPermissions};

use super::super::types::{Grant, is_buke_ns};
use super::{ModPolicy, ModRequest, covers};

/// Harmless, pure, read-only, or strictly self-scoped namespaces allowed by every preset.
///
/// - `engine.log`: writes `[mod]`-prefixed log lines only.
/// - `engine.math`: pure scalar `f32` math, no state or side effects.
/// - `engine.time`: read-only frame timing (`delta`, `elapsed`, `frame`, `fixed_delta`).
/// - `engine.random`: isolated per-module PRNG stream (`seed` affects only the caller's stream).
/// - `engine.mods`: read-only access strictly to the calling mod's own package assets and `[meta]`.
const RESTRICTED_NAMESPACES: &[&str] = &["engine.log", "engine.math", "engine.time", "engine.random", "engine.mods"];

/// Additional engine and built-in plugin namespaces allowed by [`Preset::Trusted`].
///
/// `console` is intentionally excluded (it is opt-in via `.with("console")`).
const TRUSTED_EXTRA_NAMESPACES: &[&str] =
    &["engine.world", "engine.input", "engine.events", "engine.script", "audio", "ui", "video", "physics2d", "physics3d"];

/// Namespaces recognized as known for `.with`/`.without` validation (never silently granted).
const KNOWN_NAMESPACES: &[&str] = &[
    // Restricted basics
    "engine.log",
    "engine.math",
    "engine.time",
    "engine.random",
    "engine.mods",
    // Trusted engine & plugin namespaces
    "engine.world",
    "engine.input",
    "engine.events",
    "engine.script",
    "audio",
    "ui",
    "video",
    "physics2d",
    "physics3d",
    // Exempt (always importable; shader execution is gated by `shader.*`)
    "engine.shader",
    "buke",
    // Opt-in only (not granted by any preset, including `Trusted`)
    "console",
    "engine.native",
    "engine.particles2d",
    "engine.text2d",
    "nav",
];

/// Built-in permission level for [`PresetPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Preset {
    /// `engine.log`, pure/read-only/self-scoped basics (`engine.math`, `engine.time`,
    /// `engine.random`, `engine.mods`), plus game namespaces named with `.game(...)`. No shaders.
    Restricted,
    /// [`Restricted`](Self::Restricted) plus `shader.vertex` and `shader.fragment`.
    Visual,
    /// [`Visual`](Self::Visual) plus `engine.world`, `engine.input`, `engine.events`,
    /// `engine.script`, `audio`, `ui`, `video`, `physics2d`, `physics3d`, `shader.compute`,
    /// `shader.loops`, and `shader.textures`. `console` remains opt-in; host file access does not exist for engine mods.
    Trusted,
}

impl Preset {
    /// Lowercase name used in error messages and warnings.
    pub const fn name(self) -> &'static str {
        match self {
            Preset::Restricted => "restricted",
            Preset::Visual => "visual",
            Preset::Trusted => "trusted",
        }
    }

    /// Whether this preset grants shader permission `perm`.
    ///
    /// This match is intentionally exhaustive: adding a variant to [`ShaderPermission`] forces an
    /// explicit decision here.
    pub const fn allows_shader(self, perm: ShaderPermission) -> bool {
        match perm {
            ShaderPermission::Vertex | ShaderPermission::Fragment => matches!(self, Preset::Visual | Preset::Trusted),
            ShaderPermission::Compute | ShaderPermission::Loops | ShaderPermission::Textures => matches!(self, Preset::Trusted),
        }
    }

    /// Whether this preset grants namespace `ns` by default (exact match only, so new sub-namespaces
    /// added later are never granted silently).
    pub fn allows_namespace(self, ns: &str) -> bool {
        if RESTRICTED_NAMESPACES.contains(&ns) {
            return true;
        }
        matches!(self, Preset::Trusted) && TRUSTED_EXTRA_NAMESPACES.contains(&ns)
    }

    /// Returns the default [`ShaderPermissions`] enabled by this preset.
    pub fn shader_permissions(self) -> ShaderPermissions {
        let mut out = ShaderPermissions::default();
        for &perm in ShaderPermission::ALL {
            out = out.with(perm, self.allows_shader(perm));
        }
        out
    }
}

impl fmt::Display for Preset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PermChange {
    With(String),
    Without(String),
}

impl PermChange {
    fn method_name(&self) -> &'static str {
        match self {
            PermChange::With(_) => ".with()",
            PermChange::Without(_) => ".without()",
        }
    }

    fn permission(&self) -> &str {
        match self {
            PermChange::With(p) | PermChange::Without(p) => p.as_str(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LimitOverrides {
    budget: Option<u64>,
    memory_pages: Option<u32>,
    max_component_types: Option<u32>,
    max_component_size: Option<u32>,
    max_heap_bytes: Option<u64>,
    max_objects: Option<u32>,
    max_string_bytes: Option<u32>,
    max_collection_len: Option<u32>,
    jit: Option<bool>,
}

impl LimitOverrides {
    fn apply(&self, base: &Grant) -> Grant {
        Grant {
            namespaces: Vec::new(),
            budget: self.budget.unwrap_or(base.budget),
            memory_pages: self.memory_pages.unwrap_or(base.memory_pages),
            max_component_types: self.max_component_types.unwrap_or(base.max_component_types),
            max_component_size: self.max_component_size.unwrap_or(base.max_component_size),
            jit: self.jit.unwrap_or(base.jit),
            max_heap_bytes: self.max_heap_bytes.unwrap_or(base.max_heap_bytes),
            max_objects: self.max_objects.unwrap_or(base.max_objects),
            max_string_bytes: self.max_string_bytes.unwrap_or(base.max_string_bytes),
            max_collection_len: self.max_collection_len.unwrap_or(base.max_collection_len),
            shader: ShaderPermissions::default(),
        }
    }
}

/// Per-mod override registered with [`PresetPolicy::for_mod`].
///
/// By default it inherits the base policy's preset, game namespaces, permission adjustments, and
/// limits. Calling [`preset`](Self::preset) switches this mod to that preset cleanly (discarding
/// base `.with`/`.without` adjustments while keeping base game namespaces and limits unless
/// overridden).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModOverride {
    preset: Option<Preset>,
    game: Vec<String>,
    changes: Vec<PermChange>,
    limits: LimitOverrides,
    denied: Option<String>,
}

impl ModOverride {
    /// Switch this mod to a different [`Preset`].
    pub fn preset(mut self, preset: Preset) -> Self {
        self.preset = Some(preset);
        self
    }

    /// Allow an extra game (or custom plugin) namespace prefix for this mod.
    pub fn game(mut self, namespace: impl Into<String>) -> Self {
        push_unique(&mut self.game, namespace.into());
        self
    }

    /// Add a single known namespace, shader permission, or game namespace for this mod.
    pub fn with(mut self, permission: impl Into<String>) -> Self {
        self.changes.push(PermChange::With(permission.into()));
        self
    }

    /// Remove a single known namespace, shader permission, or game namespace for this mod.
    pub fn without(mut self, permission: impl Into<String>) -> Self {
        self.changes.push(PermChange::Without(permission.into()));
        self
    }

    /// Refuse this mod outright with `reason`.
    pub fn deny(mut self, reason: impl Into<String>) -> Self {
        self.denied = Some(reason.into());
        self
    }

    /// Set the per-frame VM instruction budget for this mod.
    pub fn budget(mut self, budget: u64) -> Self {
        self.limits.budget = Some(budget);
        self
    }

    /// Set the maximum memory pages (64 KiB each) for this mod.
    pub fn memory_pages(mut self, pages: u32) -> Self {
        self.limits.memory_pages = Some(pages);
        self
    }

    /// Set the maximum number of declared component types for this mod.
    pub fn max_component_types(mut self, max: u32) -> Self {
        self.limits.max_component_types = Some(max);
        self
    }

    /// Set the maximum size in bytes of one declared component for this mod.
    pub fn max_component_size(mut self, max: u32) -> Self {
        self.limits.max_component_size = Some(max);
        self
    }

    /// Set the maximum Büke heap size in bytes for this mod.
    pub fn max_heap_bytes(mut self, bytes: u64) -> Self {
        self.limits.max_heap_bytes = Some(bytes);
        self
    }

    /// Set the maximum number of live objects in the mod's Büke heap.
    pub fn max_objects(mut self, max: u32) -> Self {
        self.limits.max_objects = Some(max);
        self
    }

    /// Set the maximum string or byte buffer length in bytes for this mod.
    pub fn max_string_bytes(mut self, bytes: u32) -> Self {
        self.limits.max_string_bytes = Some(bytes);
        self
    }

    /// Set the maximum number of elements in a single list or dict for this mod.
    pub fn max_collection_len(mut self, len: u32) -> Self {
        self.limits.max_collection_len = Some(len);
        self
    }

    /// Set whether this mod may run on the JIT (still cleared for `user_provided` mods).
    pub fn jit(mut self, allow: bool) -> Self {
        self.limits.jit = Some(allow);
        self
    }
}

/// A [`ModPolicy`] built from a [`Preset`] with single-permission adjustments, game namespaces,
/// adjustable limits, and optional per-mod overrides.
#[derive(Clone, Debug)]
pub struct PresetPolicy {
    preset: Preset,
    game: Vec<String>,
    changes: Vec<PermChange>,
    limits: Grant,
    overrides: BTreeMap<String, ModOverride>,
    pending_warnings: Vec<String>,
}

impl PresetPolicy {
    /// Create a policy starting from `preset` and default [`Grant`] limits.
    pub fn new(preset: Preset) -> Self {
        Self {
            preset,
            game: Vec::new(),
            changes: Vec::new(),
            limits: Grant::default(),
            overrides: BTreeMap::new(),
            pending_warnings: Vec::new(),
        }
    }

    /// Start from [`Preset::Restricted`].
    pub fn restricted() -> Self {
        Self::new(Preset::Restricted)
    }

    /// Start from [`Preset::Visual`].
    pub fn visual() -> Self {
        Self::new(Preset::Visual)
    }

    /// Start from [`Preset::Trusted`].
    pub fn trusted() -> Self {
        Self::new(Preset::Trusted)
    }

    /// The base [`Preset`] level.
    pub fn preset(&self) -> Preset {
        self.preset
    }

    /// Every built-in namespace recognized by `.with(...)` and `.without(...)`.
    pub fn known_namespaces() -> &'static [&'static str] {
        KNOWN_NAMESPACES
    }

    /// Allow a game (or custom plugin) namespace prefix.
    ///
    /// A mod still only receives it if it requests the namespace (or a sub-namespace under it) in
    /// `manifest.permissions.namespaces`.
    pub fn game(mut self, namespace: impl Into<String>) -> Self {
        push_unique(&mut self.game, namespace.into());
        self
    }

    /// Add a single known namespace, shader permission (`"shader.fragment"`, ...), or game
    /// namespace to this preset.
    ///
    /// Unknown names are reported by [`validate`](Self::validate),
    /// [`unknown_permissions`](Self::unknown_permissions), and fail closed on
    /// [`grant`](ModPolicy::grant).
    pub fn with(mut self, permission: impl Into<String>) -> Self {
        self.changes.push(PermChange::With(permission.into()));
        self
    }

    /// Remove a single known namespace, shader permission, or game namespace from this preset.
    ///
    /// Removing a known permission that is already absent from the preset is allowed and has no
    /// error. Unknown names are reported by [`validate`](Self::validate),
    /// [`unknown_permissions`](Self::unknown_permissions), and fail closed on
    /// [`grant`](ModPolicy::grant).
    pub fn without(mut self, permission: impl Into<String>) -> Self {
        self.changes.push(PermChange::Without(permission.into()));
        self
    }

    /// Configure an override for a specific mod id without writing a custom [`ModPolicy`].
    ///
    /// Calling `for_mod` again for the same id continues from the existing override.
    pub fn for_mod(mut self, mod_id: impl Into<String>, configure: impl FnOnce(ModOverride) -> ModOverride) -> Self {
        let id = mod_id.into();
        let prev = self.overrides.remove(&id).unwrap_or_default();
        self.overrides.insert(id, configure(prev));
        self
    }

    /// Set the default per-frame VM instruction budget.
    pub fn budget(mut self, budget: u64) -> Self {
        self.limits.budget = budget;
        self
    }

    /// Set the default maximum memory pages (64 KiB each).
    pub fn memory_pages(mut self, pages: u32) -> Self {
        self.limits.memory_pages = pages;
        self
    }

    /// Set the default maximum number of declared component types.
    pub fn max_component_types(mut self, max: u32) -> Self {
        self.limits.max_component_types = max;
        self
    }

    /// Set the default maximum size in bytes of one declared component.
    pub fn max_component_size(mut self, max: u32) -> Self {
        self.limits.max_component_size = max;
        self
    }

    /// Set the default maximum Büke heap size in bytes.
    pub fn max_heap_bytes(mut self, bytes: u64) -> Self {
        self.limits.max_heap_bytes = bytes;
        self
    }

    /// Set the default maximum number of live objects in the Büke heap.
    pub fn max_objects(mut self, max: u32) -> Self {
        self.limits.max_objects = max;
        self
    }

    /// Set the default maximum string or byte buffer length in bytes.
    pub fn max_string_bytes(mut self, bytes: u32) -> Self {
        self.limits.max_string_bytes = bytes;
        self
    }

    /// Set the default maximum number of elements in a single list or dict.
    pub fn max_collection_len(mut self, len: u32) -> Self {
        self.limits.max_collection_len = len;
        self
    }

    /// Set whether mods may run on the JIT by default (still cleared for `user_provided` mods).
    pub fn jit(mut self, allow: bool) -> Self {
        self.limits.jit = allow;
        self
    }

    /// Sorted unique permission names passed to `.with(...)` or `.without(...)` (globally or in
    /// any per-mod override) that are not known built-in namespaces, shader permissions, or named
    /// game namespaces.
    pub fn unknown_permissions(&self) -> Vec<String> {
        let mut unknown = BTreeSet::new();
        for change in &self.changes {
            let perm = change.permission();
            if !is_known_permission(perm, &self.game) {
                unknown.insert(perm.to_string());
            }
        }
        for ov in self.overrides.values() {
            let mut game = self.game.clone();
            for g in &ov.game {
                push_unique(&mut game, g.clone());
            }
            for change in &ov.changes {
                let perm = change.permission();
                if !is_known_permission(perm, &game) {
                    unknown.insert(perm.to_string());
                }
            }
        }
        unknown.into_iter().collect()
    }

    /// Checks that every name passed to `.with(...)` and `.without(...)` is known.
    ///
    /// Returns an error naming the preset (and override id, if any) and the first unknown name.
    pub fn validate(&self) -> Result<(), String> {
        for change in &self.changes {
            let perm = change.permission();
            if !is_known_permission(perm, &self.game) {
                return Err(format_unknown(&format!("preset `{}`", self.preset.name()), change, &self.game));
            }
        }
        for (id, ov) in &self.overrides {
            let mut game = self.game.clone();
            for g in &ov.game {
                push_unique(&mut game, g.clone());
            }
            let effective_preset = ov.preset.unwrap_or(self.preset);
            for change in &ov.changes {
                let perm = change.permission();
                if !is_known_permission(perm, &game) {
                    return Err(format_unknown(&format!("preset `{}` (override for `{id}`)", effective_preset.name()), change, &game));
                }
            }
        }
        Ok(())
    }

    fn record_warning(&mut self, msg: String) {
        crate::global_warn(&msg);
        self.pending_warnings.push(msg);
    }
}

impl ModPolicy for PresetPolicy {
    fn grant(&mut self, request: &ModRequest<'_>) -> Result<Grant, String> {
        self.pending_warnings.clear();
        if let Err(err) = self.validate() {
            self.record_warning(err.clone());
            return Err(err);
        }

        let mod_id = &request.manifest.id;
        let ov = self.overrides.get(mod_id);
        let ov_limits = ov.map(|o| o.limits);
        let preset = ov.and_then(|o| o.preset).unwrap_or(self.preset);
        let preset_label = if ov.is_some() {
            format!("preset `{}` (override for `{mod_id}`)", preset.name())
        } else {
            format!("preset `{}`", preset.name())
        };

        if let Some(reason) = ov.and_then(|o| o.denied.as_deref()) {
            let err = format!("{preset_label} refused mod `{mod_id}`: {reason}");
            self.record_warning(err.clone());
            return Err(err);
        }

        if request.manifest.permissions.native || request.manifest.native.is_some() || request.manifest.format_version() == 3 {
            let err = format!("{preset_label} refused permission: native (no preset grants native code execution)");
            self.record_warning(format!("mod `{mod_id}`: {err}"));
            return Err(err);
        }

        let mut game = self.game.clone();
        let mut rules = Vec::new();
        if ov.and_then(|o| o.preset).is_none() {
            rules.extend(self.changes.iter().cloned());
        }
        if let Some(o) = ov {
            for g in &o.game {
                push_unique(&mut game, g.clone());
            }
            rules.extend(o.changes.iter().cloned());
        }

        let deps = &request.manifest.dependencies;
        let mut grant_namespaces = BTreeSet::new();
        let mut refused_requested = BTreeSet::new();
        for req_ns in &request.manifest.permissions.namespaces {
            if is_buke_ns(req_ns) || efemod::is_shader_ns(req_ns) {
                continue;
            }
            if ns_allowed(preset, &game, &rules, req_ns) && !has_denied_descendant(&rules, req_ns) {
                grant_namespaces.insert(req_ns.clone());
            } else if !deps.iter().any(|d| covers(&d.id, req_ns)) {
                refused_requested.insert(req_ns.clone());
            }
        }

        let mut effective_shader = preset.shader_permissions();
        for rule in &rules {
            match rule {
                PermChange::With(p) => {
                    if let Some(perm) = ShaderPermission::from_name(p) {
                        effective_shader = effective_shader.with(perm, true);
                    }
                }
                PermChange::Without(p) => {
                    if let Some(perm) = ShaderPermission::from_name(p) {
                        effective_shader = effective_shader.with(perm, false);
                    }
                }
            }
        }
        let grant_shader = effective_shader.intersect(request.manifest.permissions.shader);
        let mut refused_shader = Vec::new();
        for &perm in ShaderPermission::ALL {
            if request.manifest.permissions.shader.get(perm) && !grant_shader.get(perm) {
                refused_shader.push(perm.name());
            }
        }

        let mut refused_imports = BTreeSet::new();
        for ns in request.imports.iter().chain(request.events) {
            if is_buke_ns(ns) || efemod::is_shader_ns(ns) {
                continue;
            }
            let allowed_by_grant = ns_allowed(preset, &game, &rules, ns) && grant_namespaces.iter().any(|g| covers(g, ns));
            let allowed_by_dep = deps.iter().any(|d| covers(&d.id, ns));
            if !allowed_by_grant && !allowed_by_dep {
                refused_imports.insert(ns.clone());
            }
        }

        if !refused_imports.is_empty() {
            let list: Vec<&str> = refused_imports.iter().map(String::as_str).collect();
            let noun = if list.len() == 1 { "permission" } else { "permissions" };
            let err = format!("{preset_label} refused {noun}: {}", list.join(", "));
            self.record_warning(format!("mod `{mod_id}`: {err}"));
            return Err(err);
        }

        let mut refused_non_blocking: Vec<String> = refused_requested.into_iter().collect();
        refused_non_blocking.extend(refused_shader.into_iter().map(str::to_string));
        if !refused_non_blocking.is_empty() {
            let noun = if refused_non_blocking.len() == 1 { "permission" } else { "permissions" };
            self.record_warning(format!("mod `{mod_id}`: {preset_label} refused {noun}: {}", refused_non_blocking.join(", ")));
        }

        let mut grant = match ov_limits {
            Some(o) => o.apply(&self.limits),
            None => self.limits.clone(),
        };
        grant.namespaces = grant_namespaces.into_iter().collect();
        grant.shader = grant_shader;
        Ok(grant)
    }

    fn drain_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_warnings)
    }

    fn exact_namespaces(&self) -> bool {
        true
    }
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn is_known_permission(name: &str, game: &[String]) -> bool {
    ShaderPermission::from_name(name).is_some() || KNOWN_NAMESPACES.contains(&name) || game.iter().any(|g| covers(g, name))
}

fn ns_allowed(preset: Preset, game: &[String], rules: &[PermChange], ns: &str) -> bool {
    let mut allowed = preset.allows_namespace(ns) || game.iter().any(|g| covers(g, ns));
    for rule in rules {
        match rule {
            PermChange::With(p) if covers(p, ns) => allowed = true,
            PermChange::Without(p) if covers(p, ns) => allowed = false,
            _ => {}
        }
    }
    allowed
}

/// True when a later-unreverted `.without(p)` denies a strict descendant of `ns`, so granting the
/// broader prefix `ns` would leak `p`.
fn has_denied_descendant(rules: &[PermChange], ns: &str) -> bool {
    rules.iter().enumerate().any(|(i, rule)| {
        let PermChange::Without(p) = rule else { return false };
        if !(covers(ns, p) && ns != p.as_str()) {
            return false;
        }
        !rules[i + 1..].iter().any(|later| matches!(later, PermChange::With(w) if covers(w, p)))
    })
}

fn format_unknown(label: &str, change: &PermChange, game: &[String]) -> String {
    let mut known: Vec<&str> = Vec::new();
    for &ns in KNOWN_NAMESPACES {
        known.push(ns);
    }
    for &perm in ShaderPermission::ALL {
        known.push(perm.name());
    }
    for g in game {
        known.push(g.as_str());
    }
    format!("{label}: unknown permission `{}` in {} (known: {})", change.permission(), change.method_name(), known.join(", "))
}
