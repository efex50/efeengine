//! Panic-freedom of the `buke.*` host functions: every function is called, from a tiny module of
//! its own, with deterministic pseudo-random garbage (random tags, stale and forged handles,
//! huge lengths, negative indices, pointers out of memory) thousands of times. Nothing may panic
//! and every failure must be a host trap (or a memory trap), never anything else.
#![cfg(feature = "buke")]

use std::sync::{Arc, Mutex};

use efeengine_core::buke::abi::{self, *};
use efeengine_core::buke::metadata::{
    self as md, CallTarget, ClassDesc, ClassId, ClassKind, ContextKind, LayoutId, MethodDesc, RuntimeMeta, RuntimeType, SymbolId, TargetId,
    ValueLayout,
};
use efeengine_core::efevm::ValType::{F32, I32, I64};
use efeengine_core::efevm::*;
use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ScriptBackend, ScriptHost};

/// xorshift64*, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

struct Gen {
    rng: Rng,
    /// Handles the generator made (they go stale as the heap collects, which is the point).
    pool: Vec<u64>,
    meta: Arc<RuntimeMeta>,
}

/// The one `$dyn` trampoline of every fuzz module, after its three imports and `frame`.
const DYN_FUNC: u32 = 4;
/// The no-op `$task` dispatcher `(i64, i64) -> ()` right after `$dyn`.
const TASK_FUNC: u32 = 5;

/// Real metadata for every module, so garbage also reaches the code behind the lookups: the
/// vector layouts, a component with every kind of field, a class with a subclass, a `@script`
/// class, and a call target of every context kind.
fn meta() -> Arc<RuntimeMeta> {
    let mut desc = StructDesc::new("Mixed", 32, 8)
        .field(FieldDesc::new("position", 0, Prim::F32, 2))
        .field(FieldDesc::new("hp", 8, Prim::I16, 1))
        .field(FieldDesc::new("alive", 10, Prim::Bool, 1))
        .field(FieldDesc::new("tiles", 12, Prim::U8, 3))
        .field(FieldDesc::new("target", 16, Prim::Entity, 1))
        .field(FieldDesc::new("speed", 24, Prim::F64, 1));
    desc.component = Some(3);
    let mut layouts = ValueLayout::synthetic_vecs().to_vec();
    layouts.push(ValueLayout::from_struct_desc(&desc));
    let symbols = ["x", "position", "hp", "alive", "tiles", "target", "speed", "nope"].map(String::from).to_vec();
    let target = |context, captures| CallTarget { function: DYN_FUNC, min_args: 0, max_args: 2, context, captures };
    let targets = vec![target(ContextKind::None, 0), target(ContextKind::Receiver, 0), target(ContextKind::Closure, 2)];
    let field = |sym, slot, ty| md::FieldDesc { name: SymbolId(sym), ty, slot };
    let base = vec![field(0, 0, RuntimeType::Any), field(2, 1, RuntimeType::Int), field(5, 2, RuntimeType::Class(ClassId(0)))];
    let derived = [base.clone(), vec![field(1, 3, RuntimeType::Value(LayoutId(0))), field(6, 4, RuntimeType::Callable)]].concat();
    let class = |parent, kind, fields| ClassDesc {
        name: SymbolId(7),
        parent,
        kind,
        fields,
        methods: vec![MethodDesc { name: SymbolId(3), slot: 0, target: TargetId(1), declaring_class: ClassId(0) }],
        constructor: TargetId(0),
    };
    let classes = vec![
        class(None, ClassKind::Plain, base.clone()),
        class(Some(ClassId(0)), ClassKind::Plain, derived),
        class(None, ClassKind::Script, base),
    ];
    Arc::new(RuntimeMeta { symbols, layouts, classes, targets, task_dispatcher: Some(TASK_FUNC), ..RuntimeMeta::default() })
}

impl Gen {
    fn value(&mut self, c: &mut Caller<'_, ScriptHost>) -> u64 {
        let r = self.rng.next();
        match r % 12 {
            0 => self.rng.next(),
            1 => ((0xFFF8 + (self.rng.next() % 8)) << 48) | (self.rng.next() & 0xFFFF),
            2 => box_obj((self.rng.next() % 64) as u32, (self.rng.next() % 4) as u32),
            3 => box_weak((self.rng.next() % 64) as u32, (self.rng.next() % 4) as u32),
            4 => [0, u64::MAX, i64::MIN as u64, i64::MAX as u64, 1 << 47, 1 << 63, 0xFFFF_FFFF, 0x8000_0000, 65536, 4096]
                [(self.rng.next() % 10) as usize],
            5 => box_int48((self.rng.next() % 40) as i64 - 8).unwrap_or(NULL),
            6 => box_f64(f64::from_bits(self.rng.next())),
            7 => self.rng.next() % 70_000,
            _ => self.object(c),
        }
    }

