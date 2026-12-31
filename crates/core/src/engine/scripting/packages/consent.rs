//! Content-bound mod approval, capability catalog, and host consent policy (package D0).
//!
//! Script-only mods and existing [`PresetPolicy`](super::PresetPolicy) presets keep working
//! without any approval record. Native (format 3) packages always require an explicit host
//! [`BoundConsent`] bound to both the `.efmod` package hash and the selected platform library's
//! BLAKE3 hash (or explicit `NativeMode::Off` when optional with a fallback). No preset grants
//! `native`, and neither a mod nor a server can create or install an approval record.
//!
//! Until the native loader (D4) exists, an approved format 3 package passes consent and policy
//! negotiation and is then refused at the final gate (`refuse_format3`) with a distinct error
//! stating that this build has no native loader.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use efemod::components::ModComponent;
use efemod::native::{HashAlgorithm, blake3_hex};
use efemod::{Manifest, ModInspection, NATIVE_WARNING, Package, ShaderPermission, Version, inspect_package};

use super::super::Scripting;
use super::super::types::{Grant, ModError, ModuleId};
use super::{ModPolicy, ModRequest, covers, intersect};
use crate::engine::Engine;

#[path = "consent_codec.rs"]
mod codec;

pub use codec::MAX_CONSENT_BYTES;

/// How a mod's native library is allowed to execute.
///
/// Only `Off`, `WasmOnly`, and `InProcess` exist today; isolated helper and browser-direct Wasm
/// modes are intentionally omitted until those runtimes are implemented.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NativeMode {
    /// Do not load native code (allowed only for script-only mods or optional native mods with a fallback).
    #[default]
    Off,
    /// Run only the verified EFVM fallback module and never load native code (allowed only for
    /// optional native mods with a fallback).
    WasmOnly,
    /// Load native code inside the game's own process.
    /// The mod gets the same access to the computer as the game.
    InProcess,
}

impl NativeMode {
    /// Canonical wire spelling used in persisted approval records.
    pub const fn as_str(self) -> &'static str {
        match self {
            NativeMode::Off => "off",
            NativeMode::WasmOnly => "wasm_only",
            NativeMode::InProcess => "in_process",
        }
    }
}

/// Exact identity of one declared dependency at the time approval was granted.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ApprovedDependency {
    /// Dependency mod id.
    pub id: String,
    /// Exact SemVer version string of the approved dependency.
    pub version: String,
    /// Exact 32-byte BLAKE3 digest of the approved dependency package (or folder hash).
    pub package_hash: [u8; 32],
}

/// Explicit host decisions passed to [`approve_mod`] to build a [`BoundConsent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentDecision {
    /// Game identifier owning this approval (must match `manifest.game` when present).
    pub game_id: String,
    /// Effective script grant (intersected with what the mod requested).
    pub grant: Grant,
    /// Explicit native execution mode (`Off` or `InProcess`).
    pub native_mode: NativeMode,
    /// Selected platform target triple (required iff `native_mode == NativeMode::InProcess`).
    pub native_target: Option<String>,
    /// Exact identities of every dependency declared by the mod.
    pub dependencies: Vec<ApprovedDependency>,
    /// Whether the package was supplied by the player/user (always forces `grant.jit = false`).
    pub user_provided: bool,
}

/// Host-side approval record bound to one exact package and (when native) one exact library.
///
/// Contains no filesystem paths, usernames, hostnames, or other personal data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundConsent {
    /// Exact 32-byte BLAKE3 digest of the `.efmod` bytes.
    pub package_hash: [u8; 32],
    /// Canonical 32-byte BLAKE3 digest from [`ModInspection::request_hash`].
    pub request_hash: [u8; 32],
    /// Game identifier this approval applies to (`""` when unnamed).
    pub game_id: String,
    /// Approved mod id.
    pub mod_id: String,
    /// Effective script grant (already intersected with requested permissions).
    pub grant: Grant,
    /// Explicit native execution decision (`Off` or `InProcess`).
    pub native_mode: NativeMode,
    /// Selected target triple when `native_mode == NativeMode::InProcess`.
    pub native_target: Option<String>,
    /// Exact BLAKE3 digest of the selected native library when `native_mode == NativeMode::InProcess`.
    pub native_library_hash: Option<[u8; 32]>,
    /// Exact identities of all declared dependencies, sorted by `id`.
    pub dependencies: Vec<ApprovedDependency>,
}

