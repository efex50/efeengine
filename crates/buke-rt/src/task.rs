//! Cooperative task scheduler state, execution permission mask, limits and resume driver (§8).
//!
//! No OS clock or threading exists here: the caller supplies logical time (`now`), drives ready
//! batches, validates `TaskOwner::Script` handles against its world, and handles cancellation on
//! despawn/detach/reload/unload.

use std::collections::VecDeque;

use buke::abi::{Value, decode};
use buke::metadata::SymbolId;
use efevm::{Exit, FiberId, Instance, Trap};

use crate::gc::gc_at_yield;
use crate::heap::BukeHeap;
use crate::host::BukeHost;

/// Default maximum live or queued tasks per module (§8.5).
pub const DEFAULT_MAX_TASKS: usize = 64;
/// Default maximum task starts/resumes per frame per module (§8.5).
pub const DEFAULT_MAX_RESUMES_PER_FRAME: usize = 32;
/// Default maximum total register slots across all frames of one suspended task (§8.5).
pub const DEFAULT_MAX_TASK_REGS: usize = 16_384;
/// Default maximum call depth across all frames of one suspended task (§8.5).
pub const DEFAULT_MAX_TASK_FRAMES: usize = 256;
/// Default aggregate retained register slots across all parked/ready tasks in a module (§8.5).
pub const DEFAULT_MAX_MODULE_TASK_REGS: usize = 1_048_576;
/// Maximum nesting depth of `buke.perm_push` / `buke.perm_pop` scopes.
const MAX_PERM_DEPTH: usize = 4_096;

/// Configurable scheduler limits for one module (§8.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskLimits {
    pub max_tasks: usize,
    pub max_resumes_per_frame: usize,
    pub max_task_regs: usize,
    pub max_task_frames: usize,
    pub max_module_task_regs: usize,
}

impl Default for TaskLimits {
    fn default() -> Self {
        TaskLimits {
            max_tasks: DEFAULT_MAX_TASKS,
            max_resumes_per_frame: DEFAULT_MAX_RESUMES_PER_FRAME,
            max_task_regs: DEFAULT_MAX_TASK_REGS,
            max_task_frames: DEFAULT_MAX_TASK_FRAMES,
            max_module_task_regs: DEFAULT_MAX_MODULE_TASK_REGS,
        }
    }
}

/// Bitmask of task operations allowed in the active VM invocation (§8.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecPerm(u8);

impl ExecPerm {
    pub const NONE: ExecPerm = ExecPerm(buke::abi::EXEC_PERM_NONE);
    pub const AWAIT: ExecPerm = ExecPerm(buke::abi::EXEC_PERM_AWAIT);
    pub const SPAWN: ExecPerm = ExecPerm(buke::abi::EXEC_PERM_SPAWN);
    pub const BOTH: ExecPerm = ExecPerm(buke::abi::EXEC_PERM_BOTH);

    pub const fn can_await(self) -> bool {
        (self.0 & Self::AWAIT.0) != 0
    }

    pub const fn can_spawn(self) -> bool {
        (self.0 & Self::SPAWN.0) != 0
    }

    pub const fn restrict(self, mask: ExecPerm) -> ExecPerm {
        ExecPerm(self.0 & mask.0)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn from_bits(bits: u8) -> ExecPerm {
        ExecPerm(bits & Self::BOTH.0)
    }
}

/// Logical wakeup condition recorded when a task suspends (§8.3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wake {
    Frame(u64),
    Time { earliest_frame: u64, deadline: f64 },
}

impl Wake {
    /// Whether this wakeup condition is satisfied at scheduling tick `tick` and logical time `now`.
    pub fn is_ready(self, tick: u64, now: f64) -> bool {
        match self {
            Wake::Frame(target) => tick >= target,
            Wake::Time { earliest_frame, deadline } => tick >= earliest_frame && now >= deadline,
        }
    }
}

/// Ownership of a task or queued spawn (§8.3, §8.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskOwner {
    Module,
    Script { entity: u64, entry: SymbolId, state: u64 },
}

/// Pending suspension reason set by a host function before returning `HostOk::Yield` (§8.3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Suspend {
    Gc,
    Wait(Wake),
    Exit(i32),
}