    /// A live object of the heap: a new one (any kind, with a little content) or an old one.
    fn object(&mut self, c: &mut Caller<'_, ScriptHost>) -> u64 {
        if !self.pool.is_empty() && self.rng.next().is_multiple_of(3) {
            let i = (self.rng.next() % self.pool.len() as u64) as usize;
            return self.pool[i];
        }
        let kind = self.rng.next() % 11;
        let (a, b) = (self.rng.next(), self.rng.next());
        let Ok(h) = c.host().buke_heap() else { return NULL };
        let made = (|| -> Result<u64, Trap> {
            Ok(match kind {
                0 => h.alloc_str(&"ab\u{e9}z".repeat((a % 5) as usize))?,
                1 => {
                    let l = h.list_new(0)?;
                    for k in 0..(a % 4) {
                        h.list_push(l, box_int48(k as i64).unwrap_or(NULL))?;
                    }
                    if b.is_multiple_of(5) {
                        h.list_push(l, l)?;
                    }
                    l
                }
                2 => {
                    let d = h.dict_new(0)?;
                    for k in 0..(a % 4) {
                        h.dict_set(d, box_int48(k as i64).unwrap_or(NULL), TRUE)?;
                    }
                    if b.is_multiple_of(5) {
                        h.dict_set(d, box_int48(99).unwrap_or(NULL), d)?;
                    }
                    d
                }
                3 => h.box_i64(a as i64)?,
                4 => h.box_entity(a)?,
                5 => {
                    let id = (a % 4) as u32;
                    let lanes = self.meta.layouts[id as usize].elems.len();
                    h.value_box(LayoutId(id), &b.to_le_bytes().repeat(lanes), Some(&self.meta))?
                }
                6 | 7 => {
                    let o = h.new_obj(ClassId((a % 3) as u32), Some(&self.meta))?;
                    h.set_slot(o, 0, o, Some(&self.meta))?;
                    o
                }
                8 => {
                    let cl = h.closure_new(TargetId(2), 2, Some(&self.meta))?;
                    h.closure_set(cl, (a % 2) as u32, cl)?;
                    cl
                }
                9 => {
                    let o = h.new_obj(ClassId((a % 3) as u32), Some(&self.meta))?;
                    if b.is_multiple_of(2) { h.bind_method(o, SymbolId(3), Some(&self.meta))? } else { h.cell_new(o)? }
                }
                _ => {
                    let s = h.alloc_str("key")?;
                    h.weak_of(s)?
                }
            })
        })();
        match made {
            Ok(v) => {
                if self.pool.len() < 64 {
                    self.pool.push(v);
                } else {
                    let i = (b % 64) as usize;
                    self.pool[i] = v;
                }
                v
            }
            Err(_) => NULL,
        }
    }
}

fn fuzz_module(name: &str, params: &[ValType], results: &[ValType]) -> Module {
    let mut mb = ModuleBuilder::new();
    let target = mb.import("buke", name, FuncType::new(params.iter().copied(), results.iter().copied()));
    let arg = mb.import("fz", "arg", FuncType::new([], [I64]));
    let arg32 = mb.import("fz", "arg32", FuncType::new([], [I32]));
    mb.memory(1, None);
    let mut f = FunctionBuilder::new(32);
    for (i, p) in params.iter().enumerate() {
        f.call(if *p == I32 { arg32 } else { arg }, 8 + i as u16);
    }
    f.call(target, 8);
    f.ret(0);
    let id = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", id);
    let mut dynf = FunctionBuilder::new(2);
    dynf.ret(0);
    let dynf = mb.add_func(FuncType::new([I64, I64], [I64]), dynf);
    assert_eq!(dynf, DYN_FUNC);
    let mut taskf = FunctionBuilder::new(2);
    taskf.ret(0);
    let taskf = mb.add_func(FuncType::new([I64, I64], []), taskf);
    assert_eq!(taskf, TASK_FUNC);
    mb.table(vec![Some(dynf); 3]);
    mb.finish().unwrap()
}

fn run(backend: ScriptBackend, rounds: usize, seed: u64) {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    e.define_namespace("fz", 1, "testgame", "Garbage for the fuzz test.").unwrap();
    let garbage = Arc::new(Mutex::new(Gen { rng: Rng(seed), pool: Vec::new(), meta: meta() }));
    let g = garbage.clone();
    e.register_host_fn(HostFn::new("fz", "arg").doc("A garbage Any or raw i64.").result("v", ApiType::I64), move |c, _a, r| {
        let v = g.lock().unwrap().value(c);
        r.set_i64(0, v as i64)?;
        Ok(HostOk::Continue)
    })
    .unwrap();
    let g = garbage.clone();
    e.register_host_fn(HostFn::new("fz", "arg32").doc("A garbage i32.").result("v", ApiType::I32), move |_c, _a, r| {
        let v = g.lock().unwrap().rng.next();
        // half of them small: ids, counts and operator codes that exist
        r.set_i32(0, if v >> 63 == 0 { v as i32 } else { (v % 9) as i32 })?;
        Ok(HostOk::Continue)
    })
    .unwrap();
    for (name, params, results) in abi::HOST_FUNC_SIGS {
        let m = fuzz_module(name, params, results);
        e.scripting_mut().load_module_with_meta(&format!("fz_{name}"), &m.encode(), meta()).unwrap();
    }
    let mut traps = 0usize;
    for _ in 0..rounds / 5 {
        e.run_frames(5, 1.0 / 60.0);
        for l in e.scripting().log_lines().filter(|l| l.level == LogLevel::Error) {
            assert!(!l.text.contains("panicked"), "{}", l.text);
            assert!(
                l.text.contains("host trap: buke:") || l.text.contains("out of bounds memory access") || l.text.contains("out of budget"),
                "unexpected failure kind: {}",
                l.text
            );
            traps += 1;
        }
    }
    // the garbage is bad often enough, and good enough sometimes, to exercise both outcomes
    assert!(traps > rounds, "only {traps} traps in {rounds} rounds of {} functions", abi::HOST_FUNCS.len());
}

#[test]
fn buke_host_functions_never_panic_on_garbage_interpreter() {
    run(ScriptBackend::Interpreter, 3000, 0x9E37_79B9_7F4A_7C15);
    run(ScriptBackend::Interpreter, 1000, 12345);
}

#[cfg(feature = "jit")]
#[test]
fn buke_host_functions_never_panic_on_garbage_jit() {
    run(ScriptBackend::Jit, 1500, 0xDEAD_BEEF_CAFE_F00D);
}
