//! Parity test between the standalone `buke-rt` runtime and `efeengine-core`'s engine adapter.
//!
//! Runs the same compiled Büke programs (arithmetic, strings, f-strings, lists, dicts, cycles,
//! `print`, forced and threshold-triggered GC, and traps) against a standalone `BukeHost` and
//! against `Engine` (interpreter and, when enabled, JIT), asserting identical output, heap stats,
//! trap messages and consumed budget.
#![cfg(feature = "buke")]

use std::sync::Arc;

use efeengine_core::buke;
use efeengine_core::buke::abi::RootMaps;
use efeengine_core::efevm::{Exit, HostRegistry, Instance, Limits, Trap};
use efeengine_core::prelude::*;
use efeengine_core::scripting::buke_rt::{self, BukeHeap, BukeHost, BukeQuota, BukeStats};
use efeengine_core::scripting::{JitConfig, LogLevel, ScriptBackend, Scripting};

struct StandaloneHost {
    heap: Option<BukeHeap>,
    quota: BukeQuota,
    roots: Option<Arc<RootMaps>>,
}

impl StandaloneHost {
    fn new(quota: BukeQuota) -> Self {
        Self { heap: None, quota, roots: None }
    }
}

impl BukeHost for StandaloneHost {
    fn buke_heap(&mut self) -> Result<&mut BukeHeap, Trap> {
        let q = self.quota;
        Ok(self.heap.get_or_insert_with(|| BukeHeap::new(q)))
    }

    fn buke_heap_ref(&self) -> Option<&BukeHeap> {
        self.heap.as_ref()
    }

    fn buke_roots(&self) -> Option<Arc<RootMaps>> {
        self.roots.clone()
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    exit: Result<(), String>,
    output: String,
    stats: BukeStats,
    units: u64,
}

const BUDGET: u64 = 1_000_000;

fn run_standalone(src: &str, quota: BukeQuota) -> Outcome {
    let mut reg = HostRegistry::<StandaloneHost>::new();
    buke_rt::register(&mut reg).unwrap();
    let compiled = buke::compile(src, "parity.buke", &reg.index()).unwrap();
    let mut host = StandaloneHost::new(quota);
    host.roots = Some(Arc::new(compiled.roots.clone()));
    // Capture output on the heap just like the engine's capturing mode.
    host.buke_heap().unwrap().set_capture_output(true);
    let mut inst = Instance::new(&compiled.module, &reg.imports(), Limits::default()).unwrap();
    if compiled.module.data().exports.iter().any(|e| e.name == "init") {
        let init_fiber = inst.spawn("init", &[]).unwrap();
        let (init_exit, _) = buke_rt::drive_gc(&mut inst, init_fiber, &mut host, BUDGET, |_| Vec::new());
        inst.remove_fiber(init_fiber);
        assert_eq!(init_exit, Exit::Done, "standalone init failed: {init_exit:?}");
    }
    let fiber = inst.spawn("frame", &[(1.0f32 / 60.0).to_bits() as u64]).unwrap();
    let (exit, units) = buke_rt::drive_gc(&mut inst, fiber, &mut host, BUDGET, |_| Vec::new());
    inst.remove_fiber(fiber);
    let exit = match exit {
        Exit::Done => Ok(()),
        Exit::Trap(Trap::Host(m)) => Err(m),
        other => panic!("unexpected standalone exit: {other:?}"),
    };
    let h = host.buke_heap().unwrap();
    Outcome { exit, output: h.take_output(), stats: h.stats(), units }
}

fn run_engine(src: &str, quota: BukeQuota, backend: ScriptBackend) -> Outcome {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    let compiled = buke::compile(src, "parity.buke", &e.api_index()).unwrap();
    let id = e.scripting_mut().load_module("parity", &compiled.module.encode()).unwrap();
    if backend == ScriptBackend::Jit && Scripting::jit_available() {
        assert!(e.scripting().runs_on_jit(id), "module should run on JIT");
    }
    e.scripting_mut().set_buke_roots(id, Arc::new(compiled.roots));
    e.scripting_mut().buke_heap_mut(id).unwrap().set_capture_output(true);
    // Recreate heap with the requested quota before init runs.
    *e.scripting_mut().buke_heap_mut(id).unwrap() = BukeHeap::new(quota);
    e.scripting_mut().buke_heap_mut(id).unwrap().set_capture_output(true);
    e.scripting_mut().set_budget(id, BUDGET).unwrap();
    e.run_frames(1, 1.0 / 60.0);
    let rem = e.scripting().modules().into_iter().find(|m| m.id == id).unwrap().budget_left;
    let errors: Vec<String> = e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect();
    let exit = if let Some(msg) = errors.first() { Err(msg.clone()) } else { Ok(()) };
    let h = e.scripting_mut().buke_heap_mut(id).unwrap();
    Outcome { exit, output: h.take_output(), stats: h.stats(), units: BUDGET - rem }
}

#[test]
fn runtime_engine_parity() {
    let ok_src = "\
var keep: List = []

func frame(dt: float):
    var i := 0
    while i < 200:
        var tmp := f\"item-{i:04d}-{i * 3:x}\"
        if i % 50 == 0:
            keep.push(tmp)
        i += 1
    var d := {'a': 1, 'b': 2}
    d['c'] = len(keep)
    var cyc: List = []
    cyc.push(cyc)
    print(f\"{d['a'] + d['b']},{d['c']},{1 == 1.0},{repr(cyc)}\")
    print(f\"{'hi':^6}|{-7:05d}|{3.5:.2f}\")
    var junk := 'x' * 300000
    print(len(junk))
    print(len(keep))
";
    let quota = BukeQuota::default();
    let standalone = run_standalone(ok_src, quota);
    let interp = run_engine(ok_src, quota, ScriptBackend::Interpreter);
    assert_eq!(standalone.exit, Ok(()));
    assert_eq!(interp.exit, Ok(()));
    assert_eq!(standalone.output, interp.output);
    assert_eq!(standalone.stats, interp.stats);
    assert_eq!(standalone.units, interp.units);
    assert!(standalone.stats.collections >= 1, "expected threshold GC: {:?}", standalone.stats);

    #[cfg(feature = "jit")]
    if Scripting::jit_available() {
        let jit = run_engine(ok_src, quota, ScriptBackend::Jit);
        assert_eq!(standalone.exit, jit.exit);
        assert_eq!(standalone.output, jit.output);
        assert_eq!(standalone.stats, jit.stats);
    }

    // Trap message and stats parity on error.
    let trap_src = "\
func frame(dt: float):
    print('before')
    var x: int = 1
    var y: int = 0
    print(x // y)
";
    let standalone_err = run_standalone(trap_src, quota);
    let engine_err = run_engine(trap_src, quota, ScriptBackend::Interpreter);
    let s_msg = standalone_err.exit.unwrap_err();
    let e_msg = engine_err.exit.unwrap_err();
    assert!(e_msg.contains(&s_msg), "engine={e_msg:?} standalone={s_msg:?}");
    assert_eq!(standalone_err.output, engine_err.output);
    assert_eq!(standalone_err.stats, engine_err.stats);
}
