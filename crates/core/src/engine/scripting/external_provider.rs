//! Safe seam through which a mod's exports can be provided outside the VM (package D3).
//!
//! Core never opens a dynamic library and contains no `unsafe` code here. A host plugin (such as
//! the future `efe-native-host` crate in D4) installs an [`ExternalProviderFactory`] via
//! [`Scripting::set_external_provider_factory`](super::Scripting::set_external_provider_factory).
//! Without a factory, approved format 3 packages are still refused with `"this build has no
//! native loader"`. With a factory, loading runs:
//!
//! `prepare -> compare the full typed interface -> commit provider and registry together (or nothing)`.
//!
//! Calls reuse the ABI v1 tagged little-endian wire encoding from `efemod::native::efe_native_abi`,
//! copy inputs into an engine-owned buffer, validate the entire output frame before writing
//! anything back to caller memory, preserve left-to-right writeback order, charge the same
//! `1 + (arg_bytes_in + arg_bytes_out) / 256` budget formula as `provides.rs`, and record
//! per-provider statistics in [`ProviderStats`].

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use efemod::Manifest;
use efemod::native::efe_native_abi::descriptor::validate_schema;
use efemod::native::efe_native_abi::types::{FunctionDesc, LayoutDesc};
use efemod::native::{HashAlgorithm, LibraryLocation, NativeDescriptor, NativePackage, NativePlatform, blake3_hex};
use efevm::{ApiType as VmApiType, Interface};

use super::packages::{BoundConsent, NativeMode};
use super::types::{ModError, same_layout};

mod call;

pub(crate) use call::{call_provide, native_call, native_load, native_loaded, native_unload};

/// Failure reported while preparing or calling an [`ExternalProvider`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    /// No external provider factory is installed in this build.
    NoLoader,
    /// An external library was loaded from plain bytes with no package directory.
    MissingLocation(String),
    /// The selected target, package metadata, or embedded payload could not be used.
    InvalidRequest(String),
    /// The runtime descriptor did not match the approved package descriptor.
    DescriptorMismatch(String),
    /// The factory failed to prepare the provider instance.
    PrepareFailed(String),
    /// Call input encoding or typed validation failed before invoking the provider.
    BadInput(String),
    /// Call output decoding or typed validation failed (nothing was copied back).
    BadOutput(String),
    /// The provider trapped or panicked while executing the call.
    Trap(String),
    /// The provider returned a non-zero status code or internal error.
    Status { code: u32, message: String },
    /// The provider is unloaded or its state handle is no longer valid.
    InvalidState(String),
    /// The call exceeded the module's budget or configured limits.
    BudgetExceeded(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProviderError::NoLoader => f.write_str("this build has no native loader"),
            ProviderError::MissingLocation(m)
            | ProviderError::InvalidRequest(m)
            | ProviderError::DescriptorMismatch(m)
            | ProviderError::PrepareFailed(m)
            | ProviderError::BadInput(m)
            | ProviderError::BadOutput(m)
            | ProviderError::Trap(m)
            | ProviderError::InvalidState(m)
            | ProviderError::BudgetExceeded(m) => f.write_str(m),
            ProviderError::Status { code, message } => write!(f, "provider error status {code}: {message}"),
        }
    }
}

impl std::error::Error for ProviderError {}

/// Where the selected native library's bytes come from for an approved format 3 package.
#[derive(Clone, Copy, Debug)]
pub enum ApprovedLibrarySource<'a> {
    /// Validated raw bytes embedded inside the `.efmod` archive.
    Embedded(&'a [u8]),
    /// Directory containing the `.efmod` file, so a loader looks for an external file only beside it.
    ExternalDir(&'a Path),
}

/// Approved preparation request handed to [`ExternalProviderFactory::prepare`].
#[derive(Clone, Copy, Debug)]
pub struct ApprovedProviderRequest<'a> {
    /// Manifest id of the mod.
    pub mod_id: &'a str,
    /// Manifest SemVer version string.
    pub mod_version: &'a str,
    /// Exact 32-byte BLAKE3 digest of the `.efmod` bytes (or canonical folder hash).
    pub package_hash: [u8; 32],
    /// Approved target triple from [`BoundConsent::native_target`].
    pub target: &'a str,
    /// Exact 32-byte BLAKE3 digest of the approved library from [`BoundConsent::native_library_hash`].
    pub approved_library_hash: [u8; 32],
    /// Manifest platform entry (library mode/path/file, hash algorithm, hash, byte size).
    pub platform: &'a NativePlatform,
    /// Validated declarative symbol table from the package (`native/descriptor.json`).
    pub descriptor: &'a NativeDescriptor,
    /// Embedded bytes or directory beside the `.efmod` for an external library.
    pub source: ApprovedLibrarySource<'a>,
}

