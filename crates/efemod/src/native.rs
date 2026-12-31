//! Native mod metadata, validation, and package payload for format version 3 (package D2).
//!
//! Format 3 packages always store the declarative symbol table at `native/descriptor.json`
//! (validated without loading or executing any dynamic library) and record each platform's
//! library entry in `manifest.json`. Per platform, the library is either:
//!
//! - **Embedded** inside the `.efmod` at `native/<target>/<plain-filename>`, or
//! - **External**, stored beside the `.efmod` under a plain filename (`.dll`, `.so`, or
//!   `.dylib`) of which the package holds only the filename, byte size, and content hash.
//!
//! External libraries are checked with [`verify_external_library`] against the exact bytes read
//! by the later loader.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

pub use efe_native_abi;
use efe_native_abi::json::quote;
use efe_native_abi::types::{ApiType as NativeApiType, LayoutDesc, Prim as NativePrim};
pub use efe_native_abi::{
    ABI_VERSION, AbiExports, DescriptorError, HashAlgorithm, LibraryLocation, MAX_PLATFORMS, NativeDescriptor, PlatformEntry,
    PlatformExport,
};
use efevm::api::json::Value;

use crate::error::PackageError;

/// Archive path of the declarative symbol table in a format 3 `.efmod`.
pub const NATIVE_DESCRIPTOR_ENTRY: &str = "native/descriptor.json";
/// Archive path prefix reserved for native metadata and embedded libraries in format 3.
pub const NATIVE_ENTRY_PREFIX: &str = "native/";
/// Maximum byte size of `native/descriptor.json` (256 KiB).
pub const MAX_NATIVE_DESCRIPTOR_BYTES: u64 = crate::limits::MAX_NATIVE_DESCRIPTOR_BYTES;
/// Maximum byte size of one native library file (32 MiB, matching `ReadLimits::HARD.asset_size`).
pub const MAX_NATIVE_LIB_BYTES: u64 = 32 * 1024 * 1024;
/// Allowed file extensions for native libraries (matched ignoring ASCII case).
pub const ALLOWED_NATIVE_EXTENSIONS: &[&str] = &[".dll", ".so", ".dylib"];

const _: () = assert!(efe_native_abi::MAX_DESCRIPTOR_JSON_BYTES == 262_144);
const _: () = assert!(MAX_NATIVE_DESCRIPTOR_BYTES == 262_144);

/// One platform entry recorded under `"native.platforms"` in a format 3 `manifest.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativePlatform {
    /// Target triple (for example `x86_64-unknown-linux-gnu`).
    pub target: String,
    /// Embedded archive path (`native/<target>/<file>`) or external plain filename beside `.efmod`.
    pub library: LibraryLocation,
    /// Content-hash algorithm used for [`Self::hash`].
    pub hash_algorithm: HashAlgorithm,
    /// Lowercase hex digest of the exact library bytes.
    pub hash: String,
    /// Exact byte size of the library file (`1..=MAX_NATIVE_LIB_BYTES`).
    pub size: u64,
}

/// Native metadata (`"native"`) in a format 3 `manifest.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeManifest {
    /// Native ABI version (currently [`ABI_VERSION`]).
    pub abi: u32,
    /// Whether the native library is required (`true`) or optional (`false`).
    pub required: bool,
    /// Whether `module.efvm` provides a runnable VM fallback (`true`) or a stub (`false`).
    pub has_fallback: bool,
    /// Lowercase BLAKE3 hex digest (64 chars) of `native/descriptor.json`.
    pub descriptor_hash: String,
    /// Platform entries (at least 1, at most [`MAX_PLATFORMS`]).
    pub platforms: Vec<NativePlatform>,
}

impl NativeManifest {
    /// Returns the entry for `target` (exact match), if present.
    pub fn platform(&self, target: &str) -> Option<&NativePlatform> {
        self.platforms.iter().find(|p| p.target == target)
    }
}