impl BoundConsent {
    /// Encodes this approval record into a deterministic, versioned JSON string (format version 1).
    ///
    /// Refuses records that violate invariants (for example missing `native_target` or
    /// `native_library_hash` when `native_mode == NativeMode::InProcess`).
    pub fn encode(&self) -> Result<String, ConsentError> {
        codec::encode(self)
    }

    /// Decodes and strictly validates an approval record produced by [`Self::encode`].
    ///
    /// Enforces [`MAX_CONSENT_BYTES`], strict JSON rules (no duplicate keys, unknown keys, floats,
    /// negative integers, or deep nesting), and never panics on malformed input.
    pub fn decode(bytes: &[u8]) -> Result<BoundConsent, ConsentError> {
        codec::decode(bytes)
    }
}

/// Why creating, decoding, or validating a [`BoundConsent`] failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsentError {
    /// `NativeMode::InProcess` or a `native_target` was supplied for a script-only package.
    NotNative { mod_id: String },
    /// `NativeMode::Off` was chosen for a package that requires native code or has no fallback.
    NativeRequired { mod_id: String },
    /// The selected native target is not declared in the package's native metadata.
    UnknownNativeTarget { mod_id: String, target: String },
    /// A target string failed ABI validation.
    InvalidTarget { mod_id: String, target: String },
    /// A hash string was missing, malformed, or used an unsupported algorithm.
    InvalidHash { field: String, reason: String },
    /// The manifest or engine game id does not match the approval's `game_id`.
    GameMismatch { mod_id: String, expected: String, found: String },
    /// The package mod id does not match the approval's `mod_id`.
    ModIdMismatch { expected: String, found: String },
    /// The `.efmod` bytes (or folder hash) differ from the approved package hash.
    PackageHashMismatch { mod_id: String, expected: String, found: String },
    /// The canonical request hash differs from the approved request hash.
    RequestHashMismatch { mod_id: String, expected: String, found: String },
    /// The package requires a different `NativeMode` than recorded.
    NativeModeMismatch { mod_id: String, expected: NativeMode, found: NativeMode },
    /// The selected native target does not match the approved target.
    NativeTargetMismatch { mod_id: String, expected: String, found: String },
    /// The selected native library's hash differs from the approved library hash.
    LibraryHashMismatch { mod_id: String, target: String, expected: String, found: String },
    /// A declared dependency is missing, unexpected, duplicated, or changed version/hash.
    DependencyMismatch { mod_id: String, dep: String, reason: String },
    /// The grant does not cover every required import or event namespace.
    MissingNamespace { mod_id: String, namespaces: Vec<String> },
    /// Declared components exceed the grant's limits.
    ComponentLimit { mod_id: String, reason: String },
    /// An encoded approval record failed size, syntax, version, or invariant checks.
    Format(String),
}

impl fmt::Display for ConsentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConsentError::NotNative { mod_id } => {
                write!(f, "mod `{mod_id}` has no native part; native approval cannot be granted")
            }
            ConsentError::NativeRequired { mod_id } => {
                write!(f, "mod `{mod_id}` requires native code (or has no runnable fallback) and cannot be approved with native mode `off`")
            }
            ConsentError::UnknownNativeTarget { mod_id, target } => {
                write!(f, "mod `{mod_id}` declares no native library for target `{target}`")
            }
            ConsentError::InvalidTarget { mod_id, target } => {
                write!(f, "mod `{mod_id}` has invalid native target `{target}`")
            }
            ConsentError::InvalidHash { field, reason } => write!(f, "invalid hash in `{field}`: {reason}"),
            ConsentError::GameMismatch { mod_id, expected, found } => {
                write!(f, "approval for mod `{mod_id}` is for game `{expected}`, found `{found}`")
            }
            ConsentError::ModIdMismatch { expected, found } => {
                write!(f, "approval is for mod `{expected}`, found `{found}`")
            }
            ConsentError::PackageHashMismatch { mod_id, expected, found } => {
                write!(f, "package hash mismatch for mod `{mod_id}`: approved {expected}, found {found}")
            }
            ConsentError::RequestHashMismatch { mod_id, expected, found } => {
                write!(f, "request hash mismatch for mod `{mod_id}`: approved {expected}, found {found}")
            }
            ConsentError::NativeModeMismatch { mod_id, expected, found } => {
                write!(f, "native mode mismatch for mod `{mod_id}`: approved `{}`, found `{}`", expected.as_str(), found.as_str())
            }
            ConsentError::NativeTargetMismatch { mod_id, expected, found } => {
                write!(f, "native target mismatch for mod `{mod_id}`: approved `{expected}`, found `{found}`")
            }
            ConsentError::LibraryHashMismatch { mod_id, target, expected, found } => {
                write!(f, "native library hash mismatch for mod `{mod_id}` ({target}): approved {expected}, found {found}")
            }
            ConsentError::DependencyMismatch { mod_id, dep, reason } => {
                if dep.is_empty() {
                    write!(f, "dependency approval mismatch for mod `{mod_id}`: {reason}")
                } else {
                    write!(f, "dependency `{dep}` mismatch for mod `{mod_id}`: {reason}")
                }
            }
            ConsentError::MissingNamespace { mod_id, namespaces } => {
                write!(f, "approval for mod `{mod_id}` does not cover required namespaces: {}", namespaces.join(", "))
            }
            ConsentError::ComponentLimit { mod_id, reason } => {
                write!(f, "approval for mod `{mod_id}` rejects components: {reason}")
            }
            ConsentError::Format(msg) => write!(f, "bad approval record: {msg}"),
        }
    }
}

