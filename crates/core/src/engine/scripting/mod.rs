//! Scripting (ROADMAP E5, `crates/efescript/docs/e3-design.md` section 10).
//!
//! One VM per world: [`Scripting`] owns the one `HostRegistry<ScriptHost>` and every loaded
//! module with its own `efevm::Instance`. The registry is the only table of what scripts can
//! call: instances link against `registry.imports()` and the API index is `registry.index()`.
//!
//! - `host.rs`: [`ScriptHost`], the state host functions see, and the module table.
//! - `api_engine.rs`: the `engine.*` host functions.
//! - `mods.rs`: loading, unloading, declared provides (section 13), dependents and hot reload.
//! - `packages.rs`: `.efmod` packages: policy and grant, load sequence, assets, reload.
//! - `provides.rs`: the trampoline of a provide and the copy ABI across mods.
//! - `system.rs`: the [`Script`] component and the script system.

mod api_engine;
#[cfg(feature = "buke")]
mod buke_api;
#[cfg(feature = "buke")]
mod buke_meta;
#[cfg(feature = "buke")]
pub mod buke_rt;
#[cfg(feature = "buke")]
mod buke_tasks;
mod cache;
mod components;
mod external_provider;
#[cfg(test)]
mod external_provider_tests;
mod host;
mod load;
mod mods;
mod native;
mod packages;
mod provider_stats;
mod provides;
pub use provider_stats::ProviderDiagnostics;
mod reload;
#[cfg(feature = "buke")]
mod repl;
#[cfg(not(target_family = "wasm"))]
mod stamp;
mod system;
mod system_plan;
mod types;

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::Arc;

use efevm::{Args, Caller, EventDesc, HostFn, HostOk, HostRegistry, RegistryError, Results, StructDesc, Trap};
use hecs::World;

pub use cache::{CACHE_FORMAT, CacheConfig, CacheDir, CacheStats, STORE_PREFIX as CACHE_STORE_PREFIX, ScriptCache};
pub use components::{ModComponent, component_name, parse_components};
pub(crate) use external_provider::normalize_package_dir as normalize_package_dir_pub;
pub use external_provider::{
    ApprovedLibrarySource, ApprovedProviderRequest, ExternalProvider, ExternalProviderFactory, ProviderError, ProviderStats,
};
pub(crate) use host::ModuleSlot;
pub use host::ScriptHost;
#[cfg(not(target_family = "wasm"))]
pub use load::DirSource;
pub use load::{AssetHandler, LoadError, LoadInput, Loaded, ModBody, ModItem, ModSource};
pub use mods::ModOptions;
pub use packages::{
    ApprovalPolicy, ApprovedDependency, BoundConsent, CapabilityInfo, ConsentDecision, ConsentError, DefaultPolicy, LoadReport,
    MAX_CONSENT_BYTES, ModOverride, ModPolicy, ModRequest, NATIVE_PERMISSION, NativeBackend, NativeMode, NativeSelection,
    NativeSelectionReason, Preset, PresetPolicy, Reloaded, RiskLevel, UnloadReport, approve_mod, capability_catalog, capability_info,
    load_approved_mod,
};
pub use packages::{consent_request, consent_store};
#[cfg(feature = "buke")]
pub use repl::{DEFAULT_REPL_BUDGET, LoadBukeError, RESET_COMMAND, RESET_MESSAGE, ReplSession};
#[cfg(feature = "buke")]
pub use types::REPL_MODULE;
pub use types::{
    CodeStats, DEFAULT_BUDGET, DEFAULT_MAX_COLLECTION_LEN, DEFAULT_MAX_COMPONENT_SIZE, DEFAULT_MAX_COMPONENT_TYPES, DEFAULT_MAX_HEAP_BYTES,
    DEFAULT_MAX_OBJECTS, DEFAULT_MAX_STRING_BYTES, DEFAULT_MEMORY_PAGES, Grant, LogLevel, LogLine, ModError, ModuleId, ModuleInfo,
    PackageInfo, Script, ScriptError, ScriptEvent, ScriptEventError, ScriptReloadPolicy, ScriptStats, SpawnedBy,
};
pub(crate) use types::{TargetedScriptEvent, monotonic_now};