/// Validated native payload carried by a read format 3 [`crate::Package`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativePackage {
    /// Parsed and validated declarative symbol table (`native/descriptor.json`).
    pub descriptor: NativeDescriptor,
    /// Raw bytes of `native/descriptor.json` as stored in the archive.
    pub descriptor_bytes: Vec<u8>,
    /// Raw bytes of embedded libraries keyed by archive path (`native/<target>/<file>`).
    /// External libraries are not stored inside the `.efmod`.
    pub embedded: BTreeMap<String, Vec<u8>>,
}

impl NativePackage {
    /// Returns the descriptor's platform entry for `target`, if present.
    pub fn platform(&self, target: &str) -> Option<&PlatformEntry> {
        self.descriptor.platforms.iter().find(|p| p.target == target)
    }

    /// Returns the raw bytes of an embedded library by archive path, if present.
    pub fn embedded_bytes(&self, path: &str) -> Option<&[u8]> {
        self.embedded.get(path).map(Vec::as_slice)
    }
}

/// Why raw bytes for an external native library failed verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalLibraryError {
    /// The manifest entry describes an embedded library, not an external file.
    NotExternal { target: String, path: String },
    /// The external filename violates plain-filename safety rules.
    BadFileName { file: String, reason: String },
    /// The library bytes are empty, exceed [`MAX_NATIVE_LIB_BYTES`], or do not match the declared size.
    BadSize { file: String, expected: u64, found: u64 },
    /// The library's content hash does not match the manifest entry.
    HashMismatch { file: String, algorithm: HashAlgorithm, expected: String, found: String },
}

impl fmt::Display for ExternalLibraryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExternalLibraryError::NotExternal { target, path } => {
                write!(f, "native platform `{target}` is embedded at `{path}`, not external")
            }
            ExternalLibraryError::BadFileName { file, reason } => {
                write!(f, "bad external native library filename `{file}`: {reason}")
            }
            ExternalLibraryError::BadSize { file, expected, found } => {
                write!(f, "native library `{file}` size mismatch: expected {expected} bytes, found {found} bytes")
            }
            ExternalLibraryError::HashMismatch { file, algorithm, expected, found } => {
                write!(f, "native library `{file}` hash mismatch ({}): expected {expected}, found {found}", algorithm.as_str())
            }
        }
    }
}

impl std::error::Error for ExternalLibraryError {}

/// Computes the lowercase 64-character BLAKE3 hex digest of `bytes`.
pub fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn manifest_err<T>(msg: impl Into<String>) -> Result<T, PackageError> {
    Err(PackageError::Manifest(msg.into()))
}

fn show(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i >= 40 {
            out.push_str("...");
            break;
        }
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    format!("`{out}`")
}

