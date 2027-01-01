//! Instances: memory, globals, resolved imports and fibers.

use crate::backend::{Backend, FiberStack, Frame, FuncInfo, RunCx, run_interpreter};
use crate::error::{CallError, LinkError, LoadError, SpawnError};
use crate::imports::{HostFunc, Imports};
use crate::interp;
use crate::memory::Memory;
use crate::module::{ExportKind, Module};
use crate::num::{index, narrow, wide};
use crate::trap::{Exit, Trap};
use crate::types::{FuncType, Limits, ValType};
use std::collections::HashMap;

/// One activation of a paused fiber (`Instance::fiber_frames`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameView<'a> {
    /// Function index (whole index space).
    pub func: u32,
    /// Return pc (call index + 1) for a caller; the next instruction for the innermost.
    pub pc: u32,
    /// Exactly this activation's registers, `r0` first.
    pub regs: &'a [u64],
}

/// Handle to a fiber. Stale handles (after `remove_fiber`) are rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FiberId {
    index: u32,
    generation: u32,
}

/// Lifecycle state of a fiber.
///
/// `Ready`: spawned, or stopped by `OutOfBudget`, resumable without having yielded.
/// `Suspended`: stopped by `yield` (guest or host).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FiberStatus {
    Ready,
    Suspended,
    Done,
    Trapped(Trap),
}

struct Fiber {
    status: FiberStatus,
    stack: FiberStack,
    /// Call stack at the trap, innermost first (only for trapped fibers).
    trace: Vec<(u32, u32)>,
}

/// Mask keeping the low 32 bits for i32/f32, everything for i64/f64.
fn val_mask(t: ValType) -> u64 {
    match t {
        ValType::I32 | ValType::F32 => 0xFFFF_FFFF,
        ValType::I64 | ValType::F64 => u64::MAX,
    }
}

/// Takes a recycled register buffer that can already hold `need` slots if one is pooled,
/// otherwise takes the most recently recycled buffer (or an empty one).
fn take_spare_with_cap(pool: &mut Vec<Vec<u64>>, need: usize) -> Vec<u64> {
    if let Some(pos) = pool.iter().rposition(|v| v.capacity() >= need) {
        return pool.swap_remove(pos);
    }
    pool.pop().unwrap_or_default()
}

/// Returns a cleared buffer to `pool` unless the pool is full, it is empty, or its capacity
/// exceeds `max_cap`.
fn push_spare<T>(pool: &mut Vec<Vec<T>>, mut buf: Vec<T>, max_cap: usize) {
    let cap = buf.capacity();
    if cap == 0 || cap > max_cap || pool.len() >= MAX_SPARE_BUFFERS {
        return;
    }
    buf.clear();
    pool.push(buf);
}

struct Slot {
    generation: u32,
    fiber: Option<Fiber>,
}

/// Maximum number of finished/removed fiber buffer sets retained per instance for reuse.
const MAX_SPARE_BUFFERS: usize = 8;
/// Maximum retained capacity (elements) of a pooled register/scratch buffer.
const MAX_SPARE_REG_CAP: usize = 4096;
/// Maximum retained capacity (entries) of a pooled frame buffer.
const MAX_SPARE_FRAME_CAP: usize = 256;
/// Maximum retained capacity (elements) of a pooled result buffer.
const MAX_SPARE_RESULT_CAP: usize = 64;

/// A module instance: memory, globals and fibers, parameterised by the embedder's host state.
pub struct Instance<H> {
    module: Module,
    memory: Memory,
    globals: Vec<u64>,
    gmut: Vec<bool>,
    gmask: Vec<u64>,
    res_masks: Vec<Box<[u64]>>,
    infos: Vec<FuncInfo>,
    type_canon: Vec<u32>,
    hosts: Vec<HostFunc<H>>,
    limits: Limits,
    slots: Vec<Slot>,
    free: Vec<u32>,
    spare_regs: Vec<Vec<u64>>,
    spare_frames: Vec<Vec<Frame>>,
    spare_scratch: Vec<Vec<u64>>,
    spare_results: Vec<Vec<u64>>,
    live: u32,
    backend: Option<Box<dyn Backend<H>>>,
}

