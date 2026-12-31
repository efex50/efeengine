//! Pure, bounded mod package inspection without running code or asking any policy (package D0).
//!
//! [`inspect_mod`] decodes and validates a `.efmod` archive under caller-supplied [`ReadLimits`],
//! hashes the exact package bytes with BLAKE3, and returns its manifest, observed imports and
//! events, provided functions, declared systems, parsed components, per-platform native library
//! metadata and exports, and deterministic warnings.
//!
//! Nothing here executes EFVM code, opens a dynamic library, installs assets, registers
//! providers, accesses the filesystem, or consults a game policy.

use std::collections::{BTreeMap, BTreeSet};

use efe_native_abi::AbiExports;
use efevm::api::json::Value;

use crate::components::{ModComponent, parse_components_raw};
use crate::error::PackageError;
use crate::limits::ReadLimits;
use crate::manifest::Manifest;
use crate::native::{HashAlgorithm, LibraryLocation, NativeManifest, NativePackage};
use crate::package::{Package, is_shader_ns};
use crate::systems::{SystemDecl, SystemKind};

/// Plain-language engine warning for native code execution.
pub const NATIVE_WARNING: &str =
    "This mod requests native code execution. If allowed in-process, it gets the same access to the computer as the game.";

/// Maximum number of ignored archive entries named directly in an inspection warning.
const MAX_NAMED_IGNORED: usize = 8;

/// One namespace observed in `module.efvm` imports or events (excluding the mod's own events).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportRequest {
    /// Imported or event-referenced namespace.
    pub namespace: String,
    /// Sorted, unique imported function names under `namespace`.
    pub functions: Vec<String>,
    /// Sorted, unique event names referenced under `namespace`.
    pub events: Vec<String>,
    /// Whether this namespace needs no manifest declaration or grant (`buke` or `engine.shader`).
    pub exempt: bool,
    /// Whether a declared dependency covers this namespace.
    pub covered_by_dependency: bool,
}

/// Summary of one function exported through a module's section-13 interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProvideSummary {
    /// Exported function name (without the mod id prefix).
    pub name: String,
    /// Documentation string attached to the provide.
    pub doc: String,
    /// Parameter `(name, type)` pairs in declaration order.
    pub params: Vec<(String, String)>,
    /// Result `(name, type)` pairs in declaration order.
    pub results: Vec<(String, String)>,
}

/// Summary of one exported native function declared for a platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeExportSummary {
    /// Canonical ABI v1 function id.
    pub id: u32,
    /// Exported function name.
    pub name: String,
    /// FNV-1a 64-bit signature hash (excluding docs).
    pub signature_hash: u64,
    /// Documentation string from the declarative descriptor.
    pub doc: String,
    /// Parameter `(name, type)` pairs in declaration order.
    pub params: Vec<(String, String)>,
    /// Result `(name, type)` pairs in declaration order.
    pub results: Vec<(String, String)>,
}

/// Inspection summary for one target platform of a format 3 package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativePlatformInspection {
    /// Target triple (for example `x86_64-unknown-linux-gnu`).
    pub target: String,
    /// Storage mode and location: embedded archive path or external plain filename.
    pub library: LibraryLocation,
    /// Hash algorithm used for [`Self::hash`].
    pub hash_algorithm: HashAlgorithm,
    /// Lowercase hex digest of the exact library bytes.
    pub hash: String,
    /// Exact byte size of the library file.
    pub size: u64,
    /// Declared ABI v1 entry-point export names.
    pub abi_exports: AbiExports,
    /// Exported native functions declared for this platform.
    pub exports: Vec<NativeExportSummary>,
}

/// Inspection summary of a format 3 package's native part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeInspection {
    /// Native ABI version (currently `1`).
    pub abi: u32,
    /// Whether the native library is required (`true`) or optional (`false`).
    pub required: bool,
    /// Whether `module.efvm` provides a runnable VM fallback (`true`) or a stub (`false`).
    pub has_fallback: bool,
    /// Lowercase BLAKE3 hex digest of `native/descriptor.json`.
    pub descriptor_hash: String,
    /// Per-platform library locations, sizes, hashes, and exports (in manifest order).
    pub platforms: Vec<NativePlatformInspection>,
}