/// One live provider instance backing a mod's native exports.
///
/// Dropping this value performs logical unload: calls end and the provider's state is freed.
pub trait ExternalProvider: Send {
    /// Returns the provider's runtime descriptor (compared against the approved package descriptor).
    fn descriptor(&self) -> &NativeDescriptor;

    /// Invokes `function` with ABI v1 encoded `input` bytes, writing the encoded output frame into
    /// `output` and returning the byte count written.
    fn call(&mut self, function: u32, input: &[u8], output: &mut [u8]) -> Result<usize, ProviderError>;
}

/// Host-installed factory that turns an approved native package request into an [`ExternalProvider`].
pub trait ExternalProviderFactory: Send + Sync {
    /// Returns the host target triple supported by this factory (for example `x86_64-unknown-linux-gnu`),
    /// or `None` if unknown or unsupported on this platform.
    fn host_target(&self) -> Option<&str> {
        None
    }

    /// Prepares a provider instance without committing it to the scripting registry.
    fn prepare(&self, request: &ApprovedProviderRequest<'_>) -> Result<Box<dyn ExternalProvider>, ProviderError>;
}

/// Execution and accounting statistics tracked per external provider slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProviderStats {
    /// Total calls dispatched to the provider over this slot's lifetime.
    pub calls: u64,
    /// Calls dispatched during the current frame (reset at the start of each script phase).
    pub calls_this_frame: u64,
    /// Total encoded ABI v1 input frame bytes sent.
    pub bytes_in: u64,
    /// Total encoded ABI v1 output frame bytes returned.
    pub bytes_out: u64,
    /// Total argument payload bytes copied into calls (matching `provides.rs` accounting).
    pub arg_bytes_in: u64,
    /// Total writeback payload bytes copied back to callers.
    pub arg_bytes_out: u64,
    /// Total budget units charged (`1 + (arg_bytes_in + arg_bytes_out) / 256`).
    pub budget_units: u64,
    /// Calls refused before invoking the provider or rejected due to traps / invalid output.
    pub refused: u64,
    /// Total elapsed wall-clock time spent inside [`ExternalProvider::call`], in nanoseconds.
    pub elapsed_ns: u64,
}

/// Approved immutable spec kept on a module slot so `engine.native.load()` can re-prepare after unload.
pub(crate) struct ApprovedNativeSpec {
    pub factory: Arc<dyn ExternalProviderFactory>,
    pub mod_id: String,
    pub mod_version: String,
    pub package_hash: [u8; 32],
    pub target: String,
    pub approved_library_hash: [u8; 32],
    pub platform: NativePlatform,
    pub descriptor: Arc<NativeDescriptor>,
    /// `Some(dir)` for external libraries; `None` for embedded libraries (bytes stay in `PackageInfo.retained`).
    pub source_dir: Option<PathBuf>,
}

/// Prepared provider bundle before it is committed to a `ModuleSlot`.
pub(crate) struct PreparedExternal {
    pub spec: ApprovedNativeSpec,
    pub provider: Box<dyn ExternalProvider>,
    pub fn_map: Vec<(String, u32)>,
}

impl PreparedExternal {
    pub(crate) fn into_slot(self) -> ExternalSlot {
        ExternalSlot { spec: self.spec, provider: Some(self.provider), stats: ProviderStats::default(), fn_map: self.fn_map }
    }
}

/// Runtime external-provider state owned by a loaded `ModuleSlot`.
pub(crate) struct ExternalSlot {
    pub spec: ApprovedNativeSpec,
    /// `None` after `engine.native.unload()`; dropping frees the mod's native state.
    pub provider: Option<Box<dyn ExternalProvider>>,
    pub stats: ProviderStats,
    /// Sorted `(function_name, descriptor_functions_index)` lookup table.
    pub fn_map: Vec<(String, u32)>,
}

