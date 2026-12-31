//! Installing Buke runtime metadata: decoding and validating a package's `module.roots`, and the
//! hot reload that checks everything before the live module is touched.

use std::sync::Arc;

use buke::metadata::RuntimeMeta;
use buke::{CompiledBuke, CompiledSide, CompiledSystemKind};
use efemod::{Side, SystemDecl, SystemKind};
use efevm::Module;

use super::Scripting;
use super::system_plan::SystemPlan;
use super::types::{DEFAULT_BUDGET, DEFAULT_MEMORY_PAGES, ModError, ModuleId, ScriptError};

/// Validated Buke metadata ready to attach to a module slot.
pub(crate) struct LoadedBukeMeta {
    pub roots: Arc<buke::abi::RootMaps>,
    /// `Some` for `BKRM` v2 or in-memory compiles; `None` for legacy `BKRM` v1 root maps.
    pub meta: Option<Arc<RuntimeMeta>>,
}

impl LoadedBukeMeta {
    pub fn from_meta(meta: Arc<RuntimeMeta>) -> Self {
        let roots = Arc::new(meta.roots.clone());
        LoadedBukeMeta { roots, meta: Some(meta) }
    }
}

/// Refuses a bare module (no package, so no metadata) that needs v2 metadata.
pub(super) fn check_meta_required(name: &str, module: &Module) -> Result<(), ScriptError> {
    if let Some(imp) = buke::metadata::missing_required_meta_import(module, buke::abi::META_REQUIRED_FUNCS) {
        return Err(ScriptError::Io(format!("module `{name}` imports `{imp}` which requires BKRM v2 metadata")));
    }
    Ok(())
}

/// The declarations of `@server_system`, `@client_system` and `@hybrid_system`.
fn system_decls(compiled: &CompiledBuke) -> Vec<SystemDecl> {
    let decl = |s: &buke::CompiledSystem| SystemDecl {
        export: s.export.clone(),
        kind: match s.kind {
            CompiledSystemKind::Frame => SystemKind::Frame,
            CompiledSystemKind::Entity => SystemKind::Entity,
        },
        side: match s.side {
            CompiledSide::Server => Side::Server,
            CompiledSide::Client => Side::Client,
            CompiledSide::Hybrid => Side::Hybrid,
        },
    };
    compiled.systems.iter().map(decl).collect()
}

impl Scripting {
    /// Compiles a game script (no mod) against the current API index, through the cache.
    pub(crate) fn compile_buke_game(&mut self, name: &str, src: &str) -> Result<Arc<CompiledBuke>, buke::BukeError> {
        let index = self.registry.index();
        self.cache.compile_buke_with(name, src, &index, None)
    }

    /// Loads a compiled game script with its metadata and declared systems. A module with an
    /// interface is refused (`ScriptError::NotAMod`).
    pub(crate) fn install_buke_game(&mut self, name: &str, compiled: &CompiledBuke) -> Result<ModuleId, ScriptError> {
        let (module, systems) = (compiled.module.clone(), system_decls(compiled));
        let id = self.instantiate(name, module, None, 1, DEFAULT_BUDGET, DEFAULT_MEMORY_PAGES, None, true, systems)?;
        self.set_buke_meta(id, compiled.metadata.clone());
        Ok(id)
    }

    /// Replaces a loaded game script by a new compile, with the systems the new source declares.
    pub(crate) fn reload_buke_game(&mut self, idx: usize, compiled: &CompiledBuke) -> Result<(), ScriptError> {
        let (name, version) = (self.modules[idx].name.clone(), self.modules[idx].version);
        let plan = SystemPlan::build(&compiled.module, &system_decls(compiled))
            .map_err(|e| ScriptError::ReloadRefused { module: name, reasons: vec![e.to_string()] })?;
        let meta = LoadedBukeMeta::from_meta(compiled.metadata.clone());
        self.reload_module_buke(idx, compiled.module.clone(), version, Some(meta), Some(plan))
    }

    /// [`load_module`](Self::load_module) for compiled Buke code with its runtime metadata, which
    /// is validated against the module first. Modules that use boxed values load only this way
    /// (or from a package or source).
    pub fn load_module_with_meta(&mut self, name: &str, bytes: &[u8], meta: Arc<RuntimeMeta>) -> Result<ModuleId, ScriptError> {
        let module = self.cache.decode(bytes).map_err(ScriptError::Load)?;
        meta.validate_for_module(&module).map_err(|e| ScriptError::Io(format!("module `{name}` has invalid runtime metadata: {e}")))?;
        let id = self.load_module_decoded(name, module)?;
        self.set_buke_meta(id, meta);
        Ok(id)
    }