impl<H> Instance<H> {
    /// Links imports by (namespace, name) and exact type, checks the namespace versions of
    /// the module's `api` section (`Imports::check_module`; the first problem is returned),
    /// allocates memory, copies data segments and initialises globals.
    pub fn new(module: &Module, imports: &Imports<H>, limits: Limits) -> Result<Self, LoadError> {
        let data = module.data();
        if let Some(e) = imports.check_module(module).into_iter().next() {
            return Err(LoadError::Link(e));
        }
        let mut hosts = Vec::with_capacity(data.imports.len());
        for imp in &data.imports {
            let (_, f) = imports
                .get(&imp.namespace, &imp.name)
                .ok_or_else(|| LoadError::Link(LinkError::MissingImport { namespace: imp.namespace.clone(), name: imp.name.clone() }))?;
            hosts.push(f.clone());
        }

        let too_large = LoadError::Link(LinkError::MemoryTooLarge { min_pages: data.memory.min_pages, cap: limits.max_memory_pages });
        if data.memory.min_pages > limits.max_memory_pages {
            return Err(too_large);
        }
        let max = data.memory.max_pages.unwrap_or(u32::MAX).min(limits.max_memory_pages);
        let mut memory = Memory::new(data.memory.min_pages, max).ok_or_else(|| too_large.clone())?;
        for seg in &data.data {
            memory.write(seg.offset, &seg.bytes).map_err(|_| too_large.clone())?;
        }

        let mut type_canon = Vec::with_capacity(data.types.len());
        let mut first: HashMap<&FuncType, u32> = HashMap::with_capacity(data.types.len());
        for (i, t) in data.types.iter().enumerate() {
            type_canon.push(*first.entry(t).or_insert(narrow(i)));
        }
        let res_masks: Vec<Box<[u64]>> = data
            .imports
            .iter()
            .map(|imp| data.types.get(index(imp.type_idx)).map(|t| t.results.iter().map(|r| val_mask(*r)).collect()).unwrap_or_default())
            .collect();
        let gmask: Vec<u64> = data.globals.iter().map(|g| val_mask(g.ty)).collect();
        let info = |ty_idx: u32, nregs: u32| {
            let ty = data.types.get(index(ty_idx));
            let (np, nr) = ty.map_or((0, 0), |t| (narrow(t.params.len()), narrow(t.results.len())));
            let canon = type_canon.get(index(ty_idx)).copied().unwrap_or(u32::MAX);
            FuncInfo { np, nr, nregs, canon }
        };
        let infos: Vec<FuncInfo> = data
            .imports
            .iter()
            .map(|imp| info(imp.type_idx, 0))
            .chain(data.functions.iter().map(|fun| info(fun.type_idx, u32::from(fun.nregs))))
            .collect();

        Ok(Instance {
            module: module.clone(),
            memory,
            globals: data.globals.iter().map(|g| g.init & val_mask(g.ty)).collect(),
            gmut: data.globals.iter().map(|g| g.mutable).collect(),
            gmask,
            res_masks,
            infos,
            type_canon,
            hosts,
            limits,
            slots: Vec::new(),
            free: Vec::new(),
            spare_regs: Vec::new(),
            spare_frames: Vec::new(),
            spare_scratch: Vec::new(),
            spare_results: Vec::new(),
            live: 0,
            backend: None,
        })
    }

    /// Sets (or clears) the backend that runs fibers instead of the interpreter. `resume` uses
    /// it only when the fiber is positioned at a block leader (`Module::is_leader`); a fiber
    /// stopped in the middle of a block (by `step`) is run by the interpreter, and so is every
    /// `step`. Fibers suspended by either side can be resumed by the other.
    pub fn set_backend(&mut self, backend: Option<Box<dyn Backend<H>>>) {
        self.backend = backend;
    }

    /// Whether a backend is set.
    pub fn has_backend(&self) -> bool {
        self.backend.is_some()
    }

    /// Spawns a fiber at an exported function. `args` are raw register bits; the upper 32 bits
    /// of `i32`/`f32` arguments are ignored (cleared).
    pub fn spawn(&mut self, export: &str, args: &[u64]) -> Result<FiberId, SpawnError> {
        let data = self.module.data();
        let found = data.exports.iter().find(|e| e.name == export);
        match found.map(|e| e.kind) {
            None => Err(SpawnError::NoSuchExport),
            Some(ExportKind::Global(_)) => Err(SpawnError::NotAFunction),
            Some(ExportKind::Func(f)) => self.spawn_func(f, args),
        }
    }

