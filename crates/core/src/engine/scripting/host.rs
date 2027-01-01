//! `ScriptHost`: the host state every script call sees (`HostRegistry<ScriptHost>`), and the
//! table of loaded modules used for cross-module calls.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;

use efevm::{Exit, ExportKind, Instance, Module, SpawnError, Trap};
use hecs::{Entity, World};

use super::system_plan::{CallTarget, SystemPlan};
use super::types::{LogLevel, LogLine, ModuleId, PackageInfo, ScriptEvent, ScriptEventError, SpawnedBy};
use crate::engine::{
    commands::Commands,
    input::InputState,
    time::Time,
    types::{CompError, TypeRegistry},
};

/// Returns whether `module` could call `ScriptHost::spawn` (directly through
/// `engine.world.spawn`, or indirectly through any non-built-in host function).
fn module_may_spawn(module: &Module) -> bool {
    module.data().imports.iter().any(|imp| {
        !(imp.namespace == "buke"
            || (imp.namespace == "engine.world" && imp.name != "spawn")
            || matches!(
                imp.namespace.as_str(),
                "engine.script"
                    | "engine.random"
                    | "engine.math"
                    | "engine.input"
                    | "engine.time"
                    | "engine.events"
                    | "engine.log"
                    | "engine.mods"
                    | "engine.native"
            ))
    })
}

/// Inline buffer for VM call results (up to 8 values without heap allocation).
pub(crate) struct CallResults {
    inline: [u64; 8],
    len: usize,
    overflow: Vec<u64>,
}

impl CallResults {
    pub(crate) const fn empty() -> Self {
        CallResults { inline: [0; 8], len: 0, overflow: Vec::new() }
    }

    pub(crate) fn from_slice(src: &[u64]) -> Self {
        if src.len() <= 8 {
            let mut inline = [0u64; 8];
            inline[..src.len()].copy_from_slice(src);
            CallResults { inline, len: src.len(), overflow: Vec::new() }
        } else {
            CallResults { inline: [0; 8], len: src.len(), overflow: src.to_vec() }
        }
    }

    pub(crate) fn as_slice(&self) -> &[u64] {
        if self.len <= 8 { &self.inline[..self.len] } else { &self.overflow }
    }

    pub(crate) fn first(&self) -> Option<&u64> {
        self.as_slice().first()
    }
}

/// At most this many log lines are kept per frame; the rest are dropped.
pub(crate) const MAX_LOG_LINES: usize = 1000;
/// At most this many script events can be sent per frame (all events together).
/// Pool of reserved spawn entities per module: initial and bounds (docs/PARALLEL_SPEC.md 7.5).
pub(crate) const MIN_POOL: usize = 64;
pub(crate) const MAX_POOL: usize = 65536;
pub(crate) const MAX_EVENTS: usize = 4096;

/// File watch of a hot-reloaded module (native only).
#[cfg(not(target_family = "wasm"))]
pub(crate) struct Watch {
    /// The file is a `.efmod` package (else a bare `.efvm` module).
    pub package: bool,
    /// `path` is a `.efa` source: the watch covers every `.efa` file in its directory tree, and
    /// a change recompiles it through the cache.
    pub source: bool,
    pub path: std::path::PathBuf,
    pub stamp: super::stamp::Stamp,
}