// Send audit (docs/PARALLEL_SPEC.md 7.1): scripts run on worker threads, so these must stay
// thread-safe. A `Rc`, `RefCell` or `Cell` added to any of them fails to compile here.
const _: fn() = || {
    fn send<T: Send>() {}
    fn sync<T: Sync>() {}
    send::<efevm::Instance<ScriptHost>>();
    send::<efevm::Module>();
    sync::<efevm::Module>();
    sync::<efevm::HostRegistry<ScriptHost>>();
    sync::<efevm::Imports<ScriptHost>>();
    send::<ScriptHost>();
};
pub(crate) use system::{script_reload, script_system};

use crate::engine::config::{JitConfig, ScriptBackend};
use crate::engine::{input::InputState, time::Time, types::TypeRegistry};

const HISTORY: usize = 256;

/// The scripting runtime of an engine: the host registry (the API index), the host state and
/// the loaded modules.
pub struct Scripting {
    pub(crate) registry: HostRegistry<ScriptHost>,
    /// Whether the public registration functions (`register_host_fn`, `register_event`) still
    /// work: true until the game loop starts. Mods register through `self.registry` directly
    /// and are not affected.
    api_open: bool,
    /// Every module slot, by module id. During the script phase the slots of a lane live in the
    /// lane's [`ScriptHost`] and come back at the merge.
    pub(crate) modules: Vec<host::ModuleSlot>,
    /// Log lines of the current frame, not yet emitted.
    logs: Vec<LogLine>,
    /// Script events sent in the current frame (after the merge), not yet sent to the engine.
    events_out: Vec<ScriptEvent>,
    /// Commands of the merged lanes of the current frame, appended to the stage by `leave`.
    pending: crate::engine::commands::Commands,
    /// Reusable empty snapshot held by idle lane hosts between frames.
    empty_frame: Arc<host::FrameView>,
    /// The snapshot reused between `enter` and `leave` (no per-frame `Arc` allocation).
    frame_arc: Option<Arc<host::FrameView>>,
    /// Reusable buffers for `script_system` event snapshots between frames.
    events_in_buf: Vec<ScriptEvent>,
    events_to_buf: Vec<(u32, ScriptEvent)>,
    /// Cached topology rebuilt only when modules load, unload or reload.
    topology_dirty: bool,
    module_names: Arc<[String]>,
    lanes: Vec<Vec<usize>>,
    module_owner: Arc<[(u32, u32)]>,
    /// Reusable staging vector for moving module slots into lane hosts and back.
    master_slots: Vec<Option<host::ModuleSlot>>,
    /// Reusable lane hosts keeping buffer capacities across frames.
    lane_hosts: Vec<ScriptHost>,
    /// Reusable merge scratch maps.
    written_buf: std::collections::HashMap<(hecs::Entity, u32), usize>,
    overflow_buf: BTreeMap<ModuleId, u64>,
    /// Cached map of registered event payload sizes, rebuilt only when registry events/types change.
    event_sizes_dirty: bool,
    event_sizes: Arc<BTreeMap<String, usize>>,
    /// `TypeRegistry` copy shared with the snapshot, refreshed when the registry changes.
    types: Arc<TypeRegistry>,
    stats: ScriptStats,
    /// Compiled modules, so a reload or a restart of the same bytes does not compile again.
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    jit_cache: efevm_jit::CodeCache,
    /// Ahead-of-time code the game registered (see [`register_aot`](Self::register_aot)).
    #[cfg(all(feature = "aot", not(target_arch = "wasm32")))]
    aot: Vec<&'static efevm_jit::AotModule>,
    history: VecDeque<LogLine>,
    pub(crate) policy: Box<dyn ModPolicy>,
    pub(crate) external_factory: Option<Arc<dyn ExternalProviderFactory>>,
    pub(crate) external_count: usize,
    pub(crate) native_host_mode: Option<NativeMode>,
    measure_providers: bool,
    pub(crate) warned: HashSet<String>,
    /// Qualified events scripts may not send (see [`set_host_only_event`](Self::set_host_only_event)).
    host_only_events: Arc<HashSet<String>>,
    pub(crate) cache: ScriptCache,
    pub(crate) handlers: Vec<Box<dyn AssetHandler>>,
    /// `(module, handler index)` of every handler that committed assets for a module.
    pub(crate) committed: Vec<(ModuleId, usize)>,
    pub(crate) sources: Vec<Box<dyn ModSource>>,
    pub(crate) origins: Vec<packages::Origin>,
    pub(crate) next_watch_check: (f64, f64),
    /// `ScriptReloadPolicy::defer_init`: while true, a reloaded module's `init` stays pending
    /// (the script system skips it) until this becomes false. Set from the resource each frame.
    pub(crate) defer_init: bool,
    /// Runtime role read from the `Role` resource at the start of the current scripting phase.
    pub(crate) role: Option<efemod::Role>,
    /// Runtime role observed during the previous scripting phase (`None` before the first phase).
    pub(crate) last_role: Option<Option<efemod::Role>>,
    /// Component registrations kept in the world across a swap (see `components.rs`).
    pub(crate) stash: components::StashMap,
    /// Layout changes to apply when the running swap succeeds.
    pub(crate) migrations: Vec<components::Migration>,
    /// Which backend new instances get (see [`ScriptBackend`]).
    pub(crate) backend: ScriptBackend,
    pub(crate) jit_cfg: JitConfig,
}

