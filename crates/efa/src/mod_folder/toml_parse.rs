//! Parsing `mod.toml` into [`ModToml`], [`BuildToml`], [`ProvideToml`] and [`ProvideEventToml`].

use efemod::manifest::{Permissions, ShaderPermissions};
use efemod::{Manifest, Version, VersionReq};
use efevm::api::json::Value;

use super::native::{self, NativeToml};
use super::systems;

/// The `[build]` table of `mod.toml` (not copied into the package).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildToml {
    /// The entry file, relative to the mod folder.
    pub entry: String,
    /// The `.wasm` entry file, relative to the mod folder (`[build] wasm`).
    pub wasm: Option<String>,
    /// Size of the `efe_scratch` region for a `.wasm` mod (`[build] scratch`).
    pub scratch: Option<u32>,
    /// Default `--api` inputs, relative to `mod.toml` (`.efapi` or `.efmod`).
    pub api: Vec<String>,
    /// The asset folder, relative to the mod folder.
    pub assets: String,
    /// Whether `[build] entry` or `[build] wasm` was explicitly set in `mod.toml` (rather than defaulted).
    pub has_explicit_entry: bool,
}

impl Default for BuildToml {
    fn default() -> Self {
        BuildToml {
            entry: "src/main.efa".into(),
            wasm: None,
            scratch: None,
            api: Vec::new(),
            assets: "assets".into(),
            has_explicit_entry: false,
        }
    }
}

impl BuildToml {
    /// The `.wasm` entry path if `[build] wasm` was set or `[build] entry` ends in `.wasm`.
    pub fn wasm_path(&self) -> Option<&str> {
        self.wasm.as_deref().or_else(|| self.entry.ends_with(".wasm").then_some(self.entry.as_str()))
    }

    /// True when `[build] entry` is a Buke source file (`.buke`). `prepare_mod` accepts such a
    /// folder without assembling anything; the caller (core) compiles it with the Buke compiler.
    /// A `wasm` build never counts as Buke.
    pub fn is_buke(&self) -> bool {
        self.wasm.is_none() && self.entry.ends_with(".buke")
    }

    /// True when this mod builds from a `.wasm` file rather than `.efa` sources.
    pub fn is_wasm(&self) -> bool {
        self.wasm_path().is_some()
    }
}

/// A `[[provide]]` table in `mod.toml` (fallback metadata for `.wasm` mods, E7.4c).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProvideToml {
    pub name: String,
    pub export: String,
    pub doc: String,
    pub params: Vec<efevm::Param>,
    pub results: Vec<efevm::Param>,
}

/// A `[[provide_event]]` table in `mod.toml` (fallback metadata for `.wasm` mods, E7.4c).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProvideEventToml {
    pub name: String,
    pub payload: Option<String>,
    pub doc: String,
}

/// A parsed `mod.toml`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModToml {
    /// Everything that becomes `manifest.json` (not yet validated).
    pub manifest: Manifest,
    pub build: BuildToml,
    pub provides: Vec<ProvideToml>,
    pub events: Vec<ProvideEventToml>,
    /// Present when `mod.toml` declares a `[native]` table (format version 3).
    pub native: Option<NativeToml>,
}

type Table = toml::Table;

/// Fails on a key of `t` that is not in `known`, naming it.
pub(super) fn no_unknown(t: &Table, known: &[&str], table: &str) -> Result<(), String> {
    for k in t.keys() {
        if !known.contains(&k.as_str()) {
            return Err(format!("mod.toml: unknown key `{k}` in [{table}] (known: {})", known.join(", ")));
        }
    }
    Ok(())
}

pub(super) fn get_str(t: &Table, key: &str, table: &str) -> Result<Option<String>, String> {
    match t.get(key) {
        None => Ok(None),
        Some(toml::Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("mod.toml: `{key}` in [{table}] must be a string")),
    }
}

