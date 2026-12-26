//! Lower-level shared state and constants for the `engine.shader` v1 script bridge and asset
//! handler.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use efeengine_core::efemod::ShaderPermissions;
use efeengine_core::scripting::ModuleId;

use crate::shader::{ShaderAccess, ShaderId, ShaderOwner, ShaderRegistry, Stages};

/// Script namespace registered by this bridge (exempt from namespace grants by the loader).
pub const NS: &str = "engine.shader";
/// API index namespace version.
pub const NS_VERSION: u32 = 1;
/// Namespace owner recorded in the API index (`engine` is reserved).
pub const OWNER: &str = "render3d";

#[derive(Default)]
struct ModTables {
    next_generation: u64,
    active_generation: HashMap<ModuleId, u64>,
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

    /// Remove and return the active generation of `module` on unload.
    pub(crate) fn take_generation(&self, module: ModuleId) -> Option<u64> {
        self.lock().active_generation.remove(&module)
    }

    /// Resolve a shader owned by the calling module's current generation.
    pub(crate) fn lookup_for_module(&self, module: ModuleId, name: &str) -> Option<ShaderId> {
        let generation = *self.lock().active_generation.get(&module)?;
        self.registry.lookup(&ShaderOwner::Mod { module, generation }, name)
    }
}

pub(crate) const fn access_from_permissions(p: ShaderPermissions) -> ShaderAccess {
    ShaderAccess { stages: Stages { vertex: p.vertex, fragment: p.fragment, compute: p.compute }, loops: p.loops }
}