impl Scripting {
    pub(crate) fn new(cache: CacheConfig) -> Self {
        let mut registry = HostRegistry::new();
        api_engine::register_engine_api(&mut registry).expect("the engine API registers");
        #[cfg(feature = "buke")]
        buke_api::register_buke_api(&mut registry).expect("the buke API registers");
        let empty_frame = Arc::new(host::FrameView::empty());
        Scripting {
            registry,
            api_open: true,
            modules: Vec::new(),
            logs: Vec::new(),
            events_out: Vec::new(),
            pending: crate::engine::commands::Commands::new(),
            empty_frame,
            frame_arc: Some(Arc::new(host::FrameView::empty())),
            events_in_buf: Vec::new(),
            events_to_buf: Vec::new(),
            topology_dirty: true,
            module_names: Arc::from([]),
            lanes: Vec::new(),
            module_owner: Arc::from([]),
            master_slots: Vec::new(),
            lane_hosts: Vec::new(),
            written_buf: std::collections::HashMap::new(),
            overflow_buf: BTreeMap::new(),
            event_sizes_dirty: true,
            event_sizes: Arc::new(BTreeMap::new()),
            types: Arc::new(TypeRegistry::new()),
            stats: ScriptStats::default(),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit_cache: Default::default(),
            #[cfg(all(feature = "aot", not(target_arch = "wasm32")))]
            aot: Vec::new(),
            history: VecDeque::new(),
            policy: Box::new(DefaultPolicy),
            external_factory: None,
            external_count: 0,
            native_host_mode: None,
            measure_providers: false,
            warned: HashSet::new(),
            host_only_events: Arc::new(HashSet::new()),
            cache: ScriptCache::new(cache),
            handlers: Vec::new(),
            committed: Vec::new(),
            sources: Vec::new(),
            origins: Vec::new(),
            next_watch_check: (0.0, 0.0),
            defer_init: false,
            role: None,
            last_role: None,
            stash: Default::default(),
            migrations: Vec::new(),
            backend: ScriptBackend::default(),
            jit_cfg: JitConfig::default(),
        }
    }

    /// Choose the backend that runs script code and its JIT settings (see [`ScriptBackend`]).
    /// Applies to the modules loaded now and to every instance made later (reloads included).
    /// Game modules may use the JIT, mods only when their grant says `jit: true`. Call it
    /// between frames. Without the `jit` feature (or on wasm) every choice runs the interpreter
    /// (`Jit` logs one warning).
    pub fn set_backend(&mut self, backend: ScriptBackend, jit: JitConfig) {
        self.backend = backend;
        self.jit_cfg = jit;
        self.reattach();
    }

    /// Install the external provider factory used to prepare approved format 3 native mods.
    ///
    /// Without a factory, approved format 3 packages are refused with `"this build has no native loader"`.
    pub fn set_external_provider_factory(&mut self, factory: Box<dyn ExternalProviderFactory>) {
        self.external_factory = Some(Arc::from(factory));
    }

