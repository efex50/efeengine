//! `CodeCache`: reuse across instances and separately decoded modules, the LRU bounds and
//! remembered refusals.

mod common;

use common::*;
use efevm::{Instance, Module};
use efevm_jit::{CodeCache, JitOptions, OptLevel, native_runs};

fn instance(m: &Module) -> Instance<Hs> {
    interp_inst(m, &common::prog::registry(), Default::default())
}

fn other_module(n: i32) -> Module {
    let mut mb = efevm::ModuleBuilder::new();
    let f = mb.declare_func(ty64(0, 1));
    let mut b = efevm::FunctionBuilder::new(1);
    b.emit(efevm::Inst::const_i64(0, n as i64));
    b.emit(efevm::Inst::new(efevm::Op::Ret, 0, 0, 0));
    mb.define(f, b);
    mb.export_func("main", f);
    mb.finish().unwrap()
}

#[test]
fn equal_modules_share_code_and_run_natively() {
    let mut cache = CodeCache::default();
    let opts = JitOptions::default();
    let m = common::prog::module();
    let copy = Module::decode(&m.encode()).unwrap();
    let mut a = instance(&m);
    let mut b = instance(&copy);
    cache.enable(&mut a, &opts).unwrap();
    cache.enable(&mut b, &opts).unwrap();
    let s = cache.stats();
    assert_eq!((s.compiles, s.hits, s.entries), (1, 1, 1));
    assert!(s.code_bytes > 0);
    let mut hs = Hs::default();
    let before = native_runs();
    let f = b.spawn("rec", &[5]).unwrap();
    b.resume(f, &mut hs, u64::MAX);
    assert!(native_runs() > before, "the separately decoded module runs the shared code");
    // other options are other code
    cache.get(&m, &JitOptions { opt_level: OptLevel::None, ..opts }).unwrap();
    assert_eq!(cache.stats().compiles, 2);
}

#[test]
fn the_least_recently_used_entry_is_evicted() {
    let opts = JitOptions::default();
    let (a, b, c) = (other_module(1), other_module(2), other_module(3));
    let mut cache = CodeCache::new(2, usize::MAX);
    for m in [&a, &b, &a, &c] {
        cache.get(m, &opts).unwrap();
    }
    assert_eq!((cache.stats().compiles, cache.stats().evictions, cache.stats().entries), (3, 1, 2));
    cache.get(&a, &opts).unwrap();
    assert_eq!(cache.stats().compiles, 3, "a was used after b, so b went");
    cache.get(&b, &opts).unwrap();
    assert_eq!(cache.stats().compiles, 4);

    // the byte bound keeps only the newest
    let mut small = CodeCache::new(8, 1);
    small.get(&a, &opts).unwrap();
    small.get(&b, &opts).unwrap();
    assert_eq!((small.stats().entries, small.stats().evictions), (1, 1));
}

#[test]
fn one_changed_module_byte_gives_new_code() {
    let (old, new) = (other_module(1), other_module(2));
    // One constant differs: one byte of code in the encoded module, and the checksum over it.
    let (a, b) = (old.encode(), new.encode());
    assert_eq!(a.len(), b.len());
    let changed = a.iter().zip(&b).filter(|(x, y)| x != y).count();
    assert!((1..=5).contains(&changed), "{changed} bytes differ");
    let mut cache = CodeCache::default();
    let opts = JitOptions::default();
    for (module, expected) in [(&old, 1), (&new, 2)] {
        let mut inst = instance(module);
        cache.enable(&mut inst, &opts).unwrap();
        assert_eq!(inst.call("main", &[], &mut Hs::default(), u64::MAX), Ok(vec![expected]));
    }
    assert_eq!((cache.stats().compiles, cache.stats().hits), (2, 0));
}
