//! Pure, host-only consent requests for game menus and launchers.

use std::collections::BTreeMap;

use efemod::ModInspection;
use efemod::native::LibraryLocation;
use serde::{Deserialize, Serialize};

use super::{ApprovedDependency, BoundConsent, ConsentDecision, Grant, NativeMode, approve_mod};

use super::consent_display::permissions;
pub use super::consent_display::{ConsentLimits, ConsentPermission, RiskLevel, consent_plain_text};

/// A decision the player can make.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentChoice {
    /// Do not run the package.
    Deny,
    /// Run a script-only package.
    RunScript,
    /// Run the portable fallback.
    RunFallback,
    /// Permit native code in the game process.
    AllowNative,
}

/// A reply to a consent request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Deny this content.
    Deny,
    /// Run a script-only package.
    Script,
    /// Run the portable fallback.
    Fallback,
    /// Run the native library after separate confirmation.
    Native(NativeRiskAccepted),
}

impl Choice {
    fn option(self) -> ConsentChoice {
        match self {
            Self::Deny => ConsentChoice::Deny,
            Self::Script => ConsentChoice::RunScript,
            Self::Fallback => ConsentChoice::RunFallback,
            Self::Native(_) => ConsentChoice::AllowNative,
        }
    }
}

/// Separate acknowledgement of the privileges of an in-process library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeRiskAccepted(());

impl NativeRiskAccepted {
    /// Use after the player explicitly accepts that native code gets the same access as the game.
    pub fn player_confirmed() -> Self {
        Self(())
    }
}

/// Why a choice cannot be offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceUnavailable {
    /// This package has a native part.
    NativePackage,
    /// This package has no native part.
    ScriptOnly,
    /// The native part is mandatory.
    NativeRequired,
    /// The mod ships no portable fallback.
    NoFallback,
    /// Browsers cannot open native libraries.
    Browser,
    /// The game has disabled or omitted its native loader.
    HostDisabled,
    /// The package ships no library for this target.
    MissingTarget,
    /// The host grant, game identity, or resolved dependencies do not satisfy inspection.
    Policy,
}

/// One choice and its availability.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ConsentOption {
    /// The choice.
    pub choice: ConsentChoice,
    /// Absent when the player may make this choice.
    pub unavailable: Option<ChoiceUnavailable>,
}

/// State of a package compared with the game's decision history.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentState {
    /// No applicable decision has been recorded.
    NeverAsked,
    /// The content and chosen mode still match a usable approval.
    Approved,
    /// This exact package was denied.
    Denied,
    /// Package, dependencies, effective grant, or available mode differ from the approval.
    ChangedSinceApproval,
}

/// How a package's resolved dependency compares with the last approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyChange {
    /// No previous approval exists.
    FirstReview,
    /// Same dependency version and content.
    Unchanged,
    /// New dependency.
    Added,
    /// Changed version, digest, or resolution.
    Changed,
    /// Removed dependency.
    Removed,
}

/// A dependency row, including dependencies removed since approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConsentDependency {
    /// Dependency id.
    pub id: String,
    /// Requested version range, absent for removed dependencies.
    pub requirement: Option<String>,
    /// Current resolved version, if available.
    pub version: Option<String>,
    /// Previously approved version, if any.
    pub previous_version: Option<String>,
    /// Change, including same-version changes to content.
    pub change: DependencyChange,
}

/// A declared native library.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentLibrary {
    /// Platform target triple.
    pub target: String,
    /// Full declared digest.
    pub full_digest: String,
    /// First 12 hexadecimal digits of the declared digest.
    pub digest: String,
    /// True when stored as a separate file beside the package.
    pub separate: bool,
    /// True when this is the current host target.
    pub selected: bool,
}