/// A loaded (or unloaded: `loaded == false`) module. Slots are never reused, so a
/// [`ModuleId`] stays valid (and says "unloaded") forever.
pub(crate) struct ModuleSlot {
    pub name: String,
    pub module: Module,
    /// `None` while the module runs (re-entrance guard) and after unload.
    pub instance: Option<Instance<ScriptHost>>,
    pub loaded: bool,
    pub version: u32,
    /// Incremented on every in-place reload (`clear_for_reload`) so targeted events and plugin
    /// state bound to an older instance of the same [`ModuleId`] can be discarded.
    pub generation: u64,
    /// Units per frame.
    pub budget: u64,
    /// `Limits::max_memory_pages` of the instance.
    pub memory_pages: u32,
    /// Whether this module's instance may run on the JIT: true for game modules, the grant's
    /// `jit` for mods (the engine-wide `ScriptBackend` still has the last word).
    pub jit: bool,
    /// The current instance's native code is registered AOT code.
    pub aot: bool,
    /// Units left this frame.
    pub remaining: u64,
    /// Import namespace prefixes this module may use; `None` = all (game modules).
    pub allowed: Option<Vec<String>>,
    pub pending_init: bool,
    /// Set by an explicit in-place reload; `run_phase` resets this module's `Script.state` to 0
    /// before building the next frame snapshot.
    pub state_reset_pending: bool,
    /// State of `engine.random` of this module (xorshift64*, never 0).
    pub rng: u64,
    /// Whether this module can call `ScriptHost::spawn` (false only when every import is in a
    /// known non-spawning engine/`buke` namespace, avoiding 64 wasted reserve+despawn ops/frame).
    pub may_spawn: bool,
    /// Entities reserved for `engine.world.spawn` this frame (capacity kept across frames).
    pub spawn_pool: VecDeque<Entity>,
    /// How many entities to reserve for the next frame.
    pub pool_size: usize,
    /// Number of entities reserved into `spawn_pool` at the start of the current frame.
    pub pool_initial: usize,
    /// Precomputed `init() -> ()` target for steady-state dispatch.
    pub init_target: CallTarget,
    /// Compiled scheduling plan for conventional `frame`, explicit frame systems and entity scripts.
    pub system_plan: SystemPlan,
    /// Cached entity script entry targets `(name, target)`, cleared on reload/unload.
    pub entry_targets: Vec<(String, CallTarget)>,
    /// Precomputed section-13 provide descriptors, sorted by name.
    pub provides: Vec<Arc<super::provides::ProvideMeta>>,
    /// Approved external native provider state (`None` for script-only mods and game modules).
    pub external: Option<super::external_provider::ExternalSlot>,
    /// Backend selection made once at load for format 3 mods (`None` for formats 1/2 and game modules).
    pub native_selection: Option<super::packages::NativeSelection>,
    /// Call statistics, present only while the host measures providers.
    pub(super) provider_measurement: Option<super::provider_stats::CallStats>,
    /// Doc of the namespace the mod's provides live in (only used with section 13).
    pub doc: String,
    /// What a loaded `.efmod` package adds (manifest, grant, assets); `None` for game modules
    /// and bare `load_mod` mods.
    pub package: Option<PackageInfo>,
    /// The module's Buke heap, created on the first `buke.*` call; dropped at unload.
    #[cfg(feature = "buke")]
    pub buke: Option<super::buke_rt::BukeHeap>,
    /// Heap limits (the grant's for packaged mods, the defaults otherwise).
    #[cfg(feature = "buke")]
    pub buke_quota: super::buke_rt::BukeQuota,
    /// Precise GC roots of the module's compiled code (see `Scripting::set_buke_roots`).
    #[cfg(feature = "buke")]
    pub buke_roots: Option<Arc<super::buke_rt::RootMaps>>,
    /// Complete runtime metadata of the module's compiled code (see `Scripting::set_buke_meta`).
    /// `None` for legacy v1 or metadata-less modules.
    #[cfg(feature = "buke")]
    pub buke_meta: Option<Arc<buke::metadata::RuntimeMeta>>,
    /// Cooperative task scheduler state and whether this module imports task host functions.
    #[cfg(feature = "buke")]
    pub buke_tasks: super::buke_tasks::SlotTasks,
    /// REPL session slot: the export to run once at the next phase (after the pending inits).
    #[cfg(feature = "buke")]
    pub repl_call: Option<String>,
    /// What that run returned (first result bits), or the failure text.
    #[cfg(feature = "buke")]
    pub repl_result: Option<Result<Vec<u64>, String>>,
    #[cfg(not(target_family = "wasm"))]
    pub watch: Option<Watch>,
}

/// Why a call into a module failed.
#[derive(Debug)]
pub(crate) enum RunError {
    NoModule,
    Unloaded(String),
    Busy(String),
    /// The module belongs to another lane (cannot happen: lanes are closed under imports).
    OtherLane(String),
    OutOfBudget,
    Yielded,
    Spawn(SpawnError),
    /// Trap text with function names from the names section.
    Trap(String),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunError::NoModule => f.write_str("no such module"),
            RunError::Unloaded(n) => write!(f, "module {n} unloaded"),
            RunError::Busy(n) => write!(f, "module {n} is already running (re-entrant call)"),
            RunError::OtherLane(n) => write!(f, "module {n} runs in another lane"),
            RunError::OutOfBudget => f.write_str("out of budget"),
            RunError::Yielded => f.write_str("function yielded"),
            RunError::Spawn(e) => write!(f, "cannot call: {e}"),
            RunError::Trap(t) => f.write_str(t),
        }
    }
}

/// The start state of the `engine.random` stream of module `name`: a mix of the engine's seed
/// and the name (FNV-1a), so every module has its own stream and the result does not depend on
/// which thread runs it.
pub(crate) fn seed_for(name: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let s = h ^ 0x2545_F491_4F6C_DD1D;
    if s == 0 { 0x9E37_79B9_7F4A_7C15 } else { s }
}

/// Name of function `func` (module index space) from the names section or the exports.
pub(crate) fn function_name(module: &Module, func: u32) -> String {
    let d = module.data();
    if let Some((_, n)) = d.names.funcs.iter().find(|(i, _)| *i == func) {
        return n.clone();
    }
    if let Some(e) = d.exports.iter().find(|e| e.kind == ExportKind::Func(func)) {
        return e.name.clone();
    }
    format!("func#{func}")
}

/// `file:line:column` of the lines entry with the greatest instruction index <= `inst`.
fn source_position(module: &Module, func: u32, inst: u32) -> Option<String> {
    let lines = &module.data().lines;
    let fl = lines.funcs.iter().find(|f| f.func == func)?;
    let e = fl.entries.iter().filter(|e| e.inst <= inst).max_by_key(|e| e.inst)?;
    let file = lines.files.get(e.file as usize)?;
    Some(format!("{file}:{}:{}", e.line, e.column))
}