impl std::error::Error for ConsentError {}

/// Wraps any [`ModPolicy`] with explicit content-bound [`BoundConsent`] records keyed by mod id.
///
/// Unapproved script-only mods fall through to `inner` unchanged. Unapproved native mods are
/// refused as not approved. Changed packages matching an existing approval entry are refused with
/// a hash/approval mismatch error and never fall through to `inner`.
pub struct ApprovalPolicy<P> {
    inner: P,
    approvals: BTreeMap<String, BoundConsent>,
}

impl<P> ApprovalPolicy<P> {
    /// Creates an [`ApprovalPolicy`] wrapping `inner` with no approvals yet.
    pub fn new(inner: P) -> Self {
        Self { inner, approvals: BTreeMap::new() }
    }

    /// Inserts an explicit approval record keyed by `consent.mod_id` and returns `self`.
    pub fn with_approval(mut self, consent: BoundConsent) -> Self {
        self.approvals.insert(consent.mod_id.clone(), consent);
        self
    }

    /// Inserts or replaces an explicit approval record.
    pub fn approve(&mut self, consent: BoundConsent) {
        self.approvals.insert(consent.mod_id.clone(), consent);
    }

    /// Removes any approval record for `mod_id` and returns it, if present.
    pub fn revoke(&mut self, mod_id: &str) -> Option<BoundConsent> {
        self.approvals.remove(mod_id)
    }

    /// Returns the stored approval for `mod_id`, if any.
    pub fn get(&self, mod_id: &str) -> Option<&BoundConsent> {
        self.approvals.get(mod_id)
    }
}

impl<P: ModPolicy> ModPolicy for ApprovalPolicy<P> {
    fn grant(&mut self, request: &ModRequest<'_>) -> Result<Grant, String> {
        if let Some(consent) = self.approvals.get(&request.manifest.id) {
            return Ok(consent.grant.clone());
        }
        self.inner.grant(request)
    }

    fn drain_warnings(&mut self) -> Vec<String> {
        self.inner.drain_warnings()
    }

    fn exact_namespaces(&self) -> bool {
        self.inner.exact_namespaces()
    }

    fn approval(&mut self, request: &ModRequest<'_>) -> Option<BoundConsent> {
        self.approvals.get(&request.manifest.id).cloned()
    }
}

