//! Validation rules for ABI v1 native descriptors, layouts, versions, targets, and library paths.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::model::{AbiExports, DescriptorError, HashAlgorithm, NativeDescriptor, invalid};
use crate::types::{ApiType, LayoutDesc, ParamDesc, compute_layout_hash, compute_signature_hash, is_ident};
use crate::{
    ABI_VERSION, EXPORT_CALL_V1, EXPORT_CREATE_V1, EXPORT_DESCRIBE_V1, EXPORT_DESTROY_V1, MAX_DOC_BYTES, MAX_FIELDS, MAX_FUNCTIONS,
    MAX_LAYOUT_BYTES, MAX_LAYOUTS, MAX_NAME_BYTES, MAX_PARAMS, MAX_PATH_BYTES, MAX_PLATFORMS, MAX_TARGET_BYTES, MAX_VERSION_BYTES,
    MODULE_FLAG_KNOWN_MASK,
};

pub fn format_hex_u64(v: u64) -> String {
    format!("{v:016x}")
}

/// Parses a 16-character lowercase hexadecimal `u64` hash.
pub(super) fn parse_hex_u64(s: &str, what: &str) -> Result<u64, DescriptorError> {
    if s.len() != 16 || !is_lower_hex(s) {
        return invalid(format!("{what}: expected 16 lowercase hex characters, found `{s}`"));
    }
    u64::from_str_radix(s, 16).map_err(|_| DescriptorError::Invalid(format!("{what}: invalid hex hash `{s}`")))
}

pub(super) fn is_lower_hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns `true` when `s` is a valid lowercase 64-hex-character BLAKE3 digest.
pub fn is_valid_blake3_hex(s: &str) -> bool {
    s.len() == HashAlgorithm::Blake3.hex_len() && is_lower_hex(s)
}

/// Validates a mod id (`[a-z][a-z0-9_]{0,63}`, excluding reserved engine namespaces).
pub fn validate_mod_id(id: &str) -> Result<(), DescriptorError> {
    let mut chars = id.chars();
    let ok = match chars.next() {
        Some(c) if c.is_ascii_lowercase() => id.len() <= 64 && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
        _ => false,
    };
    if !ok {
        return invalid(format!("mod id `{id}` must match [a-z][a-z0-9_]{{0,63}}"));
    }
    if matches!(id, "engine" | "std" | "efe") {
        return invalid(format!("mod id `{id}` is reserved"));
    }
    Ok(())
}

/// Validates a SemVer string (no build metadata, max 64 bytes, matching `efemod::Version`).
pub fn validate_semver(version: &str) -> Result<(), DescriptorError> {
    if version.is_empty() || version.len() > MAX_VERSION_BYTES {
        return invalid(format!("version `{version}` length must be in 1..={MAX_VERSION_BYTES}"));
    }
    if version.contains('+') {
        return invalid(format!("version `{version}` must not contain build metadata (`+`)"));
    }
    let (core_part, pre) = match version.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (version, None),
    };
    let mut parts = core_part.split('.');
    for label in ["major", "minor", "patch"] {
        let Some(num) = parts.next() else {
            return invalid(format!("version `{version}` is missing {label} number"));
        };
        if !is_canonical_u64(num) {
            return invalid(format!("version `{version}` has invalid {label} number `{num}`"));
        }
    }
    if parts.next().is_some() {
        return invalid(format!("version `{version}` has too many numeric components"));
    }
    if let Some(pre_str) = pre {
        if pre_str.is_empty() {
            return invalid(format!("version `{version}` has an empty pre-release suffix"));
        }
        for id in pre_str.split('.') {
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return invalid(format!("version `{version}` has invalid pre-release identifier `{id}`"));
            }
            if id.bytes().all(|b| b.is_ascii_digit()) && !is_canonical_u64(id) {
                return invalid(format!("version `{version}` has invalid numeric pre-release identifier `{id}`"));
            }
        }
    }
    Ok(())
}

fn is_canonical_u64(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if s.len() > 1 && s.starts_with('0') {
        return false;
    }
    s.parse::<u64>().is_ok()
}