impl NativeInspection {
    /// Returns the platform entry matching `target` exactly, if present.
    pub fn platform(&self, target: &str) -> Option<&NativePlatformInspection> {
        self.platforms.iter().find(|p| p.target == target)
    }
}

/// Category of a non-fatal finding emitted by [`inspect_mod`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WarningKind {
    /// The package requests native code execution.
    NativeCode,
    /// One or more platforms reference an external library beside the `.efmod`.
    ExternalNativeLibrary,
    /// Native code is marked optional with no runnable EFVM fallback.
    NativeMissingFallback,
    /// The package requests `shader.loops`, which can stall the GPU.
    ShaderLoops,
    /// A requested namespace is not used by any import or event in `module.efvm`.
    UnusedRequestedNamespace,
    /// The archive contains entries ignored by the loader.
    IgnoredEntries,
    /// `meta.component` failed to parse (the engine will refuse the package on load).
    InvalidComponents,
}

/// One non-fatal warning produced by [`inspect_mod`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectionWarning {
    pub kind: WarningKind,
    pub message: String,
}

/// Pure inspection summary of a validated `.efmod` package.
#[derive(Clone, Debug, PartialEq)]
pub struct ModInspection {
    /// Validated `manifest.json`.
    pub manifest: Manifest,
    /// Exact 32-byte BLAKE3 digest of the `.efmod` bytes.
    pub package_hash: [u8; 32],
    /// Observed module import and event namespaces (excluding the mod's own event namespace), sorted by namespace.
    pub imports: Vec<ImportRequest>,
    /// Functions provided by the module's section-13 interface.
    pub provides: Vec<ProvideSummary>,
    /// Declared system exports (format 2 and format 3).
    pub systems: Vec<SystemDecl>,
    /// Validated component declarations from `meta.component` (empty if absent or invalid).
    pub components: Vec<ModComponent>,
    /// Native metadata and per-platform exports for format 3 packages; `None` for formats 1 and 2.
    pub native: Option<NativeInspection>,
    /// Deterministic non-fatal warnings about the package.
    pub warnings: Vec<InspectionWarning>,
}

impl ModInspection {
    /// Returns [`Self::package_hash`] as a 64-character lowercase hex string.
    pub fn package_hash_hex(&self) -> String {
        blake3::Hash::from_bytes(self.package_hash).to_hex().to_string()
    }