/// Invocation context active while a fiber runs (§8.2, §8.3, §8.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionContext {
    pub perm: ExecPerm,
    pub owner: TaskOwner,
    /// When true (a `@script` entry call), spawns are staged until the entry returns successfully,
    /// then bound to the returned `Script.state` (or discarded on failure).
    pub pending_script_state: bool,
    /// Whether this invocation is itself a cooperative task (counts against `max_tasks`).
    pub is_task: bool,
}

impl Default for ExecutionContext {
    fn default() -> Self {
        ExecutionContext::sync_none()
    }
}

impl ExecutionContext {
    /// Synchronous callback, REPL, `@provide`, constructor or prelude context: no await, no spawn.
    pub fn sync_none() -> Self {
        ExecutionContext { perm: ExecPerm::NONE, owner: TaskOwner::Module, pending_script_state: false, is_task: false }
    }

    /// Engine `init` or `frame` context: may spawn module-owned tasks, may not await.
    pub fn sync_spawn() -> Self {
        ExecutionContext { perm: ExecPerm::SPAWN, owner: TaskOwner::Module, pending_script_state: false, is_task: false }
    }

    /// Engine `@script` entry context: may spawn staged script-owned tasks, may not await.
    pub fn script_entry(entity: u64, entry: SymbolId, state: u64) -> Self {
        ExecutionContext {
            perm: ExecPerm::SPAWN,
            owner: TaskOwner::Script { entity, entry, state },
            pending_script_state: true,
            is_task: false,
        }
    }

    /// Cooperative task body (or standalone `main`) context: may await and spawn.
    pub fn task(owner: TaskOwner) -> Self {
        ExecutionContext { perm: ExecPerm::BOTH, owner, pending_script_state: false, is_task: true }
    }
}

/// Active task metadata tracked while a fiber executes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveTask {
    pub owner: TaskOwner,
    pub sequence: u64,
    pub is_task: bool,
}

/// A suspended fiber waiting to be resumed on a future frame (§8.3).
#[derive(Clone, Debug, PartialEq)]
pub struct WaitingFiber {
    pub fiber: FiberId,
    pub wake: Wake,
    pub owner: TaskOwner,
    pub sequence: u64,
    /// Register slots across all frames counted at the last suspension (used for the module cap).
    pub retained_regs: usize,
    /// True when the task was ready in a prior frame but deferred by budget or resume cap.
    pub deferred: bool,
}

/// A spawn request queued by `buke.task_spawn` and materialized outside VM execution (§8.1, §8.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedSpawn {
    pub callable: u64,
    pub argv: u64,
    pub owner: TaskOwner,
    pub sequence: u64,
    pub eligible_frame: u64,
    /// True when the spawn was eligible in a prior frame but deferred by budget or resume cap.
    pub deferred: bool,
}

/// One entry in the module's rooted ready batch (§8.5, §8.6).
#[derive(Clone, Debug, PartialEq)]
pub enum ReadyItem {
    Fiber(WaitingFiber),
    Spawn(QueuedSpawn),
}

impl ReadyItem {
    fn sort_key(&self) -> (bool, u64) {
        match self {
            ReadyItem::Fiber(w) => (!w.deferred, w.sequence),
            ReadyItem::Spawn(s) => (!s.deferred, s.sequence),
        }
    }
}

/// Persistent cooperative-task scheduler state stored per module (§8.3).
#[derive(Clone, Debug)]
pub struct TaskState {
    pub limits: TaskLimits,
    waiters: Vec<WaitingFiber>,
    queued: Vec<QueuedSpawn>,
    /// Spawns emitted during a `@script` entry call before its returned state is known.
    staging: Vec<QueuedSpawn>,
    /// Ready batch kept inside `TaskState` so unresumed fibers and unstarted spawns stay GC-rooted.
    ready: VecDeque<ReadyItem>,
    /// Runtime-local table backing `TaskOwner::Script::entry` `SymbolId`s (works even without class symbols).
    entry_names: Vec<String>,
    next_sequence: u64,
    tick: u64,
    context: ExecutionContext,
    /// Saved permission masks pushed by `buke.perm_push` during the active invocation.
    perm_stack: Vec<ExecPerm>,
    active: Option<ActiveTask>,
    pending_suspend: Option<Suspend>,
}

impl Default for TaskState {
    fn default() -> Self {
        TaskState::new(TaskLimits::default())
    }
}

