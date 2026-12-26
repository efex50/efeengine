//! Standalone integration tests for `buke-rt`: host registration parity, `drive_gc`, budget
//! exhaustion at GC yield, non-GC yield passthrough, missing root maps and `gc_collect` gating.

use std::sync::Arc;

use buke::abi::{self, RootMaps};
use buke_rt::{BukeHeap, BukeHost, BukeQuota, DEFAULT_OWNER, NS, NS_VERSION, drive_gc, register};
use efevm::ValType::I64;
use efevm::{Exit, FuncType, FunctionBuilder, HostFn, HostOk, HostRegistry, Instance, Limits, Module, ModuleBuilder, Op, Trap};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

struct TestHost {
    heap: Option<BukeHeap>,
    quota: BukeQuota,
    roots: Option<Arc<RootMaps>>,
    allow_gc: bool,
    events: Vec<i64>,
}

impl TestHost {
    fn new(quota: BukeQuota) -> Self {
        Self { heap: None, quota, roots: None, allow_gc: true, events: Vec::new() }
    }
}

impl BukeHost for TestHost {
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

    fn allow_gc_collect(&self) -> bool {
        self.allow_gc
    }
}

fn registry() -> HostRegistry<TestHost> {
    let mut r: HostRegistry<TestHost> = HostRegistry::new();
    register(&mut r).unwrap();
    r.define_namespace("test", 1, "test", "Test helpers.").unwrap();
    r.register(HostFn::new("test", "record").doc("Record a value.").param("v", efevm::ApiType::I64), |c, a, _| {
        c.host().events.push(a.i64(0)?);
        Ok(HostOk::Continue)
    })
    .unwrap();
    r.register(HostFn::new("test", "user_yield").doc("Yield without requesting GC."), |_c, _a, _| Ok(HostOk::Yield)).unwrap();
    r
}

fn bimp(mb: &mut ModuleBuilder, name: &str) -> u32 {
    let (p, r) = abi::host_sig(name).unwrap();
    mb.import("buke", name, FuncType::new(p.iter().copied(), r.iter().copied()))
}

fn roots_everywhere(m: &Module, regs: &[u16], globals: &[u32]) -> RootMaps {
    let d = m.data();
    let mut maps = RootMaps { globals: globals.to_vec(), ..Default::default() };
    for (i, f) in d.functions.iter().enumerate() {
        let idx = (d.imports.len() + i) as u32;
        for (pc, inst) in f.code.iter().enumerate() {
            if matches!(inst.op, Op::Call | Op::CallIndirect) {
                maps.sites.insert((idx, pc as u32 + 1), regs.to_vec());
            }
        }
    }
    maps
}

fn instantiate(r: &HostRegistry<TestHost>, module: &Module) -> Instance<TestHost> {
    Instance::new(module, &r.imports(), Limits::default()).unwrap()
}

#[test]
fn host_registration_matches_abi_descriptors() {
    let r = registry();
    let idx = r.index();
    for desc in abi::HOST_FUNCS {
        let f = idx.function("buke", desc.name).unwrap_or_else(|| panic!("buke.{} missing", desc.name));
        let t = f.func_type();
        assert_eq!((t.params.as_slice(), t.results.as_slice()), (desc.params, desc.results), "buke.{}", desc.name);
        assert!(!f.doc.trim().is_empty(), "buke.{} has empty doc", desc.name);
    }
    let count = idx.functions.iter().filter(|f| f.namespace == NS).count();
    assert_eq!(count, abi::HOST_FUNCS.len());
    let ns = idx.namespaces.iter().find(|n| n.name == NS).unwrap();
    assert_eq!((ns.version, ns.owner.as_str()), (NS_VERSION, DEFAULT_OWNER));
}

