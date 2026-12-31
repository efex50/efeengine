//! Mod folder parsing, hashing and cached compilation into a [`Built`] package.

#[cfg(feature = "efa")]
use std::collections::BTreeSet;

#[cfg(feature = "efa")]
use efemod::{Manifest, Package};

#[cfg(feature = "efa")]
use super::super::Scripting;
#[cfg(feature = "efa")]
use super::super::types::{ModError, is_canonical_wire_vec, same_layout};
#[cfg(feature = "efa")]
use super::Built;

#[cfg(feature = "efa")]
impl Scripting {
    /// The game index (the registry's without the namespaces and types of loaded modules)
    /// merged with the index of each declared dependency, which `m` is compiled against.
    fn folder_index(&self, m: &Manifest) -> Result<efevm::api::ApiIndex, ModError> {
        use efevm::api::ApiIndex;
        let full = self.registry.index();
        let owners: BTreeSet<&str> = self.modules.iter().filter(|x| x.loaded).map(|x| x.name.as_str()).collect();
        let mut game = ApiIndex { game: full.game.clone(), ..ApiIndex::default() };
        game.namespaces = full.namespaces.iter().filter(|n| !owners.contains(n.owner.as_str())).cloned().collect();
        let keep: BTreeSet<&str> = game.namespaces.iter().map(|n| n.name.as_str()).collect();
        game.types = full.types.iter().filter(|t| !owners.contains(t.owner.as_str())).cloned().collect();
        game.functions = full.functions.iter().filter(|f| keep.contains(f.namespace.as_str())).cloned().collect();
        game.events = full.events.iter().filter(|e| keep.contains(e.namespace.as_str())).cloned().collect();
        let mut deps: Vec<ApiIndex> = m
            .dependencies
            .iter()
            .filter_map(|d| self.modules.iter().find(|x| x.loaded && x.name == d.id))
            .map(|x| efa::mod_folder::mod_index(&x.module, &x.name, x.version, &x.doc))
            .collect();
        // Reuse the live registry's canonical `BukeVec2`/`3`/`4` descriptor when independent mods
        // each emitted their own identical copy, so `ApiIndex::merge` does not treat them as a clash.
        for dep in &mut deps {
            for ty in &mut dep.types {
                if is_canonical_wire_vec(ty)
                    && let Some(reg) = self.registry.struct_type(&ty.name)
                    && is_canonical_wire_vec(reg)
                    && same_layout(reg, ty)
                {
                    *ty = reg.clone();
                }
            }
        }
        let mut parts: Vec<&ApiIndex> = vec![&game];
        parts.extend(deps.iter());
        ApiIndex::merge(&parts).map_err(|e| ModError::Build(e.to_string()))
    }

    /// Read just the manifest of a mod folder and hash its files, so the caller can compare
    /// before compiling anything.
    pub(crate) fn peek_folder(files: &dyn efa::asm::FileSource) -> Result<(Manifest, String), ModError> {
        use efa::mod_folder::{BuildLimits, LimitedSource, prepare_mod};
        let limits = BuildLimits::default();
        let lim = LimitedSource::new(files, &limits);
        let prep = prepare_mod(&lim, &limits).map_err(ModError::Build)?;
        Ok((prep.manifest, Self::folder_hash(files)?))
    }

    /// The content hash of a mod folder: blake3 over every file, sorted by path, each as
    /// its path and its bytes (both length-prefixed). A source that cannot list its files
    /// gets a hash that is unique to this call, so it always counts as changed.
    fn folder_hash(files: &dyn efa::asm::FileSource) -> Result<String, ModError> {
        use efa::asm::FileSource;
        use efa::mod_folder::{BuildLimits, LimitedSource};
        use std::sync::atomic::{AtomicU64, Ordering};
        static UNLISTED: AtomicU64 = AtomicU64::new(0);
        let mut h = blake3::Hasher::new();
        let Some(mut list) = files.list() else {
            h.update(b"efe-mod-unlisted\0");
            h.update(&UNLISTED.fetch_add(1, Ordering::Relaxed).to_le_bytes());
            return Ok(h.finalize().to_hex().to_string());
        };
        list.sort();
        list.dedup();
        if let Ok(text) = files.read("mod.toml")
            && let Ok(mt) = efa::mod_folder::read_mod_toml(&text)
            && mt.build.is_wasm()
        {
            let entry_raw = mt.build.wasm.as_deref().unwrap_or(&mt.build.entry);
            let what = if mt.build.wasm.is_some() { "wasm" } else { "entry" };
            let entry = efa::mod_folder::inside(entry_raw, what).map_err(ModError::Build)?.join("/");
            let assets_dir = efa::mod_folder::inside(&mt.build.assets, "assets").map_err(ModError::Build)?.join("/");
            let assets_prefix = format!("{assets_dir}/");
            list.retain(|p| p == "mod.toml" || p == &entry || p.starts_with(&assets_prefix));
        }
        let limits = BuildLimits::default();
        let lim = LimitedSource::new(files, &limits);
        h.update(b"efe-mod-folder\0");
        for path in list {
            let bytes = lim.read_bytes(&path).map_err(|e| ModError::Build(format!("{path}: {e}")))?;
            h.update(&(path.len() as u64).to_le_bytes());
            h.update(path.as_bytes());
            h.update(&(bytes.len() as u64).to_le_bytes());
            h.update(&bytes);
        }
        Ok(h.finalize().to_hex().to_string())
    }

