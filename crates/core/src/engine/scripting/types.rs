//! Shared scripting types, errors, constants and pure helpers.
//!
//! Leaf module: imports no sibling modules under `engine::scripting`, so lower modules such as
//! `load`, `components`, `host`, `buke_rt` and `packages` can share these types without cycles.

use std::collections::BTreeMap;
use std::fmt;

use efeengine_platform::time::Instant;
use efemod::components::ModComponent;
use efemod::{Manifest, Package, PackageError, ResolveProblem, ShaderPermissions};
use efevm::{LinkError, LoadError as VmLoadError, RegistryError, StructDesc};

/// Default per-module, per-frame budget in VM units.
pub const DEFAULT_BUDGET: u64 = 1_000_000;

/// Default most memory pages (64 KiB each) of a module (`efevm::Limits::default()`).
pub const DEFAULT_MEMORY_PAGES: u32 = 1024;

/// `Grant::default().max_heap_bytes`.
pub const DEFAULT_MAX_HEAP_BYTES: u64 = 16 << 20;
/// `Grant::default().max_objects`.
pub const DEFAULT_MAX_OBJECTS: u32 = 262_144;
/// `Grant::default().max_string_bytes`.
pub const DEFAULT_MAX_STRING_BYTES: u32 = 1 << 20;
/// `Grant::default().max_collection_len`.
pub const DEFAULT_MAX_COLLECTION_LEN: u32 = 65_536;
/// `Grant::default().max_component_types`.
pub const DEFAULT_MAX_COMPONENT_TYPES: u32 = 16;
/// `Grant::default().max_component_size`.
pub const DEFAULT_MAX_COMPONENT_SIZE: u32 = 256;

/// Name of the module slot of a REPL session. It is not an identifier, so it can never be the
/// owner of a namespace (see `compute_lanes`).
#[cfg(feature = "buke")]
pub const REPL_MODULE: &str = "$repl";

/// A monotonic clock in seconds that advances even while the game is frozen (the in-game
/// editor's Edit and Pause modes freeze game time, but hot reload must still notice file
/// changes). The origin is arbitrary, only differences matter.
pub(crate) fn monotonic_now() -> f64 {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Handle of a loaded module. Ids are never reused: after unload the id stays valid and
/// every call into it fails cleanly ("module X unloaded").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleId(pub u32);

/// Severity of a script log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

/// One line a script (or the script system) logged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub level: LogLevel,
    pub text: String,
}

/// Attaches a script to an entity: every frame the script system calls
/// `entry(entity: entity, dt: f32, state: i64) -> i64` of `module` and stores the result in
/// `state`. Rust-only component (not visible to scripts).
#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    pub module: ModuleId,
    /// Name of an exported function of the module.
    pub entry: String,
    /// Carried from call to call; the entry's return value. Reset to 0 when the module is
    /// hot-reloaded.
    pub state: i64,
}

impl Script {
    pub fn new(module: ModuleId, entry: impl Into<String>) -> Self {
        Script { module, entry: entry.into(), state: 0 }
    }
}

/// Marks the module whose script spawned an entity. Rust-only and untracked (not in the
/// `TypeRegistry`, so scripts never see it); an unload despawns the entities of the module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnedBy(ModuleId);

impl SpawnedBy {
    pub(crate) fn new(id: ModuleId) -> Self {
        Self(id)
    }

    /// The module whose script spawned the entity.
    pub fn module(&self) -> ModuleId {
        self.0
    }
}

/// A script event in flight: the registered event it is (`namespace.name`) and its payload
/// bytes, exactly the size of the event's registered payload struct (empty for an event
/// without payload). Sent by scripts (`engine.events.send`, which checks it by construction)
/// or by Rust through [`Ctx::send_script_event`](crate::engine::schedule::Ctx::send_script_event) /
/// [`Engine::send_script_event`](crate::Engine::send_script_event) /
/// [`ScriptHost::send_event`](crate::scripting::ScriptHost::send_event), which refuse an
/// unregistered event or a payload of the wrong size with a [`ScriptEventError`]. Delivered like
/// every `Events<T>`: readable during the next frame. Build one by hand only if you keep the
/// invariant; readers skip entries whose payload length differs from the registered size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptEvent {
    /// Qualified name, `namespace.name`, of a registered event.
    pub event: String,
    pub payload: Vec<u8>,
}