/// Builds a [`BoundConsent`] from a pure [`ModInspection`] and explicit host [`ConsentDecision`].
///
/// Intersects requested namespaces and shader permissions, forces `grant.jit = false` when
/// `decision.user_provided` is true, checks required imports/events and component limits, verifies
/// all declared dependency identities, and binds the exact package, request, and (for native
/// `InProcess`) selected library hashes.
pub fn approve_mod(inspection: &ModInspection, decision: ConsentDecision) -> Result<BoundConsent, ConsentError> {
    let manifest = &inspection.manifest;
    let mod_id = manifest.id.as_str();
    if let Some(wanted) = &manifest.game
        && wanted != &decision.game_id
    {
        return Err(ConsentError::GameMismatch { mod_id: mod_id.to_string(), expected: wanted.clone(), found: decision.game_id });
    }

    let mut grant = decision.grant;
    grant.jit &= !decision.user_provided;
    grant.namespaces = intersect(&grant.namespaces, &manifest.permissions.namespaces);
    grant.shader = grant.shader.intersect(manifest.permissions.shader);

    let mut allowed = grant.namespaces.clone();
    allowed.extend(manifest.dependencies.iter().map(|d| d.id.clone()));
    let mut missing_ns: Vec<String> = Vec::new();
    for imp in &inspection.imports {
        if imp.exempt {
            continue;
        }
        if !allowed.iter().any(|p| covers(p, &imp.namespace)) && !missing_ns.contains(&imp.namespace) {
            missing_ns.push(imp.namespace.clone());
        }
    }
    if !missing_ns.is_empty() {
        return Err(ConsentError::MissingNamespace { mod_id: mod_id.to_string(), namespaces: missing_ns });
    }

    if inspection.components.len() as u64 > u64::from(grant.max_component_types) {
        return Err(ConsentError::ComponentLimit {
            mod_id: mod_id.to_string(),
            reason: format!("{} component types declared, the grant allows {}", inspection.components.len(), grant.max_component_types),
        });
    }
    if let Some(c) = inspection.components.iter().find(|c| c.size() > grant.max_component_size) {
        return Err(ConsentError::ComponentLimit {
            mod_id: mod_id.to_string(),
            reason: format!("component `{}` is {} bytes, the grant allows {}", c.name, c.size(), grant.max_component_size),
        });
    }

    let (native_target, native_library_hash) = match &inspection.native {
        Some(nat) => match decision.native_mode {
            NativeMode::InProcess => {
                let Some(target) = decision.native_target else {
                    return Err(ConsentError::InvalidTarget { mod_id: mod_id.to_string(), target: String::new() });
                };
                if let Err(e) = efemod::native::efe_native_abi::validate_target(&target) {
                    return Err(ConsentError::InvalidTarget { mod_id: mod_id.to_string(), target: format!("{target} ({e})") });
                }
                let Some(plat) = nat.platform(&target) else {
                    return Err(ConsentError::UnknownNativeTarget { mod_id: mod_id.to_string(), target });
                };
                if plat.hash_algorithm != HashAlgorithm::Blake3 {
                    return Err(ConsentError::InvalidHash {
                        field: format!("native.platforms[{target}].hash_algorithm"),
                        reason: format!("unsupported algorithm `{}`", plat.hash_algorithm.as_str()),
                    });
                }
                let lib_hash = parse_blake3_hex(&plat.hash, &format!("native.platforms[{target}].hash"))?;
                (Some(target), Some(lib_hash))
            }
            NativeMode::Off | NativeMode::WasmOnly => {
                if decision.native_target.is_some() {
                    return Err(ConsentError::InvalidTarget {
                        mod_id: mod_id.to_string(),
                        target: decision.native_target.unwrap_or_default(),
                    });
                }
                if nat.required || !nat.has_fallback {
                    return Err(ConsentError::NativeRequired { mod_id: mod_id.to_string() });
                }
                (None, None)
            }
        },
        None => {
            if matches!(decision.native_mode, NativeMode::InProcess | NativeMode::WasmOnly) || decision.native_target.is_some() {
                return Err(ConsentError::NotNative { mod_id: mod_id.to_string() });
            }
            (None, None)
        }
    };

    let dependencies = validate_decision_deps(manifest, decision.dependencies)?;

    Ok(BoundConsent {
        package_hash: inspection.package_hash,
        request_hash: inspection.request_hash(),
        game_id: decision.game_id,
        mod_id: manifest.id.clone(),
        grant,
        native_mode: decision.native_mode,
        native_target,
        native_library_hash,
        dependencies,
    })
}