fn is_reserved_windows_stem(file: &str) -> bool {
    let stem = file.split('.').next().unwrap_or(file).trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates a plain native library filename (`.dll`, `.so`, or `.dylib`).
///
/// Rejects paths, parent/current segments, drives, Windows-forbidden characters, control and
/// bidi characters, trailing dots/spaces, reserved Windows device names (including `CONIN$`,
/// `CONOUT$`, and whitespace-padded stems like `CON .dll`), and unsupported extensions.
pub fn validate_library_filename(file: &str) -> Result<(), String> {
    efe_native_abi::validate_external_file(file).map_err(|e| e.to_string())?;
    if is_reserved_windows_stem(file) {
        return Err(format!("`{file}` uses a reserved Windows device name"));
    }
    let lower = file.to_ascii_lowercase();
    let Some(ext) = ALLOWED_NATIVE_EXTENSIONS.iter().copied().find(|e| lower.ends_with(e)) else {
        return Err(format!("`{file}` must end with one of {}", ALLOWED_NATIVE_EXTENSIONS.join(", ")));
    };
    if file.len() <= ext.len() {
        return Err(format!("`{file}` must have a filename before `{ext}`"));
    }
    Ok(())
}

/// Validates an embedded archive path (`native/<target>/<plain-library-filename>`).
pub fn validate_embedded_library_path(target: &str, path: &str) -> Result<(), String> {
    efe_native_abi::validate_embedded_path(target, path).map_err(|e| e.to_string())?;
    let prefix = format!("{NATIVE_ENTRY_PREFIX}{target}/");
    let Some(filename) = path.strip_prefix(&prefix) else {
        return Err(format!("embedded library path `{path}` must start with `{prefix}`"));
    };
    validate_library_filename(filename).map_err(|reason| format!("embedded library path `{path}`: {reason}"))
}

fn verify_bytes(
    name: &str,
    algorithm: HashAlgorithm,
    expected_hash: &str,
    expected_size: u64,
    bytes: &[u8],
) -> Result<(), ExternalLibraryError> {
    let found_size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if found_size == 0 || found_size > MAX_NATIVE_LIB_BYTES {
        return Err(ExternalLibraryError::BadSize { file: name.to_string(), expected: expected_size, found: found_size });
    }
    let found_hash = match algorithm {
        HashAlgorithm::Blake3 => blake3_hex(bytes),
    };
    if found_hash != expected_hash {
        return Err(ExternalLibraryError::HashMismatch {
            file: name.to_string(),
            algorithm,
            expected: expected_hash.to_string(),
            found: found_hash,
        });
    }
    if found_size != expected_size {
        return Err(ExternalLibraryError::BadSize { file: name.to_string(), expected: expected_size, found: found_size });
    }
    Ok(())
}

/// Purely verifies the bytes of an external native library against its manifest entry.
///
/// Never accesses the filesystem or loads the library. Call this on the private copy read from
/// beside the `.efmod` before loading it. On hash mismatch, the error names the filename and
/// both the expected and found hashes (even when the byte length also differs).
pub fn verify_external_library(entry: &NativePlatform, bytes: &[u8]) -> Result<(), ExternalLibraryError> {
    let file = match &entry.library {
        LibraryLocation::External { file } => file,
        LibraryLocation::Embedded { path } => {
            return Err(ExternalLibraryError::NotExternal { target: entry.target.clone(), path: path.clone() });
        }
    };
    if let Err(reason) = validate_library_filename(file) {
        return Err(ExternalLibraryError::BadFileName { file: file.clone(), reason });
    }
    verify_bytes(file, entry.hash_algorithm, &entry.hash, entry.size, bytes)
}

/// Validates manifest-level rules on [`NativeManifest`] (without reading the descriptor).
pub fn validate_native_manifest(native: &NativeManifest) -> Result<(), PackageError> {
    if native.abi != ABI_VERSION {
        return manifest_err(format!("native.abi: unsupported ABI version {} (expected {ABI_VERSION})", native.abi));
    }
    if !efe_native_abi::is_valid_blake3_hex(&native.descriptor_hash) {
        return manifest_err(format!(
            "native.descriptor_hash: {} must be 64 lowercase hex characters (blake3)",
            show(&native.descriptor_hash)
        ));
    }
    if native.platforms.is_empty() {
        return manifest_err("native.platforms: requires at least one platform entry");
    }
    if native.platforms.len() > MAX_PLATFORMS {
        return manifest_err(format!("native.platforms: {} entries (at most {MAX_PLATFORMS})", native.platforms.len()));
    }
    let mut seen_targets: HashSet<String> = HashSet::with_capacity(native.platforms.len());
    let mut seen_external: HashSet<String> = HashSet::new();
    let mut seen_embedded: HashSet<String> = HashSet::new();
    for (i, p) in native.platforms.iter().enumerate() {
        let ctx = format!("native.platforms[{i}]");
        efe_native_abi::validate_target(&p.target).map_err(|e| PackageError::Manifest(format!("{ctx}.target: {e}")))?;
        if !seen_targets.insert(p.target.to_ascii_lowercase()) {
            return manifest_err(format!("{ctx}.target: duplicate platform `{}` (ignoring ASCII case)", p.target));
        }
        match &p.library {
            LibraryLocation::Embedded { path } => {
                validate_embedded_library_path(&p.target, path).map_err(|e| PackageError::Manifest(format!("{ctx}.path: {e}")))?;
                if !seen_embedded.insert(path.to_ascii_lowercase()) {
                    return manifest_err(format!("{ctx}.path: duplicate embedded path `{path}` (ignoring ASCII case)"));
                }
            }
            LibraryLocation::External { file } => {
                validate_library_filename(file).map_err(|e| PackageError::Manifest(format!("{ctx}.file: {e}")))?;
                if !seen_external.insert(file.to_ascii_lowercase()) {
                    return manifest_err(format!("{ctx}.file: duplicate external filename `{file}` (ignoring ASCII case)"));
                }
            }
        }
        let valid_hash = match p.hash_algorithm {
            HashAlgorithm::Blake3 => efe_native_abi::is_valid_blake3_hex(&p.hash),
        };
        if !valid_hash {
            return manifest_err(format!(
                "{ctx}.hash: {} must be {} lowercase hex characters for {}",
                show(&p.hash),
                p.hash_algorithm.hex_len(),
                p.hash_algorithm.as_str()
            ));
        }
        if p.size == 0 {
            return manifest_err(format!("{ctx}.size: must be greater than 0"));
        }
        if p.size > MAX_NATIVE_LIB_BYTES {
            return Err(PackageError::TooLarge { what: format!("{ctx}.size"), size: p.size, limit: MAX_NATIVE_LIB_BYTES });
        }
    }
    Ok(())
}

/// Validates `native/descriptor.json` and all embedded library binaries against the manifest.
///
/// Rejects oversized or non-UTF-8 descriptors, descriptor hash mismatches, `id`/`version`/`abi`
/// mismatches against the manifest, platform table mismatches, missing or undeclared embedded
/// entries, size mismatches, and hash mismatches (naming the path and both hashes).
pub fn validate_native_descriptor(
    mod_id: &str,
    mod_version: &str,
    native: &NativeManifest,
    descriptor_bytes: &[u8],
    embedded: &BTreeMap<String, Vec<u8>>,
) -> Result<NativeDescriptor, PackageError> {
    validate_native_manifest(native)?;
    let desc_len = u64::try_from(descriptor_bytes.len()).unwrap_or(u64::MAX);
    if desc_len > MAX_NATIVE_DESCRIPTOR_BYTES {
        return Err(PackageError::TooLarge {
            what: NATIVE_DESCRIPTOR_ENTRY.to_string(),
            size: desc_len,
            limit: MAX_NATIVE_DESCRIPTOR_BYTES,
        });
    }
    let text = std::str::from_utf8(descriptor_bytes)
        .map_err(|_| PackageError::Manifest(format!("{NATIVE_DESCRIPTOR_ENTRY} is not valid UTF-8")))?;
    let desc = NativeDescriptor::from_json(text).map_err(|e| PackageError::Manifest(format!("{NATIVE_DESCRIPTOR_ENTRY}: {e}")))?;

    let found_desc_hash = blake3_hex(descriptor_bytes);
    if found_desc_hash != native.descriptor_hash {
        return manifest_err(format!(
            "native.descriptor_hash: mismatch for `{NATIVE_DESCRIPTOR_ENTRY}`: expected {}, found {found_desc_hash}",
            native.descriptor_hash
        ));
    }
    if desc.abi != native.abi {
        return manifest_err(format!("{NATIVE_DESCRIPTOR_ENTRY}: abi mismatch: descriptor has {}, manifest has {}", desc.abi, native.abi));
    }
    if desc.id != mod_id {
        return manifest_err(format!("{NATIVE_DESCRIPTOR_ENTRY}: id mismatch: descriptor has `{}`, manifest has `{mod_id}`", desc.id));
    }
    if desc.version != mod_version {
        return manifest_err(format!(
            "{NATIVE_DESCRIPTOR_ENTRY}: version mismatch: descriptor has `{}`, manifest has `{mod_version}`",
            desc.version
        ));
    }
    if desc.platforms.len() != native.platforms.len() {
        return manifest_err(format!(
            "{NATIVE_DESCRIPTOR_ENTRY}: platform count mismatch: descriptor has {}, manifest has {}",
            desc.platforms.len(),
            native.platforms.len()
        ));
    }

    let mut expected_embedded: HashSet<&str> = HashSet::new();
    for mp in &native.platforms {
        let Some(dp) = desc.platforms.iter().find(|d| d.target == mp.target) else {
            return manifest_err(format!("{NATIVE_DESCRIPTOR_ENTRY}: missing platform `{}` listed in manifest", mp.target));
        };
        if dp.library != mp.library {
            return manifest_err(format!("{NATIVE_DESCRIPTOR_ENTRY}: platform `{}` library location disagrees with manifest", mp.target));
        }
        if dp.hash_algorithm != mp.hash_algorithm {
            return manifest_err(format!("{NATIVE_DESCRIPTOR_ENTRY}: platform `{}` hash_algorithm disagrees with manifest", mp.target));
        }
        if dp.hash != mp.hash {
            return manifest_err(format!(
                "{NATIVE_DESCRIPTOR_ENTRY}: platform `{}` hash mismatch: descriptor has {}, manifest has {}",
                mp.target, dp.hash, mp.hash
            ));
        }
        if let Some(ds) = dp.size
            && ds != mp.size
        {
            return manifest_err(format!(
                "{NATIVE_DESCRIPTOR_ENTRY}: platform `{}` size mismatch: descriptor has {ds}, manifest has {}",
                mp.target, mp.size
            ));
        }
        if let LibraryLocation::Embedded { path } = &mp.library {
            expected_embedded.insert(path.as_str());
            let Some(data) = embedded.get(path.as_str()) else {
                return manifest_err(format!("missing embedded native library `{path}` for platform `{}`", mp.target));
            };
            verify_bytes(path, mp.hash_algorithm, &mp.hash, mp.size, data).map_err(|e| PackageError::Manifest(e.to_string()))?;
        }
    }

    for path in embedded.keys() {
        if !expected_embedded.contains(path.as_str()) {
            return manifest_err(format!("undeclared native entry `{path}` in format 3 package"));
        }
    }

    Ok(desc)
}

fn prim_matches(native: NativePrim, vm: efevm::api::Prim) -> bool {
    let expected = match vm {
        efevm::api::Prim::U8 => NativePrim::U8,
        efevm::api::Prim::I8 => NativePrim::I8,
        efevm::api::Prim::U16 => NativePrim::U16,
        efevm::api::Prim::I16 => NativePrim::I16,
        efevm::api::Prim::U32 => NativePrim::U32,
        efevm::api::Prim::I32 => NativePrim::I32,
        efevm::api::Prim::U64 => NativePrim::U64,
        efevm::api::Prim::I64 => NativePrim::I64,
        efevm::api::Prim::F32 => NativePrim::F32,
        efevm::api::Prim::F64 => NativePrim::F64,
        efevm::api::Prim::Bool => NativePrim::Bool,
        efevm::api::Prim::Entity => NativePrim::Entity,
    };
    native == expected
}

fn api_type_matches(native: &NativeApiType, vm: &efevm::api::ApiType) -> bool {
    match (native, vm) {
        (NativeApiType::I32, efevm::api::ApiType::I32)
        | (NativeApiType::I64, efevm::api::ApiType::I64)
        | (NativeApiType::F32, efevm::api::ApiType::F32)
        | (NativeApiType::F64, efevm::api::ApiType::F64)
        | (NativeApiType::Bool, efevm::api::ApiType::Bool)
        | (NativeApiType::Entity, efevm::api::ApiType::Entity)
        | (NativeApiType::Str, efevm::api::ApiType::Str)
        | (NativeApiType::Bytes, efevm::api::ApiType::Bytes) => true,
        (NativeApiType::Struct(a), efevm::api::ApiType::Struct(b)) => a == b,
        _ => false,
    }
}

/// Returns whether a native ABI [`LayoutDesc`] matches an EFVM [`efevm::api::StructDesc`] exactly
/// (size, alignment, field count, and per-field name, offset, array count, and primitive type).
pub fn native_layout_matches(lay: &LayoutDesc, sd: &efevm::api::StructDesc) -> bool {
    if lay.size != sd.size || lay.align != sd.align || lay.fields.len() != sd.fields.len() {
        return false;
    }
    let mut nf: Vec<_> = lay.fields.iter().collect();
    nf.sort_by_key(|f| (f.offset, f.name.as_str()));
    let mut vf: Vec<_> = sd.fields.iter().collect();
    vf.sort_by_key(|f| (f.offset, f.name.as_str()));
    nf.into_iter().zip(vf).all(|(a, b)| a.name == b.name && a.offset == b.offset && a.count == b.count && prim_matches(a.ty, b.ty))
}

fn params_match_exact(
    native: &[efe_native_abi::types::ParamDesc],
    vm: &[efevm::api::Param],
    kind: &str,
    fn_name: &str,
) -> Result<(), PackageError> {
    if native.len() != vm.len() {
        return manifest_err(format!(
            "{NATIVE_DESCRIPTOR_ENTRY}: fallback export `{fn_name}` {kind} count mismatch: descriptor has {}, module.efvm has {}",
            native.len(),
            vm.len()
        ));
    }
    for (idx, (np, vp)) in native.iter().zip(vm).enumerate() {
        if np.name != vp.name {
            return manifest_err(format!(
                "{NATIVE_DESCRIPTOR_ENTRY}: fallback export `{fn_name}` {kind}[{idx}] name mismatch: descriptor has `{}`, module.efvm has `{}`",
                np.name, vp.name
            ));
        }
        if !api_type_matches(&np.ty, &vp.ty) {
            return manifest_err(format!(
                "{NATIVE_DESCRIPTOR_ENTRY}: fallback export `{fn_name}` {kind} `{}` type mismatch: descriptor has `{}`, module.efvm has `{}`",
                np.name,
                np.ty,
                vp.ty.spelling()
            ));
        }
    }
    Ok(())
}

/// Checks that a fallback `module.efvm` matches `desc` **exactly**: same set of struct layouts
/// (size, alignment, field names, offsets, counts, types), same set of provided functions (names,
/// parameter names and types, result names and types), no missing or extra entries, and a scratch
/// region whenever any parameter is `str`, `bytes`, or a struct.
pub fn check_fallback_matches_descriptor(desc: &NativeDescriptor, module: &efevm::Module) -> Result<(), PackageError> {
    let Some(iface) = &module.data().interface else {
        if desc.layouts.is_empty() && desc.functions.is_empty() {
            return Ok(());
        }
        let expected: Vec<&str> = desc.functions.iter().map(|f| f.name.as_str()).collect();
        return manifest_err(format!(
            "{NATIVE_DESCRIPTOR_ENTRY}: fallback module.efvm is missing its section 13 interface (expected exports: [{}])",
            expected.join(", ")
        ));
    };

    for lay in &desc.layouts {
        let Some(sd) = iface.struct_desc(&lay.name) else {
            return manifest_err(format!("{NATIVE_DESCRIPTOR_ENTRY}: fallback module.efvm is missing struct layout `{}`", lay.name));
        };
        if !native_layout_matches(lay, sd) {
            return manifest_err(format!(
                "{NATIVE_DESCRIPTOR_ENTRY}: fallback struct layout `{}` does not match descriptor (descriptor: size {}, align {}, {} field(s); module.efvm: size {}, align {}, {} field(s))",
                lay.name,
                lay.size,
                lay.align,
                lay.fields.len(),
                sd.size,
                sd.align,
                sd.fields.len()
            ));
        }
    }
    for sd in &iface.structs {
        if !desc.layouts.iter().any(|l| l.name == sd.name) {
            return manifest_err(format!(
                "{NATIVE_DESCRIPTOR_ENTRY}: fallback module.efvm declares unexpected struct layout `{}` not in descriptor",
                sd.name
            ));
        }
    }

    for func in &desc.functions {
        let Some(p) = iface.provides.iter().find(|p| p.name == func.name) else {
            return manifest_err(format!("{NATIVE_DESCRIPTOR_ENTRY}: fallback module.efvm is missing export `{}`", func.name));
        };
        params_match_exact(&func.params, &p.params, "parameter", &func.name)?;
        params_match_exact(&func.results, &p.results, "result", &func.name)?;
    }
    for p in &iface.provides {
        if !desc.functions.iter().any(|f| f.name == p.name) {
            return manifest_err(format!(
                "{NATIVE_DESCRIPTOR_ENTRY}: fallback module.efvm exports unexpected function `{}` not in descriptor",
                p.name
            ));
        }
    }

    if iface.needs_scratch() && iface.scratch.is_none() {
        return manifest_err(format!(
            "{NATIVE_DESCRIPTOR_ENTRY}: fallback module.efvm needs a scratch region for str/bytes/struct parameters"
        ));
    }
    Ok(())
}

/// Checks that any section-13 structs or provides sharing a name with `desc` agree in layout
/// and typed signature. Unrelated script provides are permitted (Büke glue).
pub fn check_native_against_module(desc: &NativeDescriptor, module: &efevm::Module) -> Result<(), PackageError> {
    let Some(iface) = &module.data().interface else {
        return Ok(());
    };
    for lay in &desc.layouts {
        if let Some(sd) = iface.struct_desc(&lay.name)
            && !native_layout_matches(lay, sd)
        {
            return manifest_err(format!("{NATIVE_DESCRIPTOR_ENTRY}: struct layout `{}` does not match module.efvm interface", lay.name));
        }
    }
    for func in &desc.functions {
        if let Some(p) = iface.provides.iter().find(|p| p.name == func.name) {
            let params_ok =
                p.params.len() == func.params.len() && func.params.iter().zip(&p.params).all(|(np, vp)| api_type_matches(&np.ty, &vp.ty));
            let results_ok = p.results.len() == func.results.len()
                && func.results.iter().zip(&p.results).all(|(nr, vr)| api_type_matches(&nr.ty, &vr.ty));
            if !params_ok || !results_ok {
                return manifest_err(format!(
                    "{NATIVE_DESCRIPTOR_ENTRY}: export `{}` signature does not match module.efvm provide `{}`",
                    func.name, p.name
                ));
            }
        }
    }
    Ok(())
}

fn req_str(obj: &Value, path: &str, key: &str) -> Result<String, PackageError> {
    match obj.get(key) {
        None => manifest_err(format!("{path}.{key}: required")),
        Some(v) => match v.as_str() {
            Some(s) => Ok(s.to_string()),
            None => manifest_err(format!("{path}.{key}: must be a string")),
        },
    }
}

fn req_bool(obj: &Value, path: &str, key: &str) -> Result<bool, PackageError> {
    match obj.get(key) {
        None => manifest_err(format!("{path}.{key}: required")),
        Some(v) => match v.as_bool() {
            Some(b) => Ok(b),
            None => manifest_err(format!("{path}.{key}: must be a boolean")),
        },
    }
}

fn req_u64(obj: &Value, path: &str, key: &str) -> Result<u64, PackageError> {
    match obj.get(key) {
        None => manifest_err(format!("{path}.{key}: required")),
        Some(v) => match v.as_u64() {
            Some(n) => Ok(n),
            None => manifest_err(format!("{path}.{key}: must be an integer")),
        },
    }
}

/// Parses the strict `"native"` object of a format 3 `manifest.json`.
pub(crate) fn parse_native_manifest(v: &Value) -> Result<NativeManifest, PackageError> {
    let Some(entries) = v.entries() else {
        return manifest_err("native: must be an object");
    };
    for (k, _) in entries {
        if !matches!(k.as_str(), "abi" | "required" | "has_fallback" | "descriptor_hash" | "platforms") {
            return manifest_err(format!(
                "native: unknown key {} (expected abi, required, has_fallback, descriptor_hash, platforms)",
                show(k)
            ));
        }
    }
    let abi_raw = req_u64(v, "native", "abi")?;
    let abi = u32::try_from(abi_raw).map_err(|_| PackageError::Manifest(format!("native.abi: {abi_raw} is out of range")))?;
    let required = req_bool(v, "native", "required")?;
    let has_fallback = req_bool(v, "native", "has_fallback")?;
    let descriptor_hash = req_str(v, "native", "descriptor_hash")?;
    let Some(arr) = v.get("platforms").and_then(Value::as_array) else {
        return manifest_err("native.platforms: must be an array");
    };
    if arr.len() > MAX_PLATFORMS {
        return manifest_err(format!("native.platforms: {} entries (at most {MAX_PLATFORMS})", arr.len()));
    }
    let mut platforms = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let path = format!("native.platforms[{i}]");
        let Some(p_entries) = item.entries() else {
            return manifest_err(format!("{path}: must be an object"));
        };
        let mode = req_str(item, &path, "mode")?;
        let library = match mode.as_str() {
            "embedded" => {
                for (k, _) in p_entries {
                    if !matches!(k.as_str(), "target" | "mode" | "path" | "hash_algorithm" | "hash" | "size") {
                        return manifest_err(format!(
                            "{path}: unknown key {} for embedded platform (expected target, mode, path, hash_algorithm, hash, size)",
                            show(k)
                        ));
                    }
                }
                LibraryLocation::Embedded { path: req_str(item, &path, "path")? }
            }
            "external" => {
                for (k, _) in p_entries {
                    if !matches!(k.as_str(), "target" | "mode" | "file" | "hash_algorithm" | "hash" | "size") {
                        return manifest_err(format!(
                            "{path}: unknown key {} for external platform (expected target, mode, file, hash_algorithm, hash, size)",
                            show(k)
                        ));
                    }
                }
                LibraryLocation::External { file: req_str(item, &path, "file")? }
            }
            other => {
                return manifest_err(format!("{path}.mode: {} must be `embedded` or `external`", show(other)));
            }
        };
        let target = req_str(item, &path, "target")?;
        let alg_s = req_str(item, &path, "hash_algorithm")?;
        let hash_algorithm = HashAlgorithm::parse(&alg_s).map_err(|e| PackageError::Manifest(format!("{path}.hash_algorithm: {e}")))?;
        let hash = req_str(item, &path, "hash")?;
        let size = req_u64(item, &path, "size")?;
        platforms.push(NativePlatform { target, library, hash_algorithm, hash, size });
    }
    Ok(NativeManifest { abi, required, has_fallback, descriptor_hash, platforms })
}

