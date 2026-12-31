//! Single-point selection of which implementation backs a format 3 (native) mod (package D5).
//!
//! Selection runs once at load (or reload) and is stored on the `ModuleSlot` so the game can see
//! which backend is running and why. It never switches silently mid-session: a refused, missing,
//! or changed native library returns an error instead of falling back unless the host/approval
//! explicitly permits the fallback.

use std::fmt;

use efemod::native::NativeManifest;

use super::super::types::ModError;
use super::consent::{BoundConsent, NativeMode, is_native_package, native_not_approved};

/// Which implementation backs a loaded format 3 (native) mod.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeBackend {
    /// Approved native library running in the game's process.
    InProcess,
    /// Sandboxed EFVM fallback module (`module.efvm`) running under the granted script permissions.
    EfvmFallback,
    /// Verified unavailable-provider stub module (`module.efvm`); calls trap with a readable message.
    UnavailableStub,
}

impl NativeBackend {
    /// Short stable label for logs and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            NativeBackend::InProcess => "in_process",
            NativeBackend::EfvmFallback => "efvm_fallback",
            NativeBackend::UnavailableStub => "unavailable_stub",
        }
    }
}

impl fmt::Display for NativeBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why [`NativeBackend`] was selected for a format 3 mod at load time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeSelectionReason {
    /// Approved for `NativeMode::InProcess` and loaded from its exact approved library image.
    ApprovedInProcess,
    /// Running on a browser (`wasm32`) target, which cannot load native libraries; using fallback.
    BrowserFallback,
    /// Running on a browser (`wasm32`) target and this optional mod has no fallback.
    BrowserNoFallback,
    /// Selected `NativeMode::WasmOnly` (by host override or approval).
    WasmOnly,
    /// Selected `NativeMode::Off` on an optional mod with a fallback.
    NativeOff,
    /// Host explicitly set `NativeMode::Off` on an optional mod with no fallback.
    NativeOffNoFallback,
    /// No native loader is installed in this build; using the optional mod's fallback.
    NoLoaderFallback,
    /// The package declares no native library for this host target; using its optional fallback.
    MissingTargetFallback,
    /// The package declares no native library for this host target and has no fallback.
    MissingTargetNoFallback,
}

impl NativeSelectionReason {
    /// Short stable label for logs and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            NativeSelectionReason::ApprovedInProcess => "approved_in_process",
            NativeSelectionReason::BrowserFallback => "browser_fallback",
            NativeSelectionReason::BrowserNoFallback => "browser_no_fallback",
            NativeSelectionReason::WasmOnly => "wasm_only",
            NativeSelectionReason::NativeOff => "native_off",
            NativeSelectionReason::NativeOffNoFallback => "native_off_no_fallback",
            NativeSelectionReason::NoLoaderFallback => "no_loader_fallback",
            NativeSelectionReason::MissingTargetFallback => "missing_target_fallback",
            NativeSelectionReason::MissingTargetNoFallback => "missing_target_no_fallback",
        }
    }
}

impl fmt::Display for NativeSelectionReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The backend selection recorded once when a format 3 mod loads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeSelection {
    /// Implementation actually running for this mod.
    pub backend: NativeBackend,
    /// Why this implementation was selected.
    pub reason: NativeSelectionReason,
    /// Approved native target triple when [`Self::backend`] is [`NativeBackend::InProcess`].
    pub target: Option<String>,
}

impl NativeSelection {
    /// Readable explanation appended to traps when calling an [`NativeBackend::UnavailableStub`].
    pub fn unavailable_detail(&self, host_target: Option<&str>) -> String {
        match self.reason {
            NativeSelectionReason::BrowserNoFallback => {
                "browser (wasm32) cannot run native libraries and this optional mod has no EFVM fallback".to_string()
            }
            NativeSelectionReason::NativeOffNoFallback => {
                "native execution is disabled (off) and this optional mod has no EFVM fallback".to_string()
            }
            NativeSelectionReason::MissingTargetNoFallback => match host_target {
                Some(t) => format!("no native library for target `{t}` and this optional mod has no EFVM fallback"),
                None => "no native library for this target and this optional mod has no EFVM fallback".to_string(),
            },
            other => format!("provider unavailable ({other}) and this optional mod has no EFVM fallback"),
        }
    }
}