/// Normalizes `Path::parent()` output so an empty relative parent (`""`) becomes `"."`.
pub(crate) fn normalize_package_dir(dir: Option<&Path>) -> Option<PathBuf> {
    dir.map(|p| if p.as_os_str().is_empty() { PathBuf::from(".") } else { p.to_path_buf() })
}

fn hex32(bytes: &[u8; 32]) -> String {
    blake3::Hash::from_bytes(*bytes).to_hex().to_string()
}

fn deny(mod_id: &str, err: ProviderError) -> ModError {
    ModError::Denied { id: mod_id.to_string(), reason: err.to_string() }
}

/// Compares a runtime descriptor against the approved package descriptor's full semantic interface.
///
/// Validates the runtime schema (recomputing layout and signature hashes) and checks ABI version,
/// mod id, version, flags, every struct layout (size, align, fields, offsets, types, counts,
/// `layout_hash`), and every function (`id`, `name`, `flags`, param/result names and full
/// `ApiType`, `signature_hash`). Documentation strings are excluded as non-semantic.
pub(crate) fn compare_descriptors(approved: &NativeDescriptor, runtime: &NativeDescriptor) -> Result<(), ProviderError> {
    validate_schema(runtime).map_err(|e| ProviderError::DescriptorMismatch(format!("invalid runtime descriptor: {e}")))?;
    if runtime.abi != approved.abi {
        return Err(ProviderError::DescriptorMismatch(format!("ABI version mismatch: approved {}, runtime {}", approved.abi, runtime.abi)));
    }
    if runtime.id != approved.id {
        return Err(ProviderError::DescriptorMismatch(format!("mod id mismatch: approved `{}`, runtime `{}`", approved.id, runtime.id)));
    }
    if runtime.version != approved.version {
        return Err(ProviderError::DescriptorMismatch(format!(
            "mod version mismatch: approved `{}`, runtime `{}`",
            approved.version, runtime.version
        )));
    }
    if runtime.flags != approved.flags {
        return Err(ProviderError::DescriptorMismatch(format!(
            "module flags mismatch: approved {}, runtime {}",
            approved.flags, runtime.flags
        )));
    }
    if runtime.layouts.len() != approved.layouts.len() {
        return Err(ProviderError::DescriptorMismatch(format!(
            "struct layout count mismatch: approved {}, runtime {}",
            approved.layouts.len(),
            runtime.layouts.len()
        )));
    }
    let rt_layouts: BTreeMap<&str, &LayoutDesc> = runtime.layouts.iter().map(|l| (l.name.as_str(), l)).collect();
    for a in &approved.layouts {
        let Some(r) = rt_layouts.get(a.name.as_str()) else {
            return Err(ProviderError::DescriptorMismatch(format!("missing struct layout `{}` in runtime descriptor", a.name)));
        };
        if a.size != r.size || a.align != r.align || a.layout_hash != r.layout_hash || a.fields.len() != r.fields.len() {
            return Err(ProviderError::DescriptorMismatch(format!(
                "struct layout `{}` mismatch: approved (size {}, align {}, hash {:016x}), runtime (size {}, align {}, hash {:016x})",
                a.name, a.size, a.align, a.layout_hash, r.size, r.align, r.layout_hash
            )));
        }
        let mut af: Vec<_> = a.fields.iter().collect();
        af.sort_by_key(|f| (f.offset, f.name.as_str()));
        let mut rf: Vec<_> = r.fields.iter().collect();
        rf.sort_by_key(|f| (f.offset, f.name.as_str()));
        for (x, y) in af.into_iter().zip(rf) {
            if x != y {
                return Err(ProviderError::DescriptorMismatch(format!(
                    "struct `{}` field mismatch: approved ({}: {}[{}] @{}), runtime ({}: {}[{}] @{})",
                    a.name, x.name, x.ty, x.count, x.offset, y.name, y.ty, y.count, y.offset
                )));
            }
        }
    }
    if runtime.functions.len() != approved.functions.len() {
        return Err(ProviderError::DescriptorMismatch(format!(
            "function count mismatch: approved {}, runtime {}",
            approved.functions.len(),
            runtime.functions.len()
        )));
    }
    let rt_funcs: BTreeMap<u32, &FunctionDesc> = runtime.functions.iter().map(|f| (f.id, f)).collect();
    for a in &approved.functions {
        let Some(r) = rt_funcs.get(&a.id) else {
            return Err(ProviderError::DescriptorMismatch(format!("missing function id {} (`{}`) in runtime descriptor", a.id, a.name)));
        };
        if a.name != r.name || a.flags != r.flags || a.signature_hash != r.signature_hash || a.params != r.params || a.results != r.results
        {
            return Err(ProviderError::DescriptorMismatch(format!(
                "function `{}` (id {}) signature mismatch: approved hash {:016x}, runtime `{}` hash {:016x}",
                a.name, a.id, a.signature_hash, r.name, r.signature_hash
            )));
        }
    }
    Ok(())
}