/// Free function that loads an `.efmod` package using an explicit host [`BoundConsent`].
///
/// Validates `consent` against the exact package bytes, request hash, game id, dependency
/// identities, effective grant, and selected native library hash. Until the native loader (D4)
/// exists, an approved format 3 package is still refused at the final gate (`refuse_format3`)
/// with a distinct error stating that this build has no native loader.
pub fn load_approved_mod(engine: &mut Engine, bytes: &[u8], consent: &BoundConsent) -> Result<ModuleId, ModError> {
    let pkg = engine.state.scripting.cache.read_package(bytes)?;
    let package_hash = *blake3::hash(bytes).as_bytes();
    let hash = blake3_hex(bytes);
    let crate::engine::EngineState { scripting, resources, types, world, .. } = &mut engine.state;
    let components = crate::engine::scripting::components::parse_components(&pkg.manifest.id, pkg.manifest.meta.as_ref())?;
    let loaded = scripting.loaded_dep_identities();
    validate_consent_for_package(&pkg, package_hash, &components, scripting.registry.game(), Some(&loaded), consent)
        .map_err(|e| ModError::Denied { id: pkg.manifest.id.clone(), reason: format!("approval invalid: {e}") })?;
    let built =
        super::Built { pkg, label: format!("{}.efmod", consent.mod_id), hash, user_provided: false, package_dir: None, prepared: None };
    let id = scripting.load_package_item_with_consent(built, Some(consent), resources, world, types)?;
    engine.run_script_inits();
    Ok(id)
}

/// Returns true when a manifest or parsed payload marks a package as format 3 / native.
pub(crate) fn is_native_package(manifest: &Manifest, has_native_payload: bool) -> bool {
    manifest.format_version() == 3 || manifest.native.is_some() || manifest.permissions.native || has_native_payload
}

/// Refusal error used when a native package has no host approval record at all.
pub(super) fn native_not_approved(mod_id: &str) -> ModError {
    ModError::Denied { id: mod_id.to_string(), reason: format!("native mod `{mod_id}` is not approved; {NATIVE_WARNING}") }
}

/// Intersects two grants so a custom policy cannot widen beyond an explicit [`BoundConsent`].
pub(super) fn intersect_grants(policy_grant: Grant, consent_grant: &Grant) -> Grant {
    let mut namespaces = intersect(&policy_grant.namespaces, &consent_grant.namespaces);
    // Preserve exact entries present in both grants when prefixes match.
    for ns in &consent_grant.namespaces {
        if policy_grant.namespaces.contains(ns) && !namespaces.contains(ns) {
            namespaces.push(ns.clone());
        }
    }
    namespaces.sort();
    namespaces.dedup();
    Grant {
        namespaces,
        budget: policy_grant.budget.min(consent_grant.budget),
        memory_pages: policy_grant.memory_pages.min(consent_grant.memory_pages),
        max_component_types: policy_grant.max_component_types.min(consent_grant.max_component_types),
        max_component_size: policy_grant.max_component_size.min(consent_grant.max_component_size),
        jit: policy_grant.jit && consent_grant.jit,
        max_heap_bytes: policy_grant.max_heap_bytes.min(consent_grant.max_heap_bytes),
        max_objects: policy_grant.max_objects.min(consent_grant.max_objects),
        max_string_bytes: policy_grant.max_string_bytes.min(consent_grant.max_string_bytes),
        max_collection_len: policy_grant.max_collection_len.min(consent_grant.max_collection_len),
        shader: policy_grant.shader.intersect(consent_grant.shader),
    }
}

pub(super) fn hex32(bytes: &[u8; 32]) -> String {
    blake3::Hash::from_bytes(*bytes).to_hex().to_string()
}

pub(super) fn parse_blake3_hex(s: &str, field: &str) -> Result<[u8; 32], ConsentError> {
    if !efemod::native::efe_native_abi::is_valid_blake3_hex(s) {
        return Err(ConsentError::InvalidHash { field: field.to_string(), reason: "must be 64 lowercase hex characters".to_string() });
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let off = i * 2;
        let pair = s
            .get(off..off + 2)
            .ok_or_else(|| ConsentError::InvalidHash { field: field.to_string(), reason: "truncated hex string".to_string() })?;
        *slot = u8::from_str_radix(pair, 16)
            .map_err(|_| ConsentError::InvalidHash { field: field.to_string(), reason: "invalid hex digit".to_string() })?;
    }
    Ok(out)
}