/// Validates a target triple string (2 to 4 `-`-separated ASCII segments).
pub fn validate_target(target: &str) -> Result<(), DescriptorError> {
    if target.is_empty() || target.len() > MAX_TARGET_BYTES {
        return invalid(format!("target `{target}` length must be in 1..={MAX_TARGET_BYTES}"));
    }
    let segs: Vec<&str> = target.split('-').collect();
    if !(2..=4).contains(&segs.len()) {
        return invalid(format!("target `{target}` must have 2 to 4 `-`-separated segments"));
    }
    for s in segs {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return invalid(format!("target `{target}` contains an invalid segment `{s}`"));
        }
    }
    Ok(())
}

fn is_windows_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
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

/// Validates a plain file name used for external libraries beside the `.efmod`.
///
/// Rejects path separators, parent/current directory references, drive colons, control/bidi
/// characters, Windows-forbidden filename characters, leading/trailing spaces, trailing dots,
/// and Windows reserved device names.
pub fn validate_external_file(file: &str) -> Result<(), DescriptorError> {
    if file.is_empty() || file.len() > MAX_PATH_BYTES {
        return invalid(format!("external file name `{file}` length must be in 1..={MAX_PATH_BYTES}"));
    }
    if file == "." || file == ".." {
        return invalid(format!("external file name `{file}` is not a plain file name"));
    }
    if file.starts_with(' ') || file.ends_with(' ') || file.ends_with('.') {
        return invalid(format!("external file name `{file}` has leading/trailing space or trailing dot"));
    }
    for c in file.chars() {
        if matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*' | '\0')
            || c.is_control()
            || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            return invalid(format!("external file name `{file}` contains forbidden character {c:?}"));
        }
    }
    if is_windows_device_name(file) {
        return invalid(format!("external file name `{file}` uses a reserved Windows device name"));
    }
    Ok(())
}

/// Validates an embedded `.efmod` path (`native/<target>/<plain-filename>`).
pub fn validate_embedded_path(target: &str, path: &str) -> Result<(), DescriptorError> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return invalid(format!("embedded library path `{path}` length must be in 1..={MAX_PATH_BYTES}"));
    }
    let expected_prefix = format!("native/{target}/");
    let Some(filename) = path.strip_prefix(&expected_prefix) else {
        return invalid(format!("embedded library path `{path}` must start with `{expected_prefix}`"));
    };
    validate_external_file(filename)
        .map_err(|_| DescriptorError::Invalid(format!("embedded library path `{path}` must end with a plain file name")))
}

pub(super) fn validate_abi_exports(target: &str, ex: &AbiExports) -> Result<(), DescriptorError> {
    if ex.describe != EXPORT_DESCRIBE_V1 {
        return invalid(format!("platform `{target}`: describe export must be `{EXPORT_DESCRIBE_V1}`, found `{}`", ex.describe));
    }
    if ex.create != EXPORT_CREATE_V1 {
        return invalid(format!("platform `{target}`: create export must be `{EXPORT_CREATE_V1}`, found `{}`", ex.create));
    }
    if ex.destroy != EXPORT_DESTROY_V1 {
        return invalid(format!("platform `{target}`: destroy export must be `{EXPORT_DESTROY_V1}`, found `{}`", ex.destroy));
    }
    if ex.call != EXPORT_CALL_V1 {
        return invalid(format!("platform `{target}`: call export must be `{EXPORT_CALL_V1}`, found `{}`", ex.call));
    }
    Ok(())
}

