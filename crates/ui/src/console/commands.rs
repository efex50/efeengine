//! The `console` host namespace, the Büke prelude bound into each REPL session, and the `:`
//! commands handled directly by the console.
//!
//! Only trusted modules (the `$repl` session and game scripts) may import `console` unless a mod
//! is explicitly granted `"console"` in its `Grant::namespaces` (enforced by core's mod loader).
//! Every command bounds its output size and validates handles and numbers before touching the
//! world.

use std::sync::{Arc, Mutex};

use efeengine_core::bytemuck;
use efeengine_core::ecs::{Entity, TypeRegistry, World, entity_from_bits, entity_to_bits};
use efeengine_core::efevm::{ApiIndex, ApiType as T, FieldDesc, HostFn, HostOk, Prim, Trap};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{ModuleInfo, REPL_MODULE};

/// Namespace of the console host functions.
pub const NS: &str = "console";
/// Owner of the namespace in the API index (matches `crate::scripting::OWNER`).
pub const OWNER: &str = "efeengine-ui";

/// Maximum entities returned by `entities()` in one call.
pub const MAX_ENTITIES: usize = 1024;
/// Maximum components listed/inspected per entity.
pub const MAX_COMPONENTS: usize = 128;
/// Maximum fields printed per component.
pub const MAX_FIELDS: usize = 64;
/// Maximum elements printed for an array field.
pub const MAX_ARRAY_ELEMS: usize = 16;
/// Maximum bytes read when inspecting a single component.
pub const MAX_COMP_BYTES: usize = 64 * 1024;
/// Maximum modules listed by `mods()`.
pub const MAX_MODS: usize = 256;
/// Maximum functions listed when calling `help("namespace")`.
pub const MAX_HELP_ITEMS: usize = 200;
/// Maximum bytes produced by any single console command.
pub const CMD_OUTPUT_CAP: usize = 16 * 1024;

/// Büke prelude evaluated before the first user input and after `:reset`.
///
/// `entities()` builds a `List[Entity]` over scalar host calls because B1 host functions cannot
/// return lists directly.
pub(crate) const PRELUDE: &str = r#"
import console

func help(name: str = ""):
    console.help(name)

func entities() -> List[Entity]:
    var out: List[Entity] = []
    var n := console.snapshot_entities()
    for i in 0..n:
        out.push(console.entity_at(i))
    return out

func count() -> int:
    return console.count()

func components(e: Entity):
    console.components(e)

func inspect(e: Entity):
    console.inspect(e)

func tp(e: Entity, x: float, y: float):
    console.tp(e, x, y)

func kill(e: Entity):
    console.kill(e)

func mods():
    console.mods()
"#;

/// `(name, signature, one-line doc)` for built-in commands and `:` console commands.
const COMMAND_DOCS: &[(&str, &str, &str)] = &[
    ("help", "help(name=\"\")", "List commands, or show docs for a command or API symbol (e.g. help(\"engine.world.spawn\"))."),
    ("entities", "entities() -> List[Entity]", "Return a list of live entities (capped)."),
    ("count", "count() -> int", "Return the number of live entities."),
    ("components", "components(e)", "Print registered component names on entity e."),
    ("inspect", "inspect(e)", "Print registered components and field values of entity e."),
    ("tp", "tp(e, x, y)", "Move entity e's Transform to (x, y)."),
    ("kill", "kill(e)", "Despawn entity e."),
    ("mods", "mods()", "Print module names and state."),
    (":help", ":help", "List built-in commands and ':' console commands."),
    (":clear", ":clear", "Clear the console output log only (keeps session and input history)."),
    (":history", ":history", "Print the recorded input history."),
    (":reset", ":reset", "Reset the Büke REPL session (keeps input history)."),
];

#[derive(Default)]
struct ConsoleHostInner {
    api: ApiIndex,
    modules: Vec<ModuleInfo>,
    entities: Vec<u64>,
}

/// Snapshot shared between `console_update` and the `console.*` host functions.
#[derive(Clone, Default)]
pub(crate) struct ConsoleHost(Arc<Mutex<ConsoleHostInner>>);