/// A script event delivered to one module only (see
/// [`Ctx::send_script_event_to`](crate::engine::schedule::Ctx::send_script_event_to) and
/// [`Ctx::send_script_event_to_now`](crate::engine::schedule::Ctx::send_script_event_to_now)).
/// The target and its reload generation are decided when the event is queued, so unloading or
/// hot-reloading the module drops it. Crate-private; scripts read it through
/// [`ScriptHost::events_named`](crate::scripting::ScriptHost::events_named) like a broadcast one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TargetedScriptEvent {
    pub module: ModuleId,
    pub generation: u64,
    pub event: ScriptEvent,
}

/// Why a Rust-side send of a script event was refused (the event is not queued).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptEventError {
    /// No event `event` (`namespace.name`) is registered.
    Unknown { event: String },
    /// The payload has `got` bytes, the registered payload struct has `expected`.
    Payload { event: String, expected: usize, got: usize },
}

impl fmt::Display for ScriptEventError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScriptEventError::Unknown { event } => write!(f, "script event `{event}` is not registered"),
            ScriptEventError::Payload { event, expected, got } => {
                write!(f, "script event `{event}` carries {expected} payload bytes, {got} were given")
            }
        }
    }
}

impl std::error::Error for ScriptEventError {}

/// Why loading, unloading or reloading a module failed.
#[derive(Debug)]
pub enum ScriptError {
    Load(VmLoadError),
    /// Every problem `Imports::check_module` found.
    Link {
        module: String,
        errors: Vec<LinkError>,
    },
    /// The module imports namespaces, or refers to events of namespaces, that its
    /// [`ModOptions::allowed`](crate::scripting::ModOptions::allowed) list does not permit (its
    /// own namespace always is).
    Disallowed {
        module: String,
        namespaces: Vec<String>,
    },
    /// Not a valid module name (identifier).
    InvalidName(String),
    /// A loaded module, or a namespace of another owner, already has this name.
    NameTaken(String),
    NoSuchModule(ModuleId),
    /// A game module (`load_module`) has a section 13 interface: only mods provide.
    NotAMod(String),
    /// A struct the module's interface copies from elsewhere is not in the registry with the
    /// same layout. `expected` describes the registered layout (or says it is not registered),
    /// `found` the module's copy.
    StructMismatch {
        name: String,
        expected: String,
        found: String,
    },
    /// Unload refused: loaded modules still depend on `module` (they import from its
    /// namespaces, refer to its events in section 14 or copy its structs).
    Needed {
        module: String,
        by: Vec<String>,
    },
    /// Hot reload refused, the old version keeps running.
    ReloadRefused {
        module: String,
        reasons: Vec<String>,
    },
    Registry(RegistryError),
    Io(String),
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScriptError::Load(e) => write!(f, "{e}"),
            ScriptError::Link { module, errors } => {
                write!(f, "module `{module}` cannot be linked:")?;
                for e in errors {
                    write!(f, "\n  {e}")?;
                }
                Ok(())
            }
            ScriptError::Disallowed { module, namespaces } => write!(
                f,
                "module `{module}` uses namespace{} {} (imports or events) which it is not allowed to use",
                if namespaces.len() == 1 { "" } else { "s" },
                namespaces.join(", ")
            ),
            ScriptError::InvalidName(n) => write!(f, "`{n}` is not a valid module name (an identifier)"),
            ScriptError::NameTaken(n) => write!(f, "the name `{n}` is already used by a loaded module or another owner's namespace"),
            ScriptError::NoSuchModule(id) => write!(f, "no module with id {}", id.0),
            ScriptError::NotAMod(n) => {
                write!(f, "module `{n}` has an interface section (it provides functions), which only mods may have: load it with load_mod")
            }
            ScriptError::StructMismatch { name, expected, found } => {
                write!(f, "struct `{name}` differs from the registered layout: registered ({expected}), the module has ({found})")
            }
            ScriptError::Needed { module, by } => write!(f, "module `{module}` is still needed by {}", by.join(", ")),
            ScriptError::ReloadRefused { module, reasons } => {
                write!(f, "module `{module}` cannot be reloaded:")?;
                for r in reasons {
                    write!(f, "\n  {r}")?;
                }
                Ok(())
            }
            ScriptError::Registry(e) => write!(f, "{e}"),
            ScriptError::Io(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for ScriptError {}

impl From<RegistryError> for ScriptError {
    fn from(e: RegistryError) -> Self {
        ScriptError::Registry(e)
    }
}

/// Summary of a module slot (see [`Scripting::modules`](crate::scripting::Scripting::modules)).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleInfo {
    pub id: ModuleId,
    pub name: String,
    pub loaded: bool,
    pub version: u32,
    pub budget: u64,
    /// Units left of the budget after the last run (`budget - budget_left` were used).
    pub budget_left: u64,
    /// The instance currently runs on the JIT (see [`Scripting::runs_on_jit`](crate::scripting::Scripting::runs_on_jit)).
    pub jit: bool,
    /// The module may use the JIT: always for game modules, the grant's `jit` for mods.
    pub jit_allowed: bool,
    /// Most memory pages (64 KiB each) the instance may have.
    pub memory_pages: u32,
    /// Id and version of the `.efmod` package behind it; `None` for game modules and bare mods.
    pub package: Option<(String, String)>,
    /// Number of dependencies the package declares (0 without a package).
    pub dependencies: usize,
}

/// How script and mod hot reload behaves while the game runs. A resource; the default keeps the
/// historical behaviour (reload runs `init` at once). The in-game editor sets `defer_init` while
/// the game is frozen in Edit / Pause mode, so a reloaded script or mod compiles and swaps in
/// place without running `init` (or spawning entities) into the frozen world; the pending `init`s
/// run on the next frame after `defer_init` becomes false.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScriptReloadPolicy {
    /// While `true`, a reload compiles and swaps the module in place (resetting `Script.state`)
    /// but leaves its `init` pending instead of running it.
    pub defer_init: bool,
}

