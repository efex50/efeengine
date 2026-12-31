//! A loaded `.efmod` package (MOD_PACKAGE.md sections 2, 7).

use std::collections::{BTreeMap, HashSet};

use crate::container;
use crate::error::PackageError;
use crate::limits::ReadLimits;
use crate::manifest::Manifest;
use crate::systems::validate_systems;

const ASSETS: &str = "assets/";

/// A read package: the manifest, the module (decoded and verified) and the assets.
#[derive(Debug, Clone)]
pub struct Package {
    pub manifest: Manifest,
    pub module: efevm::Module,
    /// The bytes of `module.efvm` as stored.
    pub module_bytes: Vec<u8>,
    /// Asset path (without the `assets/` prefix) to content.
    pub assets: BTreeMap<String, Vec<u8>>,
    /// The optional `module.roots` entry: opaque bytes (Buke `RootMaps::encode`); efemod does not
    /// interpret them. `None` for packages without it.
    pub roots: Option<Vec<u8>>,
    /// Entries that are neither the manifest, the module, the roots nor an asset.
    pub ignored: Vec<String>,
}

/// Whether `ns` is the exact `engine.shader` control namespace, which needs no manifest
/// declaration or grant; every operation still checks the mod's shader stage grant at run time.
pub fn is_shader_ns(ns: &str) -> bool {
    ns == "engine.shader"
}

/// `ns` equals `prefix` or continues it with a dot.
fn covers(prefix: &str, ns: &str) -> bool {
    ns.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// The manifest-against-module rules (section 3): no import from the mod's own namespace,
/// every imported namespace is a requested prefix or a dependency's namespace, and explicit
/// format 2 system declarations match the module's exports, signatures and provides.
pub fn check_module(manifest: &Manifest, module: &efevm::Module) -> Result<(), PackageError> {
    let mut seen = HashSet::new();
    let mut undeclared: Vec<String> = Vec::new();
    for imp in &module.data().imports {
        let ns = imp.namespace.as_str();
        if !seen.insert(ns) {
            continue;
        }
        if covers(&manifest.id, ns) {
            return Err(PackageError::Manifest(format!("the module imports `{ns}.{}` from its own namespace `{}`", imp.name, manifest.id)));
        }
        // `buke` (the Buke runtime, owner `engine`) needs no declaration: it touches only the
        // caller's own quota-limited heap. `engine.shader` needs no declaration so a denied mod
        // still loads and receives a runtime error.
        let declared = ns == "buke"
            || is_shader_ns(ns)
            || manifest.permissions.namespaces.iter().any(|p| covers(p, ns))
            || manifest.dependencies.iter().any(|d| covers(&d.id, ns));
        if !declared {
            undeclared.push(ns.to_string());
        }
    }
    if !undeclared.is_empty() {
        undeclared.sort();
        undeclared.dedup();
        return Err(PackageError::UndeclaredImport { namespaces: undeclared });
    }
    let mut res = validate_systems(module, &manifest.systems);
    if let Err(PackageError::Manifest(msg)) = &mut res {
        *msg = format!("mod `{}`: {msg}", manifest.id);
    }
    res
}

impl Package {
    /// Reads a package, checking everything in the order of section 7.
    pub fn read(bytes: &[u8], limits: &ReadLimits) -> Result<Package, PackageError> {
        let entries = container::read(bytes, limits)?;
        let mut manifest_data: Option<Vec<u8>> = None;
        let mut module_data: Option<Vec<u8>> = None;
        let mut roots: Option<Vec<u8>> = None;
        let mut assets = BTreeMap::new();
        let mut ignored = Vec::new();
        for e in entries {
            match e.name.as_str() {
                "manifest.json" => manifest_data = Some(e.data),
                "module.efvm" => module_data = Some(e.data),
                "module.roots" => roots = Some(e.data),
                n => match n.strip_prefix(ASSETS).filter(|path| !path.is_empty()) {
                    Some(path) => {
                        assets.insert(path.to_string(), e.data);
                    }
                    None => ignored.push(e.name),
                },
            }
        }
        let manifest_data = manifest_data.ok_or(PackageError::Missing("manifest.json"))?;
        let module_bytes = module_data.ok_or(PackageError::Missing("module.efvm"))?;
        let text = std::str::from_utf8(&manifest_data).map_err(|_| PackageError::Manifest("manifest.json is not valid UTF-8".into()))?;
        let manifest = Manifest::from_json(text)?;
        let module = efevm::Module::decode(&module_bytes).map_err(PackageError::Module)?;
        check_module(&manifest, &module)?;
        Ok(Package { manifest, module, module_bytes, assets, roots, ignored })
    }

    /// Writes the canonical archive. Validates the manifest and the asset names; the caller
    /// checks the module against the manifest with [`check_module`]. Needs the `write`
    /// feature.
    #[cfg(feature = "write")]
    pub fn write(manifest: &Manifest, module_bytes: &[u8], assets: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, PackageError> {
        Self::write_with_roots(manifest, module_bytes, None, assets)
    }

    /// Like [`Package::write`], plus the optional `module.roots` entry (opaque bytes).
    #[cfg(feature = "write")]
    pub fn write_with_roots(
        manifest: &Manifest,
        module_bytes: &[u8],
        roots: Option<&[u8]>,
        assets: &BTreeMap<String, Vec<u8>>,
    ) -> Result<Vec<u8>, PackageError> {
        manifest.validate()?;
        let limits = ReadLimits::default();
        let json = manifest.to_json();
        let mut names: Vec<(String, &Vec<u8>)> = Vec::new();
        let mut lower = HashSet::new();
        lower.insert("manifest.json".to_string());
        lower.insert("module.efvm".to_string());
        lower.insert("module.roots".to_string());
        // BTreeMap iterates in byte order of the asset path, which is the order of the full
        // names since the prefix is shared.
        for (path, data) in assets {
            let full = format!("{ASSETS}{path}");
            let bad = |reason: String| PackageError::BadEntryName { name: full.clone(), reason };
            if path.is_empty() {
                return Err(bad("empty asset path".into()));
            }
            container::validate_entry_name(&full, &limits).map_err(bad)?;
            if path.ends_with('/') {
                return Err(bad("ends with `/`".into()));
            }
            if !lower.insert(full.to_ascii_lowercase()) {
                return Err(bad("duplicate name ignoring case".into()));
            }
            names.push((full, data));
        }
        let mut list: Vec<(&str, &[u8])> = vec![("manifest.json", json.as_bytes()), ("module.efvm", module_bytes)];
        if let Some(r) = roots {
            list.push(("module.roots", r));
        }
        for (n, d) in &names {
            list.push((n.as_str(), d.as_slice()));
        }
        Ok(container::write(&list))
    }

    /// The mod's own API index: the module's interface with the manifest's id,
    /// `api_version` and namespace doc (just the namespace when there is no interface).
    pub fn index(&self) -> efevm::ApiIndex {
        let doc = self.manifest.namespace_doc();
        let id = &self.manifest.id;
        let v = self.manifest.api_version;
        match &self.module.data().interface {
            Some(i) => i.index(id, v, &doc),
            None => efevm::Interface::default().index(id, v, &doc),
        }
    }

    /// An asset by path (without the `assets/` prefix).
    pub fn asset(&self, path: &str) -> Option<&[u8]> {
        self.assets.get(path).map(Vec::as_slice)
    }
}