    /// Returns whether an [`ExternalProviderFactory`] is installed.
    pub fn has_external_provider_factory(&self) -> bool {
        self.external_factory.is_some()
    }

    /// Returns execution and accounting statistics for loaded module `id`'s external native
    /// provider, or `None` if it is not a native mod.
    pub fn external_provider_stats(&self, id: ModuleId) -> Option<ProviderStats> {
        self.modules.get(id.0 as usize).filter(|m| m.loaded).and_then(|m| m.external.as_ref()).map(|e| e.stats)
    }

    /// Returns whether loaded module `id` currently has a live external native provider instance.
    pub fn external_provider_loaded(&self, id: ModuleId) -> bool {
        self.modules.get(id.0 as usize).filter(|m| m.loaded).and_then(|m| m.external.as_ref()).is_some_and(|e| e.provider.is_some())
    }

    /// Sets an optional host-level native execution override (`None` follows approval records and
    /// loader availability; `Some(NativeMode::WasmOnly)` forces EFVM fallback;
    /// `Some(NativeMode::Off)` disables native code execution).
    ///
    /// Changing this does not affect already-loaded modules until they reload.
    pub fn set_native_host_mode(&mut self, mode: Option<NativeMode>) {
        self.native_host_mode = mode;
    }

    /// Returns the host-level native execution override set via [`Self::set_native_host_mode`].
    pub fn native_host_mode(&self) -> Option<NativeMode> {
        self.native_host_mode
    }

    /// Returns which implementation backs loaded format 3 module `id` and why it was selected.
    pub fn native_selection(&self, id: ModuleId) -> Option<&NativeSelection> {
        self.modules.get(id.0 as usize).filter(|m| m.loaded).and_then(|m| m.native_selection.as_ref())
    }

    pub(crate) fn select_native_for(
        &self,
        mod_id: &str,
        nat: &efemod::native::NativeManifest,
        approval: Option<&BoundConsent>,
    ) -> Result<NativeSelection, ModError> {
        let host_target = self.external_factory.as_deref().and_then(ExternalProviderFactory::host_target);
        packages::select_native_backend(
            mod_id,
            nat,
            approval,
            cfg!(target_family = "wasm"),
            self.native_host_mode,
            self.external_factory.is_some(),
            host_target,
        )
    }

    /// Returns `true` when loaded format 3 module `idx` would select a different native backend or
    /// approval under the current policy and host mode (used so reloading the same `.efmod` bytes
    /// switches between native library and EFVM fallback instead of returning `Unchanged`).
    pub(crate) fn native_selection_differs(&mut self, idx: usize, manifest: &efemod::Manifest) -> bool {
        let Some(nat) = manifest.native.as_ref() else {
            return false;
        };
        let req = ModRequest { manifest, imports: &[], events: &[], components: &[] };
        let approval = self.policy.approval(&req);
        let Ok(next) = self.select_native_for(&manifest.id, nat, approval.as_ref()) else {
            return true;
        };
        let slot = &self.modules[idx];
        if slot.native_selection.as_ref() != Some(&next) {
            return true;
        }
        if next.backend == NativeBackend::InProcess {
            let old_c = slot.package.as_ref().and_then(|p| p.approved_consent.as_ref());
            let new_c = approval.as_ref();
            return old_c.map(|c| (c.native_mode, c.native_target.as_deref(), c.native_library_hash))
                != new_c.map(|c| (c.native_mode, c.native_target.as_deref(), c.native_library_hash));
        }
        false
    }

    /// Refuses format 3 packages only when no external provider factory is installed.
    pub(crate) fn refuse_format3_if_no_loader(&self, manifest: &efemod::Manifest, has_native_payload: bool) -> Result<(), ModError> {
        if self.external_factory.is_none() {
            packages::refuse_format3(manifest, has_native_payload)?;
        }
        Ok(())
    }

    /// The JIT settings in effect (the ones last given to [`Scripting::set_backend`]).
    pub fn jit_config(&self) -> JitConfig {
        self.jit_cfg
    }