impl ModuleSlot {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        name: String,
        module: Module,
        instance: Instance<ScriptHost>,
        version: u32,
        budget: u64,
        memory_pages: u32,
        jit: bool,
        aot: bool,
        allowed: Option<Vec<String>>,
        doc: String,
        pending_init: bool,
        system_plan: SystemPlan,
    ) -> Self {
        #[cfg(feature = "buke")]
        let buke_tasks = super::buke_tasks::SlotTasks::for_module(&module);
        let init_target = super::system_plan::resolve_target(&module, "init", &[], &[]);
        let provides = super::provides::build_provides(&module, None, None);
        let may_spawn = module_may_spawn(&module);
        let rng = seed_for(&name);
        ModuleSlot {
            name,
            module,
            instance: Some(instance),
            loaded: true,
            version,
            generation: 0,
            budget,
            memory_pages,
            jit,
            aot,
            remaining: budget,
            allowed,
            pending_init,
            state_reset_pending: false,
            rng,
            may_spawn,
            spawn_pool: Default::default(),
            pool_size: MIN_POOL,
            pool_initial: 0,
            init_target,
            system_plan,
            entry_targets: Vec::new(),
            provides,
            external: None,
            native_selection: None,
            provider_measurement: None,
            doc,
            package: None,
            #[cfg(feature = "buke")]
            buke: None,
            #[cfg(feature = "buke")]
            buke_quota: super::buke_rt::BukeQuota::default(),
            #[cfg(feature = "buke")]
            buke_roots: None,
            #[cfg(feature = "buke")]
            buke_meta: None,
            #[cfg(feature = "buke")]
            buke_tasks,
            #[cfg(feature = "buke")]
            repl_call: None,
            #[cfg(feature = "buke")]
            repl_result: None,
            #[cfg(not(target_family = "wasm"))]
            watch: None,
        }
    }

    pub(super) fn refresh_targets(&mut self) {
        self.may_spawn = module_may_spawn(&self.module);
        self.init_target = super::system_plan::resolve_target(&self.module, "init", &[], &[]);
        self.entry_targets.clear();
        let unavailable = self.unavailable_reason_msg();
        self.provides =
            super::provides::build_provides(&self.module, self.external.as_ref().map(|e| e.fn_map.as_slice()), unavailable.as_deref());
    }

    fn unavailable_reason_msg(&self) -> Option<String> {
        let sel = self.native_selection.as_ref()?;
        (sel.backend == super::packages::NativeBackend::UnavailableStub).then(|| sel.unavailable_detail(None))
    }

    pub(super) fn refresh_external_provides(&mut self, host_target: Option<&str>) {
        let unavailable = self
            .native_selection
            .as_ref()
            .and_then(|sel| (sel.backend == super::packages::NativeBackend::UnavailableStub).then(|| sel.unavailable_detail(host_target)));
        self.provides =
            super::provides::build_provides(&self.module, self.external.as_ref().map(|e| e.fn_map.as_slice()), unavailable.as_deref());
    }

    pub(super) fn clear_for_unload(&mut self) {
        self.loaded = false;
        self.instance = None;
        self.external = None;
        self.native_selection = None;
        self.provider_measurement = None;
        self.package = None;
        self.state_reset_pending = false;
        self.may_spawn = false;
        self.init_target = CallTarget::Missing;
        self.system_plan = SystemPlan::empty();
        self.entry_targets.clear();
        self.provides.clear();
        #[cfg(feature = "buke")]
        {
            self.buke = None;
            self.buke_roots = None;
            self.buke_meta = None;
            self.buke_tasks.clear();
        }
        #[cfg(not(target_family = "wasm"))]
        {
            self.watch = None;
        }
    }

    pub(super) fn clear_for_reload(
        &mut self,
        module: Module,
        instance: Instance<ScriptHost>,
        aot: bool,
        version: u32,
        system_plan: SystemPlan,
    ) {
        #[cfg(feature = "buke")]
        self.buke_tasks.reset_for_module(&module);
        self.module = module;
        self.instance = Some(instance);
        self.aot = aot;
        self.version = version;
        self.generation = self.generation.wrapping_add(1);
        self.pending_init = true;
        self.state_reset_pending = true;
        self.system_plan = system_plan;
        self.refresh_targets();
        // The new instance has fresh memory, so every handle of the old heap (and the old
        // module's root maps) is meaningless: both are replaced, only now that linking succeeded.
        #[cfg(feature = "buke")]
        {
            self.buke = None;
            self.buke_roots = None;
            self.buke_meta = None;
        }
    }
}

pub(crate) fn format_trap(module: &Module, trap: &Trap, trace: &[(u32, u32)]) -> String {
    let mut s = trap.to_string();
    for (func, pc) in trace {
        match source_position(module, *func, *pc) {
            Some(pos) => s.push_str(&format!("\n    at {} ({pos})", function_name(module, *func))),
            None => s.push_str(&format!("\n    at {} (instruction {pc})", function_name(module, *func))),
        }
    }
    s
}

