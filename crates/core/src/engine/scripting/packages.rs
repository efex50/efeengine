//! Mod packages (`.efmod`) in the engine (e8-design D8 and sections 9.2 to 9.4, 13).
//!
//! A package is one unit: its one module, its manifest and its assets. What the game grants
//! covers all of it ([`Grant`], one per package; no per-file permission). The package only
//! requests (`manifest.permissions`), the game's [`ModPolicy`] grants; the default policy
//! ([`DefaultPolicy`]) grants no namespace at all, so a package that imports an engine or game
//! namespace fails with [`ModError::NotGranted`] until the game installs a policy
//! (`Engine::set_mod_policy`). A declared dependency's namespace is importable without a grant.
//!
//! Load sequence of one package (`Scripting::load_package_item`; `Engine::load_input` reads
//! the bytes first and runs `init` afterwards):
//!
//! 1. `Package::read` (done by the caller, `ReadLimits::default()`).
//! 2. `game` check, then the id clash check: the id may not equal or prefix a registered
//!    namespace (the game's own, `engine`, `std`, `efe` or another mod's); both before the
//!    policy is asked.
//! 3. Dependencies: each must be a loaded package whose version matches (a bare `load_mod`
//!    module has no version and never satisfies one).
//! 4. Policy: [`ModRequest`] to [`Grant`] (intersected with the requested namespaces), then
//!    the imports must lie within the grant or the dependencies' namespaces.
//! 5. Asset check by the game's `AssetHandler`s, then `load_mod` with the grant's budget and
//!    memory pages, then `commit` of the handled assets; [`PackageInfo`] (the unhandled assets)
//!    is stored in the slot.
//!
//! `Engine::load_mods` orders the items of the mod sources with `efemod::resolve` and loads in
//! that order. Hot reload of source items is `Scripting::check_sources`.

mod assets;
mod capabilities;
mod consent;
mod consent_display;
pub mod consent_request;
pub mod consent_store;
#[cfg(test)]
mod consent_tests;
mod fingerprint;
mod folder;
#[cfg(test)]
mod native_refuse_tests;
mod native_select;
mod preset;
mod sources;
#[cfg(all(test, feature = "efa", not(target_family = "wasm")))]
mod systems_pack_tests;

pub use capabilities::{CapabilityInfo, NATIVE_PERMISSION, RiskLevel, capability_catalog, capability_info};
pub(crate) use consent::is_native_package as consent_is_native;
pub use consent::{
    ApprovalPolicy, ApprovedDependency, BoundConsent, ConsentDecision, ConsentError, MAX_CONSENT_BYTES, NativeMode, approve_mod,
    load_approved_mod,
};
pub use native_select::{NativeBackend, NativeSelection, NativeSelectionReason};
pub(super) use native_select::{refuse_format3, select_native_backend};
pub use preset::{ModOverride, Preset, PresetPolicy};
pub(crate) use sources::Origin;

use std::collections::{BTreeMap, BTreeSet};

use efemod::{Manifest, Package, PackageError, ResolveProblem, Version};

use super::Scripting;
use super::components::{ModComponent, parse_components, same_declarations};
use super::load::ModSource;
use super::mods::ModOptions;
use super::types::{Grant, LogLevel, ModError, ModuleId, PackageInfo, ScriptError, is_buke_ns};
use crate::engine::resources::Resources;
use crate::engine::types::TypeRegistry;
use hecs::World;

/// What the engine asks the game's policy about one package.
pub struct ModRequest<'a> {
    /// The package's manifest: id, version, requested permissions, dependencies.
    pub manifest: &'a Manifest,
    /// The namespaces the module really imports, sorted and unique.
    pub imports: &'a [String],
    /// The namespaces of the events the module refers to in its events section (section 14),
    /// sorted and unique, without the package's own namespace (its own events need no grant).
    /// They are checked like imports: the grant (plus dependency ids) must cover each one, else
    /// `NotGranted`. Kept apart from `imports` so a policy can tell calling from event use.
    pub events: &'a [String],
    /// The components the mod declares in `meta.component` (names, sizes, layouts), in
    /// declaration order. The policy may refuse by what it sees here; the grant's
    /// `max_component_types` and `max_component_size` are checked after it answers.
    pub components: &'a [ModComponent],
}