fn validate_decision_deps(manifest: &Manifest, mut deps: Vec<ApprovedDependency>) -> Result<Vec<ApprovedDependency>, ConsentError> {
    let mod_id = &manifest.id;
    let mut seen = BTreeSet::new();
    for d in &deps {
        if !seen.insert(d.id.clone()) {
            return Err(ConsentError::DependencyMismatch { mod_id: mod_id.clone(), dep: d.id.clone(), reason: "duplicate entry".into() });
        }
        let Some(decl) = manifest.dependencies.iter().find(|x| x.id == d.id) else {
            return Err(ConsentError::DependencyMismatch {
                mod_id: mod_id.clone(),
                dep: d.id.clone(),
                reason: "not declared by manifest".into(),
            });
        };
        let ver = d.version.parse::<Version>().map_err(|e| ConsentError::DependencyMismatch {
            mod_id: mod_id.clone(),
            dep: d.id.clone(),
            reason: format!("invalid version `{}`: {e}", d.version),
        })?;
        if !decl.req.matches(&ver) {
            return Err(ConsentError::DependencyMismatch {
                mod_id: mod_id.clone(),
                dep: d.id.clone(),
                reason: format!("version `{}` does not match requirement `{}`", d.version, decl.req),
            });
        }
    }
    for decl in &manifest.dependencies {
        if !seen.contains(&decl.id) {
            return Err(ConsentError::DependencyMismatch {
                mod_id: mod_id.clone(),
                dep: decl.id.clone(),
                reason: "declared dependency is missing from approval".into(),
            });
        }
    }
    deps.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(deps)
}

/// Validates `consent` against a decoded [`Package`], exact package hash, host game id, and
/// optionally the currently loaded dependency packages.
pub(super) fn validate_consent_for_package(
    pkg: &Package,
    package_hash: [u8; 32],
    components: &[ModComponent],
    game_id: &str,
    loaded_deps: Option<&[(String, String, String)]>,
    consent: &BoundConsent,
) -> Result<(), ConsentError> {
    let inspection = inspect_package(pkg, package_hash);
    let manifest = &inspection.manifest;
    let mod_id = &manifest.id;

    if consent.mod_id != *mod_id {
        return Err(ConsentError::ModIdMismatch { expected: consent.mod_id.clone(), found: mod_id.clone() });
    }
    if consent.game_id != game_id {
        return Err(ConsentError::GameMismatch { mod_id: mod_id.clone(), expected: consent.game_id.clone(), found: game_id.to_string() });
    }
    if let Some(wanted) = &manifest.game
        && wanted != &consent.game_id
    {
        return Err(ConsentError::GameMismatch { mod_id: mod_id.clone(), expected: consent.game_id.clone(), found: wanted.clone() });
    }
    if consent.package_hash != package_hash {
        return Err(ConsentError::PackageHashMismatch {
            mod_id: mod_id.clone(),
            expected: hex32(&consent.package_hash),
            found: hex32(&package_hash),
        });
    }
    let req_hash = inspection.request_hash();
    if consent.request_hash != req_hash {
        return Err(ConsentError::RequestHashMismatch {
            mod_id: mod_id.clone(),
            expected: hex32(&consent.request_hash),
            found: hex32(&req_hash),
        });
    }

    if is_native_package(manifest, pkg.native.is_some()) {
        let Some(nat) = &inspection.native else {
            return Err(ConsentError::NativeModeMismatch { mod_id: mod_id.clone(), expected: consent.native_mode, found: NativeMode::Off });
        };
        match consent.native_mode {
            NativeMode::InProcess => {
                let Some(ref target) = consent.native_target else {
                    return Err(ConsentError::NativeTargetMismatch {
                        mod_id: mod_id.clone(),
                        expected: String::new(),
                        found: "(missing target in approval)".into(),
                    });
                };
                let Some(expected_lib) = consent.native_library_hash else {
                    return Err(ConsentError::InvalidHash {
                        field: "native_library_hash".into(),
                        reason: "missing library hash for in_process approval".into(),
                    });
                };
                let Some(plat) = nat.platform(target) else {
                    return Err(ConsentError::UnknownNativeTarget { mod_id: mod_id.clone(), target: target.clone() });
                };
                if plat.hash_algorithm != HashAlgorithm::Blake3 {
                    return Err(ConsentError::InvalidHash {
                        field: format!("native.platforms[{target}].hash_algorithm"),
                        reason: format!("unsupported algorithm `{}`", plat.hash_algorithm.as_str()),
                    });
                }
                let actual_lib = parse_blake3_hex(&plat.hash, &format!("native.platforms[{target}].hash"))?;
                if actual_lib != expected_lib {
                    return Err(ConsentError::LibraryHashMismatch {
                        mod_id: mod_id.clone(),
                        target: target.clone(),
                        expected: hex32(&expected_lib),
                        found: hex32(&actual_lib),
                    });
                }
            }
            NativeMode::Off | NativeMode::WasmOnly => {
                if consent.native_target.is_some() || consent.native_library_hash.is_some() {
                    return Err(ConsentError::Format(format!(
                        "native_mode `{}` must not carry target or library hash",
                        consent.native_mode.as_str()
                    )));
                }
                if nat.required || !nat.has_fallback {
                    return Err(ConsentError::NativeRequired { mod_id: mod_id.clone() });
                }
            }
        }
    } else if consent.native_mode != NativeMode::Off || consent.native_target.is_some() || consent.native_library_hash.is_some() {
        return Err(ConsentError::NotNative { mod_id: mod_id.clone() });
    }

    // Dependency declarations must match exactly.
    let approved_deps = validate_decision_deps(manifest, consent.dependencies.clone())?;
    if let Some(loaded) = loaded_deps {
        for dep in &approved_deps {
            let Some((_, found_ver, found_hash_hex)) = loaded.iter().find(|(id, _, _)| id == &dep.id) else {
                return Err(ConsentError::DependencyMismatch {
                    mod_id: mod_id.clone(),
                    dep: dep.id.clone(),
                    reason: "approved dependency is not loaded".into(),
                });
            };
            if found_ver != &dep.version {
                return Err(ConsentError::DependencyMismatch {
                    mod_id: mod_id.clone(),
                    dep: dep.id.clone(),
                    reason: format!("approved version `{}`, loaded `{found_ver}`", dep.version),
                });
            }
            let expected_hash_hex = hex32(&dep.package_hash);
            if found_hash_hex != &expected_hash_hex {
                return Err(ConsentError::DependencyMismatch {
                    mod_id: mod_id.clone(),
                    dep: dep.id.clone(),
                    reason: format!("approved hash {expected_hash_hex}, loaded {found_hash_hex}"),
                });
            }
        }
    }

    if components.len() as u64 > u64::from(consent.grant.max_component_types) {
        return Err(ConsentError::ComponentLimit {
            mod_id: mod_id.clone(),
            reason: format!("{} component types declared, the grant allows {}", components.len(), consent.grant.max_component_types),
        });
    }
    if let Some(c) = components.iter().find(|c| c.size() > consent.grant.max_component_size) {
        return Err(ConsentError::ComponentLimit {
            mod_id: mod_id.clone(),
            reason: format!("component `{}` is {} bytes, the grant allows {}", c.name, c.size(), consent.grant.max_component_size),
        });
    }

    Ok(())
}