/// Changes relative to the last approved package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum ConsentChange {
    /// Exact package bytes changed.
    Package,
    /// The previously approved version.
    Version(String),
    /// Newly requested capability id.
    PermissionAdded(String),
    /// No longer requested capability id.
    PermissionRemoved(String),
    /// Requested or effective limits changed.
    Limits,
    /// Native library declarations changed.
    Library,
    /// An added, removed or changed dependency.
    Dependency(ConsentDependency),
    /// The approved choice or grant no longer applies on this host.
    Availability,
}

/// Plain data for a consent screen. Render its strings as text, never as markup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConsentView {
    /// Display name.
    pub name: String,
    /// Package identifier.
    pub id: String,
    /// Package version.
    pub version: String,
    /// Installation provenance supplied by the host.
    pub source: String,
    /// Declared authors.
    pub authors: Vec<String>,
    /// BLAKE3 digest of the exact package.
    pub package_hash: String,
    /// BLAKE3 digest of the declared capabilities and interface.
    pub request_hash: String,
    /// Mod and host resource limits.
    pub limits: ConsentLimits,
    /// Current decision status.
    pub state: ConsentState,
    /// A previously chosen execution mode, if still approved.
    pub approved_mode: Option<NativeMode>,
    /// Requested script privileges.
    pub permissions: Vec<ConsentPermission>,
    /// Current and removed dependencies.
    pub dependencies: Vec<ConsentDependency>,
    /// Native libraries advertised by the package.
    pub libraries: Vec<ConsentLibrary>,
    /// True if a portable fallback ships with the package.
    pub has_fallback: bool,
    /// Applicable choices and reasons for unavailable choices.
    pub options: Vec<ConsentOption>,
    /// Difference from the last approved package, if one exists.
    pub changes: Vec<ConsentChange>,
}

/// Host policy and environment used to prepare a request.
pub struct ConsentContext<'a> {
    /// Game id shared by this launcher, the store, and the running game.
    pub game_id: &'a str,
    /// Human-readable installation provenance.
    pub source: &'a str,
    /// Target accepted by the game's native loader, or none if disabled.
    pub native_target: Option<&'a str>,
    /// Current native mode override. With no override the loader decides.
    pub native_host_mode: Option<NativeMode>,
    /// Whether the target environment is a browser (also enforced on wasm builds).
    pub browser: bool,
    /// Maximum script privileges the game is willing to grant this package.
    pub grant: Grant,
    /// Current resolved dependency identities.
    pub dependencies: &'a [ApprovedDependency],
    /// Player-supplied content always runs without JIT.
    pub user_provided: bool,
}

/// A pending question about specific content. Serialization exposes only the display data.
/// Keep the request on the trusted host and use it to validate replies from the UI.
#[derive(Clone, Debug, Serialize)]
#[serde(transparent)]
pub struct ConsentRequest {
    view: ConsentView,
    #[serde(skip)]
    package_hash: [u8; 32],
    #[serde(skip)]
    game_id: String,
    #[serde(skip)]
    dependencies: Vec<ApprovedDependency>,
    #[serde(skip)]
    candidates: Vec<(ConsentChoice, BoundConsent)>,
    #[serde(skip)]
    separate_library: bool,
    #[serde(skip)]
    id: String,
    #[serde(skip)]
    target: Option<String>,
    #[serde(skip)]
    host_mode: Option<NativeMode>,
    #[serde(skip)]
    browser: bool,
    #[serde(skip)]
    grant: Grant,
    #[serde(skip)]
    user_provided: bool,
}

/// Answer issued by a trusted launcher after checking the current content.
#[derive(Clone, Debug)]
pub struct ConsentAnswer {
    pub(super) id: String,
    pub(super) game_id: String,
    pub(super) version: String,
    pub(super) permissions: Vec<ConsentPermission>,
    pub(super) package_hash: [u8; 32],
    pub(super) approval: Option<BoundConsent>,
    pub(super) libraries: Vec<ConsentLibrary>,
    pub(super) dependency_requirements: BTreeMap<String, String>,
    pub(super) limits: ConsentLimits,
}

impl ConsentAnswer {
    /// The approval, or none when the player denied execution.
    pub fn approval(&self) -> Option<&BoundConsent> {
        self.approval.as_ref()
    }
}