    /// [`load_module_with_meta`](Self::load_module_with_meta) as an in-place hot reload: validates
    /// `meta` against `module` before linking or touching the live module slot. On failure the
    /// live module, heap, metadata and waiting tasks stay intact; on success the old runtime is
    /// discarded and `Script.state` is queued for reset before the next script phase.
    pub fn reload_module_with_meta(&mut self, id: ModuleId, bytes: &[u8], meta: Arc<RuntimeMeta>) -> Result<(), ScriptError> {
        let idx = id.0 as usize;
        let slot = self.modules.get(idx).filter(|m| m.loaded).ok_or(ScriptError::NoSuchModule(id))?;
        let name = slot.name.clone();
        if slot.package.is_some() {
            return Err(ScriptError::Io(format!("module `{name}` is a package; reload it with reload_mod, reload_mods or watch_package")));
        }
        let version = slot.version;
        let module = self.cache.decode(bytes).map_err(ScriptError::Load)?;
        meta.validate_for_module(&module).map_err(|e| ScriptError::ReloadRefused { module: name, reasons: vec![e] })?;
        self.reload_module_buke(idx, module, version, Some(LoadedBukeMeta::from_meta(meta)), None)
    }

    /// Decodes and validates a package's `module.roots` entry against `module` and `module_bytes`.
    ///
    /// - Absent `module.roots` keeps the collection-skipping fallback unless the module imports a
    ///   function in `buke::abi::META_REQUIRED_FUNCS` (which requires `BKRM` v2).
    /// - `BKRM` v1 is accepted for legacy B2 modules (roots validated against `module`, `meta: None`).
    /// - `BKRM` v2 requires a matching blake3 module digest and full validation of internal graphs,
    ///   roots and call targets against `module`.
    /// - Any malformed or mismatched entry is refused before installation or hot reload.
    pub(super) fn decode_and_validate_meta(
        &self,
        id: &str,
        module: &Module,
        module_bytes: &[u8],
        bytes: Option<&[u8]>,
    ) -> Result<Option<LoadedBukeMeta>, ModError> {
        let Some(raw) = bytes else {
            if let Some(imp) = buke::metadata::missing_required_meta_import(module, buke::abi::META_REQUIRED_FUNCS) {
                return Err(ModError::Build(format!("mod `{id}`: module imports `{imp}` which requires BKRM v2 metadata in module.roots")));
            }
            return Ok(None);
        };
        let decoded = buke::metadata::decode(raw).map_err(|e| ModError::Build(format!("mod `{id}`: invalid module.roots: {e}")))?;
        let actual_digest =
            if decoded.version == buke::metadata::META_VERSION_V2 { Some(*blake3::hash(module_bytes).as_bytes()) } else { None };
        buke::metadata::validate_decoded_for_module(&decoded, module, actual_digest, true, buke::abi::META_REQUIRED_FUNCS)
            .map_err(|e| ModError::Build(format!("mod `{id}`: invalid module.roots: {e}")))?;
        let loaded = if decoded.version == buke::metadata::META_VERSION_V2 {
            LoadedBukeMeta::from_meta(Arc::new(decoded.meta))
        } else {
            LoadedBukeMeta { roots: Arc::new(decoded.meta.roots), meta: None }
        };
        Ok(Some(loaded))
    }

    /// Hot reload with validated Buke metadata (either `BKRM` v2, legacy v1 roots-only, or `None`).
    /// All metadata checks run before linking or touching the live module slot; on success the
    /// old heap is dropped and the new roots/metadata are installed atomically with the new code.
    pub(crate) fn reload_module_buke(
        &mut self,
        idx: usize,
        module: Module,
        version: u32,
        buke_meta: Option<LoadedBukeMeta>,
        new_plan: Option<super::system_plan::SystemPlan>,
    ) -> Result<(), ScriptError> {
        let name = self.modules[idx].name.clone();
        if let Some(bm) = &buke_meta {
            match &bm.meta {
                Some(meta) => {
                    if let Err(e) = meta.validate_for_module(&module) {
                        return Err(ScriptError::ReloadRefused { module: name, reasons: vec![e] });
                    }
                }
                None => {
                    if let Some(imp) = buke::metadata::missing_required_meta_import(&module, buke::abi::META_REQUIRED_FUNCS) {
                        return Err(ScriptError::ReloadRefused {
                            module: name,
                            reasons: vec![format!("module imports `{imp}` which requires BKRM v2 metadata")],
                        });
                    }
                    if let Err(e) = buke::metadata::validate_roots_for_module(&bm.roots, &module) {
                        return Err(ScriptError::ReloadRefused { module: name, reasons: vec![e] });
                    }
                }
            }
        } else if let Some(imp) = buke::metadata::missing_required_meta_import(&module, buke::abi::META_REQUIRED_FUNCS) {
            return Err(ScriptError::ReloadRefused {
                module: name,
                reasons: vec![format!("module imports `{imp}` which requires BKRM v2 metadata")],
            });
        }
        self.reload_module_inner(idx, module, version, new_plan)?;
        if let Some(bm) = buke_meta {
            let slot = &mut self.modules[idx];
            slot.buke_roots = Some(bm.roots);
            slot.buke_meta = bm.meta;
        }
        Ok(())
    }
}
