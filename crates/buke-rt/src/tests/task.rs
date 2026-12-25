//! Unit tests for `TaskState` permission stack, sequence reservation and `perm_push`/`perm_pop`.

use std::sync::Arc;

use buke::abi::{self, RootMaps};
use efevm::{FuncType, FunctionBuilder, HostRegistry, Instance, Limits, ModuleBuilder, Op, ValType};

use crate::api::register;
use crate::heap::{BukeHeap, BukeQuota};
use crate::host::BukeHost;
use crate::task::{ExecPerm, ExecutionContext, TaskOwner, TaskState, Wake};

#[derive(Default)]
struct TestHost {
    heap: Option<BukeHeap>,
    tasks: TaskState,
}

impl BukeHost for TestHost {
    fn buke_heap(&mut self) -> Result<&mut BukeHeap, efevm::Trap> {
        Ok(self.heap.get_or_insert_with(|| BukeHeap::new(BukeQuota::default())))
    }

    fn buke_heap_ref(&self) -> Option<&BukeHeap> {
        self.heap.as_ref()
    }

    fn buke_roots(&self) -> Option<Arc<RootMaps>> {
        None
    }

    fn buke_tasks(&mut self) -> Option<&mut TaskState> {
        Some(&mut self.tasks)
    }

    fn buke_tasks_ref(&self) -> Option<&TaskState> {
        Some(&self.tasks)
    }
}

#[test]
fn perm_stack_restrict_restore_and_no_escalation() {
    let mut ts = TaskState::default();
    let prev = ts.replace_context(ExecutionContext::task(TaskOwner::Module));
    assert_eq!(ts.context().perm, ExecPerm::BOTH);

    ts.push_perm(ExecPerm::SPAWN).unwrap();
    assert_eq!(ts.context().perm, ExecPerm::SPAWN);
    assert!(ts.context().perm.can_spawn());
    assert!(!ts.context().perm.can_await());

    // Attempting to push BOTH while restricted to SPAWN must NOT escalate.
    ts.push_perm(ExecPerm::BOTH).unwrap();
    assert_eq!(ts.context().perm, ExecPerm::SPAWN);

    ts.push_perm(ExecPerm::NONE).unwrap();
    assert_eq!(ts.context().perm, ExecPerm::NONE);

    ts.pop_perm().unwrap();
    assert_eq!(ts.context().perm, ExecPerm::SPAWN);
    ts.pop_perm().unwrap();
    assert_eq!(ts.context().perm, ExecPerm::SPAWN);
    ts.pop_perm().unwrap();
    assert_eq!(ts.context().perm, ExecPerm::BOTH);

    // Extra pop underflows cleanly.
    assert!(ts.pop_perm().unwrap_err().to_string().contains("underflow"));

    // Depth bound traps instead of allocating without limit.
    for _ in 0..4096 {
        ts.push_perm(ExecPerm::NONE).unwrap();
    }
    assert!(ts.push_perm(ExecPerm::NONE).unwrap_err().to_string().contains("nesting limit"));

    // restore_context clears any leftover saved scopes (e.g. after a trap).
    ts.restore_context(prev);
    assert!(ts.pop_perm().is_err());
    assert_eq!(ts.context().perm, ExecPerm::NONE);
}

#[test]
fn perm_host_rejects_out_of_range_mask_and_restores() {
    let mut reg = HostRegistry::<TestHost>::new();
    register(&mut reg).unwrap();
    let mut mb = ModuleBuilder::new();
    let push = mb.import("buke", "perm_push", FuncType::new([ValType::I32], []));
    let pop = mb.import("buke", "perm_pop", FuncType::new([], []));
    let bad_fn = mb.declare_func(FuncType::new([ValType::I32], []));
    let mut bf = FunctionBuilder::new(2);
    bf.mov(1, 0);
    bf.call(push, 1);
    bf.ret(0);
    mb.define(bad_fn, bf);
    mb.export_func("bad", bad_fn);

    let roundtrip = mb.declare_func(FuncType::new([], []));
    let mut rf = FunctionBuilder::new(2);
    rf.const_i32(0, i32::from(abi::EXEC_PERM_NONE));
    rf.call(push, 0);
    rf.call(pop, 0);
    rf.ret(0);
    mb.define(roundtrip, rf);
    mb.export_func("rt", roundtrip);
    mb.memory(1, None);
    let module = mb.finish().unwrap();

    let mut inst = Instance::new(&module, &reg.imports(), Limits::default()).unwrap();
    let mut host = TestHost::default();
    host.tasks.replace_context(ExecutionContext::task(TaskOwner::Module));

    inst.call("rt", &[], &mut host, 10_000).unwrap();
    assert_eq!(host.tasks.context().perm, ExecPerm::BOTH);

    for bad_mask in [-1i32, 4, 0xFF, i32::MIN, i32::MAX] {
        let err = inst.call("bad", &[bad_mask as u64], &mut host, 10_000).unwrap_err();
        assert!(err.to_string().contains("invalid permission mask"), "mask {bad_mask}: {err}");
    }
    let _ = (Op::Nop, Wake::Frame(0));
}

#[test]
fn reserve_sequence_and_has_non_time_work() {
    let mut ts = TaskState::default();
    assert!(!ts.has_non_time_work());
    assert_eq!(ts.reserve_sequence().unwrap(), 0);
    assert_eq!(ts.reserve_sequence().unwrap(), 1);
    ts.replace_context(ExecutionContext::task(TaskOwner::Module));
    assert_eq!(ts.enqueue_spawn(abi::NULL, abi::NULL).unwrap(), 2);
    assert!(ts.has_non_time_work());
}