impl TaskState {
    pub fn new(limits: TaskLimits) -> Self {
        TaskState {
            limits,
            waiters: Vec::new(),
            queued: Vec::new(),
            staging: Vec::new(),
            ready: VecDeque::new(),
            entry_names: Vec::new(),
            next_sequence: 0,
            tick: 0,
            context: ExecutionContext::sync_none(),
            perm_stack: Vec::new(),
            active: None,
            pending_suspend: None,
        }
    }

    /// Monotonically increasing logical frame counter for this module.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Advances the logical frame counter by one (saturating).
    pub fn advance_tick(&mut self) -> u64 {
        self.tick = self.tick.saturating_add(1);
        self.tick
    }

    pub fn context(&self) -> &ExecutionContext {
        &self.context
    }

    pub fn replace_context(&mut self, ctx: ExecutionContext) -> ExecutionContext {
        self.perm_stack.clear();
        std::mem::replace(&mut self.context, ctx)
    }

    pub fn restore_context(&mut self, prev: ExecutionContext) {
        // Clear any unpopped scopes left behind when a fiber exited via trap or yield.
        self.perm_stack.clear();
        self.context = prev;
    }

    /// Narrows the active permission mask via bitwise AND and saves the previous mask so
    /// [`pop_perm`] can restore it. Never escalates permissions.
    pub fn push_perm(&mut self, mask: ExecPerm) -> Result<(), Trap> {
        if self.perm_stack.len() >= MAX_PERM_DEPTH {
            return Err(Trap::Host("buke: permission mask nesting limit exceeded".into()));
        }
        self.perm_stack.push(self.context.perm);
        self.context.perm = self.context.perm.restrict(mask);
        Ok(())
    }

    /// Restores the permission mask saved by the matching [`push_perm`].
    pub fn pop_perm(&mut self) -> Result<(), Trap> {
        let Some(prev) = self.perm_stack.pop() else {
            return Err(Trap::Host("buke: permission mask stack underflow".into()));
        };
        self.context.perm = prev;
        Ok(())
    }

    /// Reserves the next creation-sequence number (used by standalone `$main`).
    pub fn reserve_sequence(&mut self) -> Result<u64, Trap> {
        let seq = self.next_sequence;
        let next = seq.checked_add(1).ok_or_else(|| Trap::Host("buke: task sequence overflow".into()))?;
        self.next_sequence = next;
        Ok(seq)
    }

    pub fn restrict_perm(&mut self, mask: ExecPerm) -> ExecPerm {
        let prev = self.context.perm;
        self.context.perm = prev.restrict(mask);
        prev
    }

    pub fn set_perm(&mut self, perm: ExecPerm) {
        self.context.perm = perm;
    }

    pub fn active(&self) -> Option<&ActiveTask> {
        self.active.as_ref()
    }

    pub fn replace_active(&mut self, active: Option<ActiveTask>) -> Option<ActiveTask> {
        std::mem::replace(&mut self.active, active)
    }

    pub fn pending_suspend(&self) -> Option<Suspend> {
        self.pending_suspend
    }

    pub fn set_suspend(&mut self, suspend: Suspend) -> Result<(), Trap> {
        if self.pending_suspend.is_some() {
            return Err(Trap::Host("buke: suspension already pending".into()));
        }
        self.pending_suspend = Some(suspend);
        Ok(())
    }

    pub fn take_suspend(&mut self) -> Option<Suspend> {
        self.pending_suspend.take()
    }

    /// Interns a `@script` entry function name into this scheduler's local `SymbolId` space.
    pub fn intern_entry(&mut self, name: &str) -> Result<SymbolId, Trap> {
        if let Some(pos) = self.entry_names.iter().position(|n| n == name) {
            return u32::try_from(pos).map(SymbolId).map_err(|_| Trap::Host("buke: too many script entry names".into()));
        }
        let id = u32::try_from(self.entry_names.len()).map(SymbolId).map_err(|_| Trap::Host("buke: too many script entry names".into()))?;
        self.entry_names.push(name.to_string());
        Ok(id)
    }

    pub fn entry_name(&self, id: SymbolId) -> Option<&str> {
        let idx = usize::try_from(id.0).ok()?;
        self.entry_names.get(idx).map(String::as_str)
    }