/// The read-only snapshot of the engine every lane sees during the script phase (shared as an
/// `Arc<FrameView>`). The world is moved in (`mem::take`) before the phase and back afterwards,
/// so the scripting side needs no unsafe code.
pub(crate) struct FrameView {
    pub world: World,
    pub types: Arc<TypeRegistry>,
    pub time: Time,
    pub input: InputState,
    /// Script events readable this frame.
    pub events_in: Vec<ScriptEvent>,
    /// Script events readable this frame by one module only: `(module id, event)`.
    pub events_to: Vec<(u32, ScriptEvent)>,
    /// Events scripts may not send.
    pub host_only: Arc<std::collections::HashSet<String>>,
    /// Registered events and their payload sizes (qualified name).
    pub event_sizes: Arc<BTreeMap<String, usize>>,
    /// Name of every module slot, by id (for error messages about modules outside a lane).
    pub module_names: Arc<[String]>,
    /// `(module id, entity)` of every `Script`, sorted by module (stable, so entity order stays).
    pub jobs: Vec<(u32, Entity)>,
    /// Runtime role snapshotted once at the start of the scripting phase.
    pub role: Option<efemod::Role>,
}

impl FrameView {
    /// Creates an empty placeholder snapshot stored in idle lane hosts between frames.
    pub(crate) fn empty() -> Self {
        FrameView {
            world: World::new(),
            types: Arc::new(TypeRegistry::new()),
            time: Time::default(),
            input: InputState::default(),
            events_in: Vec::new(),
            events_to: Vec::new(),
            host_only: Arc::new(std::collections::HashSet::new()),
            event_sizes: Arc::new(BTreeMap::new()),
            module_names: Arc::from([]),
            jobs: Vec::new(),
            role: None,
        }
    }
}

/// The state host functions see while a lane of scripts runs (the `H` of the VM).
///
/// Every lane has its own value: the world is the frozen snapshot ([`FrameView`]); `set` is
/// buffered (with read-your-own-writes) and applied at the merge, structural changes go through
/// `commands`, spawns come from a pre-reserved pool per module. Nothing here is shared between
/// lanes, so lanes can run on different threads without any ordering dependence.
pub struct ScriptHost {
    pub(crate) frame: Arc<FrameView>,
    /// Index of this lane in `Scripting::lanes`.
    pub(crate) lane_id: usize,
    /// Shared map from module id to `(lane_id, local_slot_index)`.
    pub(crate) module_owner: Arc<[(u32, u32)]>,
    /// The slots of this lane's modules only (dense; `None` only while outside a script phase).
    pub(crate) slots: Vec<Option<ModuleSlot>>,
    /// Buffered `engine.world.set` calls, in call order.
    pub(crate) writes: Vec<(Entity, u32, Vec<u8>)>,
    /// Latest entry of `writes` per `(entity, component)`, for read-your-own-writes.
    pub(crate) write_index: HashMap<(Entity, u32), usize>,
    /// While true, pending `init`s stay pending (the editor is frozen in Edit / Pause).
    pub(crate) defer_init: bool,
    pub(crate) commands: Commands,
    /// New `Script.state` values, applied at the merge.
    pub(crate) script_state: Vec<(Entity, i64)>,
    /// Script events sent this frame (readable next frame), capped per lane.
    pub(crate) events_out: Vec<ScriptEvent>,
    /// Sends refused by the cap in this lane.
    pub(crate) dropped_events: usize,
    pub(crate) logs: Vec<LogLine>,
    /// `(key, text)` warnings that are logged once per key (deduplicated at the merge).
    pub(crate) warns: Vec<(String, String)>,
    /// Spawns refused because the module's pool was empty, per module.
    pub(crate) overflow: BTreeMap<ModuleId, u64>,
    pub(crate) current: Option<ModuleId>,
    /// Reusable temporary buffers for cross-mod calls that copy slice/struct arguments.
    pub(crate) provide_scratch: Vec<super::provides::ProvideScratch>,
}

impl ScriptHost {
    pub(crate) fn lane(frame: Arc<FrameView>, lane_id: usize, module_owner: Arc<[(u32, u32)]>, slots_cap: usize, defer_init: bool) -> Self {
        ScriptHost {
            frame,
            lane_id,
            module_owner,
            slots: Vec::with_capacity(slots_cap),
            writes: Vec::new(),
            write_index: HashMap::new(),
            defer_init,
            commands: Commands::new(),
            script_state: Vec::new(),
            events_out: Vec::new(),
            dropped_events: 0,
            logs: Vec::new(),
            warns: Vec::new(),
            overflow: BTreeMap::new(),
            current: None,
            provide_scratch: Vec::new(),
        }
    }

    /// Clears per-frame output buffers while retaining allocations for reuse in the next frame.
    pub(crate) fn prepare_for_frame(&mut self, frame: Arc<FrameView>, lane_id: usize, module_owner: Arc<[(u32, u32)]>, defer_init: bool) {
        self.frame = frame;
        self.lane_id = lane_id;
        self.module_owner = module_owner;
        self.defer_init = defer_init;
        self.slots.clear();
        self.writes.clear();
        self.write_index.clear();
        self.script_state.clear();
        self.events_out.clear();
        self.dropped_events = 0;
        self.logs.clear();
        self.warns.clear();
        self.overflow.clear();
        self.current = None;
    }

    /// Releases this lane's reference to the active frame snapshot, keeping buffer capacities.
    pub(crate) fn release_frame(&mut self, empty: Arc<FrameView>) {
        self.frame = empty;
    }

