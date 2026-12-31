//! Strict JSON parsing for declarative `*.efnative.json` symbol tables.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::model::{AbiExports, DescriptorError, HashAlgorithm, LibraryLocation, NativeDescriptor, PlatformEntry, PlatformExport, invalid};
use super::validate::parse_hex_u64;
use crate::json::{self, Value};
use crate::types::{ApiType, FieldDesc, FunctionDesc, LayoutDesc, ParamDesc, Prim};
use crate::{ABI_VERSION, MAX_DESCRIPTOR_JSON_BYTES};

pub(super) fn parse_descriptor_json(text: &str) -> Result<NativeDescriptor, DescriptorError> {
    if text.len() > MAX_DESCRIPTOR_JSON_BYTES {
        return invalid(format!("descriptor JSON is {} bytes (max {MAX_DESCRIPTOR_JSON_BYTES})", text.len()));
    }
    let root = json::parse(text).map_err(|e| DescriptorError::Syntax(e.to_string()))?;
    let obj = as_obj(&root, "root")?;
    check_allowed_keys(obj, &["abi", "id", "version", "flags", "layouts", "functions", "platforms"], "root")?;
    let abi = req_u32(obj, "abi", "root")?;
    if abi != ABI_VERSION {
        return Err(DescriptorError::VersionMismatch { found: abi, expected: ABI_VERSION });
    }
    let id = req_str(obj, "id", "root")?;
    let version = req_str(obj, "version", "root")?;
    let flags = opt_u32(obj, "flags", "root")?.unwrap_or(0);
    let layouts = parse_layouts(req_arr(obj, "layouts", "root")?)?;
    let functions = parse_functions(req_arr(obj, "functions", "root")?)?;
    let platforms = match opt_arr(obj, "platforms", "root")? {
        Some(items) => parse_platforms(items)?,
        None => Vec::new(),
    };
    let desc = NativeDescriptor { abi, id, version, flags, layouts, functions, platforms };
    super::validate::validate_descriptor(&desc)?;
    Ok(desc)
}

// --- Strict JSON helpers ---

fn as_obj<'a>(v: &'a Value, ctx: &str) -> Result<&'a [(String, Value)], DescriptorError> {
    v.as_object().ok_or_else(|| DescriptorError::Invalid(format!("{ctx}: expected JSON object")))
}

fn check_allowed_keys(obj: &[(String, Value)], allowed: &[&str], ctx: &str) -> Result<(), DescriptorError> {
    for (k, _) in obj {
        if !allowed.contains(&k.as_str()) {
            return invalid(format!("{ctx}: unknown field `{k}`"));
        }
    }
    Ok(())
}

fn find<'a>(obj: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    obj.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn req_str(obj: &[(String, Value)], key: &str, ctx: &str) -> Result<String, DescriptorError> {
    find(obj, key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| DescriptorError::Invalid(format!("{ctx}.{key}: expected string")))
}

fn req_u32(obj: &[(String, Value)], key: &str, ctx: &str) -> Result<u32, DescriptorError> {
    let v = find(obj, key).and_then(Value::as_u64).ok_or_else(|| DescriptorError::Invalid(format!("{ctx}.{key}: expected u32")))?;
    u32::try_from(v).map_err(|_| DescriptorError::Invalid(format!("{ctx}.{key}: value {v} exceeds u32::MAX")))
}

fn opt_u32(obj: &[(String, Value)], key: &str, ctx: &str) -> Result<Option<u32>, DescriptorError> {
    match find(obj, key) {
        None => Ok(None),
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| DescriptorError::Invalid(format!("{ctx}.{key}: expected u32")))?;
            u32::try_from(n).map(Some).map_err(|_| DescriptorError::Invalid(format!("{ctx}.{key}: value {n} exceeds u32::MAX")))
        }
    }
}

fn opt_u64(obj: &[(String, Value)], key: &str, ctx: &str) -> Result<Option<u64>, DescriptorError> {
    match find(obj, key) {
        None => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| DescriptorError::Invalid(format!("{ctx}.{key}: expected u64"))),
    }
}

fn req_arr<'a>(obj: &'a [(String, Value)], key: &str, ctx: &str) -> Result<&'a [Value], DescriptorError> {
    find(obj, key).and_then(Value::as_array).ok_or_else(|| DescriptorError::Invalid(format!("{ctx}.{key}: expected array")))
}

fn opt_arr<'a>(obj: &'a [(String, Value)], key: &str, ctx: &str) -> Result<Option<&'a [Value]>, DescriptorError> {
    match find(obj, key) {
        None => Ok(None),
        Some(v) => v.as_array().map(Some).ok_or_else(|| DescriptorError::Invalid(format!("{ctx}.{key}: expected array"))),
    }
}

fn parse_layouts(items: &[Value]) -> Result<Vec<LayoutDesc>, DescriptorError> {
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let ctx = format!("layouts[{i}]");
        let obj = as_obj(item, &ctx)?;
        check_allowed_keys(obj, &["name", "size", "align", "fields", "layout_hash"], &ctx)?;
        let name = req_str(obj, "name", &ctx)?;
        let size = req_u32(obj, "size", &ctx)?;
        let align = req_u32(obj, "align", &ctx)?;
        let hash_s = req_str(obj, "layout_hash", &ctx)?;
        let layout_hash = parse_hex_u64(&hash_s, &format!("{ctx}.layout_hash"))?;
        let f_items = req_arr(obj, "fields", &ctx)?;
        let mut fields = Vec::with_capacity(f_items.len());
        for (j, fi) in f_items.iter().enumerate() {
            let fctx = format!("{ctx}.fields[{j}]");
            let fobj = as_obj(fi, &fctx)?;
            check_allowed_keys(fobj, &["name", "offset", "type", "count"], &fctx)?;
            let fname = req_str(fobj, "name", &fctx)?;
            let offset = req_u32(fobj, "offset", &fctx)?;
            let ty_s = req_str(fobj, "type", &fctx)?;
            let ty = Prim::parse(&ty_s).ok_or_else(|| DescriptorError::Invalid(format!("{fctx}.type: unknown primitive `{ty_s}`")))?;
            let count = opt_u32(fobj, "count", &fctx)?.unwrap_or(1);
            fields.push(FieldDesc { name: fname, offset, ty, count });
        }
        out.push(LayoutDesc { name, size, align, fields, layout_hash });
    }
    Ok(out)
}

