//! Small, strict, versioned persistence codec for [`BoundConsent`].
//!
//! Uses format version `1` canonical JSON parsed through `efe_native_abi::json::parse` (rejects
//! duplicate keys, floats, negative numbers, malformed escapes, and nesting > 64). Enforces
//! [`MAX_CONSENT_BYTES`] and field limits, stores no paths or personal data, and never panics on
//! malformed input.

use std::collections::BTreeSet;

use efemod::components::{MAX_COMPONENT_BYTES, MAX_COMPONENTS_PER_MOD};
use efemod::native::efe_native_abi;
use efemod::native::efe_native_abi::json::{self, Value};
use efemod::{ShaderPermission, ShaderPermissions, Version};
use efevm::api::is_namespace;

use super::{ApprovedDependency, BoundConsent, ConsentError, NativeMode, hex32, parse_blake3_hex};
use crate::engine::scripting::types::Grant;

/// Format version written by [`BoundConsent::encode`] and accepted by [`BoundConsent::decode`].
const CONSENT_FORMAT_VERSION: u64 = 1;
/// Maximum byte length of an encoded [`BoundConsent`] record (64 KiB).
pub const MAX_CONSENT_BYTES: usize = 64 * 1024;
const MAX_GAME_ID_BYTES: usize = 128;
const MAX_NAMESPACES: usize = 64;
const MAX_DEPS: usize = 64;
const MAX_BUDGET: u64 = 1_000_000_000_000;
const MAX_PAGES: u32 = 65_536;
const MAX_HEAP_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const MAX_OBJECTS: u32 = 64 * 1024 * 1024;
const MAX_STRING_BYTES: u32 = 256 * 1024 * 1024;
const MAX_COLLECTION_LEN: u32 = 16 * 1024 * 1024;

fn fmt_err<T>(msg: impl Into<String>) -> Result<T, ConsentError> {
    Err(ConsentError::Format(msg.into()))
}

fn check_mod_id(id: &str, field: &str) -> Result<(), ConsentError> {
    let b = id.as_bytes();
    let ok = !b.is_empty()
        && b.len() <= 64
        && b.first().is_some_and(u8::is_ascii_lowercase)
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_');
    if !ok {
        return fmt_err(format!("{field}: invalid mod id `{id}`"));
    }
    if matches!(id, "engine" | "std" | "efe") {
        return fmt_err(format!("{field}: `{id}` is a reserved name"));
    }
    Ok(())
}

fn check_game_id(game_id: &str) -> Result<(), ConsentError> {
    if game_id.len() > MAX_GAME_ID_BYTES {
        return fmt_err(format!("game_id: {} bytes exceeds limit {MAX_GAME_ID_BYTES}", game_id.len()));
    }
    if game_id.chars().any(char::is_control) {
        return fmt_err("game_id: contains control characters");
    }
    Ok(())
}

fn validate_invariants(c: &BoundConsent) -> Result<(), ConsentError> {
    check_game_id(&c.game_id)?;
    check_mod_id(&c.mod_id, "mod_id")?;
    validate_grant(&c.grant)?;
    match c.native_mode {
        NativeMode::InProcess => {
            let Some(ref target) = c.native_target else {
                return fmt_err("native_target: required when native_mode is `in_process`");
            };
            efe_native_abi::validate_target(target).map_err(|e| ConsentError::Format(format!("native_target: {e}")))?;
            if c.native_library_hash.is_none() {
                return fmt_err("native_library_hash: required when native_mode is `in_process`");
            }
        }
        NativeMode::Off | NativeMode::WasmOnly => {
            if c.native_target.is_some() {
                return fmt_err(format!("native_target: must be null when native_mode is `{}`", c.native_mode.as_str()));
            }
            if c.native_library_hash.is_some() {
                return fmt_err(format!("native_library_hash: must be null when native_mode is `{}`", c.native_mode.as_str()));
            }
        }
    }
    if c.dependencies.len() > MAX_DEPS {
        return fmt_err(format!("dependencies: {} entries exceeds limit {MAX_DEPS}", c.dependencies.len()));
    }
    let mut seen = BTreeSet::new();
    for (i, d) in c.dependencies.iter().enumerate() {
        check_mod_id(&d.id, &format!("dependencies[{i}].id"))?;
        if !seen.insert(d.id.as_str()) {
            return fmt_err(format!("dependencies[{i}].id: duplicate dependency `{}`", d.id));
        }
        d.version.parse::<Version>().map_err(|e| ConsentError::Format(format!("dependencies[{i}].version: {e}")))?;
    }
    Ok(())
}

