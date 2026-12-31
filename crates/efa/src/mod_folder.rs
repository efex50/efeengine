//! The in-memory half of building a mod folder (`mod.toml`, sources, assets): parsing
//! `mod.toml`, the build limits, and `build_mod`, which assembles the entry through a
//! [`FileSource`] and checks the result. Nothing here touches the file system except the
//! native-only helpers [`list_assets`] and `collect_files`.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Component;
use std::path::Path;

use efemod::manifest::{Permissions, ShaderPermissions};
use efemod::{Manifest, ReadLimits, Version, VersionReq};
use efevm::api::json::Value;
use efevm::api::ApiIndex;

use crate::asm::{assemble_program, AsmOptions, FileSource};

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
}

impl Default for BuildToml {
    fn default() -> Self {
        BuildToml { entry: "src/main.efa".into(), wasm: None, scratch: None, api: Vec::new(), assets: "assets".into() }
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
}

type Table = toml::Table;

/// Fails on a key of `t` that is not in `known`, naming it.
fn no_unknown(t: &Table, known: &[&str], table: &str) -> Result<(), String> {
    for k in t.keys() {
        if !known.contains(&k.as_str()) {
            return Err(format!("mod.toml: unknown key `{k}` in [{table}] (known: {})", known.join(", ")));
        }
    }
    Ok(())
}

fn get_str(t: &Table, key: &str, table: &str) -> Result<Option<String>, String> {
    match t.get(key) {
        None => Ok(None),
        Some(toml::Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("mod.toml: `{key}` in [{table}] must be a string")),
    }
}

fn get_int(t: &Table, key: &str, table: &str) -> Result<Option<i64>, String> {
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

fn to_u32(n: i64, key: &str, table: &str) -> Result<u32, String> {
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
/// is not validated here (`pack_dir` does that); only types and versions are checked.
pub fn read_mod_toml(text: &str) -> Result<ModToml, String> {
    let root: Table = text.parse().map_err(|e| format!("mod.toml: {e}"))?;
    for k in root.keys() {
        if !["mod", "dependencies", "permissions", "build", "meta", "provide", "provide_event"].contains(&k.as_str()) {
            return Err(format!(
                "mod.toml: unknown key or table `{k}` (known tables: mod, dependencies, permissions, build, meta, provide, provide_event)"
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
        no_unknown(p, &["namespaces", "budget", "memory_pages", "shader"], "permissions")?;
        let namespaces = get_strs(p, "namespaces", "permissions")?.unwrap_or_default();
        let mut perms = Permissions { namespaces, ..Permissions::default() };
        if let Some(n) = get_int(p, "budget", "permissions")? {
            perms.budget = Some(u64::try_from(n).map_err(|_| "mod.toml: `budget` in [permissions] is out of range".to_string())?);
        }
        if let Some(n) = get_int(p, "memory_pages", "permissions")? {
            perms.memory_pages = Some(to_u32(n, "memory_pages", "permissions")?);
        }
        perms.shader = parse_shader_permissions(p)?;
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
        }
        if let Some(w) = wasm {
            build.entry.clone_from(&w);
            build.wasm = Some(w);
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
    if let Some(meta) = get_table(&root, "meta")? {
        manifest.meta = Some(toml_to_json(&toml::Value::Table(meta.clone()), "meta")?);
    }
    let provides = parse_provides(&root)?;
    let events = parse_provide_events(&root)?;
    Ok(ModToml { manifest, build, provides, events })
}

/// A `[build]` path: relative, no `..`, no root or prefix. Returns its segments.
pub fn inside(path: &str, what: &str) -> Result<Vec<String>, String> {
    let mut segs = Vec::new();
    for c in Path::new(path).components() {
        match c {
            Component::Normal(s) => {
                segs.push(s.to_str().ok_or_else(|| format!("[build] {what}: `{path}` is not valid UTF-8"))?.to_string());
            }
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir | Component::ParentDir => {
                return Err(format!("[build] {what}: `{path}` must stay inside the mod folder (no absolute path, no `..`)"))
            }
        }
    }
    if segs.is_empty() {
        return Err(format!("[build] {what}: `{path}` is empty"));
    }
    Ok(segs)
}

/// Limits on building a mod folder from an untrusted source.
#[derive(Clone, Copy, Debug)]
pub struct BuildLimits {
    /// Sum of every file read (`mod.toml`, sources, assets).
    pub max_total_bytes: u64,
    /// Files read, assets included.
    pub max_files: usize,
    /// Longest chain of `use` from the entry.
    pub max_use_depth: usize,
    /// Deepest nesting of brackets / blocks in one source file.
    pub max_nesting: usize,
}

impl Default for BuildLimits {
    fn default() -> Self {
        BuildLimits { max_total_bytes: 32 * 1024 * 1024, max_files: 1024, max_use_depth: 64, max_nesting: 128 }
    }
}

/// A mod folder whose `mod.toml` has been read and checked.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedMod {
    pub manifest: Manifest,
    pub build: BuildToml,
    /// The entry path inside the folder, `/`-separated.
    pub entry: String,
    pub provides: Vec<ProvideToml>,
    pub events: Vec<ProvideEventToml>,
}

/// A built mod folder: everything a package holds.
#[derive(Debug)]
pub struct BuiltMod {
    pub manifest: Manifest,
    pub module: efevm::Module,
    pub assets: BTreeMap<String, Vec<u8>>,
    /// The encoded `BKRM` v2 runtime metadata envelope (with the blake3 module digest) of a
    /// Buke entry (the package's `module.roots`); `None` for `.efa` and `.wasm`.
    pub roots: Option<Vec<u8>>,
}

/// Wraps a source and fails a read once `max_files` or `max_total_bytes` would be exceeded.
pub struct LimitedSource<'a> {
    inner: &'a dyn FileSource,
    max_files: usize,
    max_bytes: u64,
    files: Cell<usize>,
    bytes: Cell<u64>,
    /// Paths already counted: a file read again (cache verification, then the compile) is
    /// charged once, so a folder within the limits is not refused for being read twice.
    seen: std::cell::RefCell<std::collections::HashSet<String>>,
}

impl<'a> LimitedSource<'a> {
    pub fn new(inner: &'a dyn FileSource, limits: &BuildLimits) -> LimitedSource<'a> {
        LimitedSource {
            inner,
            max_files: limits.max_files,
            max_bytes: limits.max_total_bytes,
            files: Cell::new(0),
            bytes: Cell::new(0),
            seen: std::cell::RefCell::default(),
        }
    }

    fn count(&self, path: &str, len: usize) -> Result<(), String> {
        if self.seen.borrow().contains(path) {
            return Ok(());
        }
        let files = self.files.get().saturating_add(1);
        let bytes = self.bytes.get().saturating_add(crate::num::u64_of(len));
        if files > self.max_files {
            return Err(format!("too many files (limit {}) at `{path}`", self.max_files));
        }
        if bytes > self.max_bytes {
            return Err(format!("too many bytes (limit {}) at `{path}`", self.max_bytes));
        }
        self.files.set(files);
        self.bytes.set(bytes);
        self.seen.borrow_mut().insert(path.to_string());
        Ok(())
    }
}

impl FileSource for LimitedSource<'_> {
    fn read(&self, path: &str) -> Result<String, String> {
        let t = self.inner.read(path)?;
        self.count(path, t.len())?;
        Ok(t)
    }

    fn read_bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        let b = self.inner.read_bytes(path)?;
        self.count(path, b.len())?;
        Ok(b)
    }

    fn display_name(&self, path: &str) -> String {
        self.inner.display_name(path)
    }

    fn list(&self) -> Option<Vec<String>> {
        self.inner.list()
    }
}

/// The assembler options for building under `limits`.
pub fn asm_options<'a>(api: Option<&'a ApiIndex>, limits: &BuildLimits) -> AsmOptions<'a> {
    AsmOptions { api, max_use_depth: Some(limits.max_use_depth), max_nesting: Some(limits.max_nesting) }
}

/// Reads `mod.toml` from the root of `src`, validates the manifest, checks the `[build]` paths.
/// `[build] api` entries are checked with [`inside`] and otherwise ignored.
pub fn prepare_mod(src: &dyn FileSource, limits: &BuildLimits) -> Result<PreparedMod, String> {
    let text = src.read("mod.toml").map_err(|e| format!("mod.toml: {e}"))?;
    if crate::num::u64_of(text.len()) > limits.max_total_bytes {
        return Err(format!("mod.toml: larger than {} bytes", limits.max_total_bytes));
    }
    let mt = read_mod_toml(&text)?;
    mt.manifest.validate().map_err(|e| format!("mod.toml: {e}"))?;
    let entry = if let Some(w) = &mt.build.wasm { inside(w, "wasm")? } else { inside(&mt.build.entry, "entry")? }.join("/");
    inside(&mt.build.assets, "assets")?;
    for a in &mt.build.api {
        inside(a, "api")?;
    }
    Ok(PreparedMod { manifest: mt.manifest, build: mt.build, entry, provides: mt.provides, events: mt.events })
}

/// Converts a prepared mod's `[[provide]]`, `[[provide_event]]`, and `[build] scratch` into
/// [`efe_wasm::Fallback`].
#[cfg(feature = "wasm")]
pub fn to_fallback(p: &PreparedMod) -> efe_wasm::Fallback {
    efe_wasm::Fallback {
        provides: p
            .provides
            .iter()
            .map(|pr| efe_wasm::FallbackProvide {
                name: pr.name.clone(),
                export: pr.export.clone(),
                doc: pr.doc.clone(),
                params: pr.params.clone(),
                results: pr.results.clone(),
            })
            .collect(),
        events: p
            .events
            .iter()
            .map(|ev| efe_wasm::FallbackEvent { name: ev.name.clone(), payload: ev.payload.clone(), doc: ev.doc.clone() })
            .collect(),
        scratch: p.build.scratch,
    }
}

/// Checks `module` against the manifest, then reads each asset `<build.assets>/<p>`.
pub fn finish_mod(
    p: PreparedMod,
    module: efevm::Module,
    src: &dyn FileSource,
    assets: &[String],
    limits: &BuildLimits,
) -> Result<BuiltMod, String> {
    efemod::check_module(&p.manifest, &module).map_err(|e| e.to_string())?;
    if assets.len() > limits.max_files {
        return Err(format!("too many files (limit {})", limits.max_files));
    }
    let dir = inside(&p.build.assets, "assets")?.join("/");
    let read_limits = ReadLimits::default();
    let mut out = BTreeMap::new();
    let mut total = 0u64;
    for rel in assets {
        if rel == "manifest.json" || rel == "module.efvm" || rel == "module.roots" || rel == "engine" || rel.starts_with("engine/") {
            return Err(format!("asset `{rel}`: the name is reserved"));
        }
        efemod::container::validate_entry_name(&format!("assets/{rel}"), &read_limits).map_err(|e| format!("asset `{rel}`: {e}"))?;
        let data = src.read_bytes(&format!("{dir}/{rel}")).map_err(|e| format!("asset `{rel}`: {e}"))?;
        total = total.saturating_add(crate::num::u64_of(data.len()));
        if total > limits.max_total_bytes {
            return Err(format!("assets: too many bytes (limit {})", limits.max_total_bytes));
        }
        out.insert(rel.clone(), data);
    }
    Ok(BuiltMod { manifest: p.manifest, module, assets: out, roots: None })
}

/// Adds the `@component` classes of a compiled Buke entry to the manifest's `meta.component`
/// (next to the `[[meta.component]]` tables of `mod.toml`; a name declared in both places is an
/// error) and validates the merged manifest. Call it before [`finish_mod`].
#[cfg(feature = "buke")]
pub fn apply_buke(prep: &mut PreparedMod, compiled: &buke::CompiledBuke) -> Result<(), String> {
    if compiled.components.is_empty() {
        return Ok(());
    }
    let meta = prep.manifest.meta.get_or_insert_with(|| Value::Obj(Vec::new()));
    let Value::Obj(pairs) = meta else {
        return Err("mod.toml: `[meta]` must be a table".to_string());
    };
    let at = match pairs.iter().position(|(k, _)| k == "component") {
        Some(i) => i,
        None => {
            pairs.push(("component".to_string(), Value::Arr(Vec::new())));
            pairs.len().saturating_sub(1)
        }
    };
    let Some((_, Value::Arr(list))) = pairs.get_mut(at) else {
        return Err("mod.toml: `meta.component` must be an array of tables (`[[meta.component]]`)".to_string());
    };
    for c in &compiled.components {
        let declared = list.iter().any(|v| {
            let Value::Obj(o) = v else { return false };
            o.iter().any(|(k, v)| k == "name" && matches!(v, Value::Str(n) if *n == c.name))
        });
        if declared {
            return Err(format!(
                "component `{}` is declared twice: by `@component` in `{}` and by `[[meta.component]]` in mod.toml",
                c.name, prep.entry
            ));
        }
        list.push(c.to_json_value());
    }
    prep.manifest.validate().map_err(|e| format!("mod `{}`: {e}", prep.manifest.id))
}

/// `prepare_mod`, assemble (or translate if `[build] wasm` / `.wasm` entry, or compile with
/// feature `buke` if `.buke`) the entry (the folder is the source root), then `finish_mod`. `api` is the index the entry is built against;
/// `[build] api` entries are ignored.
pub fn build_mod(src: &dyn FileSource, api: Option<&ApiIndex>, assets: &[String], limits: &BuildLimits) -> Result<BuiltMod, String> {
    let ls = LimitedSource::new(src, limits);
    let p = prepare_mod(&ls, limits)?;
    if p.build.is_buke() {
        #[cfg(feature = "buke")]
        {
            let mut p = p;
            let text = ls.read(&p.entry).map_err(|e| format!("{}: {e}", ls.display_name(&p.entry)))?;
            let empty = ApiIndex::default();
            let opts = buke::CompileOptions { mod_id: Some(p.manifest.id.clone()) };
            let compiled = buke::compile_with(&text, &p.entry, api.unwrap_or(&empty), &opts).map_err(|e| e.to_string())?;
            apply_buke(&mut p, &compiled)?;
            let module_bytes = compiled.module.encode();
            let digest = *blake3::hash(&module_bytes).as_bytes();
            let roots = compiled.metadata.encode_v2(Some(digest));
            let mut built = finish_mod(p, compiled.module, &ls, assets, limits)?;
            built.roots = Some(roots);
            return Ok(built);
        }
        #[cfg(not(feature = "buke"))]
        {
            return Err(format!("`{}` is a Buke entry, which requires the `buke` feature", p.entry));
        }
    }
    let module = if p.build.is_wasm() {
        #[cfg(feature = "wasm")]
        {
            let wasm = ls.read_bytes(&p.entry).map_err(|e| format!("{}: {e}", ls.display_name(&p.entry)))?;
            let empty = ApiIndex::default();
            let opts = efe_wasm::TranslateOptions { fallback: to_fallback(&p), ..Default::default() };
            efe_wasm::translate(&wasm, api.unwrap_or(&empty), &opts).map_err(|e| format!("{}: {e}", ls.display_name(&p.entry)))?
        }
        #[cfg(not(feature = "wasm"))]
        {
            return Err("wasm mod folders require the `wasm` feature".to_string());
        }
    } else {
        assemble_program(&p.entry, &ls, &asm_options(api, limits)).map_err(|d| d.to_string())?
    };
    finish_mod(p, module, &ls, assets, limits)
}

/// Every regular file below `dir`, as `(path relative with '/', full path)`, sorted.
/// Symbolic links are not followed (they are skipped).
#[cfg(not(target_family = "wasm"))]
fn collect_files(dir: &Path, rel: &str, out: &mut Vec<(String, std::path::PathBuf)>) -> Result<(), String> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let name = e
            .file_name()
            .into_string()
            .map_err(|n| format!("{}: file name {} is not valid UTF-8", dir.display(), Path::new(&n).display()))?;
        let ty = e.file_type().map_err(|e2| format!("{}: {e2}", e.path().display()))?;
        let rel_name = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        if ty.is_dir() {
            collect_files(&e.path(), &rel_name, out)?;
        } else if ty.is_file() {
            out.push((rel_name, e.path()));
        }
    }
    Ok(())
}

