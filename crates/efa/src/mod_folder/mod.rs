//! The in-memory half of building a mod folder (`mod.toml`, sources, assets): parsing
//! `mod.toml`, the build limits, and `build_mod`, which assembles the entry through a
//! [`FileSource`] and checks the result. Nothing here touches the file system except the
//! native-only helpers [`list_assets`] and `collect_files`.

pub mod native;
pub mod systems;
mod toml_parse;

#[cfg(feature = "wasm")]
pub use native::wasm_fallback_options;
pub use native::{augment_api_for_native, generate_stub, BuiltNative, NativeLibraryToml, NativeToml};
pub use toml_parse::{read_mod_toml, BuildToml, ModToml, ProvideEventToml, ProvideToml};

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Component;
use std::path::Path;

use efemod::{Manifest, ReadLimits};
#[cfg(feature = "buke")]
use efevm::api::json::Value;
use efevm::api::ApiIndex;

use crate::asm::{assemble_program, AsmOptions, FileSource};

/// A `[build]` path: relative, no `..`, no root or prefix. Returns its segments.
pub fn inside(path: &str, what: &str) -> Result<Vec<String>, String> {
    inside_label(path, "build", what)
}

/// Checks that a relative path under `[section] what` stays inside the mod folder.
pub(crate) fn inside_label(path: &str, section: &str, what: &str) -> Result<Vec<String>, String> {
    let mut segs = Vec::new();
    for c in Path::new(path).components() {
        match c {
            Component::Normal(s) => {
                segs.push(s.to_str().ok_or_else(|| format!("[{section}] {what}: `{path}` is not valid UTF-8"))?.to_string());
            }
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir | Component::ParentDir => {
                return Err(format!("[{section}] {what}: `{path}` must stay inside the mod folder (no absolute path, no `..`)"));
            }
        }
    }
    if segs.is_empty() {
        return Err(format!("[{section}] {what}: `{path}` is empty"));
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
    /// The entry path inside the folder, `/`-separated (empty when a native provider has no
    /// fallback or script entry and will receive a generated EFVM stub).
    pub entry: String,
    pub provides: Vec<ProvideToml>,
    pub events: Vec<ProvideEventToml>,
    /// Native configuration from `[native]` in `mod.toml` (format version 3).
    pub native: Option<NativeToml>,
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
    /// Validated native payload (`native/descriptor.json` and embedded libraries) for format 3.
    pub native: Option<BuiltNative>,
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
    // Before `build_mod` resolves `[native]` into `manifest.native`, `permissions.native` is
    // checked against `mt.native` instead of `manifest.native` (which is still `None`).
    let mut check_manifest = mt.manifest.clone();
    if mt.native.is_some() {
        check_manifest.permissions.native = false;
    }
    check_manifest.validate().map_err(|e| format!("mod.toml: {e}"))?;
    let entry = if let Some(n) = &mt.native {
        native::validate_paths(n)?;
        if let Some(fb) = &n.fallback {
            inside_label(fb, "native", "fallback")?.join("/")
        } else if mt.build.has_explicit_entry {
            if let Some(w) = &mt.build.wasm { inside(w, "wasm")? } else { inside(&mt.build.entry, "entry")? }.join("/")
        } else {
            String::new()
        }
    } else if let Some(w) = &mt.build.wasm {
        inside(w, "wasm")?.join("/")
    } else {
        inside(&mt.build.entry, "entry")?.join("/")
    };
    inside(&mt.build.assets, "assets")?;
    for a in &mt.build.api {
        inside(a, "api")?;
    }
    Ok(PreparedMod { manifest: mt.manifest, build: mt.build, entry, provides: mt.provides, events: mt.events, native: mt.native })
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
    Ok(BuiltMod { manifest: p.manifest, module, assets: out, roots: None, native: None })
}

#[cfg(feature = "buke")]
fn apply_buke_components(prep: &mut PreparedMod, compiled: &buke::CompiledBuke) -> Result<(), String> {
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
    Ok(())
}

/// Applies the metadata emitted by a compiled Büke entry to `prep.manifest` and validates it:
/// - `@component` classes merge into `meta.component` (a name declared in both places is an error).
/// - `@server_system`, `@client_system` and `@hybrid_system` declarations merge into `systems`
///   in source order (an export declared in both the Büke entry and `[[system]]` in `mod.toml` is
///   an error even when the values match).
///
/// Call it before [`finish_mod`].
#[cfg(feature = "buke")]
pub fn apply_buke(prep: &mut PreparedMod, compiled: &buke::CompiledBuke) -> Result<(), String> {
    let mut changed = false;
    if !compiled.components.is_empty() {
        apply_buke_components(prep, compiled)?;
        changed = true;
    }
    if !compiled.systems.is_empty() {
        systems::merge_buke_systems(&prep.entry, &mut prep.manifest.systems, &compiled.systems)?;
        changed = true;
    }
    if changed {
        prep.manifest.validate().map_err(|e| format!("mod `{}`: {e}", prep.manifest.id))?;
    }
    Ok(())
}

/// `prepare_mod`, assemble (or translate if `[build] wasm` / `.wasm` entry, or compile with
/// feature `buke` if `.buke`) the entry (the folder is the source root), then `finish_mod`. `api` is the index the entry is built against;
/// `[build] api` entries are ignored.
pub fn build_mod(src: &dyn FileSource, api: Option<&ApiIndex>, assets: &[String], limits: &BuildLimits) -> Result<BuiltMod, String> {
    let ls = LimitedSource::new(src, limits);
    let mut p = prepare_mod(&ls, limits)?;
    let native_resolved = match p.native.take() {
        Some(n) => Some(native::resolve_native(&mut p.manifest, &n, &ls, limits)?),
        None => None,
    };
    if !p.entry.is_empty() && p.build.is_buke() {
        #[cfg(feature = "buke")]
        {
            let text = ls.read(&p.entry).map_err(|e| format!("{}: {e}", ls.display_name(&p.entry)))?;
            let empty = ApiIndex::default();
            let opts = buke::CompileOptions { mod_id: Some(p.manifest.id.clone()) };
            let compiled = buke::compile_with(&text, &p.entry, api.unwrap_or(&empty), &opts).map_err(|e| e.to_string())?;
            apply_buke(&mut p, &compiled)?;
            if let Some((desc, _)) = &native_resolved {
                if p.manifest.native.as_ref().is_some_and(|n| n.has_fallback) {
                    efemod::check_fallback_matches_descriptor(desc, &compiled.module).map_err(|e| e.to_string())?;
                } else {
                    efemod::check_native_against_module(desc, &compiled.module).map_err(|e| e.to_string())?;
                }
            }
            let module_bytes = compiled.module.encode();
            let digest = *blake3::hash(&module_bytes).as_bytes();
            let roots = compiled.metadata.encode_v2(Some(digest));
            let mut built = finish_mod(p, compiled.module, &ls, assets, limits)?;
            built.roots = Some(roots);
            built.native = native_resolved.map(|(_, bn)| bn);
            return Ok(built);
        }
        #[cfg(not(feature = "buke"))]
        {
            return Err(format!("`{}` is a Buke entry, which requires the `buke` feature", p.entry));
        }
    }
    let module = if p.entry.is_empty() {
        let Some((desc, _)) = &native_resolved else {
            return Err("mod.toml: missing entry file".to_string());
        };
        native::generate_stub(desc)?
    } else if p.build.is_wasm() {
        #[cfg(feature = "wasm")]
        {
            let wasm = ls.read_bytes(&p.entry).map_err(|e| format!("{}: {e}", ls.display_name(&p.entry)))?;
            let empty = ApiIndex::default();
            let (aug_api, opts) = if let Some((desc, _)) = &native_resolved {
                let aug = native::augment_api_for_native(api, &p.manifest.id, desc)?;
                let opts = native::wasm_fallback_options(&p, desc, &wasm)?;
                (aug, opts)
            } else {
                (None, efe_wasm::TranslateOptions { fallback: to_fallback(&p), ..Default::default() })
            };
            let use_api = aug_api.as_ref().or(api).unwrap_or(&empty);
            efe_wasm::translate(&wasm, use_api, &opts).map_err(|e| format!("{}: {e}", ls.display_name(&p.entry)))?
        }
        #[cfg(not(feature = "wasm"))]
        {
            return Err("wasm mod folders require the `wasm` feature".to_string());
        }
    } else {
        assemble_program(&p.entry, &ls, &asm_options(api, limits)).map_err(|d| d.to_string())?
    };
    if let Some((desc, _)) = &native_resolved {
        if p.manifest.native.as_ref().is_some_and(|n| n.has_fallback) {
            efemod::check_fallback_matches_descriptor(desc, &module).map_err(|e| e.to_string())?;
        } else {
            efemod::check_native_against_module(desc, &module).map_err(|e| e.to_string())?;
        }
    }
    let mut built = finish_mod(p, module, &ls, assets, limits)?;
    built.native = native_resolved.map(|(_, bn)| bn);
    Ok(built)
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
mod native_tests;
#[cfg(test)]
mod tests;