fn validate_grant(g: &Grant) -> Result<(), ConsentError> {
    if g.namespaces.len() > MAX_NAMESPACES {
        return fmt_err(format!("grant.namespaces: {} entries exceeds limit {MAX_NAMESPACES}", g.namespaces.len()));
    }
    let mut seen = BTreeSet::new();
    for (i, ns) in g.namespaces.iter().enumerate() {
        if !is_namespace(ns) {
            return fmt_err(format!("grant.namespaces[{i}]: invalid namespace `{ns}`"));
        }
        if !seen.insert(ns.as_str()) {
            return fmt_err(format!("grant.namespaces[{i}]: duplicate namespace `{ns}`"));
        }
    }
    if g.budget > MAX_BUDGET {
        return fmt_err(format!("grant.budget: {} exceeds limit {MAX_BUDGET}", g.budget));
    }
    if g.memory_pages > MAX_PAGES {
        return fmt_err(format!("grant.memory_pages: {} exceeds limit {MAX_PAGES}", g.memory_pages));
    }
    if g.max_component_types > MAX_COMPONENTS_PER_MOD as u32 {
        return fmt_err(format!("grant.max_component_types: {} exceeds limit {MAX_COMPONENTS_PER_MOD}", g.max_component_types));
    }
    if g.max_component_size > MAX_COMPONENT_BYTES {
        return fmt_err(format!("grant.max_component_size: {} exceeds limit {MAX_COMPONENT_BYTES}", g.max_component_size));
    }
    if g.max_heap_bytes > MAX_HEAP_BYTES {
        return fmt_err(format!("grant.max_heap_bytes: {} exceeds limit {MAX_HEAP_BYTES}", g.max_heap_bytes));
    }
    if g.max_objects > MAX_OBJECTS {
        return fmt_err(format!("grant.max_objects: {} exceeds limit {MAX_OBJECTS}", g.max_objects));
    }
    if g.max_string_bytes > MAX_STRING_BYTES {
        return fmt_err(format!("grant.max_string_bytes: {} exceeds limit {MAX_STRING_BYTES}", g.max_string_bytes));
    }
    if g.max_collection_len > MAX_COLLECTION_LEN {
        return fmt_err(format!("grant.max_collection_len: {} exceeds limit {MAX_COLLECTION_LEN}", g.max_collection_len));
    }
    Ok(())
}

pub(super) fn encode(c: &BoundConsent) -> Result<String, ConsentError> {
    validate_invariants(c)?;
    let mut ns: Vec<&str> = c.grant.namespaces.iter().map(String::as_str).collect();
    ns.sort_unstable();
    let mut deps: Vec<&ApprovedDependency> = c.dependencies.iter().collect();
    deps.sort_unstable_by(|a, b| a.id.cmp(&b.id));

    let mut s = String::from("{\n");
    s.push_str(&format!("  \"format_version\": {CONSENT_FORMAT_VERSION},\n"));
    s.push_str(&format!("  \"package_hash\": {},\n", json::quote(&hex32(&c.package_hash))));
    s.push_str(&format!("  \"request_hash\": {},\n", json::quote(&hex32(&c.request_hash))));
    s.push_str(&format!("  \"game_id\": {},\n", json::quote(&c.game_id)));
    s.push_str(&format!("  \"mod_id\": {},\n", json::quote(&c.mod_id)));

    s.push_str("  \"grant\": {\n");
    s.push_str("    \"namespaces\": [");
    for (i, n) in ns.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        json::push_quoted(&mut s, n);
    }
    s.push_str("],\n");
    s.push_str(&format!("    \"budget\": {},\n", c.grant.budget));
    s.push_str(&format!("    \"memory_pages\": {},\n", c.grant.memory_pages));
    s.push_str(&format!("    \"max_component_types\": {},\n", c.grant.max_component_types));
    s.push_str(&format!("    \"max_component_size\": {},\n", c.grant.max_component_size));
    s.push_str(&format!("    \"jit\": {},\n", c.grant.jit));
    s.push_str(&format!("    \"max_heap_bytes\": {},\n", c.grant.max_heap_bytes));
    s.push_str(&format!("    \"max_objects\": {},\n", c.grant.max_objects));
    s.push_str(&format!("    \"max_string_bytes\": {},\n", c.grant.max_string_bytes));
    s.push_str(&format!("    \"max_collection_len\": {},\n", c.grant.max_collection_len));
    s.push_str("    \"shader\": {");
    for (i, &perm) in ShaderPermission::ALL.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(" {}: {}", json::quote(perm.key()), c.grant.shader.get(perm)));
    }
    s.push_str(" }\n  },\n");

    s.push_str(&format!("  \"native_mode\": {},\n", json::quote(c.native_mode.as_str())));
    match &c.native_target {
        Some(t) => s.push_str(&format!("  \"native_target\": {},\n", json::quote(t))),
        None => s.push_str("  \"native_target\": null,\n"),
    }
    match &c.native_library_hash {
        Some(h) => s.push_str(&format!("  \"native_library_hash\": {},\n", json::quote(&hex32(h)))),
        None => s.push_str("  \"native_library_hash\": null,\n"),
    }

    s.push_str("  \"dependencies\": [");
    if !deps.is_empty() {
        s.push('\n');
        for (i, d) in deps.iter().enumerate() {
            let comma = if i + 1 < deps.len() { "," } else { "" };
            s.push_str(&format!(
                "    {{ \"id\": {}, \"version\": {}, \"package_hash\": {} }}{comma}\n",
                json::quote(&d.id),
                json::quote(&d.version),
                json::quote(&hex32(&d.package_hash))
            ));
        }
        s.push_str("  ");
    }
    s.push_str("]\n}\n");

    if s.len() > MAX_CONSENT_BYTES {
        return fmt_err(format!("encoded approval is {} bytes (limit {MAX_CONSENT_BYTES})", s.len()));
    }
    Ok(s)
}