/// Reads `<dir>/mod.toml` and lists the regular files under its `[build] assets` folder
/// (sorted, `/`-separated, relative to that folder; symlinks skipped). A missing default
/// `assets` folder is an empty list, a missing named one an error.
#[cfg(not(target_family = "wasm"))]
pub fn list_assets(dir: &Path) -> Result<Vec<String>, String> {
    let toml_path = dir.join("mod.toml");
    let text = std::fs::read_to_string(&toml_path).map_err(|e| format!("{}: {e}", toml_path.display()))?;
    let mt = read_mod_toml(&text)?;
    let seg = inside(&mt.build.assets, "assets")?;
    let mut asset_dir = dir.to_path_buf();
    asset_dir.extend(&seg);
    match std::fs::symlink_metadata(&asset_dir) {
        Ok(md) if md.is_dir() => {
            let mut files = Vec::new();
            collect_files(&asset_dir, "", &mut files)?;
            Ok(files.into_iter().map(|(rel, _)| rel).collect())
        }
        Ok(_) => Err(format!("[build] assets: `{}` is not a directory", mt.build.assets)),
        Err(_) if mt.build.assets == "assets" => Ok(Vec::new()),
        Err(e) => Err(format!("[build] assets: {}: {e}", asset_dir.display())),
    }
}