pub(super) fn get_bool(t: &Table, key: &str, table: &str) -> Result<Option<bool>, String> {
    match t.get(key) {
        None => Ok(None),
        Some(toml::Value::Boolean(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("mod.toml: `{key}` in [{table}] must be a boolean")),
    }
}

pub(super) fn get_int(t: &Table, key: &str, table: &str) -> Result<Option<i64>, String> {
    match t.get(key) {
        None => Ok(None),
        Some(toml::Value::Integer(n)) => Ok(Some(*n)),
        Some(_) => Err(format!("mod.toml: `{key}` in [{table}] must be an integer")),
    }
}

fn get_strs(t: &Table, key: &str, table: &str) -> Result<Option<Vec<String>>, String> {
    match t.get(key) {
        None => Ok(None),
        Some(toml::Value::Array(a)) => a
            .iter()
            .map(|v| match v {
                toml::Value::String(s) => Ok(s.clone()),
                toml::Value::Integer(_)
                | toml::Value::Float(_)
                | toml::Value::Boolean(_)
                | toml::Value::Datetime(_)
                | toml::Value::Array(_)
                | toml::Value::Table(_) => Err(format!("mod.toml: `{key}` in [{table}] must be an array of strings")),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err(format!("mod.toml: `{key}` in [{table}] must be an array of strings")),
    }
}

fn get_table<'a>(root: &'a Table, key: &str) -> Result<Option<&'a Table>, String> {
    match root.get(key) {
        None => Ok(None),
        Some(toml::Value::Table(t)) => Ok(Some(t)),
        Some(_) => Err(format!("mod.toml: `{key}` must be a table")),
    }
}

/// A TOML value of `[meta]` as JSON. `path` names it in errors (`meta.a.b`). Floats are
/// written with `{:?}`, which is always a valid JSON number (`1.0`, `-2.5e10`); NaN and the
/// infinities have no JSON form and are refused.
fn toml_to_json(v: &toml::Value, path: &str) -> Result<Value, String> {
    Ok(match v {
        toml::Value::String(s) => Value::Str(s.clone()),
        toml::Value::Integer(n) => Value::Num(n.to_string()),
        toml::Value::Float(f) if f.is_finite() => Value::Num(format!("{f:?}")),
        toml::Value::Float(_) => return Err(format!("mod.toml: `{path}` in [meta] is not a finite number")),
        toml::Value::Boolean(b) => Value::Bool(*b),
        toml::Value::Datetime(d) => Value::Str(d.to_string()),
        toml::Value::Array(a) => {
            Value::Arr(a.iter().enumerate().map(|(i, x)| toml_to_json(x, &format!("{path}[{i}]"))).collect::<Result<_, _>>()?)
        }
        toml::Value::Table(t) => {
            Value::Obj(t.iter().map(|(k, x)| Ok((k.clone(), toml_to_json(x, &format!("{path}.{k}"))?))).collect::<Result<_, String>>()?)
        }
    })
}

pub(super) fn to_u32(n: i64, key: &str, table: &str) -> Result<u32, String> {
    u32::try_from(n).map_err(|_| format!("mod.toml: `{key}` in [{table}] is out of range"))
}

fn parse_param(s: &str, allow_unnamed: bool, ctx: &str) -> Result<efevm::api::Param, String> {
    if let Some((name, ty)) = s.split_once(':') {
        let name = name.trim();
        if name.is_empty() {
            return Err(format!("mod.toml: {ctx}: empty name in `{s}`"));
        }
        let ty_str = ty.trim();
        let api_ty = efevm::api::ApiType::parse(ty_str).ok_or_else(|| format!("mod.toml: {ctx}: unknown API type `{ty_str}`"))?;
        Ok(efevm::api::Param::new(name, api_ty))
    } else if allow_unnamed {
        let ty_str = s.trim();
        let api_ty = efevm::api::ApiType::parse(ty_str).ok_or_else(|| format!("mod.toml: {ctx}: unknown API type `{ty_str}`"))?;
        Ok(efevm::api::Param::new("result", api_ty))
    } else {
        Err(format!("mod.toml: {ctx}: expected `name: type`, got `{s}`"))
    }
}

fn parse_provides(root: &Table) -> Result<Vec<ProvideToml>, String> {
    let Some(val) = root.get("provide") else { return Ok(Vec::new()) };
    let toml::Value::Array(arr) = val else {
        return Err("mod.toml: `provide` must be an array of tables (`[[provide]]`)".to_string());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let table_name = format!("provide[{i}]");
        let toml::Value::Table(t) = item else {
            return Err(format!("mod.toml: [[{table_name}]] must be a table"));
        };
        no_unknown(t, &["name", "export", "doc", "params", "results"], &table_name)?;
        let name = get_str(t, "name", &table_name)?.ok_or_else(|| format!("mod.toml: [{table_name}] needs `name`"))?;
        if name.is_empty() {
            return Err(format!("mod.toml: [{table_name}] `name` cannot be empty"));
        }
        let export = match get_str(t, "export", &table_name)? {
            Some(e) if e.is_empty() => return Err(format!("mod.toml: [{table_name}] `export` cannot be empty")),
            Some(e) => e,
            None => format!("efe_provide_{name}"),
        };
        let doc = get_str(t, "doc", &table_name)?.ok_or_else(|| format!("mod.toml: [{table_name}] needs `doc`"))?;
        let params = get_strs(t, "params", &table_name)?
            .unwrap_or_default()
            .into_iter()
            .map(|s| parse_param(&s, false, &format!("[{table_name}].params")))
            .collect::<Result<Vec<_>, _>>()?;
        let results = get_strs(t, "results", &table_name)?
            .unwrap_or_default()
            .into_iter()
            .map(|s| parse_param(&s, true, &format!("[{table_name}].results")))
            .collect::<Result<Vec<_>, _>>()?;
        out.push(ProvideToml { name, export, doc, params, results });
    }
    Ok(out)
}

fn parse_provide_events(root: &Table) -> Result<Vec<ProvideEventToml>, String> {
    let Some(val) = root.get("provide_event") else { return Ok(Vec::new()) };
    let toml::Value::Array(arr) = val else {
        return Err("mod.toml: `provide_event` must be an array of tables (`[[provide_event]]`)".to_string());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let table_name = format!("provide_event[{i}]");
        let toml::Value::Table(t) = item else {
            return Err(format!("mod.toml: [[{table_name}]] must be a table"));
        };
        no_unknown(t, &["name", "payload", "doc"], &table_name)?;
        let name = get_str(t, "name", &table_name)?.ok_or_else(|| format!("mod.toml: [{table_name}] needs `name`"))?;
        if name.is_empty() {
            return Err(format!("mod.toml: [{table_name}] `name` cannot be empty"));
        }
        let payload = match get_str(t, "payload", &table_name)? {
            Some(p) if p.is_empty() => return Err(format!("mod.toml: [{table_name}] `payload` cannot be empty")),
            other => other,
        };
        let doc = get_str(t, "doc", &table_name)?.ok_or_else(|| format!("mod.toml: [{table_name}] needs `doc`"))?;
        out.push(ProvideEventToml { name, payload, doc });
    }
    Ok(out)
}

fn parse_shader_permissions(p: &Table) -> Result<ShaderPermissions, String> {
    let Some(val) = p.get("shader") else { return Ok(ShaderPermissions::default()) };
    let toml::Value::Table(s) = val else {
        return Err("mod.toml: `shader` in [permissions] must be a table".to_string());
    };
    no_unknown(s, &["vertex", "fragment", "compute", "loops", "textures"], "permissions.shader")?;
    let get_bool = |key: &str| -> Result<bool, String> {
        match s.get(key) {
            None => Ok(false),
            Some(toml::Value::Boolean(b)) => Ok(*b),
            Some(_) => Err(format!("mod.toml: `{key}` in [permissions.shader] must be a boolean")),
        }
    };
    Ok(ShaderPermissions {
        vertex: get_bool("vertex")?,
        fragment: get_bool("fragment")?,
        compute: get_bool("compute")?,
        loops: get_bool("loops")?,
        textures: get_bool("textures")?,
    })
}

/// Parses `mod.toml`. Unknown keys and tables are errors naming the key. The manifest part
/// is not validated here (`pack_dir` does that); only types, versions, and system enums are
/// checked.
pub fn read_mod_toml(text: &str) -> Result<ModToml, String> {
    let root: Table = text.parse().map_err(|e| format!("mod.toml: {e}"))?;
    for k in root.keys() {
        if !["mod", "dependencies", "permissions", "build", "meta", "provide", "provide_event", "system", "native"].contains(&k.as_str()) {
            return Err(format!(
                "mod.toml: unknown key or table `{k}` (known tables: mod, dependencies, permissions, build, meta, provide, provide_event, system, native)"
            ));
        }
    }
    let m = get_table(&root, "mod")?.ok_or("mod.toml: the [mod] table is missing")?;
    no_unknown(m, &["id", "version", "name", "description", "authors", "license", "game", "api_version"], "mod")?;
    let id = get_str(m, "id", "mod")?.ok_or("mod.toml: [mod] needs `id`")?;
    let version = get_str(m, "version", "mod")?.ok_or("mod.toml: [mod] needs `version`")?;
    let version: Version = version.parse().map_err(|e| format!("mod.toml: [mod] version: {e}"))?;
    let mut manifest = Manifest::new(id, version);
    manifest.name = get_str(m, "name", "mod")?;
    manifest.description = get_str(m, "description", "mod")?;
    manifest.authors = get_strs(m, "authors", "mod")?.unwrap_or_default();
    manifest.license = get_str(m, "license", "mod")?;
    manifest.game = get_str(m, "game", "mod")?;
    if let Some(n) = get_int(m, "api_version", "mod")? {
        manifest.api_version = to_u32(n, "api_version", "mod")?;
    }

    if let Some(d) = get_table(&root, "dependencies")? {
        // toml tables iterate in key order, which is the sorted-by-id order.
        for (id, v) in d {
            let toml::Value::String(req) = v else {
                return Err(format!("mod.toml: dependency `{id}` must be a range string"));
            };
            let req: VersionReq = req.parse().map_err(|e| format!("mod.toml: dependency `{id}`: {e}"))?;
            manifest.dependencies.push(efemod::Dependency { id: id.clone(), req });
        }
    }

    if let Some(p) = get_table(&root, "permissions")? {
        no_unknown(p, &["namespaces", "budget", "memory_pages", "shader", "native"], "permissions")?;
        let namespaces = get_strs(p, "namespaces", "permissions")?.unwrap_or_default();
        let mut perms = Permissions { namespaces, ..Permissions::default() };
        if let Some(n) = get_int(p, "budget", "permissions")? {
            perms.budget = Some(u64::try_from(n).map_err(|_| "mod.toml: `budget` in [permissions] is out of range".to_string())?);
        }
        if let Some(n) = get_int(p, "memory_pages", "permissions")? {
            perms.memory_pages = Some(to_u32(n, "memory_pages", "permissions")?);
        }
        perms.shader = parse_shader_permissions(p)?;
        perms.native = get_bool(p, "native", "permissions")?.unwrap_or(false);
        manifest.permissions = perms;
    }

    let mut build = BuildToml::default();
    if let Some(b) = get_table(&root, "build")? {
        no_unknown(b, &["entry", "wasm", "scratch", "api", "assets"], "build")?;
        let entry = get_str(b, "entry", "build")?;
        let wasm = get_str(b, "wasm", "build")?;
        if entry.is_some() && wasm.is_some() {
            return Err("mod.toml: [build] cannot specify both `entry` and `wasm`".to_string());
        }
        if let Some(e) = entry {
            build.entry = e;
            build.has_explicit_entry = true;
        }
        if let Some(w) = wasm {
            build.entry.clone_from(&w);
            build.wasm = Some(w);
            build.has_explicit_entry = true;
        }
        if let Some(n) = get_int(b, "scratch", "build")? {
            build.scratch = Some(to_u32(n, "scratch", "build")?);
        }
        if let Some(a) = get_strs(b, "api", "build")? {
            build.api = a;
        }
        if let Some(a) = get_str(b, "assets", "build")? {
            build.assets = a;
        }
    }
    let native = native::parse_native(&root)?;
    match (&native, manifest.permissions.native) {
        (Some(_), false) => {
            return Err("mod.toml: [native] requires explicit `[permissions] native = true`".to_string());
        }
        (None, true) => {
            return Err("mod.toml: `[permissions] native = true` requires a [native] table".to_string());
        }
        (Some(n), true) => {
            if let Some(fb) = &n.fallback {
                if build.has_explicit_entry {
                    return Err("mod.toml: cannot specify both `[native] fallback` and `[build] entry`/`wasm`".to_string());
                }
                build.entry.clone_from(fb);
                if fb.ends_with(".wasm") {
                    build.wasm = Some(fb.clone());
                }
            }
        }
        (None, false) => {}
    }
    if let Some(meta) = get_table(&root, "meta")? {
        manifest.meta = Some(toml_to_json(&toml::Value::Table(meta.clone()), "meta")?);
    }
    manifest.systems = systems::parse_systems(&root)?;
    let provides = parse_provides(&root)?;
    let events = parse_provide_events(&root)?;
    Ok(ModToml { manifest, build, provides, events, native })
}