    /// Total live, ready, queued and staged tasks (including the active task if executing one).
    pub fn total_tasks(&self) -> usize {
        self.waiters
            .len()
            .saturating_add(self.ready.len())
            .saturating_add(self.queued.len())
            .saturating_add(self.staging.len())
            .saturating_add(usize::from(self.active.as_ref().is_some_and(|a| a.is_task)))
    }

    /// True when any fiber or spawn request is waiting, ready, queued or staged.
    pub fn has_work(&self) -> bool {
        !self.waiters.is_empty() || !self.ready.is_empty() || !self.queued.is_empty() || !self.staging.is_empty()
    }

    pub fn waiter_count(&self) -> usize {
        self.waiters.len()
    }

    pub fn queued_count(&self) -> usize {
        self.queued.len()
    }

    pub fn staged_count(&self) -> usize {
        self.staging.len()
    }

    pub fn ready_count(&self) -> usize {
        self.ready.len()
    }

    /// Sum of retained register slots across all parked and ready fibers (bounded by `max_tasks`).
    pub fn retained_regs(&self) -> usize {
        let mut total = 0usize;
        for w in &self.waiters {
            total = total.saturating_add(w.retained_regs);
        }
        for item in &self.ready {
            if let ReadyItem::Fiber(w) = item {
                total = total.saturating_add(w.retained_regs);
            }
        }
        total
    }

    /// Records a validated spawn request in `staging` (during a `@script` entry) or `queued`.
    pub fn enqueue_spawn(&mut self, callable: u64, argv: u64) -> Result<u64, Trap> {
        if !self.context.perm.can_spawn() {
            return Err(Trap::Host("buke: spawn_task is not allowed in this context".into()));
        }
        if self.total_tasks() >= self.limits.max_tasks {
            return Err(Trap::Host(format!("buke: task limit exceeded (max {} live or queued tasks)", self.limits.max_tasks)));
        }
        let seq = self.next_sequence;
        let next = seq.checked_add(1).ok_or_else(|| Trap::Host("buke: task sequence overflow".into()))?;
        self.next_sequence = next;
        let req = QueuedSpawn {
            callable,
            argv,
            owner: self.context.owner.clone(),
            sequence: seq,
            eligible_frame: self.tick.saturating_add(1),
            deferred: false,
        };
        if self.context.pending_script_state {
            self.staging.push(req);
        } else {
            self.queued.push(req);
        }
        Ok(seq)
    }

    /// Binds staged spawns from a successful `@script` entry call to `returned_state` and queues them.
    pub fn commit_staged(&mut self, returned_state: u64) {
        for mut req in self.staging.drain(..) {
            if let TaskOwner::Script { state, .. } = &mut req.owner {
                *state = returned_state;
            }
            self.queued.push(req);
        }
    }

    /// Discards staged spawns after a failed `@script` entry call.
    pub fn discard_staged(&mut self) {
        self.staging.clear();
    }

    /// Parks a suspended fiber in `waiters`.
    pub fn push_waiter(&mut self, waiter: WaitingFiber) {
        self.waiters.push(waiter);
    }

    /// Cancels every waiting, ready, queued and staged task whose `owner` fails `keep`.
    /// Removes cancelled fibers from `inst` immediately.
    pub fn retain_owners<H>(&mut self, inst: &mut Instance<H>, mut keep: impl FnMut(&TaskOwner, &TaskState) -> bool) -> usize {
        let mut removed = 0usize;
        let mut kept_waiters = Vec::with_capacity(self.waiters.len());
        let old_waiters = std::mem::take(&mut self.waiters);
        for w in old_waiters {
            if keep(&w.owner, self) {
                kept_waiters.push(w);
            } else {
                inst.remove_fiber(w.fiber);
                removed = removed.saturating_add(1);
            }
        }
        self.waiters = kept_waiters;

        let mut kept_ready = VecDeque::with_capacity(self.ready.len());
        let old_ready = std::mem::take(&mut self.ready);
        for item in old_ready {
            let ok = match &item {
                ReadyItem::Fiber(w) => keep(&w.owner, self),
                ReadyItem::Spawn(s) => keep(&s.owner, self),
            };
            if ok {
                kept_ready.push_back(item);
            } else {
                if let ReadyItem::Fiber(w) = item {
                    inst.remove_fiber(w.fiber);
                }
                removed = removed.saturating_add(1);
            }
        }
        self.ready = kept_ready;

        let mut kept_queued = Vec::with_capacity(self.queued.len());
        let old_queued = std::mem::take(&mut self.queued);
        for s in old_queued {
            if keep(&s.owner, self) {
                kept_queued.push(s);
            } else {
                removed = removed.saturating_add(1);
            }
        }
        self.queued = kept_queued;

        let mut kept_staging = Vec::with_capacity(self.staging.len());
        let old_staging = std::mem::take(&mut self.staging);
        for s in old_staging {
            if keep(&s.owner, self) {
                kept_staging.push(s);
            } else {
                removed = removed.saturating_add(1);
            }
        }
        self.staging = kept_staging;

        self.maybe_clear_entry_names();
        removed
    }