/// Why an answer could not be applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AnswerError {
    /// The package, dependencies, or separate library changed after inspection.
    #[error("mod content changed since inspection")]
    ContentChanged,
    /// This choice does not apply to the inspected package and host.
    #[error("this consent choice is unavailable")]
    Unavailable,
    /// The game or native target differs from the request.
    #[error("the consent request belongs to another game or target")]
    HostChanged,
    /// The current grant no longer allows the selected option.
    #[error("the host policy changed since inspection")]
    PolicyChanged,
    /// The host must read the separate library again before accepting.
    #[error("the separate native library must be checked again")]
    MissingLibrary,
}

impl ConsentRequest {
    /// Typed, sanitized display data.
    pub fn view(&self) -> &ConsentView {
        &self.view
    }

    /// Returns the same-content approval when its mode and grant still match this request.
    pub fn remembered(&self) -> Option<&BoundConsent> {
        self.view.approved_mode.and_then(|mode| self.candidates.iter().find(|(_, a)| a.native_mode == mode).map(|(_, a)| a))
    }

    /// Answers against freshly read package bytes and resolved dependency identities.
    /// When approving a separate library, supply its current bytes from beside the package.
    /// The runtime independently checks the content again before executing it.
    pub fn answer(
        &self,
        choice: Choice,
        current_package: &[u8],
        current: &ConsentContext<'_>,
        separate_library_bytes: Option<&[u8]>,
    ) -> Result<ConsentAnswer, AnswerError> {
        if current.game_id != self.game_id
            || current.native_target != self.target.as_deref()
            || current.native_host_mode != self.host_mode
            || (current.browser || cfg!(target_family = "wasm")) != self.browser
        {
            return Err(AnswerError::HostChanged);
        }
        if blake3::hash(current_package).as_bytes() != &self.package_hash || sorted(current.dependencies) != self.dependencies {
            return Err(AnswerError::ContentChanged);
        }
        if current.grant != self.grant || current.user_provided != self.user_provided {
            return Err(AnswerError::PolicyChanged);
        }
        let choice = choice.option();
        let approval = if choice == ConsentChoice::Deny {
            None
        } else {
            let (_, approval) = self.candidates.iter().find(|(c, _)| *c == choice).ok_or(AnswerError::Unavailable)?;
            if choice == ConsentChoice::AllowNative && self.separate_library {
                let library = separate_library_bytes.ok_or(AnswerError::MissingLibrary)?;
                if approval.native_library_hash.as_ref() != Some(blake3::hash(library).as_bytes()) {
                    return Err(AnswerError::ContentChanged);
                }
            }
            Some(approval.clone())
        };
        Ok(ConsentAnswer {
            id: self.id.clone(),
            game_id: self.game_id.clone(),
            version: self.view.version.clone(),
            permissions: self.view.permissions.clone(),
            package_hash: self.package_hash,
            approval,
            libraries: self.view.libraries.clone(),
            dependency_requirements: self
                .view
                .dependencies
                .iter()
                .filter_map(|dep| Some((dep.id.clone(), dep.requirement.clone()?)))
                .collect(),
            limits: self.view.limits.clone(),
        })
    }
}

fn effective_target<'a>(context: &ConsentContext<'a>) -> Option<&'a str> {
    if context.browser || cfg!(target_family = "wasm") || matches!(context.native_host_mode, Some(NativeMode::Off | NativeMode::WasmOnly)) {
        None
    } else {
        context.native_target
    }
}

pub(super) struct History<'a> {
    pub approval: Option<&'a BoundConsent>,
    pub version: &'a str,
    pub denied_hash: Option<[u8; 32]>,
    pub permission_ids: &'a [String],
    pub libraries: &'a [ConsentLibrary],
    pub dependency_requirements: &'a BTreeMap<String, String>,
    pub limits: Option<&'a ConsentLimits>,
}