impl ConsoleHost {
    pub(crate) fn refresh(&self, api: ApiIndex, modules: Vec<ModuleInfo>) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        g.api = api;
        g.modules = modules;
    }

    pub(crate) fn refresh_modules(&self, modules: Vec<ModuleInfo>) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        g.modules = modules;
    }
}

/// String builder bounded to `cap` bytes without splitting UTF-8 codepoints.
struct BoundedBuf {
    out: String,
    cap: usize,
    truncated: bool,
}

impl BoundedBuf {
    fn new(cap: usize) -> Self {
        Self { out: String::new(), cap, truncated: false }
    }

    fn push_str(&mut self, s: &str) {
        if self.truncated {
            return;
        }
        if self.out.len().saturating_add(s.len()) > self.cap {
            self.truncated = true;
            if !self.out.is_empty() && !self.out.ends_with('\n') {
                self.out.push('\n');
            }
            self.out.push_str("... (truncated)\n");
            return;
        }
        self.out.push_str(s);
    }

    fn push_line(&mut self, s: &str) {
        self.push_str(s);
        if !self.truncated {
            self.push_str("\n");
        }
    }

    fn finish(self) -> String {
        self.out
    }
}

fn alive(world: &World, bits: u64) -> Option<Entity> {
    entity_from_bits(bits).filter(|e| world.contains(*e))
}

/// Registers the `console` namespace and its host functions. Fails softly (a warning) when API
/// registration is already closed.
pub(crate) fn register(engine: &mut Engine) -> Option<ConsoleHost> {
    if !engine.api_open() {
        global_warn("[console] scripting API not registered: API registration is closed (add DebugMenuPlugin before the game loop starts)");
        return None;
    }
    match register_all(engine) {
        Ok(h) => Some(h),
        Err(e) => {
            global_warn(&format!("[console] scripting API not registered: {e}"));
            None
        }
    }
}