/// The game's decision on a package: a [`Grant`] or a refusal (the text becomes
/// [`ModError::Denied`]). Any `FnMut(&ModRequest) -> Result<Grant, String>` is a policy.
pub trait ModPolicy {
    fn grant(&mut self, request: &ModRequest<'_>) -> Result<Grant, String>;

    /// Warnings from the last [`grant`](Self::grant) call (for example, requested permissions a
    /// preset refused without refusing the package). The loader appends them to the script log.
    fn drain_warnings(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// When `true`, the loader keeps only the exact namespaces returned in `Grant::namespaces`
    /// that also appear in `manifest.permissions.namespaces` instead of expanding granted prefixes
    /// over sub-namespaces (so granting `engine.time` does not grant a future `engine.time.wall_clock`).
    fn exact_namespaces(&self) -> bool {
        false
    }

    /// Optional content-bound approval record for a package.
    ///
    /// Returns `None` by default so script-only policies and presets (including
    /// [`PresetPolicy::trusted`]) never authorize native code execution.
    fn approval(&mut self, _request: &ModRequest<'_>) -> Option<BoundConsent> {
        None
    }
}

impl<F: FnMut(&ModRequest<'_>) -> Result<Grant, String>> ModPolicy for F {
    fn grant(&mut self, request: &ModRequest<'_>) -> Result<Grant, String> {
        self(request)
    }
}

/// The policy until the game sets one: grants no namespace, budget and memory at the engine
/// defaults. A package that only uses its dependencies' namespaces loads; anything else is
/// [`ModError::NotGranted`].
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultPolicy;

impl ModPolicy for DefaultPolicy {
    fn grant(&mut self, _request: &ModRequest<'_>) -> Result<Grant, String> {
        Ok(Grant::default())
    }
}

/// Rebuilds a [`Built`] from a loaded package snapshot so a reload can restore it.
pub(super) fn rebuilt(info: &PackageInfo) -> Built {
    let mut pkg = info.retained.clone();
    pkg.assets.extend(info.assets.iter().map(|(k, v)| (k.clone(), v.clone())));
    Built {
        pkg,
        label: info.source.clone(),
        hash: info.hash.clone(),
        user_provided: info.user_provided,
        package_dir: info.package_dir.clone(),
        prepared: None,
    }
}

/// A package that is read or built and ready to load, with where it came from.
pub(crate) struct Built {
    pub pkg: Package,
    pub label: String,
    pub hash: String,
    pub user_provided: bool,
    /// Folder containing the `.efmod` (or the mod folder itself), if loaded from the filesystem.
    pub package_dir: Option<std::path::PathBuf>,
    /// External provider already prepared and descriptor-checked during preflight (for atomic swap).
    pub prepared: Option<super::external_provider::PreparedExternal>,
}

/// The outcome of `Engine::load_mods`. Labels are the ones the sources gave (file or folder
/// name for a directory). `loaded` is in load order; `failed` lists read problems,
/// then resolution problems, then load failures, each in the order found.
#[derive(Debug, Default)]
pub struct LoadReport {
    pub loaded: Vec<(String, ModuleId)>,
    pub failed: Vec<(String, ModError)>,
    /// Mods that were already loaded with the same contents (label and the loaded module).
    pub skipped: Vec<(String, ModuleId)>,
    /// `reload_mods` only: mods that were replaced by a changed version (label and the new
    /// module), including loaded dependents that were reloaded with them.
    pub reloaded: Vec<(String, ModuleId)>,
    /// `reload_mods` only: ids of mods that were unloaded because their source no longer
    /// lists them (dependents included).
    pub unloaded: Vec<String>,
}

/// What `Engine::unload_mods` did.
#[derive(Debug, Default)]
pub struct UnloadReport {
    /// Ids of the mods that were unloaded, in unload order (dependents first).
    pub unloaded: Vec<String>,
    /// Mods that could not be unloaded: a game module still depends on them.
    pub failed: Vec<(String, ModError)>,
}

/// What `Engine::reload_mod` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reloaded {
    /// The loaded mod has the same content hash: nothing happened.
    Unchanged(ModuleId),
    /// The mod was replaced (the new module id) and `dependents` (mod ids) were reloaded
    /// against it. Their module ids changed too.
    Replaced { id: ModuleId, dependents: Vec<String> },
    /// No mod with that id was loaded: it was loaded like `load_input` does.
    Loaded(ModuleId),
}

impl Reloaded {
    pub fn id(&self) -> ModuleId {
        match self {
            Reloaded::Unchanged(id) | Reloaded::Loaded(id) | Reloaded::Replaced { id, .. } => *id,
        }
    }
}

pub(super) fn covers(prefix: &str, ns: &str) -> bool {
    ns == prefix || ns.strip_prefix(prefix).is_some_and(|r| r.starts_with('.'))
}

/// The grant's namespaces that the request covers, plus the requested ones a broader grant
/// covers: what both sides allow.
fn intersect(grant: &[String], requested: &[String]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for g in grant {
        for p in requested {
            if covers(p, g) {
                out.insert(g.clone());
            } else if covers(g, p) {
                out.insert(p.clone());
            }
        }
    }
    out.into_iter().collect()
}

fn imports_of(module: &efevm::Module) -> Vec<String> {
    module.data().imports.iter().map(|i| i.namespace.clone()).collect::<BTreeSet<_>>().into_iter().collect()
}

/// The result of the policy step: the intersected grant, the import allow-list (grant
/// and dependency ids), and the validated consent record (if any).
struct Negotiated {
    grant: Grant,
    allowed: Vec<String>,
    approval: Option<BoundConsent>,
    selection: Option<NativeSelection>,
}

impl Scripting {
    /// Install the game's policy for packages (default: [`DefaultPolicy`]).
    pub fn set_mod_policy(&mut self, policy: impl ModPolicy + 'static) {
        self.policy = Box::new(policy);
    }