    /// Spawns a fiber at a function index (module functions only, not imports). The upper 32
    /// bits of `i32`/`f32` arguments are ignored (cleared). An index outside the function index
    /// space is `SpawnError::NotAFunction`.
    pub fn spawn_func(&mut self, func: u32, args: &[u64]) -> Result<FiberId, SpawnError> {
        let nimports = self.module.data().imports.len();
        if index(func) < nimports {
            return Err(SpawnError::ImportEntry);
        }
        let info = *self.infos.get(index(func)).ok_or(SpawnError::NotAFunction)?;
        if args.len() != index(info.np) {
            return Err(SpawnError::ArgCount { expected: info.np, got: narrow(args.len()) });
        }
        if self.live >= self.limits.max_fibers {
            return Err(SpawnError::TooManyFibers);
        }
        let size = index(info.nregs).max(args.len());
        if wide(size) > u64::from(self.limits.max_registers) || self.limits.max_call_depth < 1 {
            return Err(SpawnError::StackOverflow);
        }
        let mut regs = take_spare_with_cap(&mut self.spare_regs, size);
        regs.clear();
        if regs.capacity() < size && regs.try_reserve_exact(size).is_err() {
            return Err(SpawnError::StackOverflow);
        }
        regs.resize(size, 0);
        let mut frames = self.spare_frames.pop().unwrap_or_default();
        frames.clear();
        let mut scratch = self.spare_scratch.pop().unwrap_or_default();
        scratch.clear();
        let mut results = self.spare_results.pop().unwrap_or_default();
        results.clear();
        let mut stack = FiberStack { regs, frames, scratch, func, results, ..FiberStack::default() };
        if let Some(t) = self.module.data().func_type(func) {
            for ((d, s), p) in stack.regs.iter_mut().zip(args).zip(&t.params) {
                *d = *s & val_mask(*p);
            }
        }
        let fiber = Fiber { status: FiberStatus::Ready, stack, trace: Vec::new() };
        // Below `max_fibers`, checked above.
        self.live = self.live.saturating_add(1);
        let reused = self.free.pop().and_then(|free| Some((free, self.slots.get_mut(index(free))?)));
        let id = if let Some((index, slot)) = reused {
            slot.fiber = Some(fiber);
            FiberId { index, generation: slot.generation }
        } else {
            // There are at most `max_fibers: u32` slots.
            let index = narrow(self.slots.len());
            self.slots.push(Slot { generation: 0, fiber: Some(fiber) });
            FiberId { index, generation: 0 }
        };
        Ok(id)
    }

    fn fiber(&self, id: FiberId) -> Option<&Fiber> {
        let s = self.slots.get(index(id.index))?;
        if s.generation != id.generation {
            return None;
        }
        s.fiber.as_ref()
    }

    /// Runs `fiber` for at most about `budget` budget units, charged per basic block.
    ///
    /// The budget is a signed counter during the run. Whenever control is at a block leader
    /// about to execute it (the start of the run, after a jump or branch, falling through,
    /// entering a callee, returning to a caller), a counter `<= 0` stops the fiber with
    /// `OutOfBudget` at that leader; otherwise the block's cost (its instruction count, see
    /// `Module::block_cost`) is subtracted and the whole block runs, even if the counter goes
    /// negative. `memory.copy` and `memory.fill` also subtract `len / 256`, and `memory.grow`
    /// `pages * 65536 / 256` (saturating, also when the grow fails), with no immediate exit.
    /// When the run ends with a negative counter, the overrun becomes a per-fiber debt that
    /// the next resume pays first: if `budget <= debt` the debt shrinks by `budget` and
    /// nothing executes (`OutOfBudget`), otherwise the rest of the budget runs. So a budget
    /// smaller than a block still makes progress, and budget 0 at a leader with no debt
    /// executes nothing.
    ///
    /// - Resuming a `Done` fiber returns `Exit::Done` again; a `Trapped` fiber returns the same
    ///   `Exit::Trap` again; an unknown or removed id returns `Exit::Trap(Trap::Host("invalid fiber"))`.
    /// - `OutOfBudget` leaves the fiber resumable at a block leader (`fiber_location`). To run
    ///   one instruction, use `step`.
    /// - `yield` returns `Exit::Yield` with the pc after the yield. A host function returning
    ///   `HostOk::Yield` has its results written first, then `Exit::Yield`.
    /// - A host `Err(trap)` traps the fiber; other fibers and the instance stay usable.
    pub fn resume(&mut self, fiber: FiberId, host: &mut H, budget: u64) -> Exit {
        self.resume_inner(fiber, host, budget, false).0
    }