fn parse_params(items: &[Value], ctx: &str) -> Result<Vec<ParamDesc>, DescriptorError> {
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let pctx = format!("{ctx}[{i}]");
        let obj = as_obj(item, &pctx)?;
        check_allowed_keys(obj, &["name", "type"], &pctx)?;
        let name = req_str(obj, "name", &pctx)?;
        let ty_s = req_str(obj, "type", &pctx)?;
        let ty =
            ApiType::parse(&ty_s).ok_or_else(|| DescriptorError::Invalid(format!("{pctx}.type: invalid or disallowed type `{ty_s}`")))?;
        out.push(ParamDesc { name, ty });
    }
    Ok(out)
}

fn parse_functions(items: &[Value]) -> Result<Vec<FunctionDesc>, DescriptorError> {
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let ctx = format!("functions[{i}]");
        let obj = as_obj(item, &ctx)?;
        check_allowed_keys(obj, &["id", "name", "doc", "params", "results", "flags", "signature_hash"], &ctx)?;
        let id = req_u32(obj, "id", &ctx)?;
        let name = req_str(obj, "name", &ctx)?;
        let doc = req_str(obj, "doc", &ctx)?;
        let params = parse_params(req_arr(obj, "params", &ctx)?, &format!("{ctx}.params"))?;
        let results = parse_params(req_arr(obj, "results", &ctx)?, &format!("{ctx}.results"))?;
        let flags = opt_u32(obj, "flags", &ctx)?.unwrap_or(0);
        let sig_s = req_str(obj, "signature_hash", &ctx)?;
        let signature_hash = parse_hex_u64(&sig_s, &format!("{ctx}.signature_hash"))?;
        out.push(FunctionDesc { id, name, doc, params, results, flags, signature_hash });
    }
    Ok(out)
}

fn parse_platforms(items: &[Value]) -> Result<Vec<PlatformEntry>, DescriptorError> {
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let ctx = format!("platforms[{i}]");
        let obj = as_obj(item, &ctx)?;
        check_allowed_keys(obj, &["target", "library", "hash_algorithm", "hash", "size", "abi_exports", "exports"], &ctx)?;
        let target = req_str(obj, "target", &ctx)?;
        let lib_val = find(obj, "library").ok_or_else(|| DescriptorError::Invalid(format!("{ctx}.library: missing")))?;
        let lib_obj = as_obj(lib_val, &format!("{ctx}.library"))?;
        let mode = req_str(lib_obj, "mode", &format!("{ctx}.library"))?;
        let library = match mode.as_str() {
            "embedded" => {
                check_allowed_keys(lib_obj, &["mode", "path"], &format!("{ctx}.library"))?;
                LibraryLocation::Embedded { path: req_str(lib_obj, "path", &format!("{ctx}.library"))? }
            }
            "external" => {
                check_allowed_keys(lib_obj, &["mode", "file"], &format!("{ctx}.library"))?;
                LibraryLocation::External { file: req_str(lib_obj, "file", &format!("{ctx}.library"))? }
            }
            other => return invalid(format!("{ctx}.library.mode: unknown mode `{other}` (expected `embedded` or `external`)")),
        };
        let alg_s = req_str(obj, "hash_algorithm", &ctx)?;
        let hash_algorithm = HashAlgorithm::parse(&alg_s)?;
        let hash = req_str(obj, "hash", &ctx)?;
        let size = opt_u64(obj, "size", &ctx)?;
        let abi_exports = match find(obj, "abi_exports") {
            None => AbiExports::default(),
            Some(v) => {
                let ectx = format!("{ctx}.abi_exports");
                let eobj = as_obj(v, &ectx)?;
                check_allowed_keys(eobj, &["describe", "create", "destroy", "call"], &ectx)?;
                AbiExports {
                    describe: req_str(eobj, "describe", &ectx)?,
                    create: req_str(eobj, "create", &ectx)?,
                    destroy: req_str(eobj, "destroy", &ectx)?,
                    call: req_str(eobj, "call", &ectx)?,
                }
            }
        };
        let e_items = req_arr(obj, "exports", &ctx)?;
        let mut exports = Vec::with_capacity(e_items.len());
        for (j, ei) in e_items.iter().enumerate() {
            let exctx = format!("{ctx}.exports[{j}]");
            let eobj = as_obj(ei, &exctx)?;
            check_allowed_keys(eobj, &["id", "name", "signature_hash"], &exctx)?;
            let id = req_u32(eobj, "id", &exctx)?;
            let name = req_str(eobj, "name", &exctx)?;
            let sig_s = req_str(eobj, "signature_hash", &exctx)?;
            let signature_hash = parse_hex_u64(&sig_s, &format!("{exctx}.signature_hash"))?;
            exports.push(PlatformExport { id, name, signature_hash });
        }
        out.push(PlatformEntry { target, library, hash_algorithm, hash, size, abi_exports, exports });
    }
    Ok(out)
}