fn sorted(deps: &[ApprovedDependency]) -> Vec<ApprovedDependency> {
    let mut deps = deps.to_vec();
    deps.sort_by(|a, b| a.id.cmp(&b.id));
    deps
}

pub(super) fn build(inspection: &ModInspection, context: ConsentContext<'_>, history: Option<History<'_>>) -> ConsentRequest {
    let manifest = &inspection.manifest;
    let native = inspection.native.as_ref();
    let browser = context.browser || cfg!(target_family = "wasm");
    let target = effective_target(&context);
    let platform = native.and_then(|n| n.platform(target?));
    let separate_library = platform.is_some_and(|p| matches!(p.library, LibraryLocation::External { .. }));
    let deps = sorted(context.dependencies);
    let mut candidates = Vec::new();
    let mut option = |choice, unavailable: Option<ChoiceUnavailable>, mode| {
        let unavailable = unavailable.or_else(|| {
            if choice == ConsentChoice::Deny {
                return None;
            }
            match approve_mod(
                inspection,
                ConsentDecision {
                    game_id: context.game_id.to_owned(),
                    grant: context.grant.clone(),
                    native_mode: mode,
                    native_target: (mode == NativeMode::InProcess).then_some(target).flatten().map(str::to_owned),
                    dependencies: deps.clone(),
                    user_provided: context.user_provided,
                },
            ) {
                Ok(approval) => {
                    candidates.push((choice, approval));
                    None
                }
                Err(_) => Some(ChoiceUnavailable::Policy),
            }
        });
        ConsentOption { choice, unavailable }
    };
    let fallback_blocked = match native {
        None => Some(ChoiceUnavailable::ScriptOnly),
        Some(n) if n.required => Some(ChoiceUnavailable::NativeRequired),
        Some(n) if !n.has_fallback => Some(ChoiceUnavailable::NoFallback),
        _ => None,
    };
    let native_blocked = if native.is_none() {
        Some(ChoiceUnavailable::ScriptOnly)
    } else if browser {
        Some(ChoiceUnavailable::Browser)
    } else if target.is_none() {
        Some(ChoiceUnavailable::HostDisabled)
    } else if platform.is_none() {
        Some(ChoiceUnavailable::MissingTarget)
    } else {
        None
    };
    let options = vec![
        option(ConsentChoice::Deny, None, NativeMode::Off),
        option(ConsentChoice::RunScript, native.is_some().then_some(ChoiceUnavailable::NativePackage), NativeMode::Off),
        option(ConsentChoice::RunFallback, fallback_blocked, NativeMode::WasmOnly),
        option(ConsentChoice::AllowNative, native_blocked, NativeMode::InProcess),
    ];
    let previous = history.as_ref().and_then(|h| h.approval);
    let denied = history.as_ref().and_then(|h| h.denied_hash);
    let remembered = previous.filter(|old| denied.is_none() && candidates.iter().any(|(_, candidate)| candidate == *old));
    let (perms, limits) = permissions(inspection, &context.grant, context.user_provided);
    let mut changes = Vec::new();
    let version = consent_plain_text(&manifest.version.to_string());
    let old_requirements = history.as_ref().map(|old| old.dependency_requirements);
    let dependency_rows = dependencies(inspection, &deps, previous, old_requirements);
    let state = if remembered.is_some() {
        ConsentState::Approved
    } else if denied == Some(inspection.package_hash) {
        ConsentState::Denied
    } else if previous.is_some() {
        ConsentState::ChangedSinceApproval
    } else {
        ConsentState::NeverAsked
    };
    let libraries: Vec<_> = native
        .into_iter()
        .flat_map(|n| &n.platforms)
        .map(|p| ConsentLibrary {
            target: consent_plain_text(&p.target),
            full_digest: consent_plain_text(&p.hash),
            digest: consent_plain_text(&p.hash).chars().take(12).collect(),
            separate: matches!(p.library, LibraryLocation::External { .. }),
            selected: target == Some(p.target.as_str()),
        })
        .collect();
    if let Some((old, h)) = previous.zip(history.as_ref()) {
        if old.package_hash != inspection.package_hash {
            changes.push(ConsentChange::Package);
        }
        if h.version != version {
            changes.push(ConsentChange::Version(h.version.to_owned()));
        }
        for p in &perms {
            if !h.permission_ids.contains(&p.id) {
                changes.push(ConsentChange::PermissionAdded(p.id.clone()));
            }
        }
        for id in h.permission_ids {
            if !perms.iter().any(|p| &p.id == id) {
                changes.push(ConsentChange::PermissionRemoved(id.clone()));
            }
        }
        if h.limits != Some(&limits) {
            changes.push(ConsentChange::Limits);
        }
        if !h.libraries.iter().map(library_identity).eq(libraries.iter().map(library_identity)) {
            changes.push(ConsentChange::Library);
        }
        changes
            .extend(dependency_rows.iter().filter(|row| row.change != DependencyChange::Unchanged).cloned().map(ConsentChange::Dependency));
        if remembered.is_none() && changes.is_empty() {
            changes.push(ConsentChange::Availability);
        }
    }
    let view = ConsentView {
        name: consent_plain_text(manifest.name.as_deref().unwrap_or(&manifest.id)),
        id: consent_plain_text(&manifest.id),
        version,
        authors: manifest.authors.iter().map(|a| consent_plain_text(a)).collect(),
        package_hash: inspection.package_hash_hex(),
        request_hash: super::consent::hex32(&inspection.request_hash()),
        limits,
        source: consent_plain_text(context.source),
        state,
        approved_mode: remembered.map(|a| a.native_mode),
        permissions: perms,
        dependencies: dependency_rows,
        libraries,
        has_fallback: native.is_some_and(|n| n.has_fallback),
        options,
        changes,
    };
    ConsentRequest {
        view,
        package_hash: inspection.package_hash,
        game_id: context.game_id.to_owned(),
        dependencies: deps,
        candidates,
        separate_library,
        id: manifest.id.clone(),
        target: context.native_target.map(str::to_owned),
        host_mode: context.native_host_mode,
        browser,
        grant: context.grant,
        user_provided: context.user_provided,
    }
}

