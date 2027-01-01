//! Per-module slot state, call result buffer, run errors, trap formatting, and frame snapshots.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::Arc;

use efevm::{ExportKind, Instance, Module, SpawnError, Trap};
use hecs::{Entity, World};

use super::ScriptHost;
use crate::engine::scripting::system_plan::{CallTarget, SystemPlan};
use crate::engine::scripting::types::{PackageInfo, ScriptEvent};
use crate::engine::{input::InputState, time::Time, types::TypeRegistry};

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
    pub stamp: crate::engine::scripting::stamp::Stamp,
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
    pub provides: Vec<Arc<crate::engine::scripting::provides::ProvideMeta>>,
    /// Approved external native provider state (`None` for script-only mods and game modules).
    pub external: Option<crate::engine::scripting::external_provider::ExternalSlot>,
    /// Backend selection made once at load for format 3 mods (`None` for formats 1/2 and game modules).
    pub native_selection: Option<crate::engine::scripting::packages::NativeSelection>,
    /// Call statistics, present only while the host measures providers.
    pub(in crate::engine::scripting) provider_measurement: Option<crate::engine::scripting::provider_stats::CallStats>,
    /// Doc of the namespace the mod's provides live in (only used with section 13).
    pub doc: String,
    /// What a loaded `.efmod` package adds (manifest, grant, assets); `None` for game modules
    /// and bare `load_mod` mods.
    pub package: Option<PackageInfo>,
    /// The module's Buke heap, created on the first `buke.*` call; dropped at unload.
    #[cfg(feature = "buke")]
    pub buke: Option<crate::engine::scripting::buke_rt::BukeHeap>,
    /// Heap limits (the grant's for packaged mods, the defaults otherwise).
    #[cfg(feature = "buke")]
    pub buke_quota: crate::engine::scripting::buke_rt::BukeQuota,
    /// Precise GC roots of the module's compiled code (see `Scripting::set_buke_roots`).
    #[cfg(feature = "buke")]
    pub buke_roots: Option<Arc<crate::engine::scripting::buke_rt::RootMaps>>,
    /// Complete runtime metadata of the module's compiled code (see `Scripting::set_buke_meta`).
    /// `None` for legacy v1 or metadata-less modules.
    #[cfg(feature = "buke")]
    pub buke_meta: Option<Arc<buke::metadata::RuntimeMeta>>,
    /// Cooperative task scheduler state and whether this module imports task host functions.
    #[cfg(feature = "buke")]
    pub buke_tasks: crate::engine::scripting::buke_tasks::SlotTasks,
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
    pub(in crate::engine::scripting) fn new(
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
        let buke_tasks = crate::engine::scripting::buke_tasks::SlotTasks::for_module(&module);
        let init_target = crate::engine::scripting::system_plan::resolve_target(&module, "init", &[], &[]);
        let provides = crate::engine::scripting::provides::build_provides(&module, None, None);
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
            buke_quota: crate::engine::scripting::buke_rt::BukeQuota::default(),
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

    pub(in crate::engine::scripting) fn refresh_targets(&mut self) {
        self.may_spawn = module_may_spawn(&self.module);
        self.init_target = crate::engine::scripting::system_plan::resolve_target(&self.module, "init", &[], &[]);
        self.entry_targets.clear();
        let unavailable = self.unavailable_reason_msg();
        self.provides = crate::engine::scripting::provides::build_provides(
            &self.module,
            self.external.as_ref().map(|e| e.fn_map.as_slice()),
            unavailable.as_deref(),
        );
    }

    fn unavailable_reason_msg(&self) -> Option<String> {
        let sel = self.native_selection.as_ref()?;
        (sel.backend == crate::engine::scripting::packages::NativeBackend::UnavailableStub).then(|| sel.unavailable_detail(None))
    }

    pub(in crate::engine::scripting) fn refresh_external_provides(&mut self, host_target: Option<&str>) {
        let unavailable = self.native_selection.as_ref().and_then(|sel| {
            (sel.backend == crate::engine::scripting::packages::NativeBackend::UnavailableStub).then(|| sel.unavailable_detail(host_target))
        });
        self.provides = crate::engine::scripting::provides::build_provides(
            &self.module,
            self.external.as_ref().map(|e| e.fn_map.as_slice()),
            unavailable.as_deref(),
        );
    }

    pub(in crate::engine::scripting) fn clear_for_unload(&mut self) {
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

    pub(in crate::engine::scripting) fn clear_for_reload(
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