    /// Cancels all tasks and removes all waiting/ready fibers from `inst`.
    pub fn cancel_all<H>(&mut self, inst: &mut Instance<H>) {
        for w in self.waiters.drain(..) {
            inst.remove_fiber(w.fiber);
        }
        for item in self.ready.drain(..) {
            if let ReadyItem::Fiber(w) = item {
                inst.remove_fiber(w.fiber);
            }
        }
        self.queued.clear();
        self.staging.clear();
        self.pending_suspend = None;
        self.maybe_clear_entry_names();
    }

    /// Moves all ready waiters and eligible queued spawns into `self.ready` in scheduling order
    /// (deferred prior-frame items first, then creation-sequence order).
    ///
    /// Keeping the batch inside `TaskState` guarantees every unresumed fiber and unstarted spawn
    /// stays in the GC root set while earlier items execute.
    pub fn prepare_ready_batch(&mut self, now: f64) {
        let tick = self.tick;
        let mut batch: Vec<ReadyItem> = self.ready.drain(..).collect();

        let mut still_waiting = Vec::with_capacity(self.waiters.len());
        for w in self.waiters.drain(..) {
            if w.wake.is_ready(tick, now) {
                batch.push(ReadyItem::Fiber(w));
            } else {
                still_waiting.push(w);
            }
        }
        self.waiters = still_waiting;

        let mut not_yet = Vec::with_capacity(self.queued.len());
        for s in self.queued.drain(..) {
            if tick >= s.eligible_frame {
                batch.push(ReadyItem::Spawn(s));
            } else {
                not_yet.push(s);
            }
        }
        self.queued = not_yet;

        batch.sort_by_key(ReadyItem::sort_key);
        self.ready = VecDeque::from(batch);
    }

    /// Pops the next item from the rooted ready batch.
    pub fn pop_ready(&mut self) -> Option<ReadyItem> {
        self.ready.pop_front()
    }

    /// Returns any unstarted items left in `self.ready` back to `waiters`/`queued`, marked
    /// `deferred` so they run ahead of newly ready tasks next frame without starvation.
    pub fn defer_remaining_ready(&mut self) {
        for item in self.ready.drain(..) {
            match item {
                ReadyItem::Fiber(mut w) => {
                    w.deferred = true;
                    self.waiters.push(w);
                }
                ReadyItem::Spawn(mut s) => {
                    s.deferred = true;
                    self.queued.push(s);
                }
            }
        }
    }

    /// Earliest `Wake::Time` deadline among waiting fibers (if any).
    pub fn next_deadline(&self) -> Option<f64> {
        let mut best: Option<f64> = None;
        for w in &self.waiters {
            if let Wake::Time { deadline, .. } = w.wake {
                best = Some(best.map_or(deadline, |b| b.min(deadline)));
            }
        }
        best
    }

    /// True when any frame waiter, queued spawn, staged spawn or ready item exists.
    pub fn has_non_time_work(&self) -> bool {
        !self.queued.is_empty()
            || !self.staging.is_empty()
            || !self.ready.is_empty()
            || self.waiters.iter().any(|w| matches!(w.wake, Wake::Frame(_)))
    }