fn library_identity(library: &ConsentLibrary) -> (&str, &str, bool) {
    (&library.target, &library.full_digest, library.separate)
}

fn dependencies(
    inspection: &ModInspection,
    supplied: &[ApprovedDependency],
    previous: Option<&BoundConsent>,
    old_requirements: Option<&BTreeMap<String, String>>,
) -> Vec<ConsentDependency> {
    let old = previous.map_or(&[][..], |a| a.dependencies.as_slice());
    let mut rows: Vec<_> = inspection
        .manifest
        .dependencies
        .iter()
        .map(|d| {
            let before = old.iter().find(|dep| dep.id == d.id);
            let now = supplied.iter().find(|dep| dep.id == d.id);
            let requirement = consent_plain_text(&d.req.to_string());
            let same_requirement = old_requirements.and_then(|reqs| reqs.get(&d.id)) == Some(&requirement);
            let change = match (previous, before) {
                (None, _) => DependencyChange::FirstReview,
                (_, None) => DependencyChange::Added,
                (_, Some(_)) if before == now && same_requirement => DependencyChange::Unchanged,
                _ => DependencyChange::Changed,
            };
            ConsentDependency {
                id: consent_plain_text(&d.id),
                requirement: Some(requirement),
                version: now.map(|dep| consent_plain_text(&dep.version)),
                previous_version: before.map(|dep| consent_plain_text(&dep.version)),
                change,
            }
        })
        .collect();
    for dep in old {
        if !rows.iter().any(|r| r.id == dep.id) {
            rows.push(ConsentDependency {
                id: consent_plain_text(&dep.id),
                requirement: None,
                version: None,
                previous_version: Some(consent_plain_text(&dep.version)),
                change: DependencyChange::Removed,
            });
        }
    }
    rows
}
