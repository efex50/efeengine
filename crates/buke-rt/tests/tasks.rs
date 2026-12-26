//! Standalone `buke-rt` tests for cooperative tasks (§8.2-§8.6): permission masks, `sleep`
//! duration validation, strong-handle validation for `task_spawn`, GC + wait at the same
//! safepoint, missing waiter root maps skipping collection, stack limits, task limits, `std.exit`
//! and root/edge GC cost charging.

use std::sync::Arc;

use buke::abi::{self, NULL, RootMaps, box_func, box_int48};
use buke::metadata::{CallTarget, ClassDesc, ClassKind, ContextKind, RuntimeMeta, SymbolId, TargetId};
use buke_rt::{
    ActiveTask, BukeHeap, BukeHost, BukeQuota, DriveOutcome, ExecPerm, Suspend, TaskLimits, TaskOwner, TaskState, Wake, compute_sleep_wake,
    register, resume_buke,
};
use efevm::ValType::{F64, I64};
use efevm::{FuncType, FunctionBuilder, HostFn, HostOk, HostRegistry, Instance, Limits, Module, ModuleBuilder, Op, Trap};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

struct TaskHost {
    heap: Option<BukeHeap>,
    quota: BukeQuota,
    roots: Option<Arc<RootMaps>>,
    meta: Option<Arc<RuntimeMeta>>,
    tasks: Option<TaskState>,
    now: f64,
    recorded: Vec<i64>,
}

impl TaskHost {
    fn new(tasks: Option<TaskState>) -> Self {
        Self { heap: None, quota: BukeQuota::default(), roots: None, meta: None, tasks, now: 0.0, recorded: Vec::new() }
    }
}

impl BukeHost for TaskHost {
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

    fn buke_meta(&self) -> Option<Arc<RuntimeMeta>> {
        self.meta.clone()
    }

    fn buke_tasks(&mut self) -> Option<&mut TaskState> {
        self.tasks.as_mut()
    }

    fn buke_tasks_ref(&self) -> Option<&TaskState> {
        self.tasks.as_ref()
    }

    fn buke_now(&self) -> f64 {
        self.now
    }
}

fn registry() -> HostRegistry<TaskHost> {
    let mut r: HostRegistry<TaskHost> = HostRegistry::new();
    register(&mut r).unwrap();
    r.define_namespace("t", 1, "test", "Test helpers.").unwrap();
    r.register(HostFn::new("t", "rec").doc("Record.").param("v", efevm::ApiType::I64), |c, a, _| {
        c.host().recorded.push(a.i64(0)?);
        Ok(HostOk::Continue)
    })
    .unwrap();
    r.register(HostFn::new("t", "sleep_and_gc").doc("Request GC and wait simultaneously."), |c, _a, _| {
        c.host().buke_heap()?.request_gc();
        let tasks = c.host().buke_tasks().unwrap();
        let next = tasks.tick().saturating_add(1);
        tasks.set_suspend(Suspend::Wait(Wake::Frame(next)))?;
        Ok(HostOk::Yield)
    })
    .unwrap();
    r.register(HostFn::new("t", "exit42").doc("Yield std.exit(42)."), |c, _a, _| {
        c.host().buke_tasks().unwrap().set_suspend(Suspend::Exit(42))?;
        Ok(HostOk::Yield)
    })
    .unwrap();
    r
}

fn bimp(mb: &mut ModuleBuilder, name: &str) -> u32 {
    let (p, r) = abi::host_sig(name).unwrap();
    mb.import("buke", name, FuncType::new(p.iter().copied(), r.iter().copied()))
}