impl Scripting {
    /// Returns `(id, version, package_hash_hex)` for every currently loaded package.
    pub(super) fn loaded_dep_identities(&self) -> Vec<(String, String, String)> {
        self.modules
            .iter()
            .filter(|m| m.loaded)
            .filter_map(|m| m.package.as_ref().map(|p| (m.name.clone(), p.manifest.version.to_string(), p.hash.clone())))
            .collect()
    }

    /// Pre-unload gate for native packages and explicitly approved packages.
    ///
    /// Returns `Ok(())` immediately for script-only packages with no approval entry so existing
    /// reload error wrapping (`ReloadFailed` on asset/component checks) stays unchanged.
    pub(crate) fn preflight_consent_and_native(
        &mut self,
        b: &super::Built,
        override_consent: Option<&BoundConsent>,
        check_loaded_deps: bool,
    ) -> Result<Option<BoundConsent>, ModError> {
        let pkg = &b.pkg;
        let is_native = is_native_package(&pkg.manifest, pkg.native.is_some());
        let imports = super::imports_of(&pkg.module);
        let events: Vec<String> =
            pkg.module.data().event_namespaces().into_iter().filter(|ns| *ns != pkg.manifest.id).map(str::to_string).collect();
        let components = match crate::engine::scripting::components::parse_components(&pkg.manifest.id, pkg.manifest.meta.as_ref()) {
            Ok(c) => c,
            Err(_) if !is_native => return Ok(None),
            Err(e) => return Err(e),
        };
        let req = ModRequest { manifest: &pkg.manifest, imports: &imports, events: &events, components: &components };
        let consent = match override_consent {
            Some(c) => Some(c.clone()),
            None => self.policy.approval(&req),
        };
        if !is_native && consent.is_none() {
            return Ok(None);
        }
        if let Some(consent) = consent {
            let package_hash = parse_blake3_hex(&b.hash, "package_hash")
                .map_err(|e| ModError::Denied { id: pkg.manifest.id.clone(), reason: format!("approval invalid: {e}") })?;
            let loaded = check_loaded_deps.then(|| self.loaded_dep_identities());
            validate_consent_for_package(pkg, package_hash, &components, self.registry.game(), loaded.as_deref(), &consent)
                .map_err(|e| ModError::Denied { id: pkg.manifest.id.clone(), reason: format!("approval invalid: {e}") })?;
            if let Some(nat) = pkg.manifest.native.as_ref() {
                self.select_native_for(&pkg.manifest.id, nat, Some(&consent))?;
            } else {
                self.refuse_format3_if_no_loader(&pkg.manifest, pkg.native.is_some())?;
            }
            return Ok(Some(consent));
        }
        let Some(nat) = pkg.manifest.native.as_ref() else {
            return Err(native_not_approved(&pkg.manifest.id));
        };
        self.select_native_for(&pkg.manifest.id, nat, None)?;
        Ok(None)
    }