/// What the most recent run of scripts did (see [`Scripting::stats`](crate::scripting::Scripting::stats)).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScriptStats {
    /// `(entity, component)` pairs written by more than one lane (the later lane won).
    pub write_conflicts: u64,
    /// `engine.world.spawn` calls refused because a module's pool was empty.
    pub spawn_overflows: u64,
    /// Number of lanes that ran.
    pub lanes: usize,
    /// Script events dropped over the per-frame cap.
    pub dropped_events: usize,
    /// Native code reuse since the engine started, not only the last run.
    pub code: CodeStats,
}

/// What the in-memory cache of native code did (all zero without feature `jit`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CodeStats {
    /// Modules compiled.
    pub compiles: u64,
    /// Instances that got code (or a remembered refusal) without compiling.
    pub hits: u64,
    /// Modules the JIT refused; they run in the interpreter.
    pub failures: u64,
    pub evictions: u64,
    /// Modules cached now, and their machine code bytes.
    pub entries: usize,
    pub code_bytes: usize,
}

/// What a policy grants a whole package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// Namespace prefixes the module may import (`engine.log` allows `engine.log.x`, not
    /// `engine.logs`). Intersected with the manifest's requested namespaces.
    pub namespaces: Vec<String>,
    /// VM units per frame.
    pub budget: u64,
    /// Most memory pages (64 KiB) of the module's instance.
    pub memory_pages: u32,
    /// Most component types the mod may declare (default 16).
    pub max_component_types: u32,
    /// Largest size in bytes of one declared component (default 256).
    pub max_component_size: u32,
    /// Whether the mod's code may run on the JIT (when the engine's `ScriptBackend` and the
    /// `jit` feature allow it). Default `false`: mods are untrusted input, and a lowering bug
    /// in the JIT is a host memory-safety bug where an interpreter bug is only a wrong result.
    /// Always cleared for a user-provided mod ([`ModItem::user_provided`](crate::scripting::ModItem::user_provided)).
    pub jit: bool,
    /// Most bytes of the mod's Buke heap (default 16 MiB; see `BukeQuota`).
    pub max_heap_bytes: u64,
    /// Most live objects in the mod's Buke heap (default 262_144).
    pub max_objects: u32,
    /// Longest string or byte buffer in bytes (default 1 MiB).
    pub max_string_bytes: u32,
    /// Most elements of one list or dict (default 65_536).
    pub max_collection_len: u32,
    /// Shader permissions the mod may use: stages, `loops` and `textures` (default all false).
    /// Intersected with the manifest's requested `permissions.shader`; missing permissions never
    /// refuse the package. Grant `loops` only to trusted mods: a long or endless loop can freeze
    /// the GPU for the whole machine.
    pub shader: ShaderPermissions,
}

