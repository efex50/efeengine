//! A script compiled ahead of time in `build.rs`, and what that costs and buys: startup and run
//! time of the same module on the interpreter, the JIT and the linked AOT code.
//!
//! `cargo run -p aot_demo --features aot --release [-- rounds]`

use std::time::Instant;

use efeengine_core::efevm::{Exit, HostRegistry, Instance, Limits, Module};
use efeengine_core::efevm_jit::{self, AotModule, JitOptions};
use efeengine_core::prelude::*;

include!(concat!(env!("OUT_DIR"), "/kernels_table.rs"));

const KERNELS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/kernels.efvm"));

const WORK: [(&str, u64); 4] = [("count", 3_000_000), ("fib", 24), ("loads", 2_000_000), ("floats", 1_000_000)];

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Interpreter,
    Jit,
    Aot,
}

const MODES: [(Mode, &str); 3] = [(Mode::Interpreter, "interpreter"), (Mode::Jit, "jit"), (Mode::Aot, "aot")];

/// From the module's bytes to an instance that can run.
fn start(mode: Mode, aot: &AotModule) -> Instance<()> {
    let module = Module::decode(KERNELS).expect("decode");
    let mut inst = Instance::new(&module, &HostRegistry::<()>::new().imports(), Limits::default()).expect("link");
    match mode {
        Mode::Interpreter => {}
        Mode::Jit => efevm_jit::enable(&mut inst, &JitOptions::default()).expect("jit"),
        Mode::Aot => efevm_jit::enable_aot(&mut inst, aot, &JitOptions::default()).expect("aot"),
    }
    inst
}

fn call(inst: &mut Instance<()>, name: &str, arg: u64) -> u64 {
    let fiber = inst.spawn(name, &[arg]).expect("spawn");
    let exit = inst.resume(fiber, &mut (), u64::MAX);
    assert_eq!(exit, Exit::Done, "{name}");
    let result = inst.results(fiber).expect("results")[0];
    inst.remove_fiber(fiber);
    result
}

fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg").map_or_else(|_| "unknown".into(), |s| s.trim().to_string())
}

/// `(min, median, max)`.
fn spread(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(f64::total_cmp);
    (v[0], v[v.len() / 2], v[v.len() - 1])
}

/// The engine picks the registered code up by the module's bytes.
fn in_the_engine() -> bool {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.scripting_mut().register_aot(KERNELS_MODULES);
    let id = engine.load_module("kernels", KERNELS).expect("load");
    engine.scripting().runs_on_aot(id)
}

fn main() {
    let rounds: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(15).max(1);
    let aot = &KERNELS_MODULES[0];
    assert!(in_the_engine(), "the engine does not run the linked code");
    println!("load average at start: {}", load_average());

    let mut startup: [Vec<f64>; 3] = Default::default();
    let mut run: [[Vec<f64>; WORK.len()]; 3] = Default::default();
    let mut expected = [None; WORK.len()];
    for _ in 0..rounds {
        // Interleaved, so a change of load hits all three.
        for (m, (mode, _)) in MODES.iter().enumerate() {
            let t = Instant::now();
            let mut inst = start(*mode, aot);
            startup[m].push(t.elapsed().as_secs_f64() * 1e6);
            for (w, (name, arg)) in WORK.iter().enumerate() {
                let t = Instant::now();
                let result = call(&mut inst, name, *arg);
                run[m][w].push(t.elapsed().as_secs_f64() * 1e3);
                assert_eq!(*expected[w].get_or_insert(result), result, "{name} differs");
            }
        }
    }

    println!("load average at end:   {}", load_average());
    println!("{rounds} rounds, min / median / max\n");
    println!("{:<12} {:>30}", "", "startup (us)");
    for (m, (_, label)) in MODES.iter().enumerate() {
        let (a, b, c) = spread(startup[m].clone());
        println!("{label:<12} {a:>9.1} {b:>9.1} {c:>9.1}");
    }
    for (w, (name, arg)) in WORK.iter().enumerate() {
        println!("\n{:<12} {:>30}", format!("{name}({arg})"), "run (ms)");
        for (m, (_, label)) in MODES.iter().enumerate() {
            let (a, b, c) = spread(run[m][w].clone());
            println!("{label:<12} {a:>9.2} {b:>9.2} {c:>9.2}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table a real build linked in: same results, budget exhaustion and fiber state as
    /// the interpreter.
    #[test]
    fn the_linked_code_matches_the_interpreter() {
        let aot = &KERNELS_MODULES[0];
        let before = efevm_jit::native_runs();
        for (name, arg) in [("count", 1000u64), ("fib", 12), ("loads", 2000), ("floats", 1000)] {
            let mut a = start(Mode::Interpreter, aot);
            let mut b = start(Mode::Aot, aot);
            let fa = a.spawn(name, &[arg]).unwrap();
            let fb = b.spawn(name, &[arg]).unwrap();
            loop {
                let ea = a.resume_units(fa, &mut (), 97);
                let eb = b.resume_units(fb, &mut (), 97);
                assert_eq!(ea, eb, "{name}");
                assert_eq!(a.fiber_location(fa), b.fiber_location(fb), "{name}");
                assert_eq!(a.fiber_registers(fa), b.fiber_registers(fb), "{name}");
                if ea.0 != Exit::OutOfBudget {
                    assert_eq!(ea.0, Exit::Done);
                    break;
                }
            }
            assert_eq!(a.results(fa), b.results(fb), "{name}");
        }
        assert!(efevm_jit::native_runs() > before);
        assert!(in_the_engine());
    }
}