/// Checks full typed interface compatibility for one imported function of a dependent module
/// during reload (catches lowered-slot-aliasing changes such as `i32` <-> `bool`, `i64` <->
/// `entity`, `str` <-> `bytes`, or `&A` <-> `&B` and changed struct layouts).
pub(crate) fn check_dependent_provide_compat(
    old_if: Option<&Interface>,
    new_if: Option<&Interface>,
    provider_name: &str,
    dep_name: &str,
    fn_name: &str,
) -> Option<String> {
    let old_if = old_if?;
    let new_if = new_if?;
    let old_p = old_if.provide(fn_name)?;
    let new_p = new_if.provide(fn_name)?;
    let params_ok = old_p.params.len() == new_p.params.len() && old_p.params.iter().zip(&new_p.params).all(|(a, b)| a.ty == b.ty);
    let results_ok = old_p.results.len() == new_p.results.len() && old_p.results.iter().zip(&new_p.results).all(|(a, b)| a.ty == b.ty);
    if !params_ok || !results_ok {
        return Some(format!("`{dep_name}` imports `{provider_name}.{fn_name}` with a different typed signature than the new version"));
    }
    for param in old_p.params.iter().chain(&old_p.results) {
        if let VmApiType::Struct(sname) = &param.ty {
            match (old_if.struct_desc(sname), new_if.struct_desc(sname)) {
                (Some(os), Some(ns)) if same_layout(os, ns) => {}
                _ => {
                    return Some(format!(
                        "`{dep_name}` imports `{provider_name}.{fn_name}` using struct `{sname}`, whose layout the new version changes or removes"
                    ));
                }
            }
        }
    }
    None
}

/// Builds the sorted `(name, descriptor_functions_index)` table for fast dispatch.
fn build_fn_map(desc: &NativeDescriptor) -> Vec<(String, u32)> {
    let mut map: Vec<(String, u32)> = desc.functions.iter().enumerate().map(|(i, f)| (f.name.clone(), i as u32)).collect();
    map.sort_by(|a, b| a.0.cmp(&b.0));
    map
}

