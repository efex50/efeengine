//! Declarative symbol-table generator (`*.efnative.json`) for native mods (ABI v1, package D1).
//!
//! Reads a declarative TOML spec (plus optional `.efapi` / `.efmod` API indices) and hashes any
//! referenced library binaries with BLAKE3 directly from disk bytes. Never loads or executes a
//! dynamic library (avoiding constructors before consent, design S4).

use crate::native_rustgen::to_native_layout;
use efe_native_abi::types::{ApiType, FunctionDesc, LayoutDesc, ParamDesc, Prim as NativePrim};
use efe_native_abi::{AbiExports, HashAlgorithm, LibraryLocation, NativeDescriptor, PlatformEntry, ABI_VERSION, MODULE_FLAG_STATEFUL};
use efevm::api::{ApiIndex, Prim, StructDesc};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One platform library binding supplied via CLI (`--target` + `--lib` + `--embedded`/`--external`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformInput {
    pub target: String,
    pub library: LibraryLocation,
    pub file: PathBuf,
}

/// Generates a validated, canonical [`NativeDescriptor`] from a TOML specification file.
///
/// Relative `[[platform]].file` paths are resolved relative to `spec_path`'s parent directory.
pub fn generate_from_toml_file(
    spec_path: &Path,
    extra_apis: &[&ApiIndex],
    cli_platforms: &[PlatformInput],
) -> Result<NativeDescriptor, String> {
    let text = crate::read::text(spec_path).map_err(|e| format!("{}: {e}", spec_path.display()))?;
    let base_dir = spec_path.parent().unwrap_or_else(|| Path::new("."));
    generate_from_toml(&text, base_dir, extra_apis, cli_platforms)
}

/// Generates a validated, canonical [`NativeDescriptor`] from declarative TOML text.
///
/// Reads library files purely as byte streams to compute their BLAKE3 digests; never calls
/// `dlopen` or executes code from the library.
pub fn generate_from_toml(
    text: &str,
    base_dir: &Path,
    extra_apis: &[&ApiIndex],
    cli_platforms: &[PlatformInput],
) -> Result<NativeDescriptor, String> {
    let root: toml::Table = text.parse().map_err(|e| format!("native spec TOML error: {e}"))?;
    check_keys(&root, &["mod", "layout", "export", "platform"], "root")?;

    let mod_tbl = req_table(&root, "mod", "root")?;
    check_keys(mod_tbl, &["id", "version", "stateful"], "[mod]")?;
    let id = req_string(mod_tbl, "id", "[mod]")?;
    let version = req_string(mod_tbl, "version", "[mod]")?;
    let stateful = opt_bool(mod_tbl, "stateful", "[mod]")?.unwrap_or(false);
    let flags = if stateful { MODULE_FLAG_STATEFUL } else { 0 };

    let merged_api =
        if extra_apis.is_empty() { None } else { Some(ApiIndex::merge(extra_apis).map_err(|e| format!("API merge failed: {e}"))?) };

    let mut layouts = parse_inline_layouts(&root)?;
    let functions = parse_exports(&root)?;

    // Import referenced struct layouts from merged --api inputs when not declared inline.
    let mut needed_structs = BTreeSet::new();
    for f in &functions {
        for p in &f.params {
            if let ApiType::Struct(sname) = &p.ty {
                needed_structs.insert(sname.clone());
            }
        }
    }
    for sname in needed_structs {
        if layouts.iter().any(|l| l.name == sname) {
            continue;
        }
        let Some(ix) = merged_api.as_ref() else {
            return Err(format!("export references struct `{sname}`, which is not declared in [[layout]] or --api"));
        };
        let Some(sd) = ix.types.iter().find(|t| t.name == sname) else {
            return Err(format!("export references struct `{sname}`, which is not declared in [[layout]] or --api"));
        };
        layouts.push(to_native_layout(sd));
    }

    let mut platforms = parse_platforms(&root, base_dir)?;
    for p in cli_platforms {
        platforms.push(hash_platform_entry(&p.target, p.library.clone(), &p.file)?);
    }

    let mut desc = NativeDescriptor { abi: ABI_VERSION, id, version, flags, layouts, functions, platforms };
    desc.finalize().map_err(|e| e.to_string())?;
    Ok(desc)
}

/// Validates an existing `*.efnative.json` text and returns its canonical JSON form.
pub fn check_json(text: &str) -> Result<NativeDescriptor, String> {
    NativeDescriptor::from_json(text).map_err(|e| e.to_string())
}

/// Merges multiple declarative `*.efnative.json` documents after verifying identical ABI schemas.
pub fn merge_json(docs: &[String]) -> Result<NativeDescriptor, String> {
    let Some(first) = docs.first() else {
        return Err(String::from("merge requires at least one .efnative.json input"));
    };
    let mut merged = NativeDescriptor::from_json(first).map_err(|e| e.to_string())?;
    for (i, text) in docs.iter().enumerate().skip(1) {
        let next = NativeDescriptor::from_json(text).map_err(|e| format!("input #{i}: {e}"))?;
        merged.merge_platforms(&next).map_err(|e| format!("input #{i}: {e}"))?;
    }
    Ok(merged)
}

/// Reads library bytes from disk without loading or executing it and constructs a [`PlatformEntry`].
pub fn hash_platform_entry(target: &str, library: LibraryLocation, path: &Path) -> Result<PlatformEntry, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.is_empty() {
        return Err(format!("{}: library file is empty", path.display()));
    }
    let size = u64::try_from(bytes.len()).map_err(|_| format!("{}: file size exceeds u64", path.display()))?;
    let hash = blake3::hash(&bytes).to_hex().to_string();
    Ok(PlatformEntry {
        target: target.to_string(),
        library,
        hash_algorithm: HashAlgorithm::Blake3,
        hash,
        size: Some(size),
        abi_exports: AbiExports::default(),
        exports: Vec::new(),
    })
}