    /// Every waiting or ready-but-unresumed fiber belonging to this module.
    pub fn iter_fibers(&self) -> impl Iterator<Item = FiberId> + '_ {
        self.waiters.iter().map(|w| w.fiber).chain(self.ready.iter().filter_map(|item| match item {
            ReadyItem::Fiber(w) => Some(w.fiber),
            ReadyItem::Spawn(_) => None,
        }))
    }

    /// Appends all rooted non-frame handles owned by this scheduler: queued/ready/staged callables,
    /// argument lists, and strong `TaskOwner::Script.state` handles (including the active owner).
    pub fn push_root_handles(&self, out: &mut Vec<u64>) {
        if let Some(active) = &self.active {
            push_owner_handle(&active.owner, out);
        }
        for w in &self.waiters {
            push_owner_handle(&w.owner, out);
        }
        for item in &self.ready {
            match item {
                ReadyItem::Fiber(w) => push_owner_handle(&w.owner, out),
                ReadyItem::Spawn(s) => {
                    out.push(s.callable);
                    out.push(s.argv);
                    push_owner_handle(&s.owner, out);
                }
            }
        }
        for s in &self.queued {
            out.push(s.callable);
            out.push(s.argv);
            push_owner_handle(&s.owner, out);
        }
        for s in &self.staging {
            out.push(s.callable);
            out.push(s.argv);
            push_owner_handle(&s.owner, out);
        }
    }

    /// Resets the scheduler state completely (used on module unload or reload after dropping the instance).
    pub fn clear(&mut self) {
        self.waiters.clear();
        self.queued.clear();
        self.staging.clear();
        self.ready.clear();
        self.entry_names.clear();
        self.next_sequence = 0;
        self.tick = 0;
        self.context = ExecutionContext::sync_none();
        self.perm_stack.clear();
        self.active = None;
        self.pending_suspend = None;
    }

    fn maybe_clear_entry_names(&mut self) {
        if !self.has_work() && self.active.is_none() {
            self.entry_names.clear();
        }
    }
}

fn push_owner_handle(owner: &TaskOwner, out: &mut Vec<u64>) {
    if let TaskOwner::Script { state, .. } = owner
        && matches!(decode(*state), Value::Obj { .. })
    {
        out.push(*state);
    }
}

/// Validates a `sleep(seconds)` duration and returns its [`Wake`] condition.
///
/// Rejects negative, non-finite and unrepresentable durations; zero seconds wakes on the next tick.
pub fn compute_sleep_wake(seconds: f64, now: f64, tick: u64) -> Result<Wake, Trap> {
    if !seconds.is_finite() {
        return Err(Trap::Host("buke: sleep duration must be finite".into()));
    }
    if seconds < 0.0 {
        return Err(Trap::Host("buke: sleep duration must not be negative".into()));
    }
    if std::time::Duration::try_from_secs_f64(seconds).is_err() {
        return Err(Trap::Host("buke: sleep duration is not representable".into()));
    }
    if !now.is_finite() {
        return Err(Trap::Host("buke: invalid scheduler clock time".into()));
    }
    let earliest_frame = tick.saturating_add(1);
    if seconds == 0.0 {
        return Ok(Wake::Frame(earliest_frame));
    }
    let deadline = now + seconds;
    if !deadline.is_finite() {
        return Err(Trap::Host("buke: sleep deadline overflow".into()));
    }
    Ok(Wake::Time { earliest_frame, deadline })
}

/// Outcome of driving one fiber through [`resume_buke`] (§8.4).
///
/// Every variant except [`DriveOutcome::Waiting`] has already removed the fiber from `Instance`.
#[derive(Debug)]
pub enum DriveOutcome {
    Done(Vec<u64>),
    Waiting(WaitingFiber),
    Exit(i32),
    UnrecognizedYield,
    Trap(Trap, Vec<(u32, u32)>),
    OutOfBudget,
    TaskLimit(String),
}

fn check_retained_stack<H>(inst: &Instance<H>, fiber: FiberId, tasks: Option<&TaskState>) -> Result<usize, String> {
    let Some(frames) = inst.fiber_frames(fiber) else {
        return Err("cannot inspect suspended task frames".into());
    };
    let limits = tasks.map_or_else(TaskLimits::default, |t| t.limits);
    if frames.len() > limits.max_task_frames {
        return Err(format!("task call depth {} exceeds limit {}", frames.len(), limits.max_task_frames));
    }
    let mut regs = 0usize;
    for f in &frames {
        regs = regs.saturating_add(f.regs.len());
    }
    if regs > limits.max_task_regs {
        return Err(format!("task register count {regs} exceeds limit {}", limits.max_task_regs));
    }
    let other_regs = tasks.map_or(0, TaskState::retained_regs);
    if other_regs.saturating_add(regs) > limits.max_module_task_regs {
        return Err(format!(
            "module retained task registers {} exceed limit {}",
            other_regs.saturating_add(regs),
            limits.max_module_task_regs
        ));
    }
    Ok(regs)
}

