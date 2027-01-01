//! Parallel scheduling: the [`Executor`], declared [`Access`] and the [`ParCtx`] that parallel
//! systems receive. See `docs/PARALLEL_SPEC.md` (sections 2, 5).

use std::any::{Any, TypeId};
use std::cell::{RefCell, RefMut};
use std::collections::HashMap;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use hecs::{Component, ComponentError, ComponentId, ComponentRef, Entity, Query, QueryBorrow, QueryOne, Tick, World};

use crate::engine::{
    WindowState, Windows,
    commands::ParCommands,
    events::{EventRegistry, Events},
    input::{GamepadState, InputState},
    resources::{Res, ResMut, Resources},
    time::Time,
    types::TypeRegistry,
};
use crate::thread_pool::{global_pool_size, init_global_pool, set_global_pool_size};
use efeengine_platform::thread;

// ---------------------------------------------------------------------------
// Executor
// ---------------------------------------------------------------------------

/// Runs batches of tasks on the calling thread plus helpers from the global pool.
///
/// The caller never blocks on a channel: it takes tasks itself and then spin-waits on an atomic
/// counter. That is what makes it safe on the wasm main thread (no `Atomics.wait`) and lets
/// nested `run` calls from pool workers make progress without deadlocking.
pub(crate) struct Executor {
    threads: usize,
    /// Helper jobs sent by any `run` of this executor that have not finished yet. A `run` sends a
    /// helper only while this is below `threads - 1`, so nested `run` calls cannot push the number
    /// of participants over `threads`.
    helpers: Arc<AtomicUsize>,
}

/// The panic of the lowest task index seen so far.
type PanicSlot = Mutex<Option<(usize, Box<dyn Any + Send>)>>;

fn record_panic(slot: &PanicSlot, i: usize, p: Box<dyn Any + Send>) {
    let loser = {
        let mut s = crate::thread_pool::lock_nb(slot);
        if s.as_ref().is_none_or(|(j, _)| i < *j) { s.replace((i, p)).map(|(_, old)| old) } else { Some(p) }
    };
    // A payload's `Drop` may panic. Unwinding out of here would skip `done` or leave `run` while
    // helpers still use the caller's tasks, so that second panic stops here.
    if let Err(again) = catch_unwind(AssertUnwindSafe(move || drop(loser))) {
        std::mem::forget(again);
    }
}

/// State shared between the caller of [`Executor::run`] and its helper jobs.
struct Shared {
    next: AtomicUsize,
    done: AtomicUsize,
    len: usize,
    /// The caller's task slice with its lifetimes erased (see the SAFETY comment in `run`).
    tasks: *mut &'static mut (dyn FnMut() + Send),
    panic: PanicSlot,
}

// SAFETY: only the raw `tasks` pointer keeps `Shared` from being `Send`. It is dereferenced only
// under the claim protocol described in `Executor::run`, and every task it points to is `Send`.
unsafe impl Send for Shared {}
// SAFETY: through `&Shared` threads see atomics, a `Mutex` of a `Send` payload, `len` (never
// written) and `tasks`; `next` hands each slot of `tasks` to one thread only, so no two threads
// reach the same task.
unsafe impl Sync for Shared {}

impl Shared {
    /// Claim and run tasks until none are left.
    fn work(&self) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            if i >= self.len {
                return;
            }
            // SAFETY: `i < len` was claimed through the `fetch_add` above, so this thread is the
            // only one that ever dereferences slot `i`; `run` cannot have returned yet because
            // `done` counts this task only after it ran (see `Executor::run`).
            let task: &mut (dyn FnMut() + Send) = unsafe { &mut **self.tasks.add(i) };
            if let Err(p) = catch_unwind(AssertUnwindSafe(task)) {
                record_panic(&self.panic, i, p);
            }
            self.done.fetch_add(1, Ordering::Release);
        }
    }
}

impl Executor {
    /// An executor with `threads` participants (the caller plus `threads - 1` pool workers).
    /// For `threads > 1` the global pool grows to at least `threads - 1` workers (never shrinks).
    pub(crate) fn new(threads: usize) -> Self {
        let threads = threads.max(1);
        if threads > 1 {
            #[cfg(test)]
            let _g = crate::thread_pool::POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let want = threads - 1;
            match thread::pool::global() {
                Some(pool) if pool.size() < want => set_global_pool_size(want),
                Some(_) => {}
                None => init_global_pool(global_pool_size().max(want)),
            }
        }
        Self { threads, helpers: Arc::new(AtomicUsize::new(0)) }
    }