    /// Local slot index of module `id` if it belongs to this lane.
    pub(crate) fn local_index(&self, id: ModuleId) -> Option<usize> {
        let &(lane, local) = self.module_owner.get(id.0 as usize)?;
        (lane as usize == self.lane_id).then_some(local as usize)
    }

    /// Local slot index of module `id`, or the reason it is not available.
    pub(crate) fn slot_index(&self, id: ModuleId) -> Result<usize, RunError> {
        let Some(&(lane, local)) = self.module_owner.get(id.0 as usize) else {
            return Err(RunError::NoModule);
        };
        if lane as usize != self.lane_id {
            return Err(RunError::OtherLane(self.frame.module_names.get(id.0 as usize).cloned().unwrap_or_default()));
        }
        let local = local as usize;
        if self.slots.get(local).and_then(Option::as_ref).is_some() { Ok(local) } else { Err(RunError::NoModule) }
    }

    /// The slot of module `id` if it belongs to this lane.
    pub(crate) fn slot(&self, id: ModuleId) -> Option<&ModuleSlot> {
        let local = self.local_index(id)?;
        self.slots.get(local).and_then(Option::as_ref)
    }

    /// The mutable slot of module `id` if it belongs to this lane.
    pub(crate) fn slot_mut(&mut self, id: ModuleId) -> Option<&mut ModuleSlot> {
        let local = self.local_index(id)?;
        self.slots.get_mut(local).and_then(Option::as_mut)
    }

    /// The slot of module `id`, or the reason it is not available.
    pub(crate) fn slot_checked(&self, id: ModuleId) -> Result<&ModuleSlot, RunError> {
        let local = self.slot_index(id)?;
        Ok(self.slots[local].as_ref().expect("checked above"))
    }

    pub(crate) fn take_provide_scratch(&mut self) -> super::provides::ProvideScratch {
        self.provide_scratch.pop().unwrap_or_default()
    }

    pub(crate) fn return_provide_scratch(&mut self, scratch: super::provides::ProvideScratch) {
        if self.provide_scratch.len() < 8 {
            self.provide_scratch.push(scratch);
        }
    }

    /// The next pseudo-random 64 bits of the current module's stream (xorshift64*; never 0).
    pub(crate) fn next_random(&mut self) -> u64 {
        let Some(id) = self.current else { return 0 };
        let Some(slot) = self.slot_mut(id) else { return 0 };
        let mut x = slot.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        slot.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Reseed the current module's `engine.random` stream. Seed 0 is mapped to a fixed non-zero value.
    pub(crate) fn seed_random(&mut self, seed: u64) {
        if let Some(id) = self.current
            && let Some(slot) = self.slot_mut(id)
        {
            slot.rng = if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed };
        }
    }

    /// The world snapshot (the state at the start of the script phase; empty outside it).
    pub fn world(&self) -> &World {
        &self.frame.world
    }

    /// Overwrite, in place, the existing component `id` of `e` with `bytes`. Buffered: the
    /// write is applied when the lanes merge, but this lane reads it back at once (reading your
    /// own writes); other lanes see the start-of-phase value. The checks run against the
    /// snapshot (structure is frozen during the phase, so they still hold at the merge).
    pub fn set_component(&mut self, e: Entity, id: u32, bytes: &[u8]) -> Result<(), CompError> {
        let frame = self.frame.clone();
        if !frame.world.contains(e) {
            return Err(CompError::NoEntity);
        }
        let entry = frame.types.component(id)?;
        if !entry.has(&frame.world, e) {
            return Err(CompError::Missing(entry.name().to_string()));
        }
        if bytes.len() != entry.size() as usize {
            return Err(CompError::WrongSize { name: entry.name().to_string(), expected: entry.size(), got: bytes.len() });
        }
        self.write_index.insert((e, id), self.writes.len());
        self.writes.push((e, id, bytes.to_vec()));
        Ok(())
    }

    /// The bytes of component `id` of `e`: this lane's latest buffered write, else the snapshot.
    pub(crate) fn read_component(&self, e: Entity, id: u32) -> Result<Vec<u8>, CompError> {
        let entry = self.frame.types.component(id)?;
        if !self.frame.world.contains(e) {
            return Err(CompError::NoEntity);
        }
        if let Some(&i) = self.write_index.get(&(e, id)) {
            return Ok(self.writes[i].2.clone());
        }
        let mut buf = vec![0u8; entry.size() as usize];
        entry.read(&self.frame.world, e, &mut buf)?;
        Ok(buf)
    }

    /// Deferred world changes; applied after the stage, in order.
    pub fn commands_mut(&mut self) -> &mut Commands {
        &mut self.commands
    }

    /// Take an entity from the current module's pre-reserved spawn pool and queue making it
    /// alive (empty). `None` when the pool is empty (counted as an overflow, warned once per
    /// frame and module) or no module is running.
    pub fn spawn(&mut self) -> Option<Entity> {
        let id = self.current?;
        let e = self.slot_mut(id).and_then(|s| s.spawn_pool.pop_front());
        match e {
            Some(e) => {
                self.commands.spawn_reserved_with(e, (SpawnedBy::new(id),));
                Some(e)
            }
            None => {
                let n = self.overflow.entry(id).or_insert(0);
                *n += 1;
                if *n == 1 {
                    let name = self.module_name(id).unwrap_or("?").to_string();
                    self.log(
                        LogLevel::Warn,
                        format!(
                            "[{name}] spawn pool is empty; engine.world.spawn returns the null handle (the pool grows for the next frame)"
                        ),
                    );
                }
                None
            }
        }
    }