    /// The backend choice in effect.
    pub fn backend(&self) -> ScriptBackend {
        self.backend
    }

    /// Whether module `id`'s instance currently runs on the JIT (false when it is not loaded,
    /// when its mod has no `jit` grant, or when the interpreter was chosen or the compile failed).
    pub fn runs_on_jit(&self, id: ModuleId) -> bool {
        self.modules.get(id.0 as usize).and_then(|m| m.instance.as_ref()).is_some_and(|i| i.has_backend())
    }

    /// Whether the game may still register API (host functions, events, types, plugins): true
    /// from `Engine::new` until the game loop starts. Mods are exempt.
    pub fn api_open(&self) -> bool {
        self.api_open
    }

    pub(crate) fn set_api_open(&mut self, open: bool) {
        self.api_open = open;
    }

    /// The one table of callable functions and visible types (read-only: functions are added
    /// with [`define_namespace`](Self::define_namespace) / [`register_host_fn`](Self::register_host_fn),
    /// types only with `Engine::register_component` / `Engine::register_struct`).
    pub fn registry(&self) -> &HostRegistry<ScriptHost> {
        &self.registry
    }

    /// Define a namespace for the game's own host functions. `owner` is usually the game's
    /// name; `engine` is reserved.
    pub fn define_namespace(&mut self, name: &str, version: u32, owner: &str, doc: &str) -> Result<(), RegistryError> {
        if owner == api_engine::OWNER {
            return Err(RegistryError::NamespaceOwner {
                namespace: name.to_string(),
                owner: owner.to_string(),
                existing: "the engine (reserved)".to_string(),
            });
        }
        self.registry.define_namespace(name, version, owner, doc)
    }