    /// Like `resume`, also returning the budget units consumed by this call: block costs plus
    /// the extra units of bulk memory operations plus debt paid. Never more than `budget` (an
    /// overrun is not counted; it becomes debt), so an embedder can subtract it from a total
    /// budget across several resumes. A resume that executes nothing and pays no debt (budget
    /// 0 at a leader, done, trapped, invalid fiber) reports 0.
    pub fn resume_units(&mut self, fiber: FiberId, host: &mut H, budget: u64) -> (Exit, u64) {
        self.resume_inner(fiber, host, budget, false)
    }

    /// Executes exactly one instruction of a `Ready` or `Suspended` fiber, charging no budget
    /// and paying no debt (for debuggers).
    ///
    /// Returns `Exit::OutOfBudget` when the instruction ran and the fiber is still runnable
    /// (read it as "paused; resumable"; the status is `Ready`), or `Done`, `Yield` or
    /// `Trap` as the instruction produces. A `Done`, `Trapped` or invalid fiber answers as
    /// `resume` does.
    ///
    /// A fiber stepped into the middle of a block and then resumed normally continues from
    /// there without being charged for the rest of that block; it is charged again at the
    /// next leader. Steps always run in the interpreter, and so does the resume of such a
    /// fiber (a backend only runs fibers at leaders).
    pub fn step(&mut self, fiber: FiberId, host: &mut H) -> Exit {
        self.step_units(fiber, host).0
    }

    /// Like [`step`](Self::step), also returning the budget units that instruction costs: 1 base
    /// unit plus any host [`Caller::charge`](crate::Caller::charge) and bulk memory extra
    /// (`memory.copy`/`memory.fill`: `len / 256`; `memory.grow`: `pages * 65536 / 256`, even when
    /// the grow fails), saturating at `u64::MAX`. A trapping `memory.copy`/`memory.fill` adds no
    /// bulk extra; a trapping host call keeps whatever it charged before returning `Err`. Does not
    /// pay or clear debt, and returns 0 when nothing executes (`Done`, `Trapped` or invalid fiber).
    ///
    /// Always runs in the interpreter, including on a fiber previously suspended by a backend
    /// (such as the JIT).
    pub fn step_units(&mut self, fiber: FiberId, host: &mut H) -> (Exit, u64) {
        self.resume_inner(fiber, host, 0, true)
    }

    /// Returns `(exit, budget units consumed)`.
    fn resume_inner(&mut self, fiber: FiberId, host: &mut H, budget: u64, step: bool) -> (Exit, u64) {
        let Instance {
            module,
            memory,
            globals,
            gmut,
            gmask,
            res_masks,
            infos,
            type_canon,
            hosts,
            limits,
            slots,
            spare_regs,
            spare_frames,
            spare_scratch,
            backend,
            ..
        } = self;
        let fib = match slots.get_mut(index(fiber.index)) {
            Some(s) if s.generation == fiber.generation => s.fiber.as_mut(),
            _ => None,
        };
        let Some(fib) = fib else {
            return (Exit::Trap(Trap::Host("invalid fiber".into())), 0);
        };
        match &fib.status {
            FiberStatus::Done => return (Exit::Done, 0),
            FiberStatus::Trapped(t) => return (Exit::Trap(t.clone()), 0),
            FiberStatus::Ready | FiberStatus::Suspended => {}
        }
        // Pay budget debt from earlier overruns before executing anything.
        let mut budget = budget;
        let mut paid = 0;
        if !step {
            paid = fib.stack.debt;
            if paid > 0 {
                if budget <= paid {
                    fib.stack.debt = paid.saturating_sub(budget);
                    return (Exit::OutOfBudget, budget);
                }
                fib.stack.debt = 0;
                budget = budget.saturating_sub(paid);
            }
        }
        let start = i64::try_from(budget).unwrap_or(i64::MAX);
        let mut cx =
            RunCx { module, infos, type_canon, limits: *limits, memory, globals, fiber, host, hosts, gmut, gmask, res_masks, charged: 0 };
        let (exit, counter) = if step {
            interp::run::<H, true>(&mut cx, &mut fib.stack, 0)
        } else {
            match backend {
                Some(b) if module.is_leader(fib.stack.func, fib.stack.pc) => b.run(&mut cx, &mut fib.stack, start),
                _ => run_interpreter(&mut cx, &mut fib.stack, start),
            }
        };
        // The one place a negative counter (an overrun) becomes debt, for every backend.
        let used = if step {
            cx.charged
        } else if counter < 0 {
            fib.stack.debt = fib.stack.debt.saturating_add(counter.unsigned_abs());
            start.unsigned_abs()
        } else {
            // `counter` starts at `start` and only goes down.
            start.saturating_sub(counter).max(0).unsigned_abs()
        };
        fib.status = match &exit {
            Exit::Done => FiberStatus::Done,
            Exit::Yield => FiberStatus::Suspended,
            Exit::OutOfBudget => FiberStatus::Ready,
            Exit::Trap(t) => FiberStatus::Trapped(t.clone()),
        };
        if matches!(exit, Exit::Trap(_)) {
            fib.trace = std::mem::take(&mut fib.stack.trace);
            if fib.trace.is_empty() {
                fib.trace.push((fib.stack.func, fib.stack.pc));
            }
        }
        if matches!(exit, Exit::Done | Exit::Trap(_)) {
            // Recycle the execution buffers while keeping the finished fiber's capacity at 0;
            // `results` stays until `remove_fiber`.
            push_spare(spare_regs, std::mem::take(&mut fib.stack.regs), MAX_SPARE_REG_CAP);
            push_spare(spare_frames, std::mem::take(&mut fib.stack.frames), MAX_SPARE_FRAME_CAP);
            push_spare(spare_scratch, std::mem::take(&mut fib.stack.scratch), MAX_SPARE_REG_CAP);
        }
        // Together at most the caller's `budget`.
        (exit, paid.saturating_add(used))
    }