    /// Number of participants.
    pub(crate) fn threads(&self) -> usize {
        self.threads
    }

    /// Run every task once and return when all are done. Tasks may borrow the caller's stack.
    /// Every task runs, even after a panic; then the panic of the lowest task index is re-raised
    /// (the same on the inline and the parallel path).
    pub(crate) fn run(&self, tasks: &mut [&mut (dyn FnMut() + Send)]) {
        let len = tasks.len();
        // Not `global_pool_size()`: that is the requested size, also when no pool could start.
        let pool = thread::pool::global();
        let cap = self.threads.saturating_sub(1).min(pool.map_or(0, |p| p.size()));
        let Some(pool) = pool.filter(|_| cap > 0 && len > 1) else {
            let slot: PanicSlot = Mutex::new(None);
            for (i, t) in tasks.iter_mut().enumerate() {
                if let Err(p) = catch_unwind(AssertUnwindSafe(|| (**t)())) {
                    record_panic(&slot, i, p);
                }
            }
            if let Some((_, p)) = slot.into_inner().unwrap_or_else(|e| e.into_inner()) {
                resume_unwind(p);
            }
            return;
        };
        // The only lifetime erasure of the scheduler: the pointer to the caller's task slice is
        // stored as `'static` so it can sit in an `Arc` that pool jobs hold. The cast itself is
        // safe; dereferencing it in `Shared::work` is sound because
        //   1. a task pointer is dereferenced only by the thread that claimed an index `i < len`
        //      through `next.fetch_add`, so each `&mut` task is used by exactly one thread;
        //   2. `run` returns (and so the borrowed slice and everything the tasks borrow stay
        //      alive) only after `done == len`, i.e. after every claimed task has finished, and
        //      `done` is incremented (Release) only after a task ran; we read it with Acquire.
        //      Nothing between the first helper and that wait can unwind: a task's panic is
        //      caught in `work`, and `record_panic` does not let a panicking payload out;
        //   3. a helper that starts late, even after `run` returned, finds `next >= len` and
        //      touches only the `Arc`'d atomics, never the erased pointer;
        //   4. every task is `Send`, so running it on another thread is allowed;
        //   5. the helper counter only bounds how many helpers exist; it plays no part in the
        //      argument above.
        let erased = tasks.as_mut_ptr().cast::<&'static mut (dyn FnMut() + Send)>();
        let shared = Arc::new(Shared { next: AtomicUsize::new(0), done: AtomicUsize::new(0), len, tasks: erased, panic: Mutex::new(None) });
        let want = cap.min(len - 1);
        for _ in 0..want {
            // Reserve a helper slot; if all `threads - 1` are in flight (an outer or nested run
            // holds them) the caller simply does more of the work itself.
            let reserved = self.helpers.try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < cap).then_some(n + 1)).is_ok();
            if !reserved {
                break;
            }
            let s = shared.clone();
            let inflight = self.helpers.clone();
            pool.execute(move || {
                s.work();
                inflight.fetch_sub(1, Ordering::AcqRel);
            });
        }
        shared.work();
        let mut spins = 0u32;
        while shared.done.load(Ordering::Acquire) < len {
            std::hint::spin_loop();
            spins = spins.wrapping_add(1);
            if spins.is_multiple_of(64) {
                thread::yield_now();
            }
        }
        let p = crate::thread_pool::lock_nb(&shared.panic).take();
        if let Some((_, p)) = p {
            resume_unwind(p);
        }
    }

    /// Split `0..len` into chunks of `chunk` items and call `f(range)` per chunk, in parallel.
    pub(crate) fn for_chunks(&self, len: usize, chunk: usize, f: &(dyn Fn(Range<usize>) + Sync)) {
        let chunk = chunk.max(1);
        let mut closures: Vec<_> = (0..len)
            .step_by(chunk)
            .map(|start| {
                let end = (start + chunk).min(len);
                move || f(start..end)
            })
            .collect();
        let mut tasks: Vec<&mut (dyn FnMut() + Send)> = closures.iter_mut().map(|c| c as &mut (dyn FnMut() + Send)).collect();
        self.run(&mut tasks);
    }
}