/// Prepares and fully verifies an external provider from an approved format 3 package without
/// mutating the registry or module table.
pub(crate) fn prepare_provider(
    factory: &Arc<dyn ExternalProviderFactory>,
    manifest: &Manifest,
    package_hash: [u8; 32],
    native_pkg: &NativePackage,
    consent: &BoundConsent,
    package_dir: Option<&Path>,
) -> Result<PreparedExternal, ModError> {
    let mod_id = manifest.id.as_str();
    if consent.native_mode != NativeMode::InProcess {
        return Err(deny(mod_id, ProviderError::InvalidRequest("consent native mode is not `in_process`".into())));
    }
    let target = consent
        .native_target
        .as_deref()
        .ok_or_else(|| deny(mod_id, ProviderError::InvalidRequest("approval is missing native target".into())))?;
    let approved_library_hash = consent
        .native_library_hash
        .ok_or_else(|| deny(mod_id, ProviderError::InvalidRequest("approval is missing native library hash".into())))?;
    let nat_manifest = manifest
        .native
        .as_ref()
        .ok_or_else(|| deny(mod_id, ProviderError::InvalidRequest("manifest is missing native metadata".into())))?;
    let platform = nat_manifest
        .platform(target)
        .ok_or_else(|| deny(mod_id, ProviderError::InvalidRequest(format!("manifest declares no platform `{target}`"))))?;
    if platform.hash_algorithm != HashAlgorithm::Blake3 {
        return Err(deny(
            mod_id,
            ProviderError::InvalidRequest(format!("unsupported hash algorithm `{}`", platform.hash_algorithm.as_str())),
        ));
    }
    let expected_hex = hex32(&approved_library_hash);
    if platform.hash != expected_hex {
        return Err(deny(
            mod_id,
            ProviderError::InvalidRequest(format!(
                "library hash mismatch for target `{target}`: approved {expected_hex}, manifest {}",
                platform.hash
            )),
        ));
    }
    let (source, source_dir) = match &platform.library {
        LibraryLocation::Embedded { path } => {
            let bytes = native_pkg
                .embedded_bytes(path)
                .ok_or_else(|| deny(mod_id, ProviderError::InvalidRequest(format!("missing embedded native library `{path}`"))))?;
            let found_hex = blake3_hex(bytes);
            if found_hex != expected_hex {
                return Err(deny(
                    mod_id,
                    ProviderError::InvalidRequest(format!(
                        "embedded library `{path}` hash mismatch: approved {expected_hex}, found {found_hex}"
                    )),
                ));
            }
            (ApprovedLibrarySource::Embedded(bytes), None)
        }
        LibraryLocation::External { file } => {
            let Some(dir) = package_dir else {
                return Err(deny(
                    mod_id,
                    ProviderError::MissingLocation(format!(
                        "mod `{mod_id}` ({target}) references external native library `{file}`, but the package was loaded from plain bytes with no folder to look beside"
                    )),
                ));
            };
            (ApprovedLibrarySource::ExternalDir(dir), Some(dir.to_path_buf()))
        }
    };
    let version_str = manifest.version.to_string();
    let req = ApprovedProviderRequest {
        mod_id,
        mod_version: &version_str,
        package_hash,
        target,
        approved_library_hash,
        platform,
        descriptor: &native_pkg.descriptor,
        source,
    };
    let provider = factory.prepare(&req).map_err(|e| deny(mod_id, e))?;
    if let Err(e) = compare_descriptors(&native_pkg.descriptor, provider.descriptor()) {
        drop(provider);
        return Err(deny(mod_id, e));
    }
    let fn_map = build_fn_map(&native_pkg.descriptor);
    let spec = ApprovedNativeSpec {
        factory: Arc::clone(factory),
        mod_id: manifest.id.clone(),
        mod_version: version_str,
        package_hash,
        target: target.to_string(),
        approved_library_hash,
        platform: platform.clone(),
        descriptor: Arc::new(native_pkg.descriptor.clone()),
        source_dir,
    };
    Ok(PreparedExternal { spec, provider, fn_map })
}

/// Re-prepares a provider from a slot's stored [`ApprovedNativeSpec`] (used by `engine.native.load`).
fn reprepare_from_spec(spec: &ApprovedNativeSpec, native_pkg: Option<&NativePackage>) -> Result<Box<dyn ExternalProvider>, ProviderError> {
    let source = match &spec.platform.library {
        LibraryLocation::Embedded { path } => {
            let pkg = native_pkg.ok_or_else(|| ProviderError::InvalidRequest("retained native package is missing".into()))?;
            let bytes = pkg
                .embedded_bytes(path)
                .ok_or_else(|| ProviderError::InvalidRequest(format!("missing embedded native library `{path}`")))?;
            let expected_hex = hex32(&spec.approved_library_hash);
            let found_hex = blake3_hex(bytes);
            if found_hex != expected_hex {
                return Err(ProviderError::InvalidRequest(format!(
                    "embedded library `{path}` hash mismatch: approved {expected_hex}, found {found_hex}"
                )));
            }
            ApprovedLibrarySource::Embedded(bytes)
        }
        LibraryLocation::External { file } => {
            let Some(dir) = spec.source_dir.as_deref() else {
                return Err(ProviderError::MissingLocation(format!(
                    "mod `{}` ({}) references external native library `{file}`, but no package folder is recorded",
                    spec.mod_id, spec.target
                )));
            };
            ApprovedLibrarySource::ExternalDir(dir)
        }
    };
    let req = ApprovedProviderRequest {
        mod_id: &spec.mod_id,
        mod_version: &spec.mod_version,
        package_hash: spec.package_hash,
        target: &spec.target,
        approved_library_hash: spec.approved_library_hash,
        platform: &spec.platform,
        descriptor: &spec.descriptor,
        source,
    };
    let provider = spec.factory.prepare(&req)?;
    if let Err(e) = compare_descriptors(&spec.descriptor, provider.descriptor()) {
        drop(provider);
        return Err(e);
    }
    Ok(provider)
}