    /// Register a host function (its namespace must be defined). This is the only way to make
    /// a function callable, and it is what puts it in the index. Scripts of other modules
    /// load against the registry as it is when they are loaded.
    pub fn register_host_fn<F>(&mut self, desc: HostFn, f: F) -> Result<(), RegistryError>
    where
        F: Fn(&mut Caller<'_, ScriptHost>, &Args<'_>, &mut Results<'_>) -> Result<HostOk, Trap> + Send + Sync + 'static,
    {
        if !self.api_open {
            return Err(RegistryError::Closed { what: format!("host function `{}.{}`", desc.namespace, desc.name) });
        }
        self.registry.register(desc, f)
    }

    /// Logs a warning if another registered event already uses the same payload struct.
    ///
    /// Büke identifies events by their payload struct, so sharing one prevents reading either.
    fn warn_shared_event_payload(&mut self, desc: &EventDesc) {
        let Some(payload) = desc.payload.as_deref() else { return };
        let event = desc.qualified();
        let existing =
            self.registry.events().find(|e| e.payload.as_deref() == Some(payload) && e.qualified() != event).map(EventDesc::qualified);
        if let Some(existing) = existing {
            self.log(
                LogLevel::Warn,
                format!(
                    "event `{event}` shares payload struct `{payload}` with `{existing}`; Büke cannot read either event (give each event its own payload struct)"
                ),
            );
        }
    }

    /// Register a script event of the game (its namespace must be defined with
    /// [`define_namespace`](Self::define_namespace); the owner is the namespace's owner). This is
    /// the only way to make an event visible to scripts and what puts it in the index. Modules
    /// refer to it in section 14 and use it with `engine.events.send/count/read`. Namespaces of
    /// the engine are reserved (the engine registers its own events itself).
    pub fn register_event(&mut self, desc: EventDesc) -> Result<(), RegistryError> {
        if !self.api_open {
            return Err(RegistryError::Closed { what: format!("event `{}.{}`", desc.namespace, desc.name) });
        }
        if self.registry.namespace(&desc.namespace).is_some_and(|n| n.owner == api_engine::OWNER) {
            return Err(RegistryError::NamespaceOwner {
                namespace: desc.namespace.clone(),
                owner: "(a game)".to_string(),
                existing: "the engine (reserved)".to_string(),
            });
        }
        let check = desc.clone();
        self.registry.register_event(desc)?;
        self.invalidate_events();
        self.warn_shared_event_payload(&check);
        Ok(())
    }

    /// The payload size in bytes of the registered event `event` (`namespace.name`; 0 without
    /// payload), `None` if it is not registered.
    pub fn event_payload_size(&self, event: &str) -> Option<usize> {
        let (ns, name) = event.rsplit_once('.')?;
        let desc = self.registry.event(ns, name)?;
        Some(desc.payload.as_ref().and_then(|p| self.registry.struct_type(p)).map_or(0, |t| t.size as usize))
    }

    /// Check a Rust-side send: `event` (`namespace.name`) is registered and `len` is the size of
    /// its payload struct (0 without payload).
    pub fn check_event(&self, event: &str, len: usize) -> Result<(), ScriptEventError> {
        match self.event_payload_size(event) {
            None => Err(ScriptEventError::Unknown { event: event.to_string() }),
            Some(expected) if expected != len => Err(ScriptEventError::Payload { event: event.to_string(), expected, got: len }),
            Some(_) => Ok(()),
        }
    }

    /// How many script events scripts sent beyond the per-frame cap (4096) and were dropped in
    /// the most recent run of scripts (one frame, or one `init` pass outside a frame). The count
    /// is logged once per such run as a warning.
    pub fn dropped_events_last_frame(&self) -> usize {
        self.stats.dropped_events
    }

    /// What the most recent run of scripts (one frame, or one `init` pass outside a frame) did:
    /// write conflicts, spawn pool overflows, lanes and dropped events.
    pub fn stats(&self) -> ScriptStats {
        #[allow(unused_mut)]
        let mut stats = self.stats;
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        {
            let c = self.jit_cache.stats();
            stats.code = CodeStats {
                compiles: c.compiles,
                hits: c.hits,
                failures: c.failures,
                evictions: c.evictions,
                entries: c.entries,
                code_bytes: c.code_bytes,
            };
        }
        stats
    }

    /// Put a struct or component layout in the index (called by `Engine::register_*`).
    pub(crate) fn register_type(&mut self, desc: StructDesc) -> Result<(), RegistryError> {
        self.event_sizes_dirty = true;
        self.registry.register_type(desc)
    }

    pub(crate) fn invalidate_topology(&mut self) {
        self.topology_dirty = true;
    }

    pub(crate) fn invalidate_events(&mut self) {
        self.event_sizes_dirty = true;
    }

    pub(crate) fn take_events_in_buf(&mut self) -> Vec<ScriptEvent> {
        std::mem::take(&mut self.events_in_buf)
    }

    pub(crate) fn take_events_to_buf(&mut self) -> Vec<(u32, ScriptEvent)> {
        std::mem::take(&mut self.events_to_buf)
    }

    pub(crate) fn set_game(&mut self, name: &str) {
        self.registry.set_game(name);
    }

    /// Summaries of every module slot, loaded or not, in id order.
    pub fn modules(&self) -> Vec<ModuleInfo> {
        self.modules
            .iter()
            .enumerate()
            .map(|(i, m)| ModuleInfo {
                id: ModuleId(i as u32),
                name: m.name.clone(),
                loaded: m.loaded,
                version: m.version,
                budget: m.budget,
                budget_left: m.remaining,
                jit: m.instance.as_ref().is_some_and(|i| i.has_backend()),
                jit_allowed: m.jit,
                memory_pages: m.memory_pages,
                package: m.package.as_ref().map(|p| (p.manifest.id.clone(), p.manifest.version.to_string())),
                dependencies: m.package.as_ref().map_or(0, |p| p.manifest.dependencies.len()),
            })
            .collect()
    }

    /// Whether this build can run scripts on the JIT: the `jit` cargo feature is on and the
    /// target is native (not wasm). `ScriptBackend::Jit` or `Auto` do nothing without it.
    pub fn jit_available() -> bool {
        cfg!(all(feature = "jit", not(target_arch = "wasm32")))
    }

    /// The id of the loaded module called `name`.
    pub fn module_id(&self, name: &str) -> Option<ModuleId> {
        self.modules.iter().position(|m| m.loaded && m.name == name).map(|i| ModuleId(i as u32))
    }

    pub fn is_loaded(&self, id: ModuleId) -> bool {
        self.modules.get(id.0 as usize).is_some_and(|m| m.loaded)
    }

    /// The reload generation of loaded module `id`, or `None` if it is unknown or unloaded.
    /// Incremented on every in-place reload (mod swaps assign a new [`ModuleId`] instead).
    pub fn module_generation(&self, id: ModuleId) -> Option<u64> {
        self.modules.get(id.0 as usize).filter(|m| m.loaded).map(|m| m.generation)
    }

    /// Change a module's per-frame budget (VM units).
    pub fn set_budget(&mut self, id: ModuleId, units: u64) -> Result<(), ScriptError> {
        let m = self.modules.get_mut(id.0 as usize).ok_or(ScriptError::NoSuchModule(id))?;
        m.budget = units;
        Ok(())
    }

    /// The most recent script log lines (oldest first, at most 256), for tests and tools.
    pub fn log_lines(&self) -> impl Iterator<Item = &LogLine> {
        self.history.iter()
    }

    /// Pending log lines: moves them to the history and returns them.
    pub(crate) fn drain_logs(&mut self) -> Vec<LogLine> {
        let out = std::mem::take(&mut self.logs);
        for l in &out {
            if self.history.len() == HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(l.clone());
        }
        out
    }

    pub(crate) fn take_events(&mut self) -> Vec<ScriptEvent> {
        std::mem::take(&mut self.events_out)
    }

    pub(crate) fn log(&mut self, level: LogLevel, text: impl Into<String>) {
        if self.logs.len() < host::MAX_LOG_LINES {
            self.logs.push(LogLine { level, text: text.into() });
        }
    }

    pub(crate) fn warn_once(&mut self, key: String, text: String) {
        if self.warned.insert(key) {
            self.log(LogLevel::Warn, text);
        }
    }

    /// Marks the registered event `qualified` (`namespace.name`) as host-only: a script that calls
    /// `engine.events.send` for it traps. Rust sends (`Ctx::send_script_event`,
    /// `Ctx::send_script_event_to`, `Ctx::send_script_event_to_now`, `Engine::send_script_event`)
    /// are not affected. Use it for events
    /// that carry facts a script must not forge, such as `audio.finished`.
    pub fn set_host_only_event(&mut self, qualified: &str) {
        Arc::make_mut(&mut self.host_only_events).insert(qualified.to_string());
    }

    /// Move the world and this frame's data into the snapshot the lanes will share,
    /// reusing the `Arc<FrameView>` allocation and cached event-size table.
    pub(crate) fn enter(
        &mut self,
        world: &mut World,
        types: &TypeRegistry,
        time: &Time,
        input: &InputState,
        events: Vec<ScriptEvent>,
        events_to: Vec<(u32, ScriptEvent)>,
    ) {
        if self.event_sizes_dirty {
            self.event_sizes_dirty = false;
            self.event_sizes = Arc::new(
                self.registry
                    .events()
                    .map(|e| {
                        let size = e.payload.as_ref().and_then(|p| self.registry.struct_type(p)).map_or(0, |t| t.size as usize);
                        (e.qualified(), size)
                    })
                    .collect(),
            );
        }
        if self.types.generation() != types.generation() {
            self.types = Arc::new(types.clone());
        }
        let mut frame_arc = self.frame_arc.take().unwrap_or_else(|| Arc::new(host::FrameView::empty()));
        let f = Arc::get_mut(&mut frame_arc).expect("no lane holds the frame snapshot between phases");
        std::mem::swap(&mut f.world, world);
        f.types = Arc::clone(&self.types);
        f.time = time.clone();
        f.input.copy_from(input);
        f.events_in = events;
        f.events_to = events_to;
        f.host_only = Arc::clone(&self.host_only_events);
        f.event_sizes = Arc::clone(&self.event_sizes);
        f.jobs.clear();
        self.frame_arc = Some(frame_arc);
    }

    /// Move the world back and append the merged lanes' commands to `commands`.
    pub(crate) fn leave(&mut self, world: &mut World, commands: &mut crate::engine::commands::Commands) {
        if let Some(mut frame_arc) = self.frame_arc.take() {
            let f = Arc::get_mut(&mut frame_arc).expect("no lane holds the frame snapshot between phases");
            std::mem::swap(world, &mut f.world);
            self.events_in_buf = std::mem::take(&mut f.events_in);
            self.events_in_buf.clear();
            self.events_to_buf = std::mem::take(&mut f.events_to);
            self.events_to_buf.clear();
            self.frame_arc = Some(frame_arc);
        }
        commands.append(&mut self.pending);
        if self.stats.dropped_events > 0 {
            let n = self.stats.dropped_events;
            self.log(LogLevel::Warn, format!("{n} script events dropped this frame (cap {})", host::MAX_EVENTS));
        }
    }

    /// Whether the script system has anything to do.
    pub(crate) fn is_active(&self) -> bool {
        self.modules.iter().any(|m| m.loaded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use crate::engine::config::EngineConfig;
    use efevm::{FuncType, FunctionBuilder, ModuleBuilder, ValType};

    /// A module that is running cannot be entered again (here through a game host function
    /// that calls back into it): a clean trap, logged, no panic, no deadlock.
    #[test]
    fn reentering_a_running_module_is_a_clean_trap() {
        let mut e = Engine::with_config(EngineConfig::headless()).unwrap();
        e.define_namespace("test", 1, "testgame", "t").unwrap();
        e.register_host_fn(HostFn::new("test", "again").doc("Call frame of module 0 again."), |c, _a, _r| {
            match c.host().run_export(ModuleId(0), "frame", &[0]) {
                Ok(_) => Ok(HostOk::Continue),
                Err(err) => Err(Trap::Host(err.to_string())),
            }
        })
        .unwrap();
        let mut mb = ModuleBuilder::new();
        let again = mb.import("test", "again", FuncType::new([], []));
        let mut f = FunctionBuilder::new(4);
        f.call(again, 0);
        f.ret(0);
        let id = mb.add_func(FuncType::new([ValType::F32], []), f);
        mb.export_func("frame", id);
        e.load_module("rec", &mb.finish().unwrap().encode()).unwrap();
        e.run_frames(2, 0.016);
        let errs: Vec<_> = e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).collect();
        assert_eq!(errs.len(), 2);
        assert!(errs[0].text.contains("already running") && errs[0].text.contains("rec"), "{}", errs[0].text);
    }

    /// A reload can change the namespace version only while nothing depends on the mod
    /// (the file-based reload keeps the version; package reloads pass the manifest's).
    #[test]
    fn a_version_change_is_refused_while_dependents_are_loaded() {
        use efevm::{ApiType, Interface, Param, Provide};
        let provider = || {
            let mut mb = ModuleBuilder::new();
            let mut f = FunctionBuilder::new(2);
            f.ret(0);
            let id = mb.add_func(FuncType::new([ValType::I64], [ValType::I64]), f);
            mb.interface(Interface {
                provides: vec![Provide {
                    name: "id".into(),
                    func: id,
                    doc: "Identity.".into(),
                    params: vec![Param::new("x", ApiType::I64)],
                    results: vec![Param::new("y", ApiType::I64)],
                }],
                ..Default::default()
            });
            mb.finish().unwrap()
        };
        let mut e = Engine::with_config(EngineConfig::headless()).unwrap();
        let id = e.load_mod(&provider().encode(), ModOptions::new("p")).unwrap();
        // no dependents: the version may change
        e.scripting_mut().reload_module(id.0 as usize, provider(), 2).unwrap();
        assert_eq!(e.api_index().namespace("p").unwrap().version, 2);
        let mut mb = ModuleBuilder::new();
        mb.import("p", "id", FuncType::new([ValType::I64], [ValType::I64]));
        e.load_mod(&mb.finish().unwrap().encode(), ModOptions::new("q").allow("p")).unwrap();
        let err = e.scripting_mut().reload_module(id.0 as usize, provider(), 3).unwrap_err();
        assert!(matches!(&err, ScriptError::ReloadRefused { reasons, .. } if reasons[0].contains("version changes from 2 to 3")), "{err}");
        assert_eq!(e.api_index().namespace("p").unwrap().version, 2);
        e.scripting_mut().reload_module(id.0 as usize, provider(), 2).unwrap();
    }
}
