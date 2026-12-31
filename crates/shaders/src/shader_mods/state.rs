//! Lower-level shared state and constants for the `engine.shader` v2 script bridge and asset
//! handler.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use efeengine_core::efemod::ShaderPermissions;
use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::Textures;
use efeengine_core::scripting::ModuleId;

use crate::shader::{ShaderAccess, ShaderId, ShaderOwner, ShaderRegistry, SpriteTextureDesc, Stages};

/// Script namespace registered by this bridge (exempt from namespace grants by the loader).
pub const NS: &str = "engine.shader";
/// API index namespace version.
pub const NS_VERSION: u32 = 2;
/// Namespace owner recorded in the API index (`engine` is reserved).
pub const OWNER: &str = "render3d";

#[derive(Default)]
struct ModTextures {
    /// Declared texture asset path -> uploaded handle (unique per file within one generation).
    by_path: HashMap<String, TextureHandle>,
    /// All handles uploaded into `Textures` by this generation (removed on unload).
    owned: Vec<TextureHandle>,
    /// Shader slots waiting for a texture path that has not been committed yet.
    pending: HashMap<String, Vec<(ShaderId, u32)>>,
}

#[derive(Default)]
struct ModTables {
    next_generation: u64,
    active_generation: HashMap<ModuleId, u64>,
    mod_textures: HashMap<(ModuleId, u64), ModTextures>,
    /// Reverse map of handles created from a mod's `shaders/*.png` assets.
    tex_owners: HashMap<u32, ModuleId>,
    /// Mirror of live handle ids in `Textures` for script-side `set_texture` checks.
    live_textures: HashSet<u32>,
    /// Last `Textures::revision()` mirrored into `live_textures`.
    synced_revision: Option<u64>,
}

/// Shared state captured by the `engine.shader` host functions and `ShaderAssetHandler`.
#[derive(Clone)]
pub(crate) struct ShaderModState {
    registry: ShaderRegistry,
    tables: Arc<Mutex<ModTables>>,
}

impl ShaderModState {
    pub(crate) fn new(registry: ShaderRegistry) -> Self {
        Self { registry, tables: Arc::new(Mutex::new(ModTables::default())) }
    }

    pub(crate) fn registry(&self) -> &ShaderRegistry {
        &self.registry
    }

    // Never blocks in the OS: contended std Mutex waits with Atomics.wait, which throws on wasm.
    fn lock(&self) -> MutexGuard<'_, ModTables> {
        loop {
            match self.tables.try_lock() {
                Ok(g) => return g,
                Err(TryLockError::Poisoned(e)) => return e.into_inner(),
                Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
            }
        }
    }

    /// Current generation for `module`, allocating a strictly new one on the first commit of a load.
    pub(crate) fn ensure_generation(&self, module: ModuleId) -> Option<u64> {
        let mut g = self.lock();
        if let Some(&current) = g.active_generation.get(&module) {
            return Some(current);
        }
        let next = g.next_generation.checked_add(1)?;
        g.next_generation = next;
        g.active_generation.insert(module, next);
        Some(next)
    }

    /// Remove and return the active generation and uploaded shader texture handles of `module`.
    pub(crate) fn take_generation_and_textures(&self, module: ModuleId) -> Option<(u64, Vec<TextureHandle>)> {
        let mut g = self.lock();
        let generation = g.active_generation.remove(&module)?;
        let owned = g.mod_textures.remove(&(module, generation)).map_or_else(Vec::new, |t| t.owned);
        for h in &owned {
            g.tex_owners.remove(&h.id);
            g.live_textures.remove(&h.id);
        }
        Some((generation, owned))
    }

    /// Record declared texture paths for a freshly registered shader, returning any slots whose
    /// PNG assets have already been committed so the caller can bind them outside the lock.
    pub(crate) fn register_shader_textures(
        &self,
        module: ModuleId,
        generation: u64,
        shader_id: ShaderId,
        textures: &[SpriteTextureDesc],
    ) -> Vec<(u32, TextureHandle)> {
        let mut g = self.lock();
        let entry = g.mod_textures.entry((module, generation)).or_default();
        let mut ready = Vec::new();
        for (slot, desc) in textures.iter().enumerate() {
            let Some(path) = desc.path.as_deref() else {
                continue;
            };
            if let Some(&handle) = entry.by_path.get(path) {
                ready.push((slot as u32, handle));
            } else {
                entry.pending.entry(path.to_owned()).or_default().push((shader_id, slot as u32));
            }
        }
        ready
    }

    /// Return the already-uploaded handle for `(module, generation, path)`, if any.
    pub(crate) fn existing_mod_texture(&self, module: ModuleId, generation: u64, path: &str) -> Option<TextureHandle> {
        let g = self.lock();
        g.mod_textures.get(&(module, generation)).and_then(|t| t.by_path.get(path).copied())
    }

    /// Record an uploaded PNG texture for `(module, generation)` and return pending `(shader, slot)`
    /// pairs waiting for `path` so the caller can bind them outside the lock.
    pub(crate) fn record_mod_texture(
        &self,
        module: ModuleId,
        generation: u64,
        path: String,
        handle: TextureHandle,
    ) -> Vec<(ShaderId, u32)> {
        let mut g = self.lock();
        let entry = g.mod_textures.entry((module, generation)).or_default();
        let waiting = entry.pending.remove(&path).unwrap_or_default();
        entry.by_path.insert(path, handle);
        entry.owned.push(handle);
        g.tex_owners.insert(handle.id, module);
        g.live_textures.insert(handle.id);
        waiting
    }

    /// Mirror live texture ids from `textures` when its revision changed (no allocation on steady frames).
    pub(crate) fn sync_live_textures(&self, textures: &Textures) {
        let rev = textures.revision();
        let mut g = self.lock();
        if g.synced_revision == Some(rev) {
            return;
        }
        g.live_textures.clear();
        g.live_textures.extend(textures.ids());
        g.synced_revision = Some(rev);
    }

    /// Whether `module` may pass texture handle id `id` to `engine.shader.set_texture`.
    ///
    /// Id `0` (`TextureHandle::NONE`, white fallback) is always allowed. Non-zero ids must exist
    /// in the mirrored `Textures` store and must not belong privately to another mod's shader PNGs.
    pub(crate) fn can_use_texture(&self, module: ModuleId, id: u32) -> bool {
        if id == 0 {
            return true;
        }
        let g = self.lock();
        if !g.live_textures.contains(&id) {
            return false;
        }
        g.tex_owners.get(&id).is_none_or(|&owner| owner == module)
    }

    /// Resolve a shader owned by the calling module's current generation.
    pub(crate) fn lookup_for_module(&self, module: ModuleId, name: &str) -> Option<ShaderId> {
        let generation = *self.lock().active_generation.get(&module)?;
        self.registry.lookup(&ShaderOwner::Mod { module, generation }, name)
    }
}

pub(crate) const fn access_from_permissions(p: ShaderPermissions) -> ShaderAccess {
    ShaderAccess { stages: Stages { vertex: p.vertex, fragment: p.fragment, compute: p.compute }, loops: p.loops, textures: p.textures }
}