fn roots_everywhere(m: &Module, regs: &[u16]) -> RootMaps {
    let d = m.data();
    let mut maps = RootMaps::default();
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

fn task_meta(dyn_func: u32, task_func: Option<u32>) -> Arc<RuntimeMeta> {
    Arc::new(RuntimeMeta {
        symbols: vec!["C".into(), "m".into()],
        targets: vec![
            CallTarget { function: dyn_func, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 },
            CallTarget { function: dyn_func, min_args: 0, max_args: 0, context: ContextKind::Closure, captures: 1 },
            CallTarget { function: dyn_func, min_args: 0, max_args: 0, context: ContextKind::Receiver, captures: 0 },
        ],
        classes: vec![ClassDesc {
            name: SymbolId(0),
            parent: None,
            kind: ClassKind::Plain,
            fields: vec![],
            methods: vec![],
            constructor: TargetId(0),
        }],
        task_dispatcher: task_func,
        ..RuntimeMeta::default()
    })
}

fn spawn_module() -> (Module, u32, u32) {
    let mut mb = ModuleBuilder::new();
    let task_spawn = bimp(&mut mb, "task_spawn");
    let mut main = FunctionBuilder::new(4);
    main.call(task_spawn, 0);
    main.ret(0);
    let main_id = mb.add_func(FuncType::new([I64, I64], []), main);
    mb.export_func("main", main_id);
    let mut dynf = FunctionBuilder::new(2);
    dynf.ret(0);
    let dyn_id = mb.add_func(FuncType::new([I64, I64], [I64]), dynf);
    let mut taskf = FunctionBuilder::new(2);
    taskf.ret(0);
    let task_id = mb.add_func(FuncType::new([I64, I64], []), taskf);
    mb.table(vec![Some(dyn_id); 3]);
    (mb.finish().unwrap(), dyn_id, task_id)
}

#[test]
fn sleep_duration_validation_and_zero_tick() {
    assert_eq!(compute_sleep_wake(0.0, 1.5, 4).unwrap(), Wake::Frame(5));
    assert_eq!(compute_sleep_wake(-0.0, 1.5, 4).unwrap(), Wake::Frame(5));
    assert_eq!(compute_sleep_wake(0.25, 1.5, 4).unwrap(), Wake::Time { earliest_frame: 5, deadline: 1.75 });
    for bad in [-0.001, f64::NEG_INFINITY, f64::INFINITY, f64::NAN, f64::MAX] {
        assert!(compute_sleep_wake(bad, 0.0, 0).is_err(), "expected rejection for {bad}");
    }
    assert!(compute_sleep_wake(1.0, f64::NAN, 0).is_err());
    assert!(compute_sleep_wake(1.0, f64::INFINITY, 0).is_err());
    assert!(compute_sleep_wake(1e308, 0.0, 0).is_err());
}

#[test]
fn task_spawn_rejects_bad_args_missing_meta_permissions_and_capacity() {
    let r = registry();
    let (m, dyn_id, task_id) = spawn_module();
    let meta = task_meta(dyn_id, Some(task_id));

    let run = |host: &mut TaskHost, callable: u64, argv: u64| {
        let mut inst = Instance::new(&m, &r.imports(), Limits::default()).unwrap();
        let f = inst.spawn("main", &[callable, argv]).unwrap();
        resume_buke(&mut inst, f, host, 1000, |_| Vec::new()).0
    };

    // Host without TaskState traps cleanly.
    let mut host = TaskHost::new(None);
    host.meta = Some(meta.clone());
    assert!(matches!(run(&mut host, box_func(0, 0), NULL), DriveOutcome::Trap(Trap::Host(s), _) if s.contains("not available")));

    // Permission denied traps cleanly.
    let mut host = TaskHost::new(Some(TaskState::default()));
    host.meta = Some(meta.clone());
    let list = host.buke_heap().unwrap().list_new(0).unwrap();
    host.tasks.as_mut().unwrap().set_perm(ExecPerm::NONE);
    assert!(matches!(run(&mut host, box_func(0, 0), list), DriveOutcome::Trap(Trap::Host(s), _) if s.contains("not allowed")));

    // Missing metadata or missing $task dispatcher traps cleanly.
    let mut host = TaskHost::new(Some(TaskState::default()));
    host.tasks.as_mut().unwrap().set_perm(ExecPerm::SPAWN);
    let list = host.buke_heap().unwrap().list_new(0).unwrap();
    assert!(matches!(run(&mut host, box_func(0, 0), list), DriveOutcome::Trap(Trap::Host(s), _) if s.contains("metadata")));
    host.meta = Some(task_meta(dyn_id, None));
    assert!(matches!(run(&mut host, box_func(0, 0), list), DriveOutcome::Trap(Trap::Host(s), _) if s.contains("$task")));

    // Weak handles, null, stale, wrong arity, wrong target context, non-list argv all trap.
    let mut host = TaskHost::new(Some(TaskState::default()));
    host.tasks.as_mut().unwrap().set_perm(ExecPerm::SPAWN);
    host.meta = Some(meta.clone());
    let h = host.buke_heap().unwrap();
    let list = h.list_new(0).unwrap();
    let weak_list = h.weak_of(list).unwrap();
    let cl = h.closure_new(TargetId(1), 1, Some(&meta)).unwrap();
    let weak_cl = h.weak_of(cl).unwrap();
    let obj = h.new_obj(buke::metadata::ClassId(0), Some(&meta)).unwrap();
    let bad_args = [
        (NULL, list),
        (box_int48(1).unwrap(), list),
        (box_func(99, 0), list),
        (box_func(0, 1), list), // wrong arity
        (box_func(1, 0), list), // closure target in FuncRef
        (weak_cl, list),        // weak closure must not pass
        (obj, list),            // plain instance not callable
        (box_func(0, 0), NULL),
        (box_func(0, 0), weak_list), // weak list must not pass
        (box_func(0, 0), obj),
        (box_func(0, 0), abi::box_obj(999, 1)), // stale list
        (abi::box_obj(999, 1), list),           // stale callable
    ];
    for (c, a) in bad_args {
        assert!(
            matches!(run(&mut host, c, a), DriveOutcome::Trap(Trap::Host(s), _) if s.starts_with("buke: ")),
            "accepted ({c:#x}, {a:#x})"
        );
    }
    assert_eq!(host.tasks.as_ref().unwrap().queued_count(), 0);

    // Valid strong closure + list succeeds up to limit, then traps deterministically.
    host.tasks.as_mut().unwrap().limits.max_tasks = 2;
    assert!(matches!(run(&mut host, cl, list), DriveOutcome::Done(_)));
    assert!(matches!(run(&mut host, box_func(0, 0), list), DriveOutcome::Done(_)));
    assert!(matches!(run(&mut host, box_func(0, 0), list), DriveOutcome::Trap(Trap::Host(s), _) if s.contains("task limit")));
    assert_eq!(host.tasks.as_ref().unwrap().queued_count(), 2);

    // Active task counts toward max_tasks.
    let mut active_tasks = TaskState::new(TaskLimits { max_tasks: 1, ..TaskLimits::default() });
    active_tasks.set_perm(ExecPerm::BOTH);
    active_tasks.replace_active(Some(ActiveTask { owner: TaskOwner::Module, sequence: 0, is_task: true }));
    host.tasks = Some(active_tasks);
    assert!(matches!(run(&mut host, box_func(0, 0), list), DriveOutcome::Trap(Trap::Host(s), _) if s.contains("task limit")));
}

#[test]
fn gc_and_wait_same_safepoint_and_exit_and_missing_waiter_map() {
    let r = registry();
    let mut mb = ModuleBuilder::new();
    let str_lit = bimp(&mut mb, "str_lit");
    let sleep_gc = mb.import("t", "sleep_and_gc", FuncType::new([], []));
    let next_frame = bimp(&mut mb, "next_frame");
    let gc_collect = bimp(&mut mb, "gc_collect");
    let exit42 = mb.import("t", "exit42", FuncType::new([], []));
    mb.memory(1, None);
    mb.data(0, b"keep");

    let mut both = FunctionBuilder::new(8);
    both.const_i64(2, 0);
    both.const_i64(3, 4);
    both.call(str_lit, 2);
    both.mov(1, 2);
    both.const_i64(4, 0);
    both.const_i64(5, 4);
    both.call(str_lit, 4); // garbage
    both.call(sleep_gc, 0);
    both.ret(0);
    let both_id = mb.add_func(FuncType::new([], []), both);
    mb.export_func("both", both_id);

    let mut waiter = FunctionBuilder::new(4);
    waiter.call(next_frame, 0);
    waiter.ret(0);
    let waiter_id = mb.add_func(FuncType::new([], []), waiter);
    mb.export_func("waiter", waiter_id);

    let mut trigger = FunctionBuilder::new(4);
    trigger.call(gc_collect, 0);
    trigger.ret(0);
    let trigger_id = mb.add_func(FuncType::new([], []), trigger);
    mb.export_func("trigger", trigger_id);

    let mut exiter = FunctionBuilder::new(4);
    exiter.call(exit42, 0);
    exiter.ret(0);
    let exiter_id = mb.add_func(FuncType::new([], []), exiter);
    mb.export_func("exiter", exiter_id);

    let m = mb.finish().unwrap();
    let mut inst = Instance::new(&m, &r.imports(), Limits::default()).unwrap();
    let mut host = TaskHost::new(Some(TaskState::default()));
    host.tasks.as_mut().unwrap().set_perm(ExecPerm::BOTH);
    host.roots = Some(Arc::new(roots_everywhere(&m, &[1])));

    // GC + Wait at the same safepoint collects first, then returns Waiting.
    let f = inst.spawn("both", &[]).unwrap();
    let (out, units) = resume_buke(&mut inst, f, &mut host, 1000, |_| Vec::new());
    let DriveOutcome::Waiting(w) = out else { panic!("expected Waiting, got {out:?}") };
    assert!(units > 0);
    let st = host.buke_heap_ref().unwrap().stats();
    assert_eq!((st.collections, st.skipped_collections, st.live_objects, st.freed_total), (1, 0, 1, 1));
    host.tasks.as_mut().unwrap().push_waiter(w);

    // Waiter missing a root map skips the entire collection when another fiber triggers GC.
    let mut broken_roots = roots_everywhere(&m, &[1]);
    broken_roots.sites.remove(&(waiter_id, 1));
    host.roots = Some(Arc::new(broken_roots));
    let wf = inst.spawn("waiter", &[]).unwrap();
    let DriveOutcome::Waiting(w2) = resume_buke(&mut inst, wf, &mut host, 1000, |_| Vec::new()).0 else {
        panic!("expected waiter");
    };
    host.tasks.as_mut().unwrap().push_waiter(w2);
    let tf = inst.spawn("trigger", &[]).unwrap();
    assert!(matches!(resume_buke(&mut inst, tf, &mut host, 1000, |_| Vec::new()).0, DriveOutcome::Done(_)));
    let st = host.buke_heap_ref().unwrap().stats();
    assert_eq!((st.collections, st.skipped_collections), (1, 1));

    // std.exit yield returns Exit(42) and removes the active fiber.
    let ef = inst.spawn("exiter", &[]).unwrap();
    assert!(matches!(resume_buke(&mut inst, ef, &mut host, 1000, |_| Vec::new()).0, DriveOutcome::Exit(42)));
    assert!(inst.status(ef).is_none());

    host.tasks.as_mut().unwrap().cancel_all(&mut inst);
}

#[test]
fn task_stack_limits_and_sleep_perm_traps() {
    let r = registry();
    let mut mb = ModuleBuilder::new();
    let next_frame = bimp(&mut mb, "next_frame");
    let sleep = bimp(&mut mb, "sleep");

    let mut f = FunctionBuilder::new(20);
    f.call(next_frame, 0);
    f.ret(0);
    let nf_id = mb.add_func(FuncType::new([], []), f);
    mb.export_func("nf", nf_id);

    let mut s = FunctionBuilder::new(4);
    s.call(sleep, 0);
    s.ret(0);
    let sl_id = mb.add_func(FuncType::new([F64], []), s);
    mb.export_func("sl", sl_id);

    let m = mb.finish().unwrap();
    let mut inst = Instance::new(&m, &r.imports(), Limits::default()).unwrap();

    // Per-task register cap triggers TaskLimit and removes the fiber.
    let mut host = TaskHost::new(Some(TaskState::new(TaskLimits { max_task_regs: 10, ..TaskLimits::default() })));
    host.tasks.as_mut().unwrap().set_perm(ExecPerm::BOTH);
    let f1 = inst.spawn("nf", &[]).unwrap();
    assert!(
        matches!(resume_buke(&mut inst, f1, &mut host, 1000, |_| Vec::new()).0, DriveOutcome::TaskLimit(msg) if msg.contains("register"))
    );
    assert!(inst.status(f1).is_none());

    // Aggregate module retained-reg cap triggers TaskLimit on the second waiter.
    let mut host = TaskHost::new(Some(TaskState::new(TaskLimits { max_module_task_regs: 25, ..TaskLimits::default() })));
    host.tasks.as_mut().unwrap().set_perm(ExecPerm::BOTH);
    let f2 = inst.spawn("nf", &[]).unwrap();
    let DriveOutcome::Waiting(w) = resume_buke(&mut inst, f2, &mut host, 1000, |_| Vec::new()).0 else {
        panic!("first waiter fits");
    };
    host.tasks.as_mut().unwrap().push_waiter(w);
    let f3 = inst.spawn("nf", &[]).unwrap();
    assert!(
        matches!(resume_buke(&mut inst, f3, &mut host, 1000, |_| Vec::new()).0, DriveOutcome::TaskLimit(msg) if msg.contains("retained"))
    );
    assert!(inst.status(f3).is_none());
    host.tasks.as_mut().unwrap().cancel_all(&mut inst);

    // Call-frame depth cap triggers TaskLimit.
    let mut host = TaskHost::new(Some(TaskState::new(TaskLimits { max_task_frames: 0, ..TaskLimits::default() })));
    host.tasks.as_mut().unwrap().set_perm(ExecPerm::BOTH);
    let f4 = inst.spawn("nf", &[]).unwrap();
    assert!(matches!(resume_buke(&mut inst, f4, &mut host, 1000, |_| Vec::new()).0, DriveOutcome::TaskLimit(msg) if msg.contains("depth")));

    // sleep and next_frame trap when await is denied.
    let mut host = TaskHost::new(Some(TaskState::default()));
    host.tasks.as_mut().unwrap().set_perm(ExecPerm::SPAWN);
    let f5 = inst.spawn("nf", &[]).unwrap();
    assert!(
        matches!(resume_buke(&mut inst, f5, &mut host, 1000, |_| Vec::new()).0, DriveOutcome::Trap(Trap::Host(s), _) if s.contains("not allowed"))
    );
    let f6 = inst.spawn("sl", &[0.0f64.to_bits()]).unwrap();
    assert!(
        matches!(resume_buke(&mut inst, f6, &mut host, 1000, |_| Vec::new()).0, DriveOutcome::Trap(Trap::Host(s), _) if s.contains("not allowed"))
    );
}

#[test]
fn gc_cost_charges_roots_and_edges() {
    let mut h = BukeHeap::new(BukeQuota::default());
    let empty_cost = {
        let mut leaves = Vec::new();
        for _ in 0..16 {
            leaves.push(h.alloc_str("a").unwrap());
        }
        h.collect(leaves.clone());
        let c1 = h.last_gc_cost();
        // Same live heap, plus many redundant root entries: cost must increase.
        let mut many_roots = Vec::new();
        for _ in 0..40 {
            many_roots.extend_from_slice(&leaves);
        }
        h.collect(many_roots);
        let c2 = h.last_gc_cost();
        assert!(c2 > c1, "expected root scanning to increase gc cost: c1={c1}, c2={c2}");
        c1
    };
    // Add many edges inside one list; cost must increase over the flat baseline.
    let list = h.list_new(0).unwrap();
    let s = h.alloc_str("x").unwrap();
    for _ in 0..320 {
        h.list_push(list, s).unwrap();
    }
    h.collect([list]);
    let edge_cost = h.last_gc_cost();
    assert!(edge_cost > empty_cost, "expected edge scanning to increase gc cost: edge={edge_cost}, base={empty_cost}");
}