    /// Spawns `export`, resumes it once with `budget`, and removes the fiber again. Returns the
    /// results on `Done`. The fiber slot is freed in every case; for a trap the location and
    /// backtrace are copied into the error first.
    pub fn call(&mut self, export: &str, args: &[u64], host: &mut H, budget: u64) -> Result<Vec<u64>, CallError> {
        let id = self.spawn(export, args).map_err(CallError::Spawn)?;
        let exit = self.resume(id, host, budget);
        let out = match exit {
            Exit::Done => Ok(self.results(id).map(<[u64]>::to_vec).unwrap_or_default()),
            Exit::Trap(trap) => Err(CallError::Trap {
                trap,
                location: self.trap_location(id),
                backtrace: self.backtrace(id).map(<[(u32, u32)]>::to_vec).unwrap_or_default(),
            }),
            Exit::OutOfBudget => Err(CallError::OutOfBudget),
            Exit::Yield => Err(CallError::Yield),
        };
        self.remove_fiber(id);
        out
    }

    /// Total capacity (in elements) of the register, frame and scratch stacks a fiber still
    /// holds; 0 once it is `Done` or `Trapped`. For tests and diagnostics.
    #[doc(hidden)]
    pub fn fiber_stack_capacity(&self, fiber: FiberId) -> Option<usize> {
        let f = self.fiber(fiber)?;
        Some(f.stack.regs.capacity().saturating_add(f.stack.frames.capacity()).saturating_add(f.stack.scratch.capacity()))
    }

    /// Results of a `Done` fiber.
    pub fn results(&self, fiber: FiberId) -> Option<&[u64]> {
        let f = self.fiber(fiber)?;
        (f.status == FiberStatus::Done).then_some(&f.stack.results[..])
    }

    /// `(function index, instruction index)` of the instruction that trapped a `Trapped` fiber
    /// (full function index space). A host-function trap reports the calling instruction.
    pub fn trap_location(&self, fiber: FiberId) -> Option<(u32, u32)> {
        self.backtrace(fiber)?.first().copied()
    }

    /// Call stack of a `Trapped` fiber at the moment of the trap, innermost first, as
    /// `(function index, instruction index)`; outer entries are the call instructions.
    pub fn backtrace(&self, fiber: FiberId) -> Option<&[(u32, u32)]> {
        let f = self.fiber(fiber)?;
        matches!(f.status, FiberStatus::Trapped(_)).then_some(&f.trace[..])
    }

    /// The paused stack of a `Ready` or `Suspended` fiber (debugger access).
    fn paused(&self, fiber: FiberId) -> Option<&FiberStack> {
        let f = self.fiber(fiber)?;
        matches!(f.status, FiberStatus::Ready | FiberStatus::Suspended).then_some(&f.stack)
    }