#[test]
fn drive_gc_collects_and_resumes_with_remaining_budget() {
    let r = registry();
    let mut mb = ModuleBuilder::new();
    let str_lit = bimp(&mut mb, "str_lit");
    let gc = bimp(&mut mb, "gc_collect");
    let str_len = bimp(&mut mb, "str_len");
    let record = mb.import("test", "record", FuncType::new([I64], []));
    mb.memory(1, None);
    mb.data(16, b"hello!");
    let mut f = FunctionBuilder::new(16);
    for _ in 0..20 {
        f.const_i64(4, 16);
        f.const_i64(5, 6);
        f.call(str_lit, 4);
    }
    f.mov(1, 4); // keep only the last string
    f.call(gc, 4);
    f.mov(4, 1);
    f.call(str_len, 4);
    f.call(record, 4);
    f.ret(0);
    let main = mb.add_func(FuncType::new([], []), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();

    let mut host = TestHost::new(BukeQuota::default());
    host.roots = Some(Arc::new(roots_everywhere(&m, &[1, 4], &[])));
    let mut inst = instantiate(&r, &m);
    let fiber = inst.spawn("main", &[]).unwrap();
    let (exit, units) = drive_gc(&mut inst, fiber, &mut host, 10_000, |_| Vec::new());
    assert_eq!(exit, Exit::Done);
    assert!(units > 0 && units < 10_000, "units={units}");
    assert_eq!(host.events, [6]);
    let st = host.buke_heap_ref().unwrap().stats();
    assert_eq!((st.collections, st.skipped_collections, st.live_objects, st.freed_total), (1, 0, 1, 19));
}

#[test]
fn drive_gc_does_not_resume_for_free_when_collection_exhausts_budget() {
    let r = registry();
    let mut mb = ModuleBuilder::new();
    let gc = bimp(&mut mb, "gc_collect");
    let record = mb.import("test", "record", FuncType::new([I64], []));
    let mut f = FunctionBuilder::new(8);
    // One basic block: `gc_collect` yields mid-block, and `record(99)` follows at a non-leader pc.
    f.call(gc, 4);
    f.const_i64(4, 99);
    f.call(record, 4);
    f.ret(0);
    let main = mb.add_func(FuncType::new([], []), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();

    let mut host = TestHost::new(BukeQuota::default());
    host.roots = Some(Arc::new(roots_everywhere(&m, &[], &[])));
    let mut inst = instantiate(&r, &m);

    // Pre-populate the heap so the collection cost itself exceeds the remaining budget.
    {
        let h = host.buke_heap().unwrap();
        for _ in 0..200 {
            h.alloc_str("x").unwrap();
        }
    }
    // Find the smallest budget where the entry block executes and yields at `gc_collect`.
    let probe = inst.spawn("main", &[]).unwrap();
    let (probe_exit, block_cost) = inst.resume_units(probe, &mut host, 100);
    inst.remove_fiber(probe);
    assert_eq!(probe_exit, Exit::Yield);
    assert!(!host.buke_heap_ref().unwrap().gc_pending() || block_cost > 0);
    host.buke_heap().unwrap().collect([]); // reset pending flag

    // Re-populate with 200 live objects (collection cost >= 200 / 16 = 12 units).
    {
        let h = host.buke_heap().unwrap();
        for _ in 0..200 {
            h.alloc_str("x").unwrap();
        }
    }
    let fiber = inst.spawn("main", &[]).unwrap();
    let (exit, units) = drive_gc(&mut inst, fiber, &mut host, block_cost, |_| Vec::new());
    assert_eq!(exit, Exit::OutOfBudget, "GC consuming the remaining budget must not resume mid-block");
    assert!(units >= block_cost, "units={units}, block_cost={block_cost}");
    assert!(host.events.is_empty(), "record(99) ran for free after budget hit zero: {:?}", host.events);
    assert_eq!(host.buke_heap_ref().unwrap().stats().collections, 2);
}

#[test]
fn drive_gc_preserves_non_gc_yield_and_missing_roots_skip() {
    let r = registry();
    let mut mb = ModuleBuilder::new();
    let user_yield = mb.import("test", "user_yield", FuncType::new([], []));
    let str_lit = bimp(&mut mb, "str_lit");
    let gc = bimp(&mut mb, "gc_collect");
    mb.memory(1, None);
    mb.data(0, b"abc");
    let mut f = FunctionBuilder::new(8);
    f.call(user_yield, 0);
    f.const_i64(2, 0);
    f.const_i64(3, 3);
    f.call(str_lit, 2);
    f.call(gc, 4);
    f.ret(0);
    let main = mb.add_func(FuncType::new([], []), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();

    // No root maps installed: user_yield stops first, then gc_collect skips without freeing.
    let mut host = TestHost::new(BukeQuota::default());
    let mut inst = instantiate(&r, &m);
    let fiber = inst.spawn("main", &[]).unwrap();
    let (exit1, _) = drive_gc(&mut inst, fiber, &mut host, 1_000, |_| Vec::new());
    assert_eq!(exit1, Exit::Yield);
    assert!(host.buke_heap_ref().is_none(), "user yield must not touch the heap");

    let (exit2, _) = drive_gc(&mut inst, fiber, &mut host, 1_000, |_| Vec::new());
    assert_eq!(exit2, Exit::Done);
    let st = host.buke_heap_ref().unwrap().stats();
    assert_eq!((st.collections, st.skipped_collections, st.live_objects), (0, 1, 1));
}

#[test]
fn gc_collect_respects_allow_flag() {
    let r = registry();
    let mut mb = ModuleBuilder::new();
    let gc = bimp(&mut mb, "gc_collect");
    let mut f = FunctionBuilder::new(4);
    f.call(gc, 0);
    f.ret(0);
    let main = mb.add_func(FuncType::new([], []), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();

    let mut host = TestHost::new(BukeQuota::default());
    host.allow_gc = false;
    let mut inst = instantiate(&r, &m);
    let fiber = inst.spawn("main", &[]).unwrap();
    let (exit, _) = drive_gc(&mut inst, fiber, &mut host, 1_000, |_| Vec::new());
    assert_eq!(exit, Exit::Trap(Trap::Host("buke: gc_collect is not available to mods".into())));
}

#[test]
fn host_call_charges_work_even_on_error() {
    let r = registry();
    let mut mb = ModuleBuilder::new();
    let str_lit = bimp(&mut mb, "str_lit");
    let int_of = bimp(&mut mb, "int_of");
    mb.memory(1, None);
    let bad = vec![b'x'; 64 * 100];
    mb.data(0, &bad);
    let mut f = FunctionBuilder::new(8);
    f.const_i64(2, 0);
    f.const_i64(3, bad.len() as i64);
    f.call(str_lit, 2);
    f.call(int_of, 2); // traps after scanning all 6400 bytes
    f.ret(0);
    let main = mb.add_func(FuncType::new([], []), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();

    let mut host = TestHost::new(BukeQuota::default());
    let mut inst = instantiate(&r, &m);
    let fiber = inst.spawn("main", &[]).unwrap();
    let (exit, units) = drive_gc(&mut inst, fiber, &mut host, 10_000, |_| Vec::new());
    assert!(matches!(exit, Exit::Trap(Trap::Host(ref msg)) if msg.contains("cannot convert")), "{exit:?}");
    // str_lit charges 100 units and failing int_of charges another 100 units.
    assert!(units >= 200, "units={units}");
}
