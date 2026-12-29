//! The Buke REPL session (`buke/buke_lang_en.md` section 5.6) and loading `.buke` programs.
//!
//! A [`ReplSession`] owns the append-only compiler, its own [`BukeHeap`], the pinned session
//! `Dict` and the pinned interned strings. It runs in one dedicated trusted module slot of
//! [`Scripting`] named [`REPL_MODULE`]. An eval compiles only the new input, installs the
//! grown module with a fresh instance, moves the heap into the slot and runs only the new
//! `$repl_eval_<k>` export, once, through the normal lane machinery (`run_lane` executes it
//! right after the pending `init`s), so `engine.*` calls see the world and their commands,
//! writes, events and logs merge exactly like those of scripts. The heap goes back to the
//! session afterwards.

use std::collections::HashMap;
use std::fmt;

use buke::{BukeError, ReplCompiler, ReplHost};
use efevm::Module;

use super::buke_rt::{BukeHeap, BukeQuota, BukeStats};
use super::{ModuleId, ScriptError, ScriptEvent, Scripting};
use crate::engine::schedule::Ctx;
use crate::engine::{Engine, EngineState};

/// Name of the module slot of a REPL session. It is not an identifier, so it can never be the
/// owner of a namespace (see `compute_lanes`).
pub const REPL_MODULE: &str = "$repl";

/// The default budget of one eval, in VM units.
pub const DEFAULT_REPL_BUDGET: u64 = 50_000_000;

/// Why [`Scripting::load_buke`] / `Engine::load_buke` failed.
#[derive(Debug)]
pub enum LoadBukeError {
    /// The source did not compile (rendered with line, column and caret).
    Compile(BukeError),
    /// The module could not be loaded (name taken, link error, ...).
    Script(ScriptError),
}

impl fmt::Display for LoadBukeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadBukeError::Compile(e) => write!(f, "{e}"),
            LoadBukeError::Script(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LoadBukeError {}

impl From<BukeError> for LoadBukeError {
    fn from(e: BukeError) -> Self {
        LoadBukeError::Compile(e)
    }
}

impl From<ScriptError> for LoadBukeError {
    fn from(e: ScriptError) -> Self {
        LoadBukeError::Script(e)
    }
}

impl Scripting {
    /// Compiles the Buke program `src` against the current API index and loads it as the game
    /// module `name` (trusted: every namespace may be imported), with its runtime metadata (and
    /// GC root maps). `init` runs at the next script-system run; [`Engine::load_buke`] runs it at once.
    pub fn load_buke(&mut self, name: &str, src: &str) -> Result<ModuleId, LoadBukeError> {
        let index = self.registry.index();
        let (module, meta) = self.cache.compile_buke_meta(name, src, &index)?;
        // A module with an interface is refused by `load_module_decoded` (`ScriptError::NotAMod`).
        let id = self.load_module_decoded(name, module)?;
        self.set_buke_meta(id, meta);
        Ok(id)
    }
}

impl Scripting {
    /// Hot-reloads the Buke game module `id` from new source: compiles `src` against the
    /// current API index, validates metadata and swaps the module (`reload_module_buke`: fresh
    /// instance and heap, `init` runs again) with its new runtime metadata and GC root maps. If
    /// the source does not compile or the reload is refused, the old version keeps running (and
    /// keeps its heap, root maps and metadata).
    pub fn reload_buke(&mut self, id: ModuleId, src: &str) -> Result<(), LoadBukeError> {
        let idx = id.0 as usize;
        let slot = self.modules.get(idx).filter(|m| m.loaded).ok_or(ScriptError::NoSuchModule(id))?;
        let (name, version) = (slot.name.clone(), slot.version);
        let index = self.registry.index();
        let (module, meta) = self.cache.compile_buke_meta(&name, src, &index)?;
        self.reload_module_buke(idx, module, version, Some(super::buke_meta::LoadedBukeMeta::from_meta(meta)))?;
        Ok(())
    }
}

impl Engine {
    /// Compiles and loads a Buke program as a game module and runs its `init` at once. See
    /// [`Scripting::load_buke`].
    pub fn load_buke(&mut self, name: &str, src: &str) -> Result<ModuleId, LoadBukeError> {
        let id = self.state.scripting.load_buke(name, src)?;
        self.run_script_inits();
        Ok(id)
    }
}

/// The input that starts a fresh session (handled by [`ReplSession::eval`] itself).
pub const RESET_COMMAND: &str = ":reset";

/// What [`ReplSession::eval`] answers to [`RESET_COMMAND`].
pub const RESET_MESSAGE: &str = "session reset";

/// What the compiler asks of the session while it compiles one input.
struct Host<'a> {
    heap: &'a mut BukeHeap,
    dict: u64,
    interned: &'a mut HashMap<String, u64>,
}