// ---------------------------------------------------------------------------
// Access
// ---------------------------------------------------------------------------

/// What a parallel system reads and writes. Systems whose accesses conflict (a write against a
/// read or write of the same component or resource) never share a batch.
#[derive(Clone, Default, Debug)]
pub struct Access {
    name: Option<&'static str>,
    /// Components read (includes the written ones).
    read: Vec<TypeId>,
    write: Vec<TypeId>,
    /// Resources read (includes the written ones).
    res: Vec<TypeId>,
    res_mut: Vec<TypeId>,
    names: HashMap<TypeId, &'static str>,
}

fn add(v: &mut Vec<TypeId>, id: TypeId) {
    if !v.contains(&id) {
        v.push(id);
    }
}

fn intersects(a: &[TypeId], b: &[TypeId]) -> bool {
    a.iter().any(|x| b.contains(x))
}

impl Access {
    pub fn new() -> Self {
        Self::default()
    }

    /// The system's name, shown in panics (default: the type name of the closure).
    pub fn named(mut self, name: &'static str) -> Self {
        self.name = Some(name);
        self
    }

    /// Declare a component read.
    pub fn read<T: Component>(mut self) -> Self {
        let id = TypeId::of::<T>();
        add(&mut self.read, id);
        self.names.insert(id, std::any::type_name::<T>());
        self
    }

    /// Declare a component write (implies read).
    pub fn write<T: Component>(mut self) -> Self {
        let id = TypeId::of::<T>();
        add(&mut self.read, id);
        add(&mut self.write, id);
        self.names.insert(id, std::any::type_name::<T>());
        self
    }

    /// Declare a resource read.
    pub fn res<T: Send + Sync + 'static>(mut self) -> Self {
        let id = TypeId::of::<T>();
        add(&mut self.res, id);
        self.names.insert(id, std::any::type_name::<T>());
        self
    }

    /// Declare a resource write (implies read).
    pub fn res_mut<T: Send + Sync + 'static>(mut self) -> Self {
        let id = TypeId::of::<T>();
        add(&mut self.res, id);
        add(&mut self.res_mut, id);
        self.names.insert(id, std::any::type_name::<T>());
        self
    }

    /// Write/write or read/write overlap on a component or a resource.
    pub fn conflicts(&self, other: &Access) -> bool {
        intersects(&self.write, &other.read)
            || intersects(&other.write, &self.read)
            || intersects(&self.res_mut, &other.res)
            || intersects(&other.res_mut, &self.res)
    }

    pub(crate) fn set_name(&mut self, name: &'static str) {
        self.name = Some(name);
    }

    pub(crate) fn name(&self) -> Option<&'static str> {
        self.name
    }

    pub(crate) fn name_or(&self, default: &'static str) -> &'static str {
        self.name.unwrap_or(default)
    }

    pub(crate) fn set_default_name(&mut self, name: &'static str) {
        self.name.get_or_insert(name);
    }

    fn display_name(&self) -> &'static str {
        self.name.unwrap_or("<unnamed>")
    }

    fn type_name(&self, id: TypeId) -> String {
        match self.names.get(&id) {
            Some(n) => (*n).to_string(),
            None => format!("{id:?}"),
        }
    }
}

// ---------------------------------------------------------------------------
// ParCtx
// ---------------------------------------------------------------------------

/// A buffered event send, replayed when the batch merges.
pub(crate) type SendFn = Box<dyn FnOnce(&mut EventRegistry) + Send>;

/// What a parallel system produced: its queued commands and event sends.
#[derive(Default)]
pub(crate) struct ParOutput {
    pub(crate) commands: crate::engine::commands::Commands,
    pub(crate) sends: Vec<SendFn>,
}

/// The context of a parallel system. It shares the world with the other systems of its batch,
/// so everything goes through the checked accessors: component access must be declared in the
/// system's [`Access`] (checked in debug builds), resources always (checked in release too).
/// Structural changes and event sends are buffered and applied in registration order.
pub struct ParCtx<'a> {
    world: &'a World,
    /// Registered script-visible types.
    pub types: &'a TypeRegistry,
    pub time: &'a Time,
    pub input: &'a InputState,
    pub gamepads: &'a GamepadState,
    /// The main window's state (same as `windows.main()`).
    pub window: &'a WindowState,
    /// Every window's state.
    pub windows: &'a Windows,
    resources: &'a Resources,
    events: &'a EventRegistry,
    access: &'a Access,
    commands: RefCell<ParCommands>,
    sends: RefCell<Vec<SendFn>>,
    exec: &'a Executor,
    last_run: Tick,
    this_run: Tick,
}