impl Default for Grant {
    /// No namespace, the engine's default budget and memory, 16 component types of at most
    /// 256 bytes.
    fn default() -> Self {
        Grant {
            namespaces: Vec::new(),
            budget: DEFAULT_BUDGET,
            memory_pages: DEFAULT_MEMORY_PAGES,
            max_component_types: DEFAULT_MAX_COMPONENT_TYPES,
            max_component_size: DEFAULT_MAX_COMPONENT_SIZE,
            jit: false,
            max_heap_bytes: DEFAULT_MAX_HEAP_BYTES,
            max_objects: DEFAULT_MAX_OBJECTS,
            max_string_bytes: DEFAULT_MAX_STRING_BYTES,
            max_collection_len: DEFAULT_MAX_COLLECTION_LEN,
            shader: ShaderPermissions::default(),
        }
    }
}

/// A loaded package: its manifest, the grant (after intersecting with the request) and the
/// assets (paths without the `assets/` prefix). Dropped when the module unloads.
#[derive(Clone, Debug)]
pub struct PackageInfo {
    pub manifest: Manifest,
    pub grant: Grant,
    pub assets: BTreeMap<String, Vec<u8>>,
    /// The components the mod declared (registered while it is loaded).
    pub components: Vec<ModComponent>,
    /// blake3 of the content, as 64 hex characters: the `.efmod` bytes of a package, or a
    /// canonical walk of the files of a mod folder (sorted paths, each with its bytes). A
    /// folder whose source cannot list its files gets a hash that is never equal to another.
    pub hash: String,
    /// The label the mod was loaded under (file or folder name, or what the source gave).
    pub source: String,
    /// [`ModItem::user_provided`](crate::scripting::ModItem::user_provided) of the source item it was loaded from.
    pub user_provided: bool,
    /// Directory containing the `.efmod` (or the mod folder itself) for resolving external native libraries.
    pub(crate) package_dir: Option<std::path::PathBuf>,
    /// Exact approval record validated when this package loaded, used to restore it if a later swap rolls back.
    pub(crate) approved_consent: Option<super::packages::BoundConsent>,
    /// What a reload needs to put this version back: the module and the assets a handler
    /// took (the others are in `assets`).
    pub(crate) retained: Package,
}

/// Why a package was not loaded.
#[derive(Debug)]
pub enum ModError {
    /// Container, manifest, module decode or verify, undeclared import.
    Package(PackageError),
    /// A dependency is missing or has the wrong version, a duplicate id, a cycle, or a
    /// dependency that failed to load.
    Resolve(ResolveProblem),
    /// The manifest names another game.
    GameMismatch { id: String, wanted: String, game: String },
    /// The id equals or prefixes a registered namespace (`namespace`, owned by `owner`).
    IdClash { id: String, namespace: String, owner: String },
    /// The policy refused.
    Denied { id: String, reason: String },
    /// The module imports namespaces, or refers to events of namespaces, outside the grant and
    /// its dependencies.
    NotGranted { id: String, namespaces: Vec<String> },
    /// Name taken, link errors, struct mismatch, reload refused, ...
    Script(ScriptError),
    /// A mod folder could not be built (mod.toml, limits, compile diagnostics as text).
    Build(String),
    /// An asset was refused (reserved name, or an `AssetHandler::check` or `check_package` failed).
    Asset { path: String, reason: String },
    /// A mod with this id is already loaded (as `module`). `same_contents` tells whether the
    /// content hash is the same; if not, `Engine::reload_mod` replaces it.
    AlreadyLoaded { id: String, module: ModuleId, same_contents: bool },
    /// `reload_mod` failed with `cause` (its text). `restored` is true when the previous
    /// version (and its dependents) is loaded again, false when the restore failed too and
    /// the mod is left unloaded (the log has the details).
    ReloadFailed { id: String, cause: String, restored: bool },
    /// A declared component is invalid (bad type, duplicate field, empty, name clash, too many
    /// or too large for the grant), or a hot reload in place would change the declarations.
    /// `component` is empty when the whole `meta.component` entry is at fault.
    Component { id: String, component: String, reason: String },
}