    pub fn types(&self) -> &TypeRegistry {
        &self.frame.types
    }

    /// A copy of the engine's time for this frame.
    pub fn time(&self) -> &Time {
        &self.frame.time
    }

    /// A copy of the engine's input state for this frame.
    pub fn input(&self) -> &InputState {
        &self.frame.input
    }

    /// Broadcast script events readable this frame. Events sent to one module
    /// ([`Ctx::send_script_event_to`](crate::engine::schedule::Ctx::send_script_event_to),
    /// [`Ctx::send_script_event_to_now`](crate::engine::schedule::Ctx::send_script_event_to_now))
    /// are not included; [`events_named`](Self::events_named) yields them for the module they
    /// target.
    pub fn events(&self) -> &[ScriptEvent] {
        &self.frame.events_in
    }

    /// The payloads of the script events `event` (`namespace.name`) readable this frame, in
    /// send order: the broadcast ones, then those sent to the running module with
    /// `send_script_event_to` or `send_script_event_to_now`. Entries whose length differs from
    /// the registered payload size are skipped.
    pub fn events_named<'a>(&'a self, event: &'a str) -> impl Iterator<Item = &'a [u8]> + 'a {
        let size = self.frame.event_sizes.get(event).copied();
        let me = self.current.map(|m| m.0);
        let broadcast = self.frame.events_in.iter();
        let targeted = self.frame.events_to.iter().filter(move |(m, _)| Some(*m) == me).map(|(_, e)| e);
        broadcast.chain(targeted).filter(move |e| e.event == event && Some(e.payload.len()) == size).map(|e| e.payload.as_slice())
    }

    /// Send the script event `event` (`namespace.name`, registered) with `payload` (exactly the
    /// registered payload struct's size; empty for an event without payload); readable next
    /// frame by scripts and Rust systems. An unregistered event or a payload of the wrong size
    /// is refused. Counts against the 4096 events per frame cap like a script's send: beyond
    /// it the event is dropped (and counted, `Scripting::dropped_events_last_frame`), which is
    /// not an error. The cap is applied when the lanes merge, in lane order.
    pub fn send_event(&mut self, event: &str, payload: &[u8]) -> Result<(), ScriptEventError> {
        match self.frame.event_sizes.get(event) {
            None => return Err(ScriptEventError::Unknown { event: event.to_string() }),
            Some(&n) if n != payload.len() => {
                return Err(ScriptEventError::Payload { event: event.to_string(), expected: n, got: payload.len() });
            }
            Some(_) => {}
        }
        self.queue_event(ScriptEvent { event: event.to_string(), payload: payload.to_vec() });
        Ok(())
    }

    /// Whether scripts may not send the event `qualified` (see `Scripting::set_host_only_event`).
    pub(crate) fn is_host_only_event(&self, qualified: &str) -> bool {
        self.frame.host_only.contains(qualified)
    }

    /// Queue an already checked event, or count it as dropped over the cap.
    pub(crate) fn queue_event(&mut self, ev: ScriptEvent) {
        if self.events_out.len() < MAX_EVENTS {
            self.events_out.push(ev);
        } else {
            self.dropped_events += 1;
        }
    }

    /// The module whose code is running now, if any.
    pub fn current_module(&self) -> Option<ModuleId> {
        self.current
    }

    /// Whether module `id` is a mod, that is, limited to the namespaces of its grant (a game
    /// module may import anything). Host functions of plugins use this for their own access rules.
    pub fn is_mod(&self, id: ModuleId) -> bool {
        self.slot(id).is_some_and(|s| s.allowed.is_some())
    }

    /// Name of module `id`.
    pub fn module_name(&self, id: ModuleId) -> Option<&str> {
        self.frame.module_names.get(id.0 as usize).map(String::as_str)
    }

    /// Reload generation of module `id` (if loaded in this lane). Changes on every in-place
    /// reload, so plugins can drop handles and state from an older instance.
    pub fn module_generation(&self, id: ModuleId) -> Option<u64> {
        self.slot(id).filter(|s| s.loaded).map(|s| s.generation)
    }

    /// Log a line (emitted through the engine logger after the stage).
    pub fn log(&mut self, level: LogLevel, text: impl Into<String>) {
        if self.logs.len() < MAX_LOG_LINES {
            self.logs.push(LogLine { level, text: text.into() });
        }
    }

    /// A warning logged once per `key` (ever), however many lanes ask.
    pub(crate) fn warn_once(&mut self, key: String, text: String) {
        self.warns.push((key, text));
    }

    /// Call export `export` of module `id` with raw argument bits, from the module's
    /// remaining budget. The instance is taken out of its slot while it runs, so calling a
    /// module that is already running (directly or through another module) is a clean error.
    pub(crate) fn run_export(&mut self, id: ModuleId, export: &str, args: &[u64]) -> Result<CallResults, RunError> {
        #[cfg(feature = "buke")]
        let ctx: RunCtx = Some((super::buke_rt::ExecutionContext::sync_spawn(), super::buke_rt::TaskOrigin::default()));
        #[cfg(not(feature = "buke"))]
        let ctx: RunCtx = ();
        self.run_inner(id, Target::Export(export), args, 0, &[], None, ctx)
    }

    #[cfg(feature = "buke")]
    pub(crate) fn run_export_with_ctx(&mut self, id: ModuleId, export: &str, args: &[u64], ctx: RunCtx) -> Result<CallResults, RunError> {
        self.run_inner(id, Target::Export(export), args, 0, &[], None, ctx)
    }

    /// Call function `func` (module index space) of module `id`: the same as
    /// [`run_export`](Self::run_export) but by index, for precomputed call targets.
    pub(crate) fn run_func(&mut self, id: ModuleId, func: u32, args: &[u64]) -> Result<CallResults, RunError> {
        #[cfg(feature = "buke")]
        let ctx: RunCtx = Some((super::buke_rt::ExecutionContext::sync_spawn(), super::buke_rt::TaskOrigin::default()));
        #[cfg(not(feature = "buke"))]
        let ctx: RunCtx = ();
        self.run_inner(id, Target::Func(func), args, 0, &[], None, ctx)
    }

    #[cfg(feature = "buke")]
    pub(crate) fn run_func_with_ctx(&mut self, id: ModuleId, func: u32, args: &[u64], ctx: RunCtx) -> Result<CallResults, RunError> {
        self.run_inner(id, Target::Func(func), args, 0, &[], None, ctx)
    }

    /// Run a scalar-only provide for a call from another module (zero allocations).
    pub(crate) fn run_provide_scalar(&mut self, id: ModuleId, func: u32, args: &[u64], units: u64) -> Result<CallResults, RunError> {
        #[cfg(feature = "buke")]
        let ctx: RunCtx = Some((super::buke_rt::ExecutionContext::sync_none(), super::buke_rt::TaskOrigin::default()));
        #[cfg(not(feature = "buke"))]
        let ctx: RunCtx = ();
        self.run_inner(id, Target::Func(func), args, units, &[], None, ctx)
    }

    /// Run a provide for a call from another module (the copy ABI, e8-design section 7):
    /// charge `call.units` from the module's remaining budget, write the copied arguments into
    /// the module's memory, run `call.func` and, only after a normal return, read the ranges
    /// marked `back` out into `back_out` (in order).
    pub(crate) fn run_provide_into(
        &mut self,
        id: ModuleId,
        call: &ProvideCall<'_>,
        back_out: &mut Vec<Vec<u8>>,
    ) -> Result<CallResults, RunError> {
        #[cfg(feature = "buke")]
        let ctx: RunCtx = Some((super::buke_rt::ExecutionContext::sync_none(), super::buke_rt::TaskOrigin::default()));
        #[cfg(not(feature = "buke"))]
        let ctx: RunCtx = ();
        self.run_inner(id, Target::Func(call.func), call.args, call.units, call.copies, Some(back_out), ctx)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_inner(
        &mut self,
        id: ModuleId,
        target: Target<'_>,
        args: &[u64],
        units: u64,
        copies: &[CopyIn],
        back_out: Option<&mut Vec<Vec<u8>>>,
        #[cfg_attr(not(feature = "buke"), allow(unused_variables))] ctx: RunCtx,
    ) -> Result<CallResults, RunError> {
        let local = self.slot_index(id)?;
        let slot = self.slots[local].as_mut().expect("checked above");
        if !slot.loaded {
            return Err(RunError::Unloaded(slot.name.clone()));
        }
        if slot.instance.is_none() {
            return Err(RunError::Busy(slot.name.clone()));
        }
        if slot.remaining < units {
            return Err(RunError::OutOfBudget);
        }
        slot.remaining -= units;
        let mut inst = slot.instance.take().expect("checked above");
        let budget = slot.remaining;
        let mut written = Ok(());
        for c in copies {
            if let Err(t) = inst.memory_mut().write(c.dst, &c.data) {
                written = Err(RunError::Trap(format!("{t} (copying an argument into the scratch region of module {})", slot.name)));
                break;
            }
        }
        let (result, spent) = match written {
            Ok(()) => {
                #[cfg(feature = "buke")]
                let saved_ctx = {
                    let slot = self.slots[local].as_mut().expect("slot stays in the lane");
                    let (exec_ctx, origin) = match ctx {
                        // The code that runs is always the slot's current generation: tasks with another
                        // one are cancelled as leftovers of a reload.
                        Some((c, o)) => (c, super::buke_rt::TaskOrigin { module_generation: slot.generation, ..o }),
                        None => (super::buke_rt::ExecutionContext::sync_none(), super::buke_rt::TaskOrigin::default()),
                    };
                    let prev_ctx = slot.buke_tasks.tasks.replace_context(exec_ctx);
                    let prev_origin = slot.buke_tasks.tasks.replace_origin(origin);
                    let prev_active = slot.buke_tasks.tasks.replace_active(None);
                    let prev_active_origin = slot.buke_tasks.tasks.replace_active_origin(None);
                    (prev_ctx, prev_origin, prev_active, prev_active_origin)
                };
                let prev = self.current.replace(id);
                let r = drive(&mut inst, target, args, self, budget);
                self.current = prev;
                #[cfg(feature = "buke")]
                {
                    let slot = self.slots[local].as_mut().expect("slot stays in the lane");
                    slot.buke_tasks.tasks.replace_active_origin(saved_ctx.3);
                    slot.buke_tasks.tasks.replace_active(saved_ctx.2);
                    slot.buke_tasks.tasks.replace_origin(saved_ctx.1);
                    slot.buke_tasks.tasks.restore_context(saved_ctx.0);
                }
                r
            }
            Err(e) => (Err(e), 0),
        };
        let mut result = result;
        if result.is_ok()
            && let Some(back) = back_out
        {
            back.clear();
            for c in copies.iter().filter(|c| c.back) {
                let mut buf = vec![0u8; c.data.len()];
                match inst.memory().read(c.dst, &mut buf) {
                    Ok(()) => back.push(buf),
                    Err(t) => {
                        result = Err(RunError::Trap(t.to_string()));
                        break;
                    }
                }
            }
        }
        let slot = self.slots[local].as_mut().expect("slot stays in the lane");
        slot.remaining = slot.remaining.saturating_sub(spent);
        if matches!(result, Err(RunError::OutOfBudget)) {
            slot.remaining = 0;
        }
        slot.instance = Some(inst);
        result
    }
}