/// Final gate refusing format 3 (native mod) packages when no native loader is installed.
///
/// Called only after consent validation and policy negotiation so unapproved or changed native
/// packages fail with a distinct consent error instead of this message.
pub(crate) fn refuse_format3(manifest: &efemod::Manifest, has_native_payload: bool) -> Result<(), ModError> {
    if is_native_package(manifest, has_native_payload) {
        return Err(denied(&manifest.id, "format_version 3 (native mod) cannot be loaded: this build has no native loader"));
    }
    Ok(())
}

/// Resolves the backend selection for `manifest` and prepares a non-native `ModRequest` view when
/// a fallback or unavailable stub will run under ordinary script permissions.
pub(super) fn select_for_negotiate(
    manifest: &efemod::Manifest,
    is_native: bool,
    approval: Option<&BoundConsent>,
    is_browser: bool,
    host_mode: Option<NativeMode>,
    has_loader: bool,
    host_target: Option<&str>,
) -> Result<(Option<NativeSelection>, Option<efemod::Manifest>), ModError> {
    let selection = if let Some(nat) = manifest.native.as_ref() {
        Some(select_native_backend(&manifest.id, nat, approval, is_browser, host_mode, has_loader, host_target)?)
    } else if is_native {
        if approval.is_none() {
            return Err(native_not_approved(&manifest.id));
        }
        None
    } else {
        None
    };
    let script_manifest = if selection.as_ref().is_some_and(|s| s.backend != NativeBackend::InProcess) {
        let mut m = manifest.clone();
        m.permissions.native = false;
        m.native = None;
        Some(m)
    } else {
        None
    };
    Ok((selection, script_manifest))
}

fn denied(mod_id: &str, reason: impl Into<String>) -> ModError {
    ModError::Denied { id: mod_id.to_string(), reason: reason.into() }
}

fn has_platform(nat: &NativeManifest, target: &str) -> bool {
    nat.platforms.iter().any(|p| p.target == target)
}

/// Inputs to [`may_bypass_folder_precheck`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct FolderPrecheck {
    pub is_browser: bool,
    pub host_mode: Option<NativeMode>,
    pub has_loader: bool,
    pub required: bool,
    pub has_fallback: bool,
}

/// Returns whether a native mod folder may skip the pre-compile approval gate before its
/// descriptor is read (when it is guaranteed to run without native code if `!required`).
pub(crate) fn may_bypass_folder_precheck(check: FolderPrecheck) -> bool {
    if check.required {
        return false;
    }
    if check.is_browser {
        return true;
    }
    match check.host_mode {
        Some(NativeMode::WasmOnly) => check.has_fallback,
        Some(NativeMode::Off) => true,
        None | Some(NativeMode::InProcess) => !check.has_loader && check.has_fallback,
    }
}