    /// Computes a canonical 32-byte BLAKE3 hash of the package's requested capabilities,
    /// declared interface, systems, components, dependencies, and native metadata.
    ///
    /// Bound into consent records alongside [`Self::package_hash`] so any expanded capability,
    /// interface, dependency requirement, or native metadata invalidates prior approval.
    pub fn request_hash(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(b"efe-mod-request-v1\0");

        let m = &self.manifest;
        hash_str(&mut h, &m.id);
        hash_str(&mut h, &m.version.to_string());
        h.update(&m.api_version.to_le_bytes());
        hash_opt_str(&mut h, m.game.as_deref());

        let mut deps: Vec<(&str, String)> = m.dependencies.iter().map(|d| (d.id.as_str(), d.req.to_string())).collect();
        deps.sort_unstable();
        hash_len(&mut h, deps.len());
        for (id, req) in deps {
            hash_str(&mut h, id);
            hash_str(&mut h, &req);
        }

        let mut req_ns: Vec<&str> = m.permissions.namespaces.iter().map(String::as_str).collect();
        req_ns.sort_unstable();
        hash_len(&mut h, req_ns.len());
        for ns in req_ns {
            hash_str(&mut h, ns);
        }
        hash_opt_u64(&mut h, m.permissions.budget);
        hash_opt_u64(&mut h, m.permissions.memory_pages.map(u64::from));
        let efemod_shader = m.permissions.shader;
        h.update(&[
            u8::from(efemod_shader.vertex),
            u8::from(efemod_shader.fragment),
            u8::from(efemod_shader.compute),
            u8::from(efemod_shader.loops),
            u8::from(efemod_shader.textures),
            u8::from(m.permissions.native),
        ]);

        match &m.meta {
            None => {
                h.update(&[0]);
            }
            Some(meta) => {
                h.update(&[1]);
                hash_json_canonical(&mut h, meta);
            }
        }

        hash_len(&mut h, self.systems.len());
        for s in &self.systems {
            hash_str(&mut h, &s.export);
            let kind = match s.kind {
                SystemKind::Frame => 0u8,
                SystemKind::Entity => 1u8,
            };
            let side = match s.side {
                crate::systems::Side::Server => 0u8,
                crate::systems::Side::Client => 1u8,
                crate::systems::Side::Hybrid => 2u8,
            };
            h.update(&[kind, side]);
        }

        let mut imports: Vec<&ImportRequest> = self.imports.iter().collect();
        imports.sort_unstable_by(|a, b| a.namespace.cmp(&b.namespace));
        hash_len(&mut h, imports.len());
        for imp in imports {
            hash_str(&mut h, &imp.namespace);
            h.update(&[u8::from(imp.exempt), u8::from(imp.covered_by_dependency)]);
            hash_len(&mut h, imp.functions.len());
            for f in &imp.functions {
                hash_str(&mut h, f);
            }
            hash_len(&mut h, imp.events.len());
            for e in &imp.events {
                hash_str(&mut h, e);
            }
        }

        let mut provides: Vec<&ProvideSummary> = self.provides.iter().collect();
        provides.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        hash_len(&mut h, provides.len());
        for p in provides {
            hash_str(&mut h, &p.name);
            hash_len(&mut h, p.params.len());
            for (pn, pt) in &p.params {
                hash_str(&mut h, pn);
                hash_str(&mut h, pt);
            }
            hash_len(&mut h, p.results.len());
            for (rn, rt) in &p.results {
                hash_str(&mut h, rn);
                hash_str(&mut h, rt);
            }
        }

        match &self.native {
            None => {
                h.update(&[0]);
            }
            Some(nat) => {
                h.update(&[1]);
                h.update(&nat.abi.to_le_bytes());
                h.update(&[u8::from(nat.required), u8::from(nat.has_fallback)]);
                hash_str(&mut h, &nat.descriptor_hash);
                let mut plats: Vec<&NativePlatformInspection> = nat.platforms.iter().collect();
                plats.sort_unstable_by(|a, b| a.target.cmp(&b.target));
                hash_len(&mut h, plats.len());
                for p in plats {
                    hash_str(&mut h, &p.target);
                    match &p.library {
                        LibraryLocation::Embedded { path } => {
                            h.update(&[0]);
                            hash_str(&mut h, path);
                        }
                        LibraryLocation::External { file } => {
                            h.update(&[1]);
                            hash_str(&mut h, file);
                        }
                    }
                    hash_str(&mut h, p.hash_algorithm.as_str());
                    hash_str(&mut h, &p.hash);
                    h.update(&p.size.to_le_bytes());
                    hash_str(&mut h, &p.abi_exports.describe);
                    hash_str(&mut h, &p.abi_exports.create);
                    hash_str(&mut h, &p.abi_exports.destroy);
                    hash_str(&mut h, &p.abi_exports.call);
                    hash_len(&mut h, p.exports.len());
                    for ex in &p.exports {
                        h.update(&ex.id.to_le_bytes());
                        hash_str(&mut h, &ex.name);
                        h.update(&ex.signature_hash.to_le_bytes());
                    }
                }
            }
        }

        *h.finalize().as_bytes()
    }
}

/// Purely inspects `.efmod` `bytes` under `limits` without executing code, opening any dynamic
/// library, installing assets, or asking a policy.
///
/// Enforces `limits.clamped()` before hashing the raw bytes so oversized input is rejected
/// immediately.
pub fn inspect_mod(bytes: &[u8], limits: &ReadLimits) -> Result<ModInspection, PackageError> {
    let pkg = Package::read(bytes, limits)?;
    let package_hash = *blake3::hash(bytes).as_bytes();
    Ok(inspect_package(&pkg, package_hash))
}