fn check_keys(tbl: &toml::Table, allowed: &[&str], ctx: &str) -> Result<(), String> {
    for k in tbl.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("{ctx}: unknown key `{k}`"));
        }
    }
    Ok(())
}

fn req_table<'a>(tbl: &'a toml::Table, key: &str, ctx: &str) -> Result<&'a toml::Table, String> {
    match tbl.get(key) {
        Some(toml::Value::Table(t)) => Ok(t),
        Some(_) => Err(format!("{ctx}.{key}: expected a table")),
        None => Err(format!("{ctx}.{key}: missing required table")),
    }
}

fn req_string(tbl: &toml::Table, key: &str, ctx: &str) -> Result<String, String> {
    match tbl.get(key) {
        Some(toml::Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(format!("{ctx}.{key}: expected a string")),
        None => Err(format!("{ctx}.{key}: missing required string")),
    }
}

fn opt_string(tbl: &toml::Table, key: &str, ctx: &str) -> Result<Option<String>, String> {
    match tbl.get(key) {
        None => Ok(None),
        Some(toml::Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("{ctx}.{key}: expected a string")),
    }
}

fn opt_bool(tbl: &toml::Table, key: &str, ctx: &str) -> Result<Option<bool>, String> {
    match tbl.get(key) {
        None => Ok(None),
        Some(toml::Value::Boolean(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("{ctx}.{key}: expected a boolean")),
    }
}

fn opt_u32(tbl: &toml::Table, key: &str, ctx: &str) -> Result<Option<u32>, String> {
    match tbl.get(key) {
        None => Ok(None),
        Some(toml::Value::Integer(n)) => {
            let v = u32::try_from(*n).map_err(|_| format!("{ctx}.{key}: value {n} out of u32 range"))?;
            Ok(Some(v))
        }
        Some(_) => Err(format!("{ctx}.{key}: expected an integer")),
    }
}

fn parse_inline_layouts(root: &toml::Table) -> Result<Vec<LayoutDesc>, String> {
    let Some(val) = root.get("layout") else {
        return Ok(Vec::new());
    };
    let toml::Value::Array(items) = val else {
        return Err(String::from("layout: expected an array of [[layout]] tables"));
    };
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let ctx = format!("[[layout]][{i}]");
        let toml::Value::Table(tbl) = item else {
            return Err(format!("{ctx}: expected a table"));
        };
        check_keys(tbl, &["name", "fields", "doc"], &ctx)?;
        let name = req_string(tbl, "name", &ctx)?;
        let doc = opt_string(tbl, "doc", &ctx)?.unwrap_or_default();
        let Some(toml::Value::Array(f_items)) = tbl.get("fields") else {
            return Err(format!("{ctx}.fields: expected an array of field tables"));
        };
        let mut fields = Vec::with_capacity(f_items.len());
        for (j, fi) in f_items.iter().enumerate() {
            let fctx = format!("{ctx}.fields[{j}]");
            let toml::Value::Table(ftbl) = fi else {
                return Err(format!("{fctx}: expected a table"));
            };
            check_keys(ftbl, &["name", "type", "count", "doc"], &fctx)?;
            let fname = req_string(ftbl, "name", &fctx)?;
            let fty_s = req_string(ftbl, "type", &fctx)?;
            let fty = Prim::parse(&fty_s).ok_or_else(|| format!("{fctx}.type: unknown primitive `{fty_s}`"))?;
            let count = opt_u32(ftbl, "count", &fctx)?.unwrap_or(1);
            let fdoc = opt_string(ftbl, "doc", &fctx)?.unwrap_or_default();
            fields.push((fname, fty, count, fdoc));
        }
        let sd = StructDesc::repr_c(&name, "", &doc, &fields).map_err(|e| format!("{ctx}: {e}"))?;
        let lay = to_native_layout(&sd);
        // Double-check every field matches NativePrim cleanly (caught by finalize too).
        for f in &lay.fields {
            if NativePrim::from_tag(f.ty.tag()).is_none() {
                return Err(format!("{ctx}: unsupported primitive tag for field `{}`", f.name));
            }
        }
        out.push(lay);
    }
    Ok(out)
}

fn parse_exports(root: &toml::Table) -> Result<Vec<FunctionDesc>, String> {
    let Some(val) = root.get("export") else {
        return Ok(Vec::new());
    };
    let toml::Value::Array(items) = val else {
        return Err(String::from("export: expected an array of [[export]] tables"));
    };
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let ctx = format!("[[export]][{i}]");
        let toml::Value::Table(tbl) = item else {
            return Err(format!("{ctx}: expected a table"));
        };
        check_keys(tbl, &["id", "name", "doc", "params", "result", "results"], &ctx)?;
        let fallback_id = u32::try_from(i).map_err(|_| format!("{ctx}: too many exports"))?;
        let id = opt_u32(tbl, "id", &ctx)?.unwrap_or(fallback_id);
        let name = req_string(tbl, "name", &ctx)?;
        let doc = req_string(tbl, "doc", &ctx)?;
        let params = match tbl.get("params") {
            None => Vec::new(),
            Some(toml::Value::Array(arr)) => parse_param_list(arr, &format!("{ctx}.params"))?,
            Some(_) => return Err(format!("{ctx}.params: expected an array")),
        };
        let has_result = tbl.contains_key("result");
        let has_results = tbl.contains_key("results");
        if has_result && has_results {
            return Err(format!("{ctx}: specify either `result` or `results`, not both"));
        }
        let results = if let Some(r_str) = opt_string(tbl, "result", &ctx)? {
            let ty = ApiType::parse(&r_str).ok_or_else(|| format!("{ctx}.result: invalid or disallowed type `{r_str}`"))?;
            vec![ParamDesc::new("result", ty)]
        } else if let Some(r_val) = tbl.get("results") {
            let toml::Value::Array(arr) = r_val else {
                return Err(format!("{ctx}.results: expected an array"));
            };
            parse_param_list(arr, &format!("{ctx}.results"))?
        } else {
            Vec::new()
        };
        out.push(FunctionDesc { id, name, doc, params, results, flags: 0, signature_hash: 0 });
    }
    Ok(out)
}