/// Selects the backend for a format 3 mod according to the package D5 / report section 4.6 rules.
///
/// The caller must already have validated any `approval` record against the exact package hash,
/// request hash, game id, dependencies, and manifest library hash.
pub(crate) fn select_native_backend(
    mod_id: &str,
    nat: &NativeManifest,
    approval: Option<&BoundConsent>,
    is_browser: bool,
    host_mode: Option<NativeMode>,
    has_loader: bool,
    host_target: Option<&str>,
) -> Result<NativeSelection, ModError> {
    if is_browser {
        return select_browser(mod_id, nat, approval);
    }

    match host_mode {
        Some(NativeMode::WasmOnly) => return select_host_wasm_only(mod_id, nat, approval),
        Some(NativeMode::Off) => return select_host_off(mod_id, nat, approval),
        None | Some(NativeMode::InProcess) => {}
    }

    if let Some(consent) = approval {
        return match consent.native_mode {
            NativeMode::WasmOnly => {
                if nat.required || !nat.has_fallback {
                    Err(denied(
                        mod_id,
                        format!("mod `{mod_id}` requires native code (or has no EFVM fallback) and cannot run as `wasm_only`"),
                    ))
                } else {
                    Ok(NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::WasmOnly, target: None })
                }
            }
            NativeMode::Off => {
                if nat.required || !nat.has_fallback {
                    Err(denied(mod_id, format!("mod `{mod_id}` requires native code (or has no EFVM fallback) and cannot run as `off`")))
                } else {
                    Ok(NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::NativeOff, target: None })
                }
            }
            NativeMode::InProcess => {
                if !has_loader {
                    return Err(denied(mod_id, "format_version 3 (native mod) cannot be loaded: this build has no native loader"));
                }
                let Some(ref target) = consent.native_target else {
                    return Err(denied(mod_id, "approval is missing native target"));
                };
                if !has_platform(nat, target) {
                    return Err(denied(mod_id, format!("approved native target `{target}` is not declared by mod `{mod_id}`")));
                }
                Ok(NativeSelection {
                    backend: NativeBackend::InProcess,
                    reason: NativeSelectionReason::ApprovedInProcess,
                    target: Some(target.clone()),
                })
            }
        };
    }

    // No explicit approval record on native host.
    if nat.required {
        if has_loader
            && let Some(ht) = host_target
            && !has_platform(nat, ht)
        {
            return Err(denied(mod_id, format!("native mod `{mod_id}` requires a native library, but declares none for target `{ht}`")));
        }
        return Err(native_not_approved(mod_id));
    }

    if has_loader {
        if let Some(ht) = host_target
            && !has_platform(nat, ht)
        {
            return Ok(if nat.has_fallback {
                NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::MissingTargetFallback, target: None }
            } else {
                NativeSelection {
                    backend: NativeBackend::UnavailableStub,
                    reason: NativeSelectionReason::MissingTargetNoFallback,
                    target: None,
                }
            });
        }
        // A matching native library exists (or the target is unknown): do not silently fall back.
        return Err(native_not_approved(mod_id));
    }

    if nat.has_fallback {
        Ok(NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::NoLoaderFallback, target: None })
    } else {
        Err(native_not_approved(mod_id))
    }
}

fn select_browser(mod_id: &str, nat: &NativeManifest, approval: Option<&BoundConsent>) -> Result<NativeSelection, ModError> {
    if let Some(consent) = approval {
        return match consent.native_mode {
            NativeMode::InProcess => {
                Err(denied(mod_id, format!("native mod `{mod_id}` is approved for `in_process`, which cannot run in the browser (wasm32)")))
            }
            NativeMode::WasmOnly => {
                if nat.required || !nat.has_fallback {
                    Err(denied(
                        mod_id,
                        format!("native mod `{mod_id}` requires native code (or has no EFVM fallback) and cannot run as `wasm_only`"),
                    ))
                } else {
                    Ok(NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::WasmOnly, target: None })
                }
            }
            NativeMode::Off => {
                if nat.required || !nat.has_fallback {
                    Err(denied(
                        mod_id,
                        format!("native mod `{mod_id}` requires native code (or has no EFVM fallback) and cannot run as `off`"),
                    ))
                } else {
                    Ok(NativeSelection {
                        backend: NativeBackend::EfvmFallback,
                        reason: NativeSelectionReason::BrowserFallback,
                        target: None,
                    })
                }
            }
        };
    }
    if nat.required {
        return Err(denied(mod_id, format!("native mod `{mod_id}` requires a native library, which cannot run in the browser (wasm32)")));
    }
    if nat.has_fallback {
        Ok(NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::BrowserFallback, target: None })
    } else {
        Ok(NativeSelection { backend: NativeBackend::UnavailableStub, reason: NativeSelectionReason::BrowserNoFallback, target: None })
    }
}

fn select_host_wasm_only(mod_id: &str, nat: &NativeManifest, approval: Option<&BoundConsent>) -> Result<NativeSelection, ModError> {
    if matches!(approval, Some(c) if c.native_mode == NativeMode::InProcess) {
        return Err(denied(
            mod_id,
            format!(
                "native mod `{mod_id}` is approved for `in_process`, which is disallowed by host mode `wasm_only`; refusing to fall back silently"
            ),
        ));
    }
    if nat.required {
        return Err(denied(mod_id, format!("native mod `{mod_id}` requires a native library and cannot run under host mode `wasm_only`")));
    }
    if !nat.has_fallback {
        return Err(denied(mod_id, format!("native mod `{mod_id}` has no EFVM fallback and cannot run under host mode `wasm_only`")));
    }
    Ok(NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::WasmOnly, target: None })
}