impl<'a> ParCtx<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        world: &'a World,
        types: &'a TypeRegistry,
        time: &'a Time,
        input: &'a InputState,
        gamepads: &'a GamepadState,
        windows: &'a Windows,
        resources: &'a Resources,
        events: &'a EventRegistry,
        access: &'a Access,
        exec: &'a Executor,
        last_run: Tick,
        this_run: Tick,
    ) -> Self {
        Self {
            world,
            types,
            time,
            input,
            gamepads,
            window: windows.main(),
            windows,
            resources,
            events,
            access,
            commands: RefCell::new(ParCommands::new()),
            sends: RefCell::new(Vec::new()),
            exec,
            last_run,
            this_run,
        }
    }

    /// The change tick this system last ran at (`Tick::new(0)` before its first run): what
    /// `Changed<T>` / `Added<T>` filters of its queries compare against.
    pub fn last_run(&self) -> Tick {
        self.last_run
    }

    /// The change tick of this run: what `&mut T` and `Mut<T>` writes stamp. Ticks are assigned
    /// to the members of a batch in sorted order, so it never depends on completion order.
    pub fn this_run(&self) -> Tick {
        self.this_run
    }

    pub(crate) fn into_output(self) -> ParOutput {
        ParOutput { commands: self.commands.into_inner().take(), sends: self.sends.into_inner() }
    }

    #[cfg(debug_assertions)]
    fn check_component(&self, id: ComponentId, unique: bool) {
        // Dynamic components cannot appear in typed queries; only Rust components are declared.
        let ComponentId::Rust(id) = id else { return };
        let a = self.access;
        let ok = if unique { a.write.contains(&id) } else { a.read.contains(&id) };
        assert!(
            ok,
            "par system `{}` accesses `{}` ({}) without declaring it in its Access",
            a.display_name(),
            a.type_name(id),
            if unique { "write" } else { "read" }
        );
    }

    fn check_query<Q: Query>(&self) {
        #[cfg(debug_assertions)]
        <Q::Fetch as hecs::Fetch>::for_each_borrow(|id, unique| self.check_component(id, unique));
    }

    /// Query the world. Debug builds check the query against the declared [`Access`].
    pub fn query<Q: Query>(&self) -> QueryBorrow<'_, Q> {
        self.check_query::<Q>();
        self.world.query::<Q>().with_ticks(self.last_run, self.this_run)
    }

    /// The non-empty archetypes' component sets, to rule a query out without running it.
    pub(crate) fn archetypes(&self) -> impl Iterator<Item = &'a hecs::Archetype> {
        self.world.archetypes().filter(|a| !a.is_empty())
    }

    /// Query one entity (checked like [`query`](Self::query)).
    pub fn query_one<Q: Query>(&self, e: Entity) -> QueryOne<'_, Q> {
        self.check_query::<Q>();
        self.world.query_one::<Q>(e).with_ticks(self.last_run, self.this_run)
    }

    /// Get `&T` or `&mut T` of one entity (checked like [`query`](Self::query)).
    pub fn get<'b, T: ComponentRef<'b> + Query>(&'b self, e: Entity) -> Result<T::Ref, ComponentError> {
        self.check_query::<T>();
        self.world.get_at::<T>(e, self.this_run)
    }

    /// The raw world. Nothing is checked against the access declaration; hecs still checks
    /// borrows at runtime (a conflicting borrow panics, it is never unsound).
    pub fn world_unchecked(&self) -> &World {
        self.world
    }

    fn check_res(&self, id: TypeId, unique: bool) {
        let a = self.access;
        let ok = if unique { a.res_mut.contains(&id) } else { a.res.contains(&id) };
        assert!(
            ok,
            "par system `{}` accesses resource `{}` ({}) without declaring it in its Access",
            a.display_name(),
            a.type_name(id),
            if unique { "write" } else { "read" }
        );
    }

    /// Shared borrow of resource `T`. Panics if `T` was not declared with `Access::res` (or
    /// `res_mut`) or is missing.
    pub fn res<T: Send + Sync + 'static>(&self) -> Res<'_, T> {
        self.try_res::<T>().unwrap_or_else(|| panic!("resource `{}` is missing", std::any::type_name::<T>()))
    }

    /// Exclusive borrow of resource `T`. Panics if `T` was not declared with `Access::res_mut`
    /// or is missing.
    pub fn res_mut<T: Send + Sync + 'static>(&self) -> ResMut<'_, T> {
        self.try_res_mut::<T>().unwrap_or_else(|| panic!("resource `{}` is missing", std::any::type_name::<T>()))
    }

    /// Like [`res`](Self::res); `None` if the resource is missing.
    pub fn try_res<T: Send + Sync + 'static>(&self) -> Option<Res<'_, T>> {
        self.check_res(TypeId::of::<T>(), false);
        self.resources.read::<T>()
    }

    /// Like [`res_mut`](Self::res_mut); `None` if the resource is missing.
    pub fn try_res_mut<T: Send + Sync + 'static>(&self) -> Option<ResMut<'_, T>> {
        self.check_res(TypeId::of::<T>(), true);
        self.resources.write::<T>(self.this_run)
    }

    /// Input filtered by the UI capture flags ([`InputState::game_input`]).
    pub fn game_input(&self) -> crate::engine::input::GameInput<'_> {
        self.input.game_input()
    }

    /// Whether resource `T` was inserted or mutably dereferenced since this system's last run
    /// (`false` if missing). Not checked against the declared [`Access`].
    pub fn res_changed<T: Send + Sync + 'static>(&self) -> bool {
        self.resources.is_changed::<T>(self.last_run, self.this_run)
    }

    /// Events of type `T` readable this frame.
    pub fn events<T: Send + Sync + 'static>(&self) -> &Events<T> {
        self.events.get_or_empty::<T>()
    }

    /// Send an event; buffered, replayed in registration order when the batch merges, readable
    /// during the next frame.
    pub fn send<T: Send + Sync + 'static>(&self, ev: T) {
        self.sends.borrow_mut().push(Box::new(move |reg: &mut EventRegistry| reg.send(ev)));
    }

    /// This system's command buffer (spawns are deferred: no entity handle is returned).
    pub fn commands(&self) -> RefMut<'_, ParCommands> {
        self.commands.borrow_mut()
    }

    /// Run `f` on every item of query `Q`, in parallel batches of about `batch` entities.
    /// The batches are disjoint, so `f` may write the query items in place; it must not touch
    /// any other data.
    pub fn par_for_each<Q, F>(&self, batch: u32, f: F)
    where
        Q: Query,
        for<'q> Q::Item<'q>: Send,
        F: Fn(Q::Item<'_>) + Send + Sync,
    {
        let mut q = self.query::<Q>();
        if self.exec.threads() <= 1 {
            for item in &mut q {
                f(item);
            }
            return;
        }
        let mut batches: Vec<_> = q.iter_batched(batch.max(1)).collect();
        if batches.len() <= 1 {
            for b in batches {
                for item in b {
                    f(item);
                }
            }
            return;
        }
        let f = &f;
        let mut tasks: Vec<_> = batches
            .iter_mut()
            .map(|b| {
                move || {
                    for item in b.by_ref() {
                        f(item);
                    }
                }
            })
            .collect();
        let mut refs: Vec<&mut (dyn FnMut() + Send)> = tasks.iter_mut().map(|t| t as &mut (dyn FnMut() + Send)).collect();
        self.exec.run(&mut refs);
    }
}

// Mod-defined components in parallel systems (kept apart from the rest of `ParCtx`).
impl ParCtx<'_> {
    /// The bytes of the mod-defined component `type_id` of `e`. `Access` cannot declare a
    /// mod-defined component, so a parallel system may only read them, through this shared
    /// borrow of the column; hecs checks the borrow at run time and panics if another system
    /// of the batch holds it uniquely (it never does: only exclusive systems write them).
    pub fn dyn_get(&self, e: Entity, type_id: u32) -> Result<hecs::DynRef<'_>, crate::engine::types::CompError> {
        self.types.component(type_id)?.dyn_ref(self.world, e)
    }
}

#[cfg(test)]
mod payload_tests;

#[cfg(test)]
mod tests;