impl fmt::Display for ModError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModError::Package(e) => write!(f, "{e}"),
            ModError::Resolve(e) => write!(f, "{e}"),
            ModError::GameMismatch { id, wanted, game } => {
                write!(f, "mod `{id}` is for the game `{wanted}`, this is `{game}`")
            }
            ModError::IdClash { id, namespace, owner } => {
                write!(f, "mod id `{id}` clashes with the namespace `{namespace}` (owner `{owner}`)")
            }
            ModError::Denied { id, reason } => write!(f, "mod `{id}` was refused: {reason}"),
            ModError::NotGranted { id, namespaces } => write!(
                f,
                "mod `{id}` uses namespace{} {} (imports or events) which the game did not grant",
                if namespaces.len() == 1 { "" } else { "s" },
                namespaces.join(", ")
            ),
            ModError::Script(e) => write!(f, "{e}"),
            ModError::Build(e) => f.write_str(e),
            ModError::Asset { path, reason } => {
                if path.is_empty() {
                    write!(f, "assets: {reason}")
                } else {
                    write!(f, "asset `{path}`: {reason}")
                }
            }
            ModError::AlreadyLoaded { id, same_contents, .. } => {
                write!(f, "mod `{id}` is already loaded")?;
                if !same_contents {
                    f.write_str(" (contents changed; use reload_mod)")?;
                }
                Ok(())
            }
            ModError::Component { id, component, reason } => {
                if component.is_empty() {
                    write!(f, "mod `{id}`: components: {reason}")
                } else {
                    write!(f, "mod `{id}`: component `{component}`: {reason}")
                }
            }
            ModError::ReloadFailed { id, cause, restored } => write!(
                f,
                "reloading mod `{id}` failed: {cause}; {}",
                if *restored {
                    "the previous version is loaded again"
                } else {
                    "the previous version could not be restored, the mod is unloaded"
                }
            ),
        }
    }
}

impl std::error::Error for ModError {}

impl From<PackageError> for ModError {
    fn from(e: PackageError) -> Self {
        ModError::Package(e)
    }
}

impl From<ScriptError> for ModError {
    fn from(e: ScriptError) -> Self {
        ModError::Script(e)
    }
}

/// The `buke` namespace (the Buke runtime's host functions) needs no permission: it only
/// touches the calling module's own heap, which has quotas.
pub(crate) fn is_buke_ns(ns: &str) -> bool {
    ns == "buke"
}

/// True if `s` is one of Buke's canonical f64 wire vector structs (`BukeVec2`/`BukeVec3`/`BukeVec4`).
pub(super) fn is_canonical_wire_vec(s: &StructDesc) -> bool {
    let axes: &[&str] = match s.name.as_str() {
        "BukeVec2" => &["x", "y"],
        "BukeVec3" => &["x", "y", "z"],
        "BukeVec4" => &["x", "y", "z", "w"],
        _ => return false,
    };
    s.component.is_none()
        && s.align == 8
        && s.size == (axes.len() as u32) * 8
        && s.fields.len() == axes.len()
        && s.fields
            .iter()
            .zip(axes)
            .enumerate()
            .all(|(i, (f, name))| f.name == *name && f.ty == efevm::Prim::F64 && f.count == 1 && f.offset == (i as u32) * 8)
}

/// Same size, alignment and fields (names, types, counts, offsets); docs, owner and component
/// id are not compared.
pub(crate) fn same_layout(a: &StructDesc, b: &StructDesc) -> bool {
    a.size == b.size
        && a.align == b.align
        && a.fields.len() == b.fields.len()
        && a.fields.iter().zip(&b.fields).all(|(x, y)| x.name == y.name && x.ty == y.ty && x.count == y.count && x.offset == y.offset)
}