impl ReplHost for Host<'_> {
    fn session_dict(&mut self) -> u64 {
        self.dict
    }

    fn intern_str(&mut self, s: &str) -> u64 {
        if let Some(&h) = self.interned.get(s) {
            return h;
        }
        match self.heap.alloc_str(s) {
            Ok(h) => {
                self.heap.pin(h);
                self.interned.insert(s.to_string(), h);
                h
            }
            // Heap quota: the string becomes null (the code then traps where it is used).
            Err(_) => buke::abi::NULL,
        }
    }
}

/// A REPL session (spec 5.6): definitions, variables and the heap survive between inputs.
pub struct ReplSession {
    compiler: Option<ReplCompiler>,
    /// The session heap; inside the module slot only while an eval runs.
    heap: Option<BukeHeap>,
    /// The pinned session `Dict` (the `globals()` of the session), once created.
    dict: Option<u64>,
    /// Text to pinned `str` handle (dict keys and literals baked into the code).
    interned: HashMap<String, u64>,
    module: Option<ModuleId>,
    budget: u64,
    jit: bool,
}

impl Default for ReplSession {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplSession {
    pub fn new() -> Self {
        Self::with_quota(BukeQuota::default())
    }

    /// A session whose heap has the given limits.
    pub fn with_quota(quota: BukeQuota) -> Self {
        let mut heap = BukeHeap::new(quota);
        heap.set_capture_output(true);
        ReplSession {
            compiler: None,
            heap: Some(heap),
            dict: None,
            interned: HashMap::new(),
            module: None,
            budget: DEFAULT_REPL_BUDGET,
            jit: false,
        }
    }

    /// Forgets everything: the variables, functions and compiler state, and the heap (a new one
    /// with the same quota). The module slot, the budget and the JIT choice are kept.
    pub fn reset(&mut self) {
        let quota = self.heap.as_ref().map(BukeHeap::quota).unwrap_or_default();
        let mut heap = BukeHeap::new(quota);
        heap.set_capture_output(true);
        self.heap = Some(heap);
        self.compiler = None;
        self.dict = None;
        self.interned.clear();
    }

    /// Run the session on the JIT (default: the interpreter, so that no input recompiles the
    /// whole session natively). Takes effect from the next eval.
    pub fn set_jit(&mut self, on: bool) {
        self.jit = on;
    }

    /// The budget of one eval in VM units (default [`DEFAULT_REPL_BUDGET`]).
    pub fn set_budget(&mut self, units: u64) {
        self.budget = units;
    }

    /// The module slot of the session (after its first eval).
    pub fn module_id(&self) -> Option<ModuleId> {
        self.module
    }

    /// The heap counters of the session.
    pub fn stats(&self) -> Option<BukeStats> {
        self.heap.as_ref().map(BukeHeap::stats)
    }

    /// The session heap (always present between evals).
    pub fn heap(&self) -> Option<&BukeHeap> {
        self.heap.as_ref()
    }

    /// The pinned session dict (`None` before the first eval).
    pub fn session_dict(&self) -> Option<u64> {
        self.dict
    }

    /// Runs one input inside a system: the session's module runs through the lanes of
    /// `cx.scripting`; what it queues (commands, writes, events, logs) merges like a script's
    /// (commands are applied after the stage).
    ///
    /// The input `:reset` starts a fresh session ([`reset`](Self::reset)) and answers
    /// "session reset".
    ///
    /// Returns what the input printed, followed by the repr of its last expression (nothing if
    /// that is null). Compile errors are [`BukeError::Compile`], traps [`BukeError::Runtime`];
    /// the session stays usable after either.
    pub fn eval(&mut self, cx: &mut Ctx<'_>, src: &str) -> Result<String, BukeError> {
        if src.trim() == RESET_COMMAND {
            self.reset();
            return Ok(RESET_MESSAGE.into());
        }
        self.begin(cx.scripting, src)?;
        let events: Vec<ScriptEvent> = cx.events::<ScriptEvent>().iter().cloned().collect();
        let events_to: Vec<(u32, ScriptEvent)> = cx
            .events::<super::TargetedScriptEvent>()
            .iter()
            .filter(|t| cx.scripting.module_generation(t.module) == Some(t.generation))
            .map(|t| (t.module.0, t.event.clone()))
            .collect();
        cx.scripting.enter(cx.world, cx.types, cx.time, cx.input, events, events_to);
        cx.scripting.run_inits(cx.exec);
        cx.scripting.leave(cx.world, cx.commands);
        for ev in cx.scripting.take_events() {
            cx.send(ev);
        }
        self.finish(cx.scripting)
    }

    /// [`eval`](Self::eval) outside the schedule (tests, tools): the commands are applied and
    /// the logs flushed before it returns.
    pub fn eval_engine(&mut self, engine: &mut Engine, src: &str) -> Result<String, BukeError> {
        if src.trim() == RESET_COMMAND {
            self.reset();
            return Ok(RESET_MESSAGE.into());
        }
        self.begin(&mut engine.state.scripting, src)?;
        let events: Vec<ScriptEvent> = engine.events.get_or_empty::<ScriptEvent>().iter().cloned().collect();
        let events_to: Vec<(u32, ScriptEvent)> = engine
            .events
            .get_or_empty::<super::TargetedScriptEvent>()
            .iter()
            .filter(|t| engine.state.scripting.module_generation(t.module) == Some(t.generation))
            .map(|t| (t.module.0, t.event.clone()))
            .collect();
        {
            let Engine { state, commands, exec, .. } = engine;
            let EngineState { world, types, input, time, scripting, .. } = state;
            scripting.enter(world, types, time, input, events, events_to);
            scripting.run_inits(exec);
            scripting.leave(world, commands);
        }
        for ev in engine.state.scripting.take_events() {
            engine.events.send(ev);
        }
        engine.apply_commands();
        engine.flush_script_logs();
        self.finish(&mut engine.state.scripting)
    }