fn register_all(engine: &mut Engine) -> Result<ConsoleHost, String> {
    let e = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|err| err.to_string());
    let host = ConsoleHost::default();
    e(engine.define_namespace(
        NS,
        1,
        OWNER,
        "Developer console helpers for the trusted REPL and game scripts. Mods are refused unless granted the `console` namespace.",
    ))?;

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            e(engine.register_host_fn($desc, $f))?
        };
    }

    let h = host.clone();
    reg!(
        HostFn::new(NS, "snapshot_entities")
            .doc("Capture up to MAX_ENTITIES live entities (sorted) for console.entity_at and return the captured count.")
            .result("count", T::I32),
        move |c, _a, r| {
            let (count, truncated) = {
                let sh = c.host();
                let mut list: Vec<u64> = sh.world().iter().map(|er| entity_to_bits(er.entity())).collect();
                list.sort_unstable();
                let truncated = list.len() > MAX_ENTITIES;
                list.truncate(MAX_ENTITIES);
                let n = list.len().min(i32::MAX as usize) as i32;
                let mut g = h.0.lock().unwrap_or_else(|e| e.into_inner());
                g.entities = list;
                (n, truncated)
            };
            if truncated {
                c.host().buke_heap()?.write_output(&format!("[entities truncated to {MAX_ENTITIES}]\n"));
            }
            r.set_i32(0, count)?;
            Ok(HostOk::Continue)
        }
    );

    let h = host.clone();
    reg!(
        HostFn::new(NS, "entity_at")
            .doc("Return the entity at `index` from the last snapshot_entities call, or null entity 0 if out of range.")
            .param("index", T::I32)
            .result("entity", T::Entity),
        move |_c, a, r| {
            let idx = usize::try_from(a.i32(0)?).ok();
            let bits = idx
                .and_then(|i| {
                    let g = h.0.lock().unwrap_or_else(|e| e.into_inner());
                    g.entities.get(i).copied()
                })
                .unwrap_or(0);
            r.set_entity(0, bits)?;
            Ok(HostOk::Continue)
        }
    );

    reg!(HostFn::new(NS, "count").doc("Return the number of live entities in the world.").result("count", T::I32), |c, _a, r| {
        let n = c.host().world().len().min(i32::MAX as u32) as i32;
        r.set_i32(0, n)?;
        Ok(HostOk::Continue)
    });

    let h = host.clone();
    reg!(
        HostFn::new(NS, "help")
            .doc("Print console commands and docs, or docs for `name` (command, ':' command, namespace, function or type).")
            .param("name", T::Str),
        move |c, a, _r| {
            let name = c.read_str(a.str(0)?)?;
            let text = {
                let g = h.0.lock().unwrap_or_else(|e| e.into_inner());
                let trimmed = name.trim();
                if trimmed.is_empty() { Ok(help_summary()) } else { format_help(&g.api, trimmed) }
            }
            .map_err(Trap::Host)?;
            c.host().buke_heap()?.write_output(&text);
            Ok(HostOk::Continue)
        }
    );

    reg!(
        HostFn::new(NS, "components").doc("Print the names of registered components on `entity`.").param("entity", T::Entity),
        |c, a, _r| {
            let bits = a.entity(0)?;
            let text = {
                let sh = c.host();
                let Some(e) = alive(sh.world(), bits) else {
                    return Err(Trap::Host("components: stale or invalid entity".into()));
                };
                format_components(sh.world(), sh.types(), e)
            };
            c.host().buke_heap()?.write_output(&text);
            Ok(HostOk::Continue)
        }
    );

    reg!(
        HostFn::new(NS, "inspect")
            .doc("Print every registered component and its readable field values for `entity`.")
            .param("entity", T::Entity),
        |c, a, _r| {
            let bits = a.entity(0)?;
            let text = {
                let sh = c.host();
                let Some(e) = alive(sh.world(), bits) else {
                    return Err(Trap::Host("inspect: stale or invalid entity".into()));
                };
                format_inspect(sh.world(), sh.types(), e)
            };
            c.host().buke_heap()?.write_output(&text);
            Ok(HostOk::Continue)
        }
    );

    reg!(
        HostFn::new(NS, "tp")
            .doc("Move `entity`'s Transform to (`x`, `y`). Errors clearly if the entity is stale or lacks a Transform.")
            .param("entity", T::Entity)
            .param("x", T::F64)
            .param("y", T::F64),
        |c, a, _r| {
            let (bits, x, y) = (a.entity(0)?, a.f64(1)?, a.f64(2)?);
            if !x.is_finite() || !y.is_finite() {
                return Err(Trap::Host("tp: coordinates must be finite numbers".into()));
            }
            let (xf, yf) = (x as f32, y as f32);
            if !xf.is_finite() || !yf.is_finite() {
                return Err(Trap::Host("tp: coordinates are out of f32 range".into()));
            }
            let (e, comp_id, mut transform) = {
                let sh = c.host();
                let Some(e) = alive(sh.world(), bits) else {
                    return Err(Trap::Host("tp: stale or invalid entity".into()));
                };
                let Some(entry) = sh.types().of::<Transform>() else {
                    return Err(Trap::Host("tp: Transform component is not registered".into()));
                };
                if entry.readonly() {
                    return Err(Trap::Host("tp: Transform component is read-only".into()));
                }
                if !entry.has(sh.world(), e) {
                    return Err(Trap::Host("tp: entity has no Transform component".into()));
                }
                let mut buf = vec![0u8; entry.size() as usize];
                entry.read(sh.world(), e, &mut buf).map_err(|err| Trap::Host(format!("tp: {err}")))?;
                let tr: Transform = bytemuck::pod_read_unaligned(&buf);
                (e, entry.id(), tr)
            };
            transform.position.x = xf;
            transform.position.y = yf;
            c.host().set_component(e, comp_id, bytemuck::bytes_of(&transform)).map_err(|err| Trap::Host(format!("tp: {err}")))?;
            c.host().buke_heap()?.write_output(&format!("moved to ({xf}, {yf})\n"));
            Ok(HostOk::Continue)
        }
    );

    reg!(HostFn::new(NS, "kill").doc("Queue despawning `entity`.").param("entity", T::Entity), |c, a, _r| {
        let bits = a.entity(0)?;
        let sh = c.host();
        let Some(e) = alive(sh.world(), bits) else {
            return Err(Trap::Host("kill: stale or invalid entity".into()));
        };
        sh.commands_mut().despawn(e);
        sh.buke_heap()?.write_output("despawned\n");
        Ok(HostOk::Continue)
    });

    let h = host.clone();
    reg!(HostFn::new(NS, "mods").doc("Print loaded and unloaded modules with their state."), move |c, _a, _r| {
        let text = {
            let g = h.0.lock().unwrap_or_else(|e| e.into_inner());
            format_mods(&g.modules)
        };
        c.host().buke_heap()?.write_output(&text);
        Ok(HostOk::Continue)
    });

    Ok(host)
}