fn as_obj<'a>(v: &'a Value, path: &str) -> Result<&'a [(String, Value)], ConsentError> {
    v.as_object().ok_or_else(|| ConsentError::Format(format!("{path}: must be an object")))
}

fn check_keys(entries: &[(String, Value)], allowed: &[&str], path: &str) -> Result<(), ConsentError> {
    for (k, _) in entries {
        if !allowed.contains(&k.as_str()) {
            return fmt_err(format!("{path}: unknown key `{k}`"));
        }
    }
    Ok(())
}

fn find<'a>(entries: &'a [(String, Value)], key: &str, path: &str) -> Result<&'a Value, ConsentError> {
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v).ok_or_else(|| ConsentError::Format(format!("{path}.{key}: required")))
}

fn req_str<'a>(entries: &'a [(String, Value)], key: &str, path: &str) -> Result<&'a str, ConsentError> {
    find(entries, key, path)?.as_str().ok_or_else(|| ConsentError::Format(format!("{path}.{key}: must be a string")))
}

fn req_bool(entries: &[(String, Value)], key: &str, path: &str) -> Result<bool, ConsentError> {
    match find(entries, key, path)? {
        Value::Bool(b) => Ok(*b),
        _ => fmt_err(format!("{path}.{key}: must be a boolean")),
    }
}

fn req_u64(entries: &[(String, Value)], key: &str, path: &str) -> Result<u64, ConsentError> {
    find(entries, key, path)?.as_u64().ok_or_else(|| ConsentError::Format(format!("{path}.{key}: must be a non-negative integer")))
}

fn req_u32(entries: &[(String, Value)], key: &str, path: &str) -> Result<u32, ConsentError> {
    let n = req_u64(entries, key, path)?;
    u32::try_from(n).map_err(|_| ConsentError::Format(format!("{path}.{key}: {n} is out of u32 range")))
}

fn req_opt_str<'a>(entries: &'a [(String, Value)], key: &str, path: &str) -> Result<Option<&'a str>, ConsentError> {
    match find(entries, key, path)? {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.as_str())),
        _ => fmt_err(format!("{path}.{key}: must be a string or null")),
    }
}