    /// `(function index, instruction index)` of the next instruction a `Ready` or `Suspended`
    /// fiber will execute; `None` for `Done`, `Trapped` or invalid fibers. After `OutOfBudget`
    /// or a `yield` it is a block leader or the instruction after a `yield`/`call`; after
    /// `step` it can be anywhere. `step` executes exactly that instruction.
    pub fn fiber_location(&self, fiber: FiberId) -> Option<(u32, u32)> {
        self.paused(fiber).map(|s| (s.func, s.pc))
    }

    /// The registers of the current (innermost) frame of a `Ready` or `Suspended` fiber,
    /// `r0` first.
    pub fn fiber_registers(&self, fiber: FiberId) -> Option<&[u64]> {
        let s = self.paused(fiber)?;
        s.regs.get(index(s.fp)..)
    }

    /// Every activation of a `Ready` or `Suspended` fiber, outermost first, innermost last.
    /// For a caller `pc` is its return pc (call index + 1); for the innermost it is the next
    /// instruction (as `fiber_location`). `regs` is exactly that activation's registers.
    /// `None` for `Done`, `Trapped` or invalid fibers.
    pub fn fiber_frames(&self, fiber: FiberId) -> Option<Vec<FrameView<'_>>> {
        let s = self.paused(fiber)?;
        let mut out = Vec::with_capacity(s.frames.len().saturating_add(1));
        // Each activation ends where the next one (or the innermost) starts.
        let ends = s.frames.iter().skip(1).map(|n| n.fp).chain(std::iter::once(s.fp));
        for (fr, end) in s.frames.iter().zip(ends) {
            out.push(FrameView { func: fr.func, pc: fr.pc, regs: s.regs.get(index(fr.fp)..index(end))? });
        }
        out.push(FrameView { func: s.func, pc: s.pc, regs: s.regs.get(index(s.fp)..)? });
        Some(out)
    }

    /// The call stack of a `Ready` or `Suspended` fiber, innermost first: the next
    /// instruction (as `fiber_location`), then for each caller the `call` instruction it is
    /// waiting in. Empty for `Done`, `Trapped` or invalid fibers (see `backtrace` for those).
    pub fn fiber_backtrace(&self, fiber: FiberId) -> Vec<(u32, u32)> {
        let Some(s) = self.paused(fiber) else { return Vec::new() };
        let mut v = Vec::with_capacity(s.frames.len().saturating_add(1));
        v.push((s.func, s.pc));
        v.extend(s.frames.iter().rev().map(Frame::call_site));
        v
    }

    pub fn status(&self, fiber: FiberId) -> Option<FiberStatus> {
        self.fiber(fiber).map(|f| f.status.clone())
    }

    /// Frees the fiber's slot; the id (and copies of it) become invalid. Done and trapped fibers
    /// count towards `max_fibers` until removed.
    pub fn remove_fiber(&mut self, fiber: FiberId) -> bool {
        if self.fiber(fiber).is_none() {
            return false;
        }
        let Some(slot) = self.slots.get_mut(index(fiber.index)) else { return false };
        if let Some(mut old) = slot.fiber.take() {
            push_spare(&mut self.spare_regs, std::mem::take(&mut old.stack.regs), MAX_SPARE_REG_CAP);
            push_spare(&mut self.spare_frames, std::mem::take(&mut old.stack.frames), MAX_SPARE_FRAME_CAP);
            push_spare(&mut self.spare_scratch, std::mem::take(&mut old.stack.scratch), MAX_SPARE_REG_CAP);
            push_spare(&mut self.spare_results, std::mem::take(&mut old.stack.results), MAX_SPARE_RESULT_CAP);
        }
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(fiber.index);
        self.live = self.live.saturating_sub(1);
        true
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    pub fn memory_mut(&mut self) -> &mut Memory {
        &mut self.memory
    }

    pub fn global(&self, idx: u32) -> Option<u64> {
        self.globals.get(index(idx)).copied()
    }

    /// Sets any global (embedder access ignores the mutable flag); false on a bad index. The
    /// upper 32 bits of the value are cleared when the global is `i32` or `f32`.
    pub fn set_global(&mut self, idx: u32, v: u64) -> bool {
        let mask = self.gmask.get(index(idx)).copied().unwrap_or(u64::MAX);
        match self.globals.get_mut(index(idx)) {
            Some(g) => {
                *g = v & mask;
                true
            }
            None => false,
        }
    }

    pub fn export_global(&self, name: &str) -> Option<u64> {
        self.global(self.module.export_global(name)?)
    }

    pub fn module(&self) -> &Module {
        &self.module
    }
}

#[cfg(test)]
mod tests;