    /// The package behind module `id`: `None` for game modules, bare mods and unloaded ones.
    pub fn package(&self, id: ModuleId) -> Option<&PackageInfo> {
        self.modules.get(id.0 as usize).filter(|m| m.loaded).and_then(|m| m.package.as_ref())
    }

    /// An asset of the package behind module `id` (path without `assets/`).
    pub fn package_asset(&self, id: ModuleId, path: &str) -> Option<&[u8]> {
        self.package(id)?.assets.get(path).map(Vec::as_slice)
    }

    /// `(id, version)` of every loaded package.
    pub(crate) fn loaded_packages(&self) -> Vec<(String, Version)> {
        self.modules
            .iter()
            .filter(|m| m.loaded)
            .filter_map(|m| m.package.as_ref().map(|p| (m.name.clone(), p.manifest.version.clone())))
            .collect()
    }

    fn check_game(&self, m: &Manifest) -> Result<(), ModError> {
        match &m.game {
            Some(w) if w != self.registry.game() => {
                Err(ModError::GameMismatch { id: m.id.clone(), wanted: w.clone(), game: self.registry.game().to_string() })
            }
            _ => Ok(()),
        }
    }

    /// The id must not equal or prefix any registered namespace, nor be reserved.
    fn check_id_clash(&self, id: &str) -> Result<(), ModError> {
        if self.modules.iter().any(|m| m.loaded && m.name == id) {
            return Err(ScriptError::NameTaken(id.to_string()).into());
        }
        if matches!(id, "engine" | "std" | "efe") {
            return Err(ModError::IdClash { id: id.to_string(), namespace: id.to_string(), owner: "(reserved)".to_string() });
        }
        if let Some(n) = self.registry.namespaces().find(|n| covers(id, &n.name)) {
            return Err(ModError::IdClash { id: id.to_string(), namespace: n.name.clone(), owner: n.owner.clone() });
        }
        Ok(())
    }