/// The API index of a bare module (no manifest): its section 13 under namespace `id`.
pub fn mod_index(module: &efevm::Module, id: &str, version: u32, doc: &str) -> ApiIndex {
    match &module.data().interface {
        Some(i) => i.index(id, version, doc),
        None => efevm::Interface::default().index(id, version, doc),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asm::MemSource;

    const TOML: &str = "[mod]\nid = \"demo\"\nversion = \"1.0.0\"\n";
    const MAIN: &str = "export fn main() {\n    ret\n}\n";

    fn folder() -> MemSource {
        MemSource::new().with("mod.toml", TOML).with("src/main.efa", MAIN)
    }

    #[test]
    fn builds_a_mem_folder() {
        let src = folder().with_bytes("assets/a/b.bin", &[0, 255, 7]);
        let b = build_mod(&src, None, &["a/b.bin".to_string()], &BuildLimits::default()).unwrap();
        assert_eq!(b.manifest.id, "demo");
        assert_eq!(b.assets["a/b.bin"], vec![0, 255, 7]);
    }

    #[test]
    fn too_many_files() {
        let src = folder().with_bytes("assets/x", b"1").with_bytes("assets/y", b"2");
        let l = BuildLimits { max_files: 3, ..BuildLimits::default() };
        let e = build_mod(&src, None, &["x".into(), "y".into()], &l).unwrap_err();
        assert!(e.contains("too many files"), "{e}");
    }

    #[test]
    fn too_many_bytes() {
        let src = folder().with_bytes("assets/x", &[0; 100]);
        let l = BuildLimits { max_total_bytes: 50, ..BuildLimits::default() };
        let e = build_mod(&src, None, &["x".into()], &l).unwrap_err();
        assert!(e.contains("too many bytes"), "{e}");
    }

    #[test]
    fn use_chain_too_deep() {
        let mut src = folder().with("src/main.efa", &format!("use \"f0.efa\"\n{MAIN}"));
        for k in 0..10 {
            src = src.with(&format!("src/f{k}.efa"), &format!("use \"f{}.efa\"\n", k + 1));
        }
        src = src.with("src/f10.efa", "");
        let l = BuildLimits { max_use_depth: 5, ..BuildLimits::default() };
        let e = build_mod(&src, None, &[], &l).unwrap_err();
        assert!(e.contains("deeper than the limit"), "{e}");
        build_mod(&src, None, &[], &BuildLimits::default()).unwrap();
    }

    #[test]
    fn nesting_too_deep_is_an_error() {
        let src = folder().with("src/main.efa", &"{".repeat(100_000));
        let e = build_mod(&src, None, &[], &BuildLimits::default()).unwrap_err();
        assert!(e.contains("nesting is deeper"), "{e}");
        let src = folder().with("src/main.efa", &format!("{}{}", "(".repeat(100_000), ")".repeat(100_000)));
        assert!(build_mod(&src, None, &[], &BuildLimits::default()).is_err());
    }

    #[test]
    fn reserved_asset_names() {
        for name in ["manifest.json", "module.efvm", "engine/x"] {
            let src = folder().with_bytes(&format!("assets/{name}"), b"x");
            let e = build_mod(&src, None, &[name.to_string()], &BuildLimits::default()).unwrap_err();
            assert!(e.contains("reserved"), "{name}: {e}");
        }
    }

    #[test]
    fn meta_table_converts_to_json() {
        let text = format!(
            "{TOML}[meta]\nname = \"x\\ty\"\ncount = 3\nratio = 1.0\nbig = -2.5e10\nflag = true\n\
             when = 1979-05-27T07:32:00Z\nlist = [1, [\"a\"], {{ k = false }}]\n\
             [meta.nested]\ndeep = {{ x = 0.5 }}\n"
        );
        let mt = read_mod_toml(&text).unwrap();
        let meta = mt.manifest.meta.clone().expect("meta");
        assert_eq!(meta.get("name"), Some(&Value::Str("x\ty".into())));
        assert_eq!(meta.get("count"), Some(&Value::Num("3".into())));
        assert_eq!(meta.get("ratio"), Some(&Value::Num("1.0".into())));
        assert_eq!(meta.get("big"), Some(&Value::Num("-25000000000.0".into())));
        assert_eq!(meta.get("flag"), Some(&Value::Bool(true)));
        assert_eq!(meta.get("when"), Some(&Value::Str("1979-05-27T07:32:00Z".into())));
        assert_eq!(
            meta.get("list"),
            Some(&Value::Arr(vec![
                Value::Num("1".into()),
                Value::Arr(vec![Value::Str("a".into())]),
                Value::Obj(vec![("k".into(), Value::Bool(false))]),
            ]))
        );
        let nested = meta.get("nested").expect("nested");
        assert_eq!(nested.get("deep").and_then(|d| d.get("x")), Some(&Value::Num("0.5".into())));
        // The converted value is valid JSON text that parses back to itself.
        let m = &mt.manifest;
        assert_eq!(efemod::Manifest::from_json(&m.to_json()).unwrap().meta, m.meta);
        assert!(read_mod_toml(TOML).unwrap().manifest.meta.is_none());
    }

    #[test]
    fn meta_nan_and_infinity_are_refused() {
        for v in ["nan", "inf", "-inf"] {
            let e = read_mod_toml(&format!("{TOML}[meta]\nx = {v}\n")).unwrap_err();
            assert!(e.contains("`meta.x`") && e.contains("finite"), "{v}: {e}");
        }
        let e = read_mod_toml(&format!("{TOML}[meta]\na = {{ b = [nan] }}\n")).unwrap_err();
        assert!(e.contains("`meta.a.b[0]`"), "{e}");
    }

    #[test]
    fn meta_must_be_a_table() {
        let e = read_mod_toml(&format!("meta = 3\n{TOML}")).unwrap_err();
        assert!(e.contains("`meta` must be a table"), "{e}");
    }

    #[test]
    fn build_api_must_stay_inside() {
        let src = folder().with("mod.toml", &format!("{TOML}[build]\napi = [\"../x.efapi\"]\n"));
        let e = build_mod(&src, None, &[], &BuildLimits::default()).unwrap_err();
        assert!(e.contains("inside the mod folder"), "{e}");
        let src = folder().with("mod.toml", &format!("{TOML}[build]\napi = [\"ok.efapi\"]\n"));
        build_mod(&src, None, &[], &BuildLimits::default()).unwrap();
    }

    #[test]
    fn a_file_read_twice_is_counted_once() {
        let src = MemSource::new().with("a.efa", "xx");
        let l = BuildLimits { max_files: 1, max_total_bytes: 2, ..BuildLimits::default() };
        let ls = LimitedSource::new(&src, &l);
        ls.read("a.efa").unwrap();
        ls.read("a.efa").unwrap();
        ls.read_bytes("a.efa").unwrap();
    }

    /// Mutated and adversarial sources must be errors, never panics (untrusted input).
    #[test]
    fn mutated_sources_never_panic() {
        let base = "use \"lib.efa\" as l\nconst K = 3\nstruct S { x: i32, y: f32[2] }\nexport fn main(a: i64) -> i64 {\n    reg x\n    i64.add x, a, l.LIMIT\n  top:\n    br_if x, top\n    call_indirect (i64) -> i64, x, (a)\n    ret x\n}\ndata d = \"hi\", 1, 2\n";
        let mut seed = 0x9E3779B97F4A7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let junk = [
            "(",
            ")",
            "[",
            "]",
            "{",
            "}",
            "\"",
            "'",
            "\n",
            ",",
            "->",
            "use ",
            "\\",
            "\u{0}",
            "\u{1F600}",
            "-",
            "9999999999999999999999",
            "0x",
            "&",
            ".",
            ":",
            "pub ",
        ];
        let limits = BuildLimits { max_nesting: 16, max_use_depth: 4, ..BuildLimits::default() };
        for _ in 0..1500 {
            let mut b: Vec<char> = base.chars().collect();
            for _ in 0..(1 + next() % 6) {
                let i = (next() as usize) % (b.len() + 1);
                match next() % 3 {
                    0 if i < b.len() => {
                        b.remove(i);
                    }
                    1 => {
                        for c in junk[(next() as usize) % junk.len()].chars().rev() {
                            b.insert(i, c);
                        }
                    }
                    _ if i < b.len() => b[i] = junk[(next() as usize) % junk.len()].chars().next().unwrap(),
                    _ => {}
                }
            }
            let text: String = b.into_iter().collect();
            let src = MemSource::new().with("mod.toml", TOML).with("src/main.efa", &text).with("src/lib.efa", "pub const LIMIT = 1\n");
            let _ = build_mod(&src, None, &[], &limits);
        }
        for n in [10usize, 1000, 100_000] {
            let deep = format!("export fn main() {{\n    nop {}1{}\n    ret\n}}\n", "(".repeat(n), ")".repeat(n));
            let src = folder().with("src/main.efa", &deep);
            assert!(build_mod(&src, None, &[], &BuildLimits::default()).is_err() || n <= 128);
            let types = format!("export fn main() {{\n    nop {}\n}}\n", "[".repeat(n));
            let src = folder().with("src/main.efa", &types);
            let _ = build_mod(&src, None, &[], &BuildLimits::default());
        }
    }

    #[test]
    fn mod_toml_parses_wasm_scratch_provides_and_events() {
        let toml = r#"
[mod]
id = "wmod"
version = "1.0.0"

[build]
wasm = "mod.wasm"
scratch = 256

[[provide]]
name = "add_one"
doc = "Add one to `x`."
params = ["x: i32"]
results = ["i32"]

[[provide]]
name = "greet"
export = "custom_greet"
doc = "Greet `who`."
params = ["who: str"]
results = ["ok: bool"]

[[provide_event]]
name = "ping"
payload = "PingData"
doc = "Ping event."

[[provide_event]]
name = "empty"
doc = "No payload."
"#;
        let mt = read_mod_toml(toml).unwrap();
        assert!(mt.build.is_wasm());
        assert_eq!(mt.build.wasm_path(), Some("mod.wasm"));
        assert_eq!(mt.build.entry, "mod.wasm");
        assert_eq!(mt.build.scratch, Some(256));
        assert_eq!(mt.provides.len(), 2);
        assert_eq!(mt.provides[0].name, "add_one");
        assert_eq!(mt.provides[0].export, "efe_provide_add_one");
        assert_eq!(mt.provides[0].params, vec![efevm::api::Param::new("x", efevm::api::ApiType::I32)]);
        assert_eq!(mt.provides[0].results, vec![efevm::api::Param::new("result", efevm::api::ApiType::I32)]);
        assert_eq!(mt.provides[1].export, "custom_greet");
        assert_eq!(mt.provides[1].results, vec![efevm::api::Param::new("ok", efevm::api::ApiType::Bool)]);
        assert_eq!(mt.events.len(), 2);
        assert_eq!(mt.events[0].payload.as_deref(), Some("PingData"));
        assert_eq!(mt.events[1].payload, None);
    }

    #[test]
    fn mod_toml_rejects_bad_wasm_and_provide_fields() {
        let e = read_mod_toml(&format!("{TOML}[build]\nentry = \"a.efa\"\nwasm = \"a.wasm\"\n")).unwrap_err();
        assert!(e.contains("cannot specify both"), "{e}");

        let e = read_mod_toml(&format!("{TOML}[[provide]]\nname = \"x\"\ndoc = \"d\"\nunknown = 1\n")).unwrap_err();
        assert!(e.contains("unknown"), "{e}");

        let e = read_mod_toml(&format!("{TOML}[[provide]]\nname = \"x\"\ndoc = \"d\"\nparams = [\"bad\"]\n")).unwrap_err();
        assert!(e.contains("name: type"), "{e}");

        let e = read_mod_toml(&format!("{TOML}[[provide]]\nname = \"x\"\ndoc = \"d\"\nparams = [\"a: nope\"]\n")).unwrap_err();
        assert!(e.contains("unknown API type"), "{e}");

        let e = read_mod_toml(&format!("{TOML}[[provide_event]]\nname = \"x\"\ndoc = \"d\"\nextra = 1\n")).unwrap_err();
        assert!(e.contains("extra"), "{e}");

        let src = MemSource::new().with("mod.toml", &format!("{TOML}[build]\nwasm = \"../bad.wasm\"\n"));
        let e = prepare_mod(&src, &BuildLimits::default()).unwrap_err();
        assert!(e.contains("inside the mod folder"), "{e}");
    }

    #[test]
    fn buke_entry_is_detected_and_prepared_without_assembling() {
        assert!(!BuildToml::default().is_buke());
        let src = MemSource::new()
            .with("mod.toml", &format!("{TOML}[build]\nentry = \"src/main.buke\"\n"))
            .with("src/main.buke", "fn main() {}\n");
        let p = prepare_mod(&src, &BuildLimits::default()).unwrap();
        assert!(p.build.is_buke() && !p.build.is_wasm());
        assert_eq!(p.entry, "src/main.buke");
        // build_mod never assembles it as .efa: without the `buke` feature it says so, with it
        // the Buke compiler rejects this text.
        let e = build_mod(&src, None, &[], &BuildLimits::default()).unwrap_err();
        let want = if cfg!(feature = "buke") { "error:" } else { "Buke" };
        assert!(e.contains(want), "{e}");
        // other entries are not Buke
        let efa = MemSource::new().with("mod.toml", TOML);
        assert!(!prepare_mod(&efa, &BuildLimits::default()).unwrap().build.is_buke());
        let w = read_mod_toml(&format!("{TOML}[build]\nwasm = \"a.wasm\"\n")).unwrap();
        assert!(!w.build.is_buke());
        // path escapes are still refused for a buke entry
        let bad = MemSource::new().with("mod.toml", &format!("{TOML}[build]\nentry = \"../x.buke\"\n"));
        assert!(prepare_mod(&bad, &BuildLimits::default()).is_err());
    }

    #[cfg(feature = "wasm")]
    #[test]
    fn build_mod_translates_wasm_with_fallback() {
        // Minimal valid wasm: memory(1), immutable i32 global efe_scratch=1024, fn efe_provide_dbl(i32)->i32.
        let mut wasm = Vec::new();
        wasm.extend_from_slice(b"\0asm\x01\0\0\0");
        wasm.extend_from_slice(&[1, 6, 1, 0x60, 1, 0x7f, 1, 0x7f]); // type 0: (i32) -> i32
        wasm.extend_from_slice(&[3, 2, 1, 0]); // func 0: type 0
        wasm.extend_from_slice(&[5, 3, 1, 0, 1]); // memory: min 1
        wasm.extend_from_slice(&[6, 7, 1, 0x7f, 0, 0x41, 0x80, 0x08, 0x0b]); // global 0: i32 = 1024
        let ex0 = b"\x0fefe_provide_dbl\x00\x00";
        let ex1 = b"\x0befe_scratch\x03\x00";
        wasm.push(7);
        wasm.push((1 + ex0.len() + ex1.len()) as u8);
        wasm.push(2);
        wasm.extend_from_slice(ex0);
        wasm.extend_from_slice(ex1);
        wasm.extend_from_slice(&[10, 9, 1, 7, 0, 0x20, 0, 0x20, 0, 0x6a, 0x0b]);

        let toml = r#"[mod]
id = "wmod"
version = "1.0.0"

[build]
wasm = "mod.wasm"
scratch = 256

[[provide]]
name = "dbl"
doc = "Double `x`."
params = ["x: i32"]
results = ["r: i32"]
"#;
        let src = MemSource::new().with("mod.toml", toml).with_bytes("mod.wasm", &wasm).with_bytes("assets/hi.txt", b"hello");
        let built = build_mod(&src, None, &["hi.txt".to_string()], &BuildLimits::default()).unwrap();
        let iface = built.module.data().interface.as_ref().expect("section 13");
        assert_eq!(iface.scratch, Some((1024, 256)));
        assert_eq!(iface.provides.len(), 1);
        assert_eq!(iface.provides[0].name, "dbl");
        assert_eq!(built.assets["hi.txt"], b"hello");
    }

    #[cfg(feature = "buke")]
    #[test]
    fn buke_components_merge_into_the_manifest() {
        let toml = format!(
            "{TOML}[build]\nentry = \"main.buke\"\n\n[[meta.component]]\nname = \"Old\"\nfields = [{{ name = \"x\", type = \"f32\" }}]\n"
        );
        let build = |src: &str| {
            let files = MemSource::new().with("mod.toml", &toml).with("main.buke", src);
            build_mod(&files, None, &[], &BuildLimits::default())
        };
        let built = build("@component\nclass New:\n    n: i32\n").unwrap();
        assert!(built.roots.is_some());
        let comps = efemod::components::parse_components_raw(&built.manifest.id, built.manifest.meta.as_ref()).unwrap();
        let names: Vec<&str> = comps.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Old", "New"]);
        let e = build("@component\nclass Old:\n    n: i32\n").unwrap_err();
        assert!(e.contains("`Old` is declared twice"), "{e}");
    }

    #[test]
    fn mod_toml_parses_and_validates_shader_permissions() {
        let mt = read_mod_toml(&format!("{TOML}[permissions.shader]\nfragment = true\ncompute = false\n")).unwrap();
        assert_eq!(
            mt.manifest.permissions.shader,
            ShaderPermissions { vertex: false, fragment: true, compute: false, loops: false, textures: false }
        );
        assert!(!mt.manifest.to_json().contains("\"loops\""));
        assert!(!mt.manifest.to_json().contains("\"textures\""));
        let mt_loops = read_mod_toml(&format!("{TOML}[permissions.shader]\nloops = true\n")).unwrap();
        assert_eq!(mt_loops.manifest.permissions.shader, ShaderPermissions { loops: true, ..ShaderPermissions::default() });
        assert!(mt_loops.manifest.to_json().contains("\"shader\": { \"loops\": true }"));
        let mt_tex = read_mod_toml(&format!("{TOML}[permissions.shader]\ntextures = true\n")).unwrap();
        assert_eq!(mt_tex.manifest.permissions.shader, ShaderPermissions { textures: true, ..ShaderPermissions::default() });
        assert!(mt_tex.manifest.to_json().contains("\"shader\": { \"textures\": true }"));
        let mt_all = read_mod_toml(&format!(
            "{TOML}[permissions.shader]\nvertex = true\nfragment = true\ncompute = true\nloops = true\ntextures = true\n"
        ))
        .unwrap();
        assert_eq!(
            mt_all.manifest.permissions.shader,
            ShaderPermissions { vertex: true, fragment: true, compute: true, loops: true, textures: true }
        );
        let mt_empty = read_mod_toml(&format!("{TOML}[permissions.shader]\n")).unwrap();
        assert_eq!(mt_empty.manifest.permissions.shader, ShaderPermissions::default());
        assert!(!mt_empty.manifest.to_json().contains("\"shader\""));

        let e = read_mod_toml(&format!("{TOML}[permissions]\nshader = true\n")).unwrap_err();
        assert!(e.contains("must be a table"), "{e}");
        let e = read_mod_toml(&format!("{TOML}[permissions.shader]\ngeometry = true\n")).unwrap_err();
        assert!(e.contains("unknown key `geometry`") && e.contains("permissions.shader"), "{e}");
        let e = read_mod_toml(&format!("{TOML}[permissions.shader]\nfragment = \"yes\"\n")).unwrap_err();
        assert!(e.contains("`fragment`") && e.contains("must be a boolean"), "{e}");
        let e = read_mod_toml(&format!("{TOML}[permissions.shader]\nloops = \"yes\"\n")).unwrap_err();
        assert!(e.contains("`loops`") && e.contains("must be a boolean"), "{e}");
        let e = read_mod_toml(&format!("{TOML}[permissions.shader]\ntextures = \"yes\"\n")).unwrap_err();
        assert!(e.contains("`textures`") && e.contains("must be a boolean"), "{e}");
    }
}