fn select_host_off(mod_id: &str, nat: &NativeManifest, approval: Option<&BoundConsent>) -> Result<NativeSelection, ModError> {
    if matches!(approval, Some(c) if c.native_mode == NativeMode::InProcess) {
        return Err(denied(
            mod_id,
            format!(
                "native mod `{mod_id}` is approved for `in_process`, which is disallowed by host mode `off`; refusing to fall back silently"
            ),
        ));
    }
    if nat.required {
        return Err(denied(mod_id, format!("native mod `{mod_id}` requires a native library and cannot run under host mode `off`")));
    }
    if nat.has_fallback {
        Ok(NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::NativeOff, target: None })
    } else if matches!(approval, Some(c) if c.native_mode == NativeMode::WasmOnly) {
        Err(denied(mod_id, format!("native mod `{mod_id}` has no EFVM fallback and cannot run as `wasm_only`")))
    } else {
        Ok(NativeSelection { backend: NativeBackend::UnavailableStub, reason: NativeSelectionReason::NativeOffNoFallback, target: None })
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::types::Grant;
    use super::*;
    use efemod::native::{HashAlgorithm, LibraryLocation, NativePlatform};

    const LINUX: &str = "x86_64-unknown-linux-gnu";
    const MAC: &str = "aarch64-apple-darwin";

    fn manifest(target: &str, required: bool, has_fallback: bool) -> NativeManifest {
        NativeManifest {
            abi: 1,
            required,
            has_fallback,
            descriptor_hash: "0".repeat(64),
            platforms: vec![NativePlatform {
                target: target.into(),
                library: LibraryLocation::Embedded { path: format!("native/{target}/libm.so") },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: "1".repeat(64),
                size: 16,
            }],
        }
    }

    fn consent(mode: NativeMode, target: Option<&str>) -> BoundConsent {
        BoundConsent {
            package_hash: [2; 32],
            request_hash: [3; 32],
            game_id: String::new(),
            mod_id: "m".into(),
            grant: Grant::default(),
            native_mode: mode,
            native_target: target.map(str::to_string),
            native_library_hash: target.map(|_| [1; 32]),
            dependencies: Vec::new(),
        }
    }

    #[test]
    fn browser_rows() {
        let fb = manifest(LINUX, false, true);
        let no_fb = manifest(LINUX, false, false);
        let req_fb = manifest(LINUX, true, true);
        let req = manifest(LINUX, true, false);

        assert_eq!(
            select_native_backend("m", &fb, None, true, None, false, None).unwrap(),
            NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::BrowserFallback, target: None }
        );
        assert_eq!(
            select_native_backend("m", &no_fb, None, true, None, false, None).unwrap(),
            NativeSelection { backend: NativeBackend::UnavailableStub, reason: NativeSelectionReason::BrowserNoFallback, target: None }
        );
        assert!(select_native_backend("m", &req, None, true, None, false, None).unwrap_err().to_string().contains("browser"));
        assert!(select_native_backend("m", &req_fb, None, true, None, false, None).unwrap_err().to_string().contains("browser"));
        // InProcess consent on browser refuses instead of falling back silently.
        let c_in = consent(NativeMode::InProcess, Some(LINUX));
        assert!(select_native_backend("m", &fb, Some(&c_in), true, None, false, None).is_err());
        // WasmOnly consent on browser uses fallback only when optional and present.
        let c_wasm = consent(NativeMode::WasmOnly, None);
        assert_eq!(select_native_backend("m", &fb, Some(&c_wasm), true, None, false, None).unwrap().backend, NativeBackend::EfvmFallback);
        assert!(select_native_backend("m", &no_fb, Some(&c_wasm), true, None, false, None).is_err());
    }

    #[test]
    fn native_wasm_only_and_off_rows() {
        let fb = manifest(LINUX, false, true);
        let no_fb = manifest(LINUX, false, false);
        let req_fb = manifest(LINUX, true, true);

        // Host WasmOnly
        assert_eq!(
            select_native_backend("m", &fb, None, false, Some(NativeMode::WasmOnly), true, Some(LINUX)).unwrap(),
            NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::WasmOnly, target: None }
        );
        assert!(select_native_backend("m", &no_fb, None, false, Some(NativeMode::WasmOnly), true, Some(LINUX)).is_err());
        assert!(select_native_backend("m", &req_fb, None, false, Some(NativeMode::WasmOnly), true, Some(LINUX)).is_err());

        // Host Off
        assert_eq!(
            select_native_backend("m", &fb, None, false, Some(NativeMode::Off), true, Some(LINUX)).unwrap(),
            NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::NativeOff, target: None }
        );
        assert_eq!(
            select_native_backend("m", &no_fb, None, false, Some(NativeMode::Off), true, Some(LINUX)).unwrap(),
            NativeSelection { backend: NativeBackend::UnavailableStub, reason: NativeSelectionReason::NativeOffNoFallback, target: None }
        );
        assert!(select_native_backend("m", &req_fb, None, false, Some(NativeMode::Off), true, Some(LINUX)).is_err());

        // InProcess consent refuses silently downgrading under host WasmOnly/Off.
        let c_in = consent(NativeMode::InProcess, Some(LINUX));
        assert!(select_native_backend("m", &fb, Some(&c_in), false, Some(NativeMode::WasmOnly), true, Some(LINUX)).is_err());
        assert!(select_native_backend("m", &fb, Some(&c_in), false, Some(NativeMode::Off), true, Some(LINUX)).is_err());

        // Approval WasmOnly / Off
        let c_wasm = consent(NativeMode::WasmOnly, None);
        assert_eq!(
            select_native_backend("m", &fb, Some(&c_wasm), false, None, true, Some(LINUX)).unwrap().reason,
            NativeSelectionReason::WasmOnly
        );
        assert!(select_native_backend("m", &no_fb, Some(&c_wasm), false, None, true, Some(LINUX)).is_err());
        let c_off = consent(NativeMode::Off, None);
        assert_eq!(
            select_native_backend("m", &fb, Some(&c_off), false, None, true, Some(LINUX)).unwrap().reason,
            NativeSelectionReason::NativeOff
        );
        assert!(select_native_backend("m", &no_fb, Some(&c_off), false, None, true, Some(LINUX)).is_err());
    }

    #[test]
    fn missing_target_no_loader_and_in_process_rows() {
        let fb = manifest(MAC, false, true);
        let no_fb = manifest(MAC, false, false);
        let req = manifest(MAC, true, true);
        let linux_fb = manifest(LINUX, false, true);

        // Missing target with loader installed.
        assert_eq!(
            select_native_backend("m", &fb, None, false, None, true, Some(LINUX)).unwrap(),
            NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::MissingTargetFallback, target: None }
        );
        assert_eq!(
            select_native_backend("m", &no_fb, None, false, None, true, Some(LINUX)).unwrap(),
            NativeSelection {
                backend: NativeBackend::UnavailableStub,
                reason: NativeSelectionReason::MissingTargetNoFallback,
                target: None
            }
        );
        assert!(select_native_backend("m", &req, None, false, None, true, Some(LINUX)).unwrap_err().to_string().contains(LINUX));

        // Matching library exists on native host with no approval -> must NOT silently fall back.
        assert!(
            select_native_backend("m", &linux_fb, None, false, None, true, Some(LINUX)).unwrap_err().to_string().contains("not approved")
        );

        // No loader installed: optional fallback runs; required/no-fallback require approval or refuse.
        assert_eq!(
            select_native_backend("m", &linux_fb, None, false, None, false, None).unwrap(),
            NativeSelection { backend: NativeBackend::EfvmFallback, reason: NativeSelectionReason::NoLoaderFallback, target: None }
        );
        assert!(select_native_backend("m", &no_fb, None, false, None, false, None).unwrap_err().to_string().contains("not approved"));
        let c_in = consent(NativeMode::InProcess, Some(LINUX));
        assert!(
            select_native_backend("m", &linux_fb, Some(&c_in), false, None, false, None)
                .unwrap_err()
                .to_string()
                .contains("this build has no native loader")
        );

        // Approved InProcess with loader installed.
        assert_eq!(
            select_native_backend("m", &linux_fb, Some(&c_in), false, None, true, Some(LINUX)).unwrap(),
            NativeSelection {
                backend: NativeBackend::InProcess,
                reason: NativeSelectionReason::ApprovedInProcess,
                target: Some(LINUX.into()),
            }
        );
        // Approved InProcess for target missing from manifest refuses.
        assert!(select_native_backend("m", &fb, Some(&c_in), false, None, true, Some(LINUX)).is_err());
    }
}