/// Validates the schema portion of a [`NativeDescriptor`] (everything except `platforms`).
pub fn validate_schema(desc: &NativeDescriptor) -> Result<(), DescriptorError> {
    if desc.abi != ABI_VERSION {
        return Err(DescriptorError::VersionMismatch { found: desc.abi, expected: ABI_VERSION });
    }
    validate_mod_id(&desc.id)?;
    validate_semver(&desc.version)?;
    if desc.flags & !MODULE_FLAG_KNOWN_MASK != 0 {
        return invalid(format!("unknown module flags: 0x{:x}", desc.flags));
    }
    if desc.layouts.len() > MAX_LAYOUTS {
        return invalid(format!("layouts: {} entries (max {MAX_LAYOUTS})", desc.layouts.len()));
    }
    for (i, lay) in desc.layouts.iter().enumerate() {
        validate_layout(lay)?;
        if desc.layouts.iter().take(i).any(|o| o.name == lay.name) {
            return invalid(format!("duplicate layout name `{}`", lay.name));
        }
    }
    let fn_len = u32::try_from(desc.functions.len()).map_err(|_| DescriptorError::Invalid(String::from("function count overflow")))?;
    if fn_len > MAX_FUNCTIONS {
        return invalid(format!("functions: {fn_len} entries (max {MAX_FUNCTIONS})"));
    }
    for (i, f) in desc.functions.iter().enumerate() {
        if !is_ident(&f.name) || f.name.len() > MAX_NAME_BYTES {
            return invalid(format!("function name `{}` is not a valid identifier (1..={MAX_NAME_BYTES})", f.name));
        }
        let expected_id = u32::try_from(i).map_err(|_| DescriptorError::Invalid(String::from("function id overflow")))?;
        if desc.functions.iter().take(i).any(|o| o.name == f.name) {
            return invalid(format!("duplicate function name `{}`", f.name));
        }
        if desc.functions.iter().take(i).any(|o| o.id == f.id) {
            return invalid(format!("duplicate function id {} (`{}`)", f.id, f.name));
        }
        if f.id != expected_id {
            return invalid(format!("function `{}` has id {}, expected consecutive id {expected_id}", f.name, f.id));
        }
        if f.flags != 0 {
            return invalid(format!("function `{}` has reserved flags 0x{:x} (must be 0)", f.name, f.flags));
        }
        if f.doc.trim().is_empty() {
            return invalid(format!("function `{}`: doc must not be blank", f.name));
        }
        if f.doc.len() > MAX_DOC_BYTES {
            return invalid(format!("function `{}`: doc exceeds {MAX_DOC_BYTES} bytes", f.name));
        }
        if f.params.len() > MAX_PARAMS {
            return invalid(format!("function `{}`: {} parameters (max {MAX_PARAMS})", f.name, f.params.len()));
        }
        if f.results.len() > 1 {
            return invalid(format!("function `{}`: {} results (ABI v1 allows 0 or 1)", f.name, f.results.len()));
        }
        let all: Vec<&ParamDesc> = f.params.iter().chain(&f.results).collect();
        for (j, p) in all.iter().enumerate() {
            if !is_ident(&p.name) || p.name.len() > MAX_NAME_BYTES {
                return invalid(format!("function `{}`: parameter/result name `{}` is invalid", f.name, p.name));
            }
            if all.iter().take(j).any(|o| o.name == p.name) {
                return invalid(format!("function `{}`: duplicate parameter/result name `{}`", f.name, p.name));
            }
        }
        for p in &f.params {
            if let ApiType::Struct(sname) = &p.ty
                && !desc.layouts.iter().any(|l| l.name == *sname)
            {
                return invalid(format!("function `{}` parameter `{}`: unknown struct layout `{sname}`", f.name, p.name));
            }
        }
        for r in &f.results {
            if !r.ty.is_scalar() {
                return invalid(format!("function `{}` result `{}`: type `{}` is not scalar", f.name, r.name, r.ty));
            }
        }
        let computed = compute_signature_hash(f, &desc.layouts).ok_or_else(|| {
            DescriptorError::Invalid(format!("function `{}`: failed to resolve struct layout for signature hash", f.name))
        })?;
        if f.signature_hash != computed {
            return invalid(format!(
                "function `{}`: signature_hash {} does not match computed {}",
                f.name,
                format_hex_u64(f.signature_hash),
                format_hex_u64(computed)
            ));
        }
    }
    Ok(())
}