/// Lists all built-in console functions and `:` commands with one-line descriptions.
pub(crate) fn help_summary() -> String {
    let mut b = BoundedBuf::new(CMD_OUTPUT_CAP);
    for (_, sig, doc) in COMMAND_DOCS {
        b.push_line(&format!("{sig} - {doc}"));
    }
    b.finish()
}

fn format_help(api: &ApiIndex, name: &str) -> Result<String, String> {
    if let Some((_, sig, doc)) = COMMAND_DOCS.iter().find(|(n, _, _)| *n == name) {
        return Ok(format!("{sig}\n{doc}\n"));
    }
    if let Some((ns, fname)) = name.rsplit_once('.')
        && let Some(f) = api.function(ns, fname)
    {
        let mut b = BoundedBuf::new(CMD_OUTPUT_CAP);
        let params: Vec<String> = f.params.iter().map(|p| format!("{}: {}", p.name, p.ty.spelling())).collect();
        let ret = if f.results.is_empty() {
            String::new()
        } else {
            let rs: Vec<String> = f.results.iter().map(|r| r.ty.spelling()).collect();
            format!(" -> {}", rs.join(", "))
        };
        b.push_line(&format!("{ns}.{fname}({}){ret}", params.join(", ")));
        if !f.doc.is_empty() {
            b.push_line(&f.doc);
        }
        return Ok(b.finish());
    }
    if let Some(ns) = api.namespace(name) {
        let mut b = BoundedBuf::new(CMD_OUTPUT_CAP);
        b.push_line(&format!("namespace {name} (v{})", ns.version));
        if !ns.doc.is_empty() {
            b.push_line(&ns.doc);
        }
        for (shown, f) in api.functions.iter().filter(|f| f.namespace == name).enumerate() {
            if shown >= MAX_HELP_ITEMS {
                b.push_line("... (truncated)");
                break;
            }
            let first = f.doc.lines().next().unwrap_or("");
            b.push_line(&format!("  {name}.{} - {first}", f.name));
        }
        return Ok(b.finish());
    }
    if let Some(ty) = api.types.iter().find(|t| t.name == name) {
        let mut b = BoundedBuf::new(CMD_OUTPUT_CAP);
        b.push_line(&format!("type {} ({} bytes)", ty.name, ty.size));
        if !ty.doc.is_empty() {
            b.push_line(&ty.doc);
        }
        for (i, f) in ty.fields.iter().enumerate() {
            if i >= MAX_FIELDS {
                b.push_line("  ... (truncated)");
                break;
            }
            let kind = if f.count > 1 { format!("{}[{}]", f.ty.name(), f.count) } else { f.ty.name().to_string() };
            b.push_line(&format!("  {}: {kind}", f.name));
        }
        return Ok(b.finish());
    }
    Err(format!("help: unknown command or symbol `{name}`"))
}

fn format_components(world: &World, types: &TypeRegistry, e: Entity) -> String {
    let mut names: Vec<&str> =
        types.entries().iter().filter(|entry| entry.is_component() && entry.has(world, e)).map(|entry| entry.name()).collect();
    names.sort_unstable();
    if names.is_empty() {
        return "(no registered components)\n".to_string();
    }
    let mut b = BoundedBuf::new(CMD_OUTPUT_CAP);
    for (i, n) in names.iter().enumerate() {
        if i >= MAX_COMPONENTS {
            b.push_line("... (truncated)");
            break;
        }
        b.push_line(n);
    }
    b.finish()
}