    /// Every dependency must be a loaded package within its version range.
    fn check_deps(&self, m: &Manifest) -> Result<(), ModError> {
        let loaded = self.loaded_packages();
        for d in &m.dependencies {
            match loaded.iter().find(|(id, _)| *id == d.id) {
                None => return Err(ModError::Resolve(ResolveProblem::Missing { dep: d.id.clone(), req: d.req.to_string() })),
                Some((_, v)) if !d.req.matches(v) => {
                    return Err(ModError::Resolve(ResolveProblem::Version {
                        dep: d.id.clone(),
                        req: d.req.to_string(),
                        found: v.to_string(),
                    }));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// Ask the policy, intersect, and check the imports. A user-provided mod loses `jit` here,
    /// the one place a grant comes from.
    fn negotiate(
        &mut self,
        pkg: &Package,
        package_hash_hex: &str,
        components: &[ModComponent],
        user_provided: bool,
        override_consent: Option<&BoundConsent>,
        check_loaded_deps: bool,
    ) -> Result<Negotiated, ModError> {
        let (res, warnings) = self.negotiate_raw(pkg, package_hash_hex, components, user_provided, override_consent, check_loaded_deps);
        for w in warnings {
            self.log(LogLevel::Warn, w);
        }
        res
    }

    /// Like [`negotiate`](Self::negotiate), but returns policy warnings instead of logging them
    /// so a skipped dependent rebuild does not re-emit identical warnings.
    ///
    /// Checks content-bound consent first for native packages (or when an approval record is
    /// present) so no preset or policy closure can authorize native execution without explicit
    /// approval.
    #[allow(clippy::too_many_arguments)]
    fn negotiate_raw(
        &mut self,
        pkg: &Package,
        package_hash_hex: &str,
        components: &[ModComponent],
        user_provided: bool,
        override_consent: Option<&BoundConsent>,
        check_loaded_deps: bool,
    ) -> (Result<Negotiated, ModError>, Vec<String>) {
        let manifest = &pkg.manifest;
        let module = &pkg.module;
        let imports = imports_of(module);
        let events: Vec<String> =
            module.data().event_namespaces().into_iter().filter(|ns| *ns != manifest.id).map(str::to_string).collect();
        let req = ModRequest { manifest, imports: &imports, events: &events, components };
        let is_native = consent::is_native_package(manifest, pkg.native.is_some());
        let approval = match override_consent {
            Some(c) => Some(c.clone()),
            None => self.policy.approval(&req),
        };
        if let Some(ref approved) = approval {
            let hash_res = consent::parse_blake3_hex(package_hash_hex, "package_hash");
            let loaded = check_loaded_deps.then(|| self.loaded_dep_identities());
            let valid = hash_res.and_then(|pkg_hash| {
                consent::validate_consent_for_package(pkg, pkg_hash, components, self.registry.game(), loaded.as_deref(), approved)
            });
            if let Err(e) = valid {
                return (Err(ModError::Denied { id: manifest.id.clone(), reason: format!("approval invalid: {e}") }), Vec::new());
            }
        }
        let host_target = self.external_factory.as_deref().and_then(super::ExternalProviderFactory::host_target);
        let (selection, script_manifest) = match native_select::select_for_negotiate(
            manifest,
            is_native,
            approval.as_ref(),
            cfg!(target_family = "wasm"),
            self.native_host_mode,
            self.external_factory.is_some(),
            host_target,
        ) {
            Ok(pair) => pair,
            Err(e) => return (Err(e), Vec::new()),
        };
        let policy_req =
            ModRequest { manifest: script_manifest.as_ref().unwrap_or(manifest), imports: &imports, events: &events, components };
        let (exact, res, warnings) = match (override_consent, &approval) {
            (Some(_), Some(approved)) => (true, Ok(approved.grant.clone()), Vec::new()),
            _ => {
                let exact = self.policy.exact_namespaces();
                let res = self.policy.grant(&policy_req);
                let warnings = self.policy.drain_warnings();
                (exact, res, warnings)
            }
        };
        let negotiate_res = (|| {
            let mut grant = res.map_err(|reason| ModError::Denied { id: manifest.id.clone(), reason })?;
            if let Some(ref approved) = approval {
                grant = consent::intersect_grants(grant, &approved.grant);
            }
            grant.jit &= !user_provided;
            grant.namespaces = if exact {
                grant.namespaces.into_iter().filter(|g| manifest.permissions.namespaces.contains(g)).collect()
            } else {
                intersect(&grant.namespaces, &manifest.permissions.namespaces)
            };
            grant.shader = grant.shader.intersect(manifest.permissions.shader);
            let mut allowed = grant.namespaces.clone();
            allowed.extend(manifest.dependencies.iter().map(|d| d.id.clone()));
            let mut bad: Vec<String> = Vec::new();
            for ns in imports.iter().chain(&events).filter(|ns| !is_buke_ns(ns) && !efemod::is_shader_ns(ns)) {
                if !allowed.iter().any(|p| covers(p, ns)) && !bad.contains(ns) {
                    bad.push(ns.clone());
                }
            }
            if !bad.is_empty() {
                return Err(ModError::NotGranted { id: manifest.id.clone(), namespaces: bad });
            }
            if components.len() as u64 > grant.max_component_types as u64 {
                return Err(ModError::Component {
                    id: manifest.id.clone(),
                    component: String::new(),
                    reason: format!("{} component types declared, the grant allows {}", components.len(), grant.max_component_types),
                });
            }
            if let Some(c) = components.iter().find(|c| c.size() > grant.max_component_size) {
                return Err(ModError::Component {
                    id: manifest.id.clone(),
                    component: c.name.clone(),
                    reason: format!("{} bytes, the grant allows {}", c.size(), grant.max_component_size),
                });
            }
            Ok(Negotiated { grant, allowed, approval, selection })
        })();
        (negotiate_res, warnings)
    }

    /// Prepares an approved external provider when a factory is installed, or calls `refuse_format3`
    /// when no factory exists. Returns `Ok(None)` for script-only mods and optional `NativeMode::Off`
    /// fallback mods (when a factory is installed).
    pub(crate) fn prepare_or_refuse_external(
        &self,
        pkg: &Package,
        hash_hex: &str,
        consent: Option<&BoundConsent>,
        package_dir: Option<&std::path::Path>,
        prepared: Option<super::external_provider::PreparedExternal>,
    ) -> Result<Option<super::external_provider::PreparedExternal>, ModError> {
        if !consent::is_native_package(&pkg.manifest, pkg.native.is_some()) {
            return Ok(None);
        }
        let selection = match pkg.manifest.native.as_ref() {
            Some(nat) => Some(self.select_native_for(&pkg.manifest.id, nat, consent)?),
            None => None,
        };
        if let Some(sel) = &selection
            && sel.backend != NativeBackend::InProcess
        {
            return Ok(None);
        }
        let Some(factory) = self.external_factory.as_ref() else {
            refuse_format3(&pkg.manifest, pkg.native.is_some())?;
            return Ok(None);
        };
        let Some(consent) = consent else {
            return Err(consent::native_not_approved(&pkg.manifest.id));
        };
        if consent.native_mode != NativeMode::InProcess {
            return Ok(None);
        }
        if let Some(p) = prepared {
            return Ok(Some(p));
        }
        let Some(native_pkg) = pkg.native.as_ref() else {
            return Err(ModError::Denied { id: pkg.manifest.id.clone(), reason: "format 3 package is missing native payload".to_string() });
        };
        let package_hash = consent::parse_blake3_hex(hash_hex, "package_hash")
            .map_err(|e| ModError::Denied { id: pkg.manifest.id.clone(), reason: format!("approval invalid: {e}") })?;
        super::external_provider::prepare_provider(factory, &pkg.manifest, package_hash, native_pkg, consent, package_dir).map(Some)
    }

    /// Loaded modules that depend on `idx`: they import a namespace it owns (or copy a struct
    /// or use an event of it), or declare it in their manifest.
    pub(crate) fn direct_dependents(&self, idx: usize) -> Vec<usize> {
        let mut v = self.dependents_of(idx);
        let name = &self.modules[idx].name;
        for (j, m) in self.modules.iter().enumerate() {
            if j != idx
                && m.loaded
                && !v.contains(&j)
                && m.package.as_ref().is_some_and(|p| p.manifest.dependencies.iter().any(|d| d.id == *name))
            {
                v.push(j);
            }
        }
        v
    }

    /// Would the package `bytes` pass the checks that come before instantiating it? The reader
    /// (`ReadLimits::default()`), the game check, the id clash (not for the id of a loaded mod:
    /// that is a replacement), components, the policy and grant, and the asset handlers'
    /// `check`. Nothing is loaded. Dependencies and linking are not checked here.
    pub fn check_package(&mut self, bytes: &[u8]) -> Result<Manifest, ModError> {
        let pkg = self.cache.read_package(bytes)?;
        let hash = blake3::hash(bytes).to_hex().to_string();
        self.check_game(&pkg.manifest)?;
        if self.loaded_mod_idx(&pkg.manifest.id).is_none() {
            self.check_id_clash(&pkg.manifest.id)?;
        }
        let components = parse_components(&pkg.manifest.id, pkg.manifest.meta.as_ref())?;
        self.negotiate(&pkg, &hash, &components, false, None, false)?;
        self.route_assets(&pkg.manifest, &pkg.assets)?;
        self.refuse_format3_if_no_loader(&pkg.manifest, pkg.native.is_some())?;
        Ok(pkg.manifest)
    }

    pub(crate) fn add_mod_source(&mut self, s: impl ModSource + 'static) {
        self.sources.push(Box::new(s));
    }

    /// The loaded mod (a package, not a game module) with manifest id `id`.
    pub(crate) fn loaded_mod_idx(&self, id: &str) -> Option<usize> {
        self.modules.iter().position(|m| m.loaded && m.name == id && m.package.is_some())
    }

    /// `AlreadyLoaded` when a mod with this id is loaded.
    pub(crate) fn check_already(&self, id: &str, hash: &str) -> Result<(), ModError> {
        match self.loaded_mod_idx(id) {
            None => Ok(()),
            Some(idx) => {
                let same = self.modules[idx].package.as_ref().is_some_and(|p| p.hash == hash);
                Err(ModError::AlreadyLoaded { id: id.to_string(), module: ModuleId(idx as u32), same_contents: same })
            }
        }
    }

    /// Read the `.efmod` bytes (through the cache) and hash them.
    pub(crate) fn read_built(&mut self, label: &str, bytes: &[u8]) -> Result<Built, ModError> {
        self.read_built_at(label, bytes, None)
    }

    /// Like [`read_built`](Self::read_built), recording the directory containing the `.efmod` so
    /// external native libraries can be resolved only beside it.
    pub(crate) fn read_built_at(&mut self, label: &str, bytes: &[u8], package_dir: Option<std::path::PathBuf>) -> Result<Built, ModError> {
        let pkg = self.cache.read_package(bytes)?;
        Ok(Built {
            pkg,
            label: label.to_string(),
            hash: blake3::hash(bytes).to_hex().to_string(),
            user_provided: false,
            package_dir,
            prepared: None,
        })
    }

    /// What a reload keeps of the version it loads.
    fn retain(
        manifest: &Manifest,
        module: &efevm::Module,
        module_bytes: Vec<u8>,
        assets: &BTreeMap<String, Vec<u8>>,
        routes: &[(String, usize)],
        ignored: Vec<String>,
        roots: Option<Vec<u8>>,
        native: Option<efemod::native::NativePackage>,
    ) -> Package {
        let handled = routes.iter().filter_map(|(p, _)| assets.get(p).map(|b| (p.clone(), b.clone()))).collect();
        Package { manifest: manifest.clone(), module: module.clone(), module_bytes, assets: handled, roots, ignored, native }
    }

    /// Steps 2 to 5 of the load sequence for a package that was read (or built from a folder).
    /// `init` has not run (it is pending; the engine runs it right after). A mod with the same
    /// id that is loaded is `AlreadyLoaded`.
    pub(crate) fn load_package_item(
        &mut self,
        b: Built,
        res: &mut Resources,
        world: &mut World,
        types: &mut TypeRegistry,
    ) -> Result<ModuleId, ModError> {
        self.load_package_item_with_consent(b, None, res, world, types)
    }

    /// Like [`load_package_item`](Self::load_package_item), supplying an explicit host
    /// [`BoundConsent`] (used by [`load_approved_mod`]).
    pub(super) fn load_package_item_with_consent(
        &mut self,
        b: Built,
        override_consent: Option<&BoundConsent>,
        res: &mut Resources,
        world: &mut World,
        types: &mut TypeRegistry,
    ) -> Result<ModuleId, ModError> {
        let Built { pkg, label, hash, user_provided, package_dir, prepared } = b;
        #[cfg(feature = "buke")]
        let buke_meta = self.decode_and_validate_meta(&pkg.manifest.id, &pkg.module, &pkg.module_bytes, pkg.roots.as_deref())?;
        self.check_already(&pkg.manifest.id, &hash)?;
        self.check_game(&pkg.manifest)?;
        self.check_id_clash(&pkg.manifest.id)?;
        self.check_deps(&pkg.manifest)?;
        let components = parse_components(&pkg.manifest.id, pkg.manifest.meta.as_ref())?;
        let Negotiated { grant, allowed, approval, selection } =
            self.negotiate(&pkg, &hash, &components, user_provided, override_consent, true)?;
        let routes = self.route_assets(&pkg.manifest, &pkg.assets)?;
        let prepared_ext = self.prepare_or_refuse_external(&pkg, &hash, approval.as_ref(), package_dir.as_deref(), prepared)?;
        let Package { manifest, module, module_bytes, assets, ignored, roots, native } = pkg;
        let retained = Self::retain(&manifest, &module, module_bytes, &assets, &routes, ignored, roots, native);
        // Components first: the mod's `init` (run by the engine after this) may use them.
        self.register_components(&manifest.id, &components, world, types)?;
        let opts = ModOptions {
            name: manifest.id.clone(),
            version: manifest.api_version,
            budget: grant.budget,
            allowed,
            memory_pages: grant.memory_pages,
            doc: Some(manifest.namespace_doc()),
            jit: grant.jit,
            systems: manifest.systems.clone(),
        };
        let id = match self.load_mod_decoded(module, opts) {
            Ok(id) => id,
            Err(e) => {
                self.undo_components(&manifest.id, world, types);
                return Err(e.into());
            }
        };
        let host_target = self.external_factory.as_deref().and_then(super::ExternalProviderFactory::host_target);
        if prepared_ext.is_some() || selection.is_some() {
            let slot = &mut self.modules[id.0 as usize];
            slot.native_selection = selection;
            if let Some(ext) = prepared_ext {
                slot.external = Some(ext.into_slot());
                self.external_count += 1;
            }
            slot.refresh_external_provides(host_target);
        }
        let assets = self.commit_assets(id, &manifest, &grant, assets, routes, res);
        #[cfg(feature = "buke")]
        {
            self.modules[id.0 as usize].buke_quota = super::buke_rt::buke_quota(&grant);
            if let Some(bm) = buke_meta {
                self.modules[id.0 as usize].buke_roots = Some(bm.roots);
                self.modules[id.0 as usize].buke_meta = bm.meta;
            }
        }
        let info = PackageInfo {
            manifest,
            grant,
            assets,
            components,
            hash,
            source: label,
            user_provided,
            package_dir,
            approved_consent: approval,
            retained,
        };
        self.modules[id.0 as usize].package = Some(info);
        Ok(id)
    }

    /// Hot reload of module `idx` with a freshly read package: the id must be unchanged, the
    /// dependencies must still resolve, the policy is asked again, every loaded dependent
    /// must still accept the version, handled assets must pass their `check`. On success
    /// the handlers get `unload` then `commit` and the [`PackageInfo`] is replaced; on failure
    /// the old version keeps running.
    pub(crate) fn reload_package_parsed(&mut self, idx: usize, b: Built, res: &mut Resources) -> Result<(), ModError> {
        self.reload_package_inner(idx, b, res, false).map(|_| ())
    }

    /// Like [`reload_package_parsed`](Self::reload_package_parsed), returning `Ok(false)` without
    /// touching the live slot when `only_if_behavior_changed` is `true` and both the behavioral
    /// fingerprint and the negotiated grant/allow-list match the loaded package.
    pub(super) fn reload_package_inner(
        &mut self,
        idx: usize,
        b: Built,
        res: &mut Resources,
        only_if_behavior_changed: bool,
    ) -> Result<bool, ModError> {
        let Built { pkg, label, hash, user_provided, package_dir, prepared } = b;
        // A replacement in place keeps what the loaded one was: a folder rebuild or a watched
        // path does not say.
        let user_provided = user_provided || self.modules[idx].package.as_ref().is_some_and(|p| p.user_provided);
        let new_fp = only_if_behavior_changed
            .then(|| fingerprint::behavioral_fingerprint(&pkg.manifest, &pkg.module_bytes, pkg.roots.as_deref(), user_provided));
        let name = self.modules[idx].name.clone();
        #[cfg(feature = "buke")]
        let buke_meta = self.decode_and_validate_meta(&name, &pkg.module, &pkg.module_bytes, pkg.roots.as_deref())?;

        if pkg.manifest.id != name {
            return Err(PackageError::Manifest(format!("id: the package is now `{}`, it was loaded as `{name}`", pkg.manifest.id)).into());
        }
        self.check_game(&pkg.manifest)?;
        self.check_deps(&pkg.manifest)?;
        // Loaded dependents (including manifest-only ones) must accept the new version.
        for d in self.direct_dependents(idx) {
            let Some(p) = self.modules[d].package.as_ref() else { continue };
            if let Some(dep) = p.manifest.dependencies.iter().find(|x| x.id == name)
                && !dep.req.matches(&pkg.manifest.version)
            {
                return Err(ModError::Resolve(ResolveProblem::Version {
                    dep: name,
                    req: dep.req.to_string(),
                    found: pkg.manifest.version.to_string(),
                }));
            }
        }
        let components = parse_components(&pkg.manifest.id, pkg.manifest.meta.as_ref())?;
        if !same_declarations(&components, &self.declared_components(&name)) {
            return Err(ModError::Component {
                id: name,
                component: String::new(),
                reason: "the declared components changed; a hot reload in place cannot migrate them (use Engine::reload_mod, or the engine's reload_mods)".to_string(),
            });
        }
        let system_plan = super::system_plan::SystemPlan::build(&pkg.module, &pkg.manifest.systems)?;
        let (neg_res, warnings) = self.negotiate_raw(&pkg, &hash, &components, user_provided, None, true);
        let Negotiated { grant, allowed, approval, selection } = match neg_res {
            Ok(n) => n,
            Err(e) => {
                for w in warnings {
                    self.log(LogLevel::Warn, w);
                }
                return Err(e);
            }
        };
        if only_if_behavior_changed
            && self.modules[idx].package.as_ref().is_some_and(|p| {
                Some(fingerprint::package_fingerprint(p)) == new_fp
                    && p.grant == grant
                    && self.modules[idx].allowed.as_deref() == Some(allowed.as_slice())
                    && self.modules[idx].native_selection == selection
            })
        {
            return Ok(false);
        }
        for w in warnings {
            self.log(LogLevel::Warn, w);
        }
        let routes = self.route_assets(&pkg.manifest, &pkg.assets)?;
        let prepared_ext = self.prepare_or_refuse_external(&pkg, &hash, approval.as_ref(), package_dir.as_deref(), prepared)?;
        if let (Some(old_ext), Some(new_ext)) = (self.modules[idx].external.as_ref(), prepared_ext.as_ref())
            && let Err(e) = super::external_provider::compare_descriptors(&old_ext.spec.descriptor, &new_ext.spec.descriptor)
        {
            return Err(ScriptError::ReloadRefused { module: name, reasons: vec![e.to_string()] }.into());
        }
        let Package { manifest, module, module_bytes, assets, ignored, roots, native } = pkg;
        let retained = Self::retain(&manifest, &module, module_bytes, &assets, &routes, ignored, roots, native);
        let doc = manifest.namespace_doc();
        let version = manifest.api_version;
        let slot = &mut self.modules[idx];
        #[cfg(feature = "buke")]
        let old_quota = std::mem::replace(&mut slot.buke_quota, super::buke_rt::buke_quota(&grant));
        let old = (
            slot.allowed.replace(allowed),
            std::mem::replace(&mut slot.budget, grant.budget),
            std::mem::replace(&mut slot.memory_pages, grant.memory_pages),
            std::mem::replace(&mut slot.doc, doc),
            std::mem::replace(&mut slot.jit, grant.jit),
        );
        #[cfg(feature = "buke")]
        let reload = self.reload_module_buke(idx, module, version, buke_meta, Some(system_plan));
        #[cfg(not(feature = "buke"))]
        let reload = self.reload_module_with_plan(idx, module, version, Some(system_plan));
        match reload {
            Ok(()) => {
                let host_target = self.external_factory.as_deref().and_then(super::ExternalProviderFactory::host_target);
                let slot = &mut self.modules[idx];
                slot.native_selection = selection;
                slot.provider_measurement = self.measure_providers.then(Default::default);
                let old_ext =
                    std::mem::replace(&mut slot.external, prepared_ext.map(super::external_provider::PreparedExternal::into_slot));
                let had_old = old_ext.is_some();
                let has_new = slot.external.is_some();
                slot.refresh_external_provides(host_target);
                slot.remaining = slot.budget;
                drop(old_ext);
                match (had_old, has_new) {
                    (false, true) => self.external_count += 1,
                    (true, false) => self.external_count = self.external_count.saturating_sub(1),
                    _ => {}
                }
                let id = ModuleId(idx as u32);
                self.release_assets(id, res);
                let assets = self.commit_assets(id, &manifest, &grant, assets, routes, res);
                let info = PackageInfo {
                    manifest,
                    grant,
                    assets,
                    components,
                    hash,
                    source: label,
                    user_provided,
                    package_dir,
                    approved_consent: approval,
                    retained,
                };
                self.modules[idx].package = Some(info);
                Ok(true)
            }
            Err(e) => {
                let slot = &mut self.modules[idx];
                (slot.allowed, slot.budget, slot.memory_pages, slot.doc, slot.jit) = old;
                #[cfg(feature = "buke")]
                {
                    slot.buke_quota = old_quota;
                }
                Err(e.into())
            }
        }
    }
}