/// What to start in a module.
#[derive(Clone, Copy)]
enum Target<'a> {
    Export(&'a str),
    Func(u32),
}

#[cfg(feature = "buke")]
type RunCtx = Option<(super::buke_rt::ExecutionContext, super::buke_rt::TaskOrigin)>;
#[cfg(not(feature = "buke"))]
type RunCtx = ();

/// One argument range copied into a provider's scratch region.
pub(crate) struct CopyIn {
    /// Address in the provider's memory.
    pub dst: u64,
    pub data: Vec<u8>,
    /// Copy the range back to the caller after a normal return.
    pub back: bool,
}

/// Everything [`ScriptHost::run_provide_into`] needs for one copy-ABI call.
pub(crate) struct ProvideCall<'a> {
    pub func: u32,
    /// Raw argument slots as the provider's function takes them (pointers already rewritten).
    pub args: &'a [u64],
    pub copies: &'a [CopyIn],
    /// Budget units to charge before the run.
    pub units: u64,
}

fn drive(
    inst: &mut Instance<ScriptHost>,
    target: Target<'_>,
    args: &[u64],
    host: &mut ScriptHost,
    budget: u64,
) -> (Result<CallResults, RunError>, u64) {
    let spawned = match target {
        Target::Export(name) => inst.spawn(name, args),
        Target::Func(f) => inst.spawn_func(f, args),
    };
    let fiber = match spawned {
        Ok(f) => f,
        Err(e) => return (Err(RunError::Spawn(e)), 0),
    };
    #[cfg(feature = "buke")]
    let (result, units) = {
        let (outcome, units) = super::buke_tasks::drive_host_buke(inst, fiber, host, budget);
        let result = match outcome {
            super::buke_tasks::DriveOutcomeBuf::Done(r) => Ok(r),
            super::buke_tasks::DriveOutcomeBuf::Trap(trap, trace) => Err(RunError::Trap(format_trap(inst.module(), &trap, &trace))),
            super::buke_tasks::DriveOutcomeBuf::OutOfBudget => Err(RunError::OutOfBudget),
            super::buke_tasks::DriveOutcomeBuf::UnrecognizedYield => Err(RunError::Yielded),
            super::buke_tasks::DriveOutcomeBuf::Waiting(w) => {
                inst.remove_fiber(w.fiber);
                Err(RunError::Yielded)
            }
            super::buke_tasks::DriveOutcomeBuf::Exit(code) => {
                if let Some(id) = host.current
                    && let Some(slot) = host.slot_mut(id)
                {
                    slot.buke_tasks.tasks.cancel_all(inst);
                }
                Err(RunError::Trap(format!("buke: exited with code {code}")))
            }
            super::buke_tasks::DriveOutcomeBuf::TaskLimit(msg) => Err(RunError::Trap(format!("buke: {msg}"))),
        };
        (result, units)
    };
    #[cfg(not(feature = "buke"))]
    let (result, units) = {
        let (exit, units) = inst.resume_units(fiber, host, budget);
        let result = match exit {
            Exit::Done => Ok(inst.results(fiber).map(CallResults::from_slice).unwrap_or_else(CallResults::empty)),
            Exit::Trap(trap) => {
                let trace = inst.backtrace(fiber).map(<[(u32, u32)]>::to_vec).unwrap_or_default();
                Err(RunError::Trap(format_trap(inst.module(), &trap, &trace)))
            }
            Exit::OutOfBudget => Err(RunError::OutOfBudget),
            Exit::Yield => Err(RunError::Yielded),
        };
        inst.remove_fiber(fiber);
        (result, units)
    };
    #[cfg(feature = "buke")]
    host.buke_flush_output();
    (result, units)
}