fn format_inspect(world: &World, types: &TypeRegistry, e: Entity) -> String {
    let mut entries: Vec<_> = types.entries().iter().filter(|entry| entry.is_component() && entry.has(world, e)).collect();
    entries.sort_unstable_by_key(|entry| entry.name());
    if entries.is_empty() {
        return "(no registered components)\n".to_string();
    }
    let mut b = BoundedBuf::new(CMD_OUTPUT_CAP);
    for (i, entry) in entries.iter().enumerate() {
        if i >= MAX_COMPONENTS {
            b.push_line("... (truncated)");
            break;
        }
        let size = entry.size() as usize;
        if size > MAX_COMP_BYTES {
            b.push_line(&format!("{}: <{size} bytes, too large>", entry.name()));
            continue;
        }
        let mut buf = vec![0u8; size];
        if let Err(err) = entry.read(world, e, &mut buf) {
            b.push_line(&format!("{}: <error: {err}>", entry.name()));
            continue;
        }
        let fields = &entry.desc().fields;
        if fields.is_empty() {
            b.push_line(&format!("{} {{}}", entry.name()));
            continue;
        }
        b.push_line(&format!("{}:", entry.name()));
        for (fi, field) in fields.iter().enumerate() {
            if fi >= MAX_FIELDS {
                b.push_line("  ... (truncated)");
                break;
            }
            b.push_line(&format!("  {} = {}", field.name, format_field(&buf, field)));
        }
    }
    b.finish()
}

fn format_prim(slice: &[u8], ty: Prim) -> String {
    match ty {
        Prim::U8 => slice.first().map_or_else(|| "?".into(), |v| v.to_string()),
        Prim::I8 => slice.first().map_or_else(|| "?".into(), |v| (*v as i8).to_string()),
        Prim::U16 => format!("{}", bytemuck::pod_read_unaligned::<u16>(slice)),
        Prim::I16 => format!("{}", bytemuck::pod_read_unaligned::<i16>(slice)),
        Prim::U32 => format!("{}", bytemuck::pod_read_unaligned::<u32>(slice)),
        Prim::I32 => format!("{}", bytemuck::pod_read_unaligned::<i32>(slice)),
        Prim::U64 => format!("{}", bytemuck::pod_read_unaligned::<u64>(slice)),
        Prim::I64 => format!("{}", bytemuck::pod_read_unaligned::<i64>(slice)),
        Prim::F32 => format!("{}", bytemuck::pod_read_unaligned::<f32>(slice)),
        Prim::F64 => format!("{}", bytemuck::pod_read_unaligned::<f64>(slice)),
        Prim::Bool => slice.first().map_or_else(|| "?".into(), |v| if *v != 0 { "true" } else { "false" }.to_string()),
        Prim::Entity => {
            let bits = bytemuck::pod_read_unaligned::<u64>(slice);
            if bits == 0 { "entity(0)".into() } else { format!("entity({bits})") }
        }
    }
}

fn format_field(bytes: &[u8], field: &FieldDesc) -> String {
    let elem = field.ty.size() as usize;
    let base = field.offset as usize;
    let count = field.count as usize;
    if count == 0 {
        return "[]".into();
    }
    let read_one = |idx: usize| -> String {
        let Some(start) = idx.checked_mul(elem).and_then(|o| base.checked_add(o)) else { return "?".into() };
        let Some(end) = start.checked_add(elem) else { return "?".into() };
        match bytes.get(start..end) {
            Some(sl) => format_prim(sl, field.ty),
            None => "?".into(),
        }
    };
    if count == 1 {
        return read_one(0);
    }
    let shown = count.min(MAX_ARRAY_ELEMS);
    let mut parts: Vec<String> = (0..shown).map(read_one).collect();
    if count > MAX_ARRAY_ELEMS {
        parts.push("...".into());
    }
    format!("[{}]", parts.join(", "))
}

fn format_mods(modules: &[ModuleInfo]) -> String {
    if modules.is_empty() {
        return "(no modules loaded)\n".to_string();
    }
    let mut b = BoundedBuf::new(CMD_OUTPUT_CAP);
    for (i, m) in modules.iter().enumerate() {
        if i >= MAX_MODS {
            b.push_line("... (truncated)");
            break;
        }
        let state = if m.loaded { "loaded" } else { "unloaded" };
        let kind = match &m.package {
            Some((id, ver)) => format!("mod {id}@{ver}"),
            None if m.name == REPL_MODULE => "repl".to_string(),
            None => "module".to_string(),
        };
        let backend = match (m.loaded, m.jit) {
            (false, _) => "-",
            (true, true) => "JIT",
            (true, false) => "interp",
        };
        b.push_line(&format!("{} [{state}] v{} ({kind}, {backend})", m.name, m.version));
    }
    b.finish()
}