fn parse_param_list(arr: &[toml::Value], ctx: &str) -> Result<Vec<ParamDesc>, String> {
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let pctx = format!("{ctx}[{i}]");
        let toml::Value::Table(tbl) = item else {
            return Err(format!("{pctx}: expected a table {{ name = ..., type = ... }}"));
        };
        check_keys(tbl, &["name", "type"], &pctx)?;
        let name = req_string(tbl, "name", &pctx)?;
        let ty_s = req_string(tbl, "type", &pctx)?;
        let ty = ApiType::parse(&ty_s).ok_or_else(|| format!("{pctx}.type: invalid or disallowed type `{ty_s}`"))?;
        out.push(ParamDesc::new(name, ty));
    }
    Ok(out)
}

fn parse_platforms(root: &toml::Table, base_dir: &Path) -> Result<Vec<PlatformEntry>, String> {
    let Some(val) = root.get("platform") else {
        return Ok(Vec::new());
    };
    let toml::Value::Array(items) = val else {
        return Err(String::from("platform: expected an array of [[platform]] tables"));
    };
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let ctx = format!("[[platform]][{i}]");
        let toml::Value::Table(tbl) = item else {
            return Err(format!("{ctx}: expected a table"));
        };
        check_keys(tbl, &["target", "embedded", "external", "file"], &ctx)?;
        let target = req_string(tbl, "target", &ctx)?;
        let embedded = opt_string(tbl, "embedded", &ctx)?;
        let external = opt_string(tbl, "external", &ctx)?;
        let library = match (embedded, external) {
            (Some(path), None) => LibraryLocation::Embedded { path },
            (None, Some(file)) => LibraryLocation::External { file },
            _ => return Err(format!("{ctx}: specify exactly one of `embedded` or `external`")),
        };
        let file = req_string(tbl, "file", &ctx)?;
        let full_path = if Path::new(&file).is_absolute() { PathBuf::from(&file) } else { base_dir.join(&file) };
        out.push(hash_platform_entry(&target, library, &full_path)?);
    }
    Ok(out)
}