/// Formats [`NativeManifest`] as canonical indented JSON for `manifest.json`.
pub(crate) fn format_native_manifest(native: &NativeManifest) -> String {
    let mut s = String::from("{\n");
    s.push_str(&format!("    \"abi\": {},\n", native.abi));
    s.push_str(&format!("    \"required\": {},\n", if native.required { "true" } else { "false" }));
    s.push_str(&format!("    \"has_fallback\": {},\n", if native.has_fallback { "true" } else { "false" }));
    s.push_str(&format!("    \"descriptor_hash\": {},\n", quote(&native.descriptor_hash)));
    s.push_str("    \"platforms\": [");
    if !native.platforms.is_empty() {
        s.push('\n');
        for (i, p) in native.platforms.iter().enumerate() {
            let loc = match &p.library {
                LibraryLocation::Embedded { path } => format!("\"mode\": \"embedded\", \"path\": {}", quote(path)),
                LibraryLocation::External { file } => format!("\"mode\": \"external\", \"file\": {}", quote(file)),
            };
            let comma = if i.saturating_add(1) < native.platforms.len() { "," } else { "" };
            s.push_str(&format!(
                "      {{ \"target\": {}, {loc}, \"hash_algorithm\": {}, \"hash\": {}, \"size\": {} }}{comma}\n",
                quote(&p.target),
                quote(p.hash_algorithm.as_str()),
                quote(&p.hash),
                p.size
            ));
        }
        s.push_str("    ");
    }
    s.push_str("]\n  }");
    s
}
