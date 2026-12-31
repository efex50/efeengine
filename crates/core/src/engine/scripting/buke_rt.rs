//! Engine adapter for the shared Buke runtime (`buke-rt`).
//!
//! Re-exports the runtime types and `buke::abi`, implements [`::buke_rt::BukeHost`] for
//! [`ScriptHost`], flushes module output into the engine log, supplies `Script.state` GC roots,
//! and exposes the `Scripting` heap accessors.

use std::sync::Arc;

use efevm::{Exit, FiberId, Instance, Trap};

pub use ::buke_rt::{
    ActiveTask, BukeHeap, BukeHost, BukeQuota, BukeStats, DictEntry, DictKey, DictObj, DriveOutcome, ExecPerm, ExecutionContext, HeapObj,
    NS, ORIGIN_SIDE_CLIENT, ORIGIN_SIDE_HYBRID, ORIGIN_SIDE_SERVER, OUTPUT_CAP, QueuedSpawn, ReadyItem, Suspend, TaskLimits, TaskOrigin,
    TaskOwner, TaskState, WaitingFiber, Wake, drive_gc, gather_all_roots, gather_roots, gc_at_yield, register, register_with_owner,
    resume_buke,
};
pub use buke::abi::*;

use super::Scripting;
use super::host::ScriptHost;
use super::types::{Grant, LogLevel, ModuleId, Script};

/// Converts a package [`Grant`]'s heap limits into a [`BukeQuota`].
pub(crate) fn buke_quota(grant: &Grant) -> BukeQuota {
    BukeQuota {
        max_heap_bytes: usize::try_from(grant.max_heap_bytes).unwrap_or(usize::MAX),
        max_objects: grant.max_objects,
        max_string_bytes: grant.max_string_bytes as usize,
        max_collection_len: grant.max_collection_len as usize,
    }
}

impl BukeHost for ScriptHost {
    fn buke_heap(&mut self) -> Result<&mut BukeHeap, Trap> {
        ScriptHost::buke_heap(self)
    }

    fn buke_heap_ref(&self) -> Option<&BukeHeap> {
        let id = self.current?;
        self.slot(id)?.buke.as_ref()
    }

    fn buke_roots(&self) -> Option<Arc<RootMaps>> {
        let id = self.current?;
        self.slot(id)?.buke_roots.clone()
    }

    fn buke_meta(&self) -> Option<Arc<buke::metadata::RuntimeMeta>> {
        let id = self.current?;
        self.slot(id)?.buke_meta.clone()
    }

    fn allow_gc_collect(&self) -> bool {
        !self.current_module().is_some_and(|id| self.is_mod(id))
    }

    fn buke_tasks(&mut self) -> Option<&mut ::buke_rt::TaskState> {
        let id = self.current?;
        Some(&mut self.slot_mut(id)?.buke_tasks.tasks)
    }

    fn buke_tasks_ref(&self) -> Option<&::buke_rt::TaskState> {
        let id = self.current?;
        Some(&self.slot(id)?.buke_tasks.tasks)
    }

    fn buke_now(&self) -> f64 {
        self.frame.time.elapsed()
    }
}

impl ScriptHost {
    /// The heap of the running module, created with the module's quotas on first use.
    pub fn buke_heap(&mut self) -> Result<&mut BukeHeap, Trap> {
        let Some(id) = self.current else { return Err(Trap::Host("buke: no module is running".into())) };
        let Some(slot) = self.slot_mut(id) else {
            return Err(Trap::Host("buke: no module is running".into()));
        };
        let q = slot.buke_quota;
        Ok(slot.buke.get_or_insert_with(|| BukeHeap::new(q)))
    }