/// Builds a [`ModInspection`] from an already-validated [`Package`] and the BLAKE3 digest of its
/// exact `.efmod` bytes.
pub fn inspect_package(pkg: &Package, package_hash: [u8; 32]) -> ModInspection {
    let manifest = pkg.manifest.clone();
    let data = pkg.module.data();

    let mut by_ns: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    for imp in &data.imports {
        let entry = by_ns.entry(imp.namespace.clone()).or_default();
        entry.0.insert(imp.name.clone());
    }
    for ev in &data.events {
        if ev.namespace != manifest.id {
            let entry = by_ns.entry(ev.namespace.clone()).or_default();
            entry.1.insert(ev.name.clone());
        }
    }

    let imports: Vec<ImportRequest> = by_ns
        .into_iter()
        .map(|(namespace, (funcs, events))| {
            let exempt = namespace == "buke" || is_shader_ns(&namespace);
            let covered_by_dependency = manifest.dependencies.iter().any(|d| covers(&d.id, &namespace));
            ImportRequest {
                namespace,
                functions: funcs.into_iter().collect(),
                events: events.into_iter().collect(),
                exempt,
                covered_by_dependency,
            }
        })
        .collect();

    let provides: Vec<ProvideSummary> = match &data.interface {
        Some(iface) => iface
            .provides
            .iter()
            .map(|p| ProvideSummary {
                name: p.name.clone(),
                doc: p.doc.clone(),
                params: p.params.iter().map(|pa| (pa.name.clone(), pa.ty.to_string())).collect(),
                results: p.results.iter().map(|re| (re.name.clone(), re.ty.to_string())).collect(),
            })
            .collect(),
        None => Vec::new(),
    };

    let mut warnings: Vec<InspectionWarning> = Vec::new();
    let components = match parse_components_raw(&manifest.id, manifest.meta.as_ref()) {
        Ok(list) => list,
        Err(e) => {
            let label = if e.component.is_empty() { "meta.component".to_string() } else { format!("meta.component `{}`", e.component) };
            warnings.push(InspectionWarning { kind: WarningKind::InvalidComponents, message: format!("{label}: {}", e.reason) });
            Vec::new()
        }
    };

    let native = match (&manifest.native, &pkg.native) {
        (Some(nm), Some(np)) => Some(build_native_inspection(nm, np)),
        (Some(_) | None, None) | (None, Some(_)) => None,
    };

    if manifest.permissions.native || native.is_some() || manifest.format_version() == 3 {
        warnings.push(InspectionWarning { kind: WarningKind::NativeCode, message: NATIVE_WARNING.to_string() });
    }
    if let Some(nat) = &native {
        for p in &nat.platforms {
            if let LibraryLocation::External { file } = &p.library {
                warnings.push(InspectionWarning {
                    kind: WarningKind::ExternalNativeLibrary,
                    message: format!("platform `{}` loads external library `{file}` from beside the .efmod", p.target),
                });
            }
        }
        if !nat.required && !nat.has_fallback {
            warnings.push(InspectionWarning {
                kind: WarningKind::NativeMissingFallback,
                message: "native library is marked optional, but the package declares no runnable EFVM fallback".to_string(),
            });
        }
    }
    if manifest.permissions.shader.loops {
        warnings.push(InspectionWarning {
            kind: WarningKind::ShaderLoops,
            message: "requests shader.loops; a long or endless GPU loop can freeze or crash the graphics driver".to_string(),
        });
    }
    let mut unused: Vec<&str> = Vec::new();
    for req_ns in &manifest.permissions.namespaces {
        if req_ns == "buke" || is_shader_ns(req_ns) {
            continue;
        }
        if !imports.iter().any(|imp| covers(req_ns, &imp.namespace)) {
            unused.push(req_ns.as_str());
        }
    }
    unused.sort_unstable();
    unused.dedup();
    for req_ns in unused {
        warnings.push(InspectionWarning {
            kind: WarningKind::UnusedRequestedNamespace,
            message: format!("requests unused namespace `{req_ns}`"),
        });
    }
    if !pkg.ignored.is_empty() {
        let count = pkg.ignored.len();
        let shown: Vec<&str> = pkg.ignored.iter().take(MAX_NAMED_IGNORED).map(String::as_str).collect();
        let suffix =
            if count > MAX_NAMED_IGNORED { format!(" (and {} more)", count.saturating_sub(MAX_NAMED_IGNORED)) } else { String::new() };
        warnings.push(InspectionWarning {
            kind: WarningKind::IgnoredEntries,
            message: format!("archive contains {count} ignored entr{}: {}{suffix}", if count == 1 { "y" } else { "ies" }, shown.join(", ")),
        });
    }

    let systems = manifest.systems.clone();
    ModInspection { manifest, package_hash, imports, provides, systems, components, native, warnings }
}