fn validate_layout(lay: &LayoutDesc) -> Result<(), DescriptorError> {
    if !is_ident(&lay.name) || lay.name.len() > MAX_NAME_BYTES {
        return invalid(format!("layout name `{}` is not a valid identifier (1..={MAX_NAME_BYTES})", lay.name));
    }
    if lay.size > MAX_LAYOUT_BYTES {
        return invalid(format!("layout `{}`: size {} exceeds max {MAX_LAYOUT_BYTES}", lay.name, lay.size));
    }
    if lay.align == 0 || !lay.align.is_power_of_two() {
        return invalid(format!("layout `{}`: alignment {} is not a power of two", lay.name, lay.align));
    }
    if !lay.size.is_multiple_of(lay.align) {
        return invalid(format!("layout `{}`: size {} is not a multiple of alignment {}", lay.name, lay.size, lay.align));
    }
    if lay.fields.len() > MAX_FIELDS {
        return invalid(format!("layout `{}`: {} fields (max {MAX_FIELDS})", lay.name, lay.fields.len()));
    }
    let mut spans: Vec<(u32, u32, &str)> = Vec::with_capacity(lay.fields.len());
    for (i, f) in lay.fields.iter().enumerate() {
        if !is_ident(&f.name) || f.name.len() > MAX_NAME_BYTES {
            return invalid(format!("layout `{}`: field name `{}` is invalid", lay.name, f.name));
        }
        if lay.fields.iter().take(i).any(|o| o.name == f.name) {
            return invalid(format!("layout `{}`: duplicate field `{}`", lay.name, f.name));
        }
        if f.count == 0 {
            return invalid(format!("layout `{}`: field `{}` has count 0", lay.name, f.name));
        }
        if !f.offset.is_multiple_of(f.ty.size()) {
            return invalid(format!("layout `{}`: field `{}` offset {} is not aligned to {}", lay.name, f.name, f.offset, f.ty.size()));
        }
        if f.ty.size() > lay.align {
            return invalid(format!(
                "layout `{}`: field `{}` requires alignment {}, struct has {}",
                lay.name,
                f.name,
                f.ty.size(),
                lay.align
            ));
        }
        let end =
            f.byte_size().and_then(|len| f.offset.checked_add(len)).filter(|e| *e <= lay.size).ok_or_else(|| {
                DescriptorError::Invalid(format!("layout `{}`: field `{}` extends past size {}", lay.name, f.name, lay.size))
            })?;
        if let Some((_, _, other)) = spans.iter().find(|(s, e, _)| f.offset < *e && *s < end) {
            return invalid(format!("layout `{}`: field `{}` overlaps field `{other}`", lay.name, f.name));
        }
        spans.push((f.offset, end, &f.name));
    }
    let computed = compute_layout_hash(lay);
    if lay.layout_hash != computed {
        return invalid(format!(
            "layout `{}`: layout_hash {} does not match computed {}",
            lay.name,
            format_hex_u64(lay.layout_hash),
            format_hex_u64(computed)
        ));
    }
    Ok(())
}

/// Validates both the schema and all per-platform entries of `desc`.
pub fn validate_descriptor(desc: &NativeDescriptor) -> Result<(), DescriptorError> {
    validate_schema(desc)?;
    if desc.platforms.len() > MAX_PLATFORMS {
        return invalid(format!("platforms: {} entries (max {MAX_PLATFORMS})", desc.platforms.len()));
    }
    for (i, p) in desc.platforms.iter().enumerate() {
        validate_target(&p.target)?;
        if desc.platforms.iter().take(i).any(|o| o.target == p.target) {
            return invalid(format!("duplicate platform target `{}`", p.target));
        }
        match &p.library {
            super::model::LibraryLocation::Embedded { path } => validate_embedded_path(&p.target, path)?,
            super::model::LibraryLocation::External { file } => validate_external_file(file)?,
        }
        if p.hash.len() != p.hash_algorithm.hex_len() || !is_lower_hex(&p.hash) {
            return invalid(format!(
                "platform `{}`: hash must be {} lowercase hex characters for {}",
                p.target,
                p.hash_algorithm.hex_len(),
                p.hash_algorithm.as_str()
            ));
        }
        if p.size == Some(0) {
            return invalid(format!("platform `{}`: library size must be greater than 0", p.target));
        }
        validate_abi_exports(&p.target, &p.abi_exports)?;
        if p.exports.len() != desc.functions.len() {
            return invalid(format!(
                "platform `{}`: has {} exports, but module declares {} functions",
                p.target,
                p.exports.len(),
                desc.functions.len()
            ));
        }
        for f in &desc.functions {
            let matching = p.exports.iter().find(|e| e.id == f.id);
            let Some(e) = matching else {
                return invalid(format!("platform `{}`: missing export for function id {} (`{}`)", p.target, f.id, f.name));
            };
            if e.name != f.name {
                return invalid(format!("platform `{}`: export id {} is named `{}`, expected `{}`", p.target, f.id, e.name, f.name));
            }
            if e.signature_hash != f.signature_hash {
                return invalid(format!(
                    "platform `{}`: export `{}` signature_hash {} does not match {}",
                    p.target,
                    e.name,
                    format_hex_u64(e.signature_hash),
                    format_hex_u64(f.signature_hash)
                ));
            }
        }
    }
    Ok(())
}