    /// Moves what the running module printed into the log (`[module] line`), unless its heap
    /// keeps the output for itself (the REPL).
    pub(crate) fn buke_flush_output(&mut self) {
        let Some(id) = self.current else { return };
        let Some(slot) = self.slot_mut(id) else { return };
        let Some(heap) = slot.buke.as_mut().filter(|h| !h.captures_output() && h.has_output()) else { return };
        let text = heap.take_output();
        let name = slot.name.clone();
        for line in text.lines() {
            self.log(LogLevel::Info, format!("[{name}] {line}"));
        }
    }
}

/// Drives `fiber` through `buke-rt`'s generic GC yield loop with `Script.state` roots.
#[allow(dead_code)]
pub(crate) fn drive_host_gc(inst: &mut Instance<ScriptHost>, fiber: FiberId, host: &mut ScriptHost, budget: u64) -> (Exit, u64) {
    drive_gc(inst, fiber, host, budget, |h| h.current.map_or_else(Vec::new, |id| script_state_roots(h, id)))
}

/// The `Script.state` values of module `id` that are strong heap handles: the snapshot's (the
/// states at the start of the phase) and this lane's pending ones (not merged yet).
pub(crate) fn script_state_roots(host: &ScriptHost, id: ModuleId) -> Vec<u64> {
    let is_handle = |v: i64| matches!(decode(v as u64), Value::Obj { .. });
    let mut out: Vec<u64> =
        host.frame.world.query::<&Script>().iter().filter(|s| s.module == id && is_handle(s.state)).map(|s| s.state as u64).collect();
    for &(e, v) in &host.script_state {
        if is_handle(v) && host.frame.world.get::<&Script>(e).is_ok_and(|s| s.module == id) {
            out.push(v as u64);
        }
    }
    out
}

impl Scripting {
    /// Sets the GC root maps of module `id`'s compiled code (see [`RootMaps`]); without them a
    /// collection request is skipped. Clears any previously installed v2 runtime metadata.
    /// Cleared by unload and by a hot reload (the new code needs its own maps).
    pub fn set_buke_roots(&mut self, id: ModuleId, maps: Arc<RootMaps>) -> bool {
        match self.modules.get_mut(id.0 as usize) {
            Some(s) => {
                s.buke_roots = Some(maps);
                s.buke_meta = None;
                true
            }
            None => false,
        }
    }

    /// Sets the complete runtime metadata (and matching GC root maps) of module `id`'s compiled
    /// code. Cleared by unload and by a hot reload.
    pub fn set_buke_meta(&mut self, id: ModuleId, meta: Arc<buke::metadata::RuntimeMeta>) -> bool {
        match self.modules.get_mut(id.0 as usize) {
            Some(s) => {
                s.buke_roots = Some(Arc::new(meta.roots.clone()));
                s.buke_meta = Some(meta);
                true
            }
            None => false,
        }
    }

    /// The complete runtime metadata of module `id`, if loaded with `BKRM` v2 metadata or
    /// compiled in memory.
    pub fn buke_meta(&self, id: ModuleId) -> Option<Arc<buke::metadata::RuntimeMeta>> {
        self.modules.get(id.0 as usize)?.buke_meta.clone()
    }

    /// The heap counters of module `id` (`None` before its first `buke.*` call, or when
    /// unloaded).
    pub fn buke_stats(&self, id: ModuleId) -> Option<BukeStats> {
        self.modules.get(id.0 as usize)?.buke.as_ref().map(BukeHeap::stats)
    }

    /// The heap of module `id`, if it has one.
    pub fn buke_heap(&self, id: ModuleId) -> Option<&BukeHeap> {
        self.modules.get(id.0 as usize)?.buke.as_ref()
    }

    /// The heap of module `id`, created with the module's quotas if it has none yet (for the
    /// REPL, which keeps its own values in it). `None` for an unknown or unloaded module.
    pub fn buke_heap_mut(&mut self, id: ModuleId) -> Option<&mut BukeHeap> {
        let s = self.modules.get_mut(id.0 as usize).filter(|s| s.loaded)?;
        let q = s.buke_quota;
        Some(s.buke.get_or_insert_with(|| BukeHeap::new(q)))
    }
}