    /// Build a mod folder into a package: `prepare_mod`, compile through the cache, `finish_mod`.
    /// `hash` is the folder's hash when the caller has it already.
    pub(crate) fn build_folder(
        &mut self,
        label: &str,
        files: &dyn efa::asm::FileSource,
        assets: &[String],
        hash: Option<String>,
    ) -> Result<Built, ModError> {
        use efa::mod_folder::{BuildLimits, LimitedSource, asm_options, finish_mod, prepare_mod};
        let hash = match hash {
            Some(h) => h,
            None => Self::folder_hash(files)?,
        };
        let limits = BuildLimits::default();
        let src = LimitedSource::new(files, &limits);
        #[allow(unused_mut)]
        let mut prep = prepare_mod(&src, &limits).map_err(ModError::Build)?;
        if super::consent::is_native_package(&prep.manifest, prep.native.is_some()) {
            let required = prep.native.as_ref().is_some_and(|n| n.required);
            let has_fallback = prep.native.as_ref().is_some_and(|n| n.fallback.is_some());
            self.check_native_folder_consent(&prep.manifest, &hash, required, has_fallback)?;
        }
        self.check_game(&prep.manifest)?;
        self.check_deps(&prep.manifest)?;
        let api = self.folder_index(&prep.manifest)?;
        let game = self.registry.game().to_string();
        // The encoded GC root maps of a Buke entry (`module.roots`).
        #[allow(unused_mut)]
        let mut roots: Option<Vec<u8>> = None;
        let (module, bytes) = if prep.build.is_buke() {
            #[cfg(feature = "buke")]
            {
                use efa::asm::FileSource;
                let text = src.read(&prep.entry).map_err(|e| ModError::Build(format!("{}: {e}", prep.entry)))?;
                let compiled = self
                    .cache
                    .compile_buke_with(&prep.manifest.id, &text, &api, Some(&prep.manifest.id))
                    .map_err(|e| ModError::Build(e.to_string()))?;
                efa::mod_folder::apply_buke(&mut prep, &compiled).map_err(ModError::Build)?;
                let module = compiled.module.clone();
                let bytes = module.encode();
                let digest = *blake3::hash(&bytes).as_bytes();
                roots = Some(compiled.metadata.encode_v2(Some(digest)));
                (module, bytes)
            }
            #[cfg(not(feature = "buke"))]
            {
                return Err(ModError::Build(format!(
                    "mod `{}` has a Buke entry (`{}`), which requires the `buke` feature",
                    prep.manifest.id, prep.entry
                )));
            }
        } else if prep.build.is_wasm() {
            #[cfg(all(feature = "wasm-mods", not(target_family = "wasm")))]
            {
                let opts = efe_wasm::TranslateOptions { fallback: efa::mod_folder::to_fallback(&prep), ..Default::default() };
                self.cache.translate_wasm(&game, &prep.entry, &src, &api, &opts).map_err(ModError::Build)?
            }
            #[cfg(not(all(feature = "wasm-mods", not(target_family = "wasm"))))]
            {
                return Err(ModError::Build(format!(
                    "mod `{}` has a wasm entry (`{}`), which requires the `wasm-mods` feature (or pack it into an .efmod with `efescript pack`)",
                    prep.manifest.id, prep.entry
                )));
            }
        } else {
            self.cache.compile(&game, &prep.entry, &src, &api, &asm_options(None, &limits)).map_err(|d| ModError::Build(d.to_string()))?
        };
        let built = finish_mod(prep, module, &src, assets, &limits).map_err(ModError::Build)?;
        let pkg = Package {
            manifest: built.manifest,
            module: built.module,
            module_bytes: bytes,
            assets: built.assets,
            roots,
            ignored: Vec::new(),
            native: None,
        };
        Ok(Built { pkg, label: label.to_string(), hash, user_provided: false })
    }
}