fn build_native_inspection(nm: &NativeManifest, np: &NativePackage) -> NativeInspection {
    let mut platforms = Vec::with_capacity(nm.platforms.len());
    for mp in &nm.platforms {
        let dp = np.platform(&mp.target);
        let abi_exports = dp.map_or_else(AbiExports::default, |p| p.abi_exports.clone());
        let mut exports = Vec::new();
        if let Some(p) = dp {
            for ex in &p.exports {
                let fn_desc = np.descriptor.functions.iter().find(|f| f.id == ex.id);
                let (doc, params, results) = match fn_desc {
                    Some(f) => (
                        f.doc.clone(),
                        f.params.iter().map(|pa| (pa.name.clone(), pa.ty.to_string())).collect(),
                        f.results.iter().map(|re| (re.name.clone(), re.ty.to_string())).collect(),
                    ),
                    None => (String::new(), Vec::new(), Vec::new()),
                };
                exports.push(NativeExportSummary {
                    id: ex.id,
                    name: ex.name.clone(),
                    signature_hash: ex.signature_hash,
                    doc,
                    params,
                    results,
                });
            }
        }
        platforms.push(NativePlatformInspection {
            target: mp.target.clone(),
            library: mp.library.clone(),
            hash_algorithm: mp.hash_algorithm,
            hash: mp.hash.clone(),
            size: mp.size,
            abi_exports,
            exports,
        });
    }
    NativeInspection {
        abi: nm.abi,
        required: nm.required,
        has_fallback: nm.has_fallback,
        descriptor_hash: nm.descriptor_hash.clone(),
        platforms,
    }
}

fn covers(prefix: &str, ns: &str) -> bool {
    ns == prefix || ns.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('.'))
}

fn hash_len(h: &mut blake3::Hasher, n: usize) {
    let v = u64::try_from(n).unwrap_or(u64::MAX);
    h.update(&v.to_le_bytes());
}

fn hash_bytes(h: &mut blake3::Hasher, bytes: &[u8]) {
    hash_len(h, bytes.len());
    h.update(bytes);
}

fn hash_str(h: &mut blake3::Hasher, s: &str) {
    hash_bytes(h, s.as_bytes());
}

fn hash_opt_str(h: &mut blake3::Hasher, s: Option<&str>) {
    match s {
        None => {
            h.update(&[0]);
        }
        Some(v) => {
            h.update(&[1]);
            hash_str(h, v);
        }
    }
}

fn hash_opt_u64(h: &mut blake3::Hasher, v: Option<u64>) {
    match v {
        None => {
            h.update(&[0]);
        }
        Some(n) => {
            h.update(&[1]);
            h.update(&n.to_le_bytes());
        }
    }
}

fn hash_json_canonical(h: &mut blake3::Hasher, v: &Value) {
    match v {
        Value::Null => {
            h.update(&[0]);
        }
        Value::Bool(b) => {
            h.update(&[1, u8::from(*b)]);
        }
        Value::Num(n) => {
            h.update(&[2]);
            hash_str(h, n);
        }
        Value::Str(s) => {
            h.update(&[3]);
            hash_str(h, s);
        }
        Value::Arr(items) => {
            h.update(&[4]);
            hash_len(h, items.len());
            for item in items {
                hash_json_canonical(h, item);
            }
        }
        Value::Obj(entries) => {
            h.update(&[5]);
            let mut sorted: Vec<(&str, &Value)> = entries.iter().map(|(k, val)| (k.as_str(), val)).collect();
            sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));
            hash_len(h, sorted.len());
            for (k, val) in sorted {
                hash_str(h, k);
                hash_json_canonical(h, val);
            }
        }
    }
}