    /// Compiles the input, installs the grown module, moves the heap into the slot and queues
    /// the call of the new export.
    fn begin(&mut self, scripting: &mut Scripting, src: &str) -> Result<(), BukeError> {
        let runtime = |m: String| BukeError::Runtime(m);
        let mut heap = self.heap.take().ok_or_else(|| runtime("the REPL session is already running an eval".into()))?;
        let unit = self.compile(scripting, &mut heap, src);
        let unit = match unit {
            Ok(u) => u,
            Err(e) => {
                self.heap = Some(heap);
                return Err(e);
            }
        };
        let module: Module = unit.module;
        let id = match scripting.install_repl(self.module, module, unit.metadata, self.budget, self.jit) {
            Ok(id) => id,
            Err(e) => {
                self.heap = Some(heap);
                return Err(runtime(format!("cannot start the session module: {e}")));
            }
        };
        self.module = Some(id);
        heap.take_output();
        let slot = &mut scripting.modules[id.0 as usize];
        slot.buke = Some(heap);
        slot.repl_result = None;
        slot.repl_call = Some(unit.export);
        Ok(())
    }

    fn compile(&mut self, scripting: &Scripting, heap: &mut BukeHeap, src: &str) -> Result<buke::ReplUnit, BukeError> {
        let dict = match self.dict {
            Some(d) => d,
            None => {
                let d = heap.dict_new(0).map_err(|e| BukeError::Runtime(format!("cannot create the session dict: {e}")))?;
                heap.pin(d);
                self.dict = Some(d);
                d
            }
        };
        let compiler = self.compiler.get_or_insert_with(|| ReplCompiler::new(&scripting.registry.index()));
        compiler.compile_input(src, &mut Host { heap, dict, interned: &mut self.interned })
    }

    /// Takes the heap back and builds the result of the eval that just ran.
    fn finish(&mut self, scripting: &mut Scripting) -> Result<String, BukeError> {
        let id = self.module.ok_or_else(|| BukeError::Runtime("the REPL session has no module".into()))?;
        let slot = &mut scripting.modules[id.0 as usize];
        let result = slot.repl_result.take();
        slot.repl_call = None;
        let Some(mut heap) = slot.buke.take() else {
            return Err(BukeError::Runtime("the session heap is gone (module unloaded?)".into()));
        };
        let mut out = heap.take_output();
        let r = match result {
            Some(Ok(bits)) => {
                let v = bits.first().copied().unwrap_or(buke::abi::NULL);
                if v != buke::abi::NULL {
                    out.push_str(&heap.repr_with_meta(v, slot.buke_meta.as_deref()));
                }
                Ok(out)
            }
            Some(Err(text)) => {
                out.push_str(&text);
                Err(BukeError::Runtime(out))
            }
            None => Err(BukeError::Runtime("the eval did not run".into())),
        };
        self.heap = Some(heap);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, EngineConfig};
    use crate::scripting::ScriptBackend;

    const CHURN: &str = "var keep: List[str] = []\nfunc init():\n    keep.push(\"k\")\nfunc frame(dt: float):\n    for i in 0..20000:\n        var s := \"x\" + str(i)\n";

    fn engine() -> Engine {
        let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
        e.scripting_mut().set_backend(ScriptBackend::Interpreter, Default::default());
        e
    }

    /// `reload_module` alone drops the root maps (the new code needs its own), so every
    /// collection request is skipped; `reload_buke` re-registers them and collection goes on.
    #[test]
    fn a_plain_reload_without_roots_skips_collections() {
        let mut e = engine();
        let id = e.scripting_mut().load_buke("game", CHURN).unwrap();
        e.scripting_mut().set_budget(id, 2_000_000_000).unwrap();
        let compiled = buke::compile(CHURN, "game.buke", &e.api_index()).unwrap();
        e.scripting_mut().reload_module(id.0 as usize, compiled.module, 1).unwrap();
        e.run_frames(2, 1.0 / 60.0);
        let st = e.scripting().buke_stats(id).expect("a heap");
        assert_eq!(st.collections, 0, "{st:?}");
        assert!(st.skipped_collections > 0, "{st:?}");
        e.scripting_mut().reload_buke(id, CHURN).unwrap();
        e.run_frames(2, 1.0 / 60.0);
        let st = e.scripting().buke_stats(id).expect("a heap");
        assert!(st.collections > 0 && st.skipped_collections == 0, "{st:?}");
    }
}