fn build_waiter<H>(inst: &Instance<H>, fiber: FiberId, wake: Wake, tasks: Option<&TaskState>) -> Result<WaitingFiber, String> {
    let retained_regs = check_retained_stack(inst, fiber, tasks)?;
    let (owner, sequence) = match tasks.and_then(TaskState::active) {
        Some(active) => (active.owner.clone(), active.sequence),
        None => (tasks.map_or(TaskOwner::Module, |t| t.context().owner.clone()), 0),
    };
    Ok(WaitingFiber { fiber, wake, owner, sequence, retained_regs, deferred: false })
}

/// Resumes `fiber`, transparently handling GC yields and returning an explicit [`DriveOutcome`]
/// for completion, wait suspension, `std.exit`, trap, budget exhaustion or task stack-limit failure.
///
/// If GC is pending at the same safepoint as a wait or exit yield, GC runs first and its cost is
/// charged before honoring the suspension reason. Every pending suspend reason is consumed once.
/// Every outcome except [`DriveOutcome::Waiting`] removes `fiber` before returning.
pub fn resume_buke<H: BukeHost>(
    inst: &mut Instance<H>,
    fiber: FiberId,
    host: &mut H,
    budget: u64,
    mut extra_roots: impl FnMut(&H) -> Vec<u64>,
) -> (DriveOutcome, u64) {
    // Clear any stale suspend flag before entering the VM.
    if let Some(t) = host.buke_tasks() {
        let _ = t.take_suspend();
    }
    let (mut exit, mut units) = inst.resume_units(fiber, host, budget);
    while matches!(exit, Exit::Yield) {
        let suspend = host.buke_tasks().and_then(TaskState::take_suspend);
        let gc_pending = host.buke_heap_ref().is_some_and(BukeHeap::gc_pending);
        if gc_pending && let Some(cost) = gc_at_yield(inst, fiber, host, &mut extra_roots) {
            units = units.saturating_add(cost);
        }
        let remaining = budget.saturating_sub(units);
        match suspend {
            Some(Suspend::Wait(wake)) => {
                return match build_waiter(inst, fiber, wake, host.buke_tasks_ref()) {
                    Ok(waiter) => (DriveOutcome::Waiting(waiter), units),
                    Err(msg) => {
                        inst.remove_fiber(fiber);
                        (DriveOutcome::TaskLimit(msg), units)
                    }
                };
            }
            Some(Suspend::Exit(code)) => {
                inst.remove_fiber(fiber);
                return (DriveOutcome::Exit(code), units);
            }
            Some(Suspend::Gc) => {
                if !gc_pending {
                    inst.remove_fiber(fiber);
                    return (DriveOutcome::UnrecognizedYield, units);
                }
            }
            None => {
                if !gc_pending {
                    inst.remove_fiber(fiber);
                    return (DriveOutcome::UnrecognizedYield, units);
                }
            }
        }
        // Do not resume mid-block when GC consumed the remaining budget.
        if remaining == 0 {
            inst.remove_fiber(fiber);
            return (DriveOutcome::OutOfBudget, units);
        }
        let (e, u) = inst.resume_units(fiber, host, remaining);
        exit = e;
        units = units.saturating_add(u);
    }
    match exit {
        Exit::Done => {
            let results = inst.results(fiber).map(<[u64]>::to_vec).unwrap_or_default();
            inst.remove_fiber(fiber);
            (DriveOutcome::Done(results), units)
        }
        Exit::Trap(trap) => {
            let trace = inst.backtrace(fiber).map(<[(u32, u32)]>::to_vec).unwrap_or_default();
            inst.remove_fiber(fiber);
            (DriveOutcome::Trap(trap, trace), units)
        }
        Exit::OutOfBudget => {
            inst.remove_fiber(fiber);
            (DriveOutcome::OutOfBudget, units)
        }
        Exit::Yield => {
            inst.remove_fiber(fiber);
            (DriveOutcome::UnrecognizedYield, units)
        }
    }
}