pub(super) fn decode(bytes: &[u8]) -> Result<BoundConsent, ConsentError> {
    if bytes.len() > MAX_CONSENT_BYTES {
        return fmt_err(format!("approval record is {} bytes (limit {MAX_CONSENT_BYTES})", bytes.len()));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| ConsentError::Format("approval record is not valid UTF-8".into()))?;
    let val = json::parse(text).map_err(|e| ConsentError::Format(e.to_string()))?;
    let root = as_obj(&val, "root")?;
    check_keys(
        root,
        &[
            "format_version",
            "package_hash",
            "request_hash",
            "game_id",
            "mod_id",
            "grant",
            "native_mode",
            "native_target",
            "native_library_hash",
            "dependencies",
        ],
        "root",
    )?;

    let fv = req_u64(root, "format_version", "root")?;
    if fv != CONSENT_FORMAT_VERSION {
        return fmt_err(format!("unsupported format_version {fv} (expected {CONSENT_FORMAT_VERSION})"));
    }

    let package_hash = parse_blake3_hex(req_str(root, "package_hash", "root")?, "package_hash")?;
    let request_hash = parse_blake3_hex(req_str(root, "request_hash", "root")?, "request_hash")?;
    let game_id = req_str(root, "game_id", "root")?.to_string();
    let mod_id = req_str(root, "mod_id", "root")?.to_string();

    let grant_obj = as_obj(find(root, "grant", "root")?, "grant")?;
    check_keys(
        grant_obj,
        &[
            "namespaces",
            "budget",
            "memory_pages",
            "max_component_types",
            "max_component_size",
            "jit",
            "max_heap_bytes",
            "max_objects",
            "max_string_bytes",
            "max_collection_len",
            "shader",
        ],
        "grant",
    )?;
    let ns_arr = find(grant_obj, "namespaces", "grant")?
        .as_array()
        .ok_or_else(|| ConsentError::Format("grant.namespaces: must be an array".into()))?;
    if ns_arr.len() > MAX_NAMESPACES {
        return fmt_err(format!("grant.namespaces: {} entries exceeds limit {MAX_NAMESPACES}", ns_arr.len()));
    }
    let mut namespaces = Vec::with_capacity(ns_arr.len());
    for (i, item) in ns_arr.iter().enumerate() {
        let ns = item.as_str().ok_or_else(|| ConsentError::Format(format!("grant.namespaces[{i}]: must be a string")))?;
        namespaces.push(ns.to_string());
    }

    let shader_obj = as_obj(find(grant_obj, "shader", "grant")?, "grant.shader")?;
    check_keys(shader_obj, &["vertex", "fragment", "compute", "loops", "textures"], "grant.shader")?;
    let mut shader = ShaderPermissions::default();
    for &perm in ShaderPermission::ALL {
        shader = shader.with(perm, req_bool(shader_obj, perm.key(), "grant.shader")?);
    }

    let grant = Grant {
        namespaces,
        budget: req_u64(grant_obj, "budget", "grant")?,
        memory_pages: req_u32(grant_obj, "memory_pages", "grant")?,
        max_component_types: req_u32(grant_obj, "max_component_types", "grant")?,
        max_component_size: req_u32(grant_obj, "max_component_size", "grant")?,
        jit: req_bool(grant_obj, "jit", "grant")?,
        max_heap_bytes: req_u64(grant_obj, "max_heap_bytes", "grant")?,
        max_objects: req_u32(grant_obj, "max_objects", "grant")?,
        max_string_bytes: req_u32(grant_obj, "max_string_bytes", "grant")?,
        max_collection_len: req_u32(grant_obj, "max_collection_len", "grant")?,
        shader,
    };

    let native_mode = match req_str(root, "native_mode", "root")? {
        "off" => NativeMode::Off,
        "wasm_only" => NativeMode::WasmOnly,
        "in_process" => NativeMode::InProcess,
        other => return fmt_err(format!("native_mode: unsupported mode `{other}` (expected `off`, `wasm_only`, or `in_process`)")),
    };
    let native_target = req_opt_str(root, "native_target", "root")?.map(str::to_string);
    let native_library_hash = match req_opt_str(root, "native_library_hash", "root")? {
        Some(h) => Some(parse_blake3_hex(h, "native_library_hash")?),
        None => None,
    };

    let dep_arr =
        find(root, "dependencies", "root")?.as_array().ok_or_else(|| ConsentError::Format("dependencies: must be an array".into()))?;
    if dep_arr.len() > MAX_DEPS {
        return fmt_err(format!("dependencies: {} entries exceeds limit {MAX_DEPS}", dep_arr.len()));
    }
    let mut dependencies = Vec::with_capacity(dep_arr.len());
    for (i, item) in dep_arr.iter().enumerate() {
        let path = format!("dependencies[{i}]");
        let obj = as_obj(item, &path)?;
        check_keys(obj, &["id", "version", "package_hash"], &path)?;
        dependencies.push(ApprovedDependency {
            id: req_str(obj, "id", &path)?.to_string(),
            version: req_str(obj, "version", &path)?.to_string(),
            package_hash: parse_blake3_hex(req_str(obj, "package_hash", &path)?, &format!("{path}.package_hash"))?,
        });
    }

    let consent =
        BoundConsent { package_hash, request_hash, game_id, mod_id, grant, native_mode, native_target, native_library_hash, dependencies };
    validate_invariants(&consent)?;
    Ok(consent)
}