    /// Pre-compile gate for native mod folders (`mod.toml` with `[native]` or `permissions.native`).
    ///
    /// Refuses unapproved folders or mismatched `mod_id` / `game_id` / `folder_hash` / required-`Off`
    /// before reading descriptors or compiling. After the folder package is built, `build_folder`
    /// runs the full [`validate_consent_for_package`] check (request hash, target, library hash,
    /// dependencies, and components) and then `refuse_format3_if_no_loader`.
    #[cfg(feature = "efa")]
    pub(super) fn check_native_folder_consent(
        &mut self,
        manifest: &Manifest,
        folder_hash_hex: &str,
        native_required: bool,
        has_fallback: bool,
    ) -> Result<(), ModError> {
        let req = ModRequest { manifest, imports: &[], events: &[], components: &[] };
        let Some(consent) = self.policy.approval(&req) else {
            return Err(native_not_approved(&manifest.id));
        };
        let deny = |msg: String| ModError::Denied { id: manifest.id.clone(), reason: format!("approval invalid: {msg}") };
        if consent.mod_id != manifest.id {
            return Err(deny(ConsentError::ModIdMismatch { expected: consent.mod_id, found: manifest.id.clone() }.to_string()));
        }
        let game = self.registry.game();
        if consent.game_id != game {
            return Err(deny(
                ConsentError::GameMismatch { mod_id: manifest.id.clone(), expected: consent.game_id, found: game.to_string() }.to_string(),
            ));
        }
        if let Some(wanted) = &manifest.game
            && wanted != &consent.game_id
        {
            return Err(deny(
                ConsentError::GameMismatch { mod_id: manifest.id.clone(), expected: consent.game_id, found: wanted.clone() }.to_string(),
            ));
        }
        let folder_hash = parse_blake3_hex(folder_hash_hex, "folder_hash").map_err(|e| deny(e.to_string()))?;
        if consent.package_hash != folder_hash {
            return Err(deny(
                ConsentError::PackageHashMismatch {
                    mod_id: manifest.id.clone(),
                    expected: hex32(&consent.package_hash),
                    found: folder_hash_hex.to_string(),
                }
                .to_string(),
            ));
        }
        if matches!(consent.native_mode, NativeMode::Off | NativeMode::WasmOnly) && (native_required || !has_fallback) {
            return Err(deny(ConsentError::NativeRequired { mod_id: manifest.id.clone() }.to_string()));
        }
        Ok(())
    }
}

/// Read-only helper ensuring `ShaderPermission::ALL` covers every field encoded by `consent_codec`.
#[allow(dead_code)]
const _: fn() = || {
    for &p in ShaderPermission::ALL {
        let _ = match p {
            ShaderPermission::Vertex
            | ShaderPermission::Fragment
            | ShaderPermission::Compute
            | ShaderPermission::Loops
            | ShaderPermission::Textures => p.key(),
        };
    }
};
