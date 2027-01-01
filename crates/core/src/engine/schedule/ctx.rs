//! Schedule stage enum, per-system contexts and deferred schedule commands.

use hecs::{Component, DynamicBundle, Entity, Query, QueryBorrow, Tick, World};

use crate::engine::{
    WindowState, Windows,
    commands::Commands,
    events::{EventRegistry, Events},
    input::{GamepadState, InputState},
    order,
    parallel::{Access, Executor, ParCtx},
    resources::{Res, Resources},
    scripting::Scripting,
    time::Time,
    types::TypeRegistry,
};

/// When a system runs. See the frame order in `docs/design-io-and-loop.md` section 9.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Once, at the start of the first frame.
    Startup,
    PreUpdate,
    /// Zero or more times per frame from the fixed-step accumulator.
    FixedUpdate,
    Update,
    PostUpdate,
    RenderExtract,
    /// Once, when the engine is killed.
    Shutdown,
}

impl Stage {
    pub(crate) const COUNT: usize = 7;

    pub(super) fn index(self) -> usize {
        self as usize
    }
}

/// Borrowed view of the engine handed to every system.
pub struct Ctx<'a> {
    /// The game world. Query it freely; queue structural changes through `commands`
    /// (or [`Ctx::spawn`]) so they are applied after the stage.
    pub world: &'a mut World,
    /// Registered script-visible types (components and structs).
    pub types: &'a TypeRegistry,
    pub resources: &'a mut Resources,
    pub time: &'a Time,
    pub input: &'a InputState,
    pub gamepads: &'a GamepadState,
    /// The main window's state (same as `windows.main()`).
    pub window: &'a WindowState,
    /// Every window's state.
    pub windows: &'a Windows,
    pub commands: &'a mut Commands,
    /// The scripting runtime (host registry, loaded modules). Systems may register host
    /// functions or load modules; the script system itself runs first in `Stage::Update`.
    pub scripting: &'a mut Scripting,
    pub(super) events: &'a mut EventRegistry,
    /// The engine's executor (the script system runs its lanes through it).
    pub(crate) exec: &'a Executor,
    pub(super) last_run: Tick,
    pub(super) this_run: Tick,
}

impl<'a> Ctx<'a> {
    #[allow(clippy::too_many_arguments)] // one argument per borrowed engine part
    pub(crate) fn new(
        world: &'a mut World,
        types: &'a TypeRegistry,
        resources: &'a mut Resources,
        time: &'a Time,
        input: &'a InputState,
        gamepads: &'a GamepadState,
        windows: &'a Windows,
        commands: &'a mut Commands,
        scripting: &'a mut Scripting,
        events: &'a mut EventRegistry,
        exec: &'a Executor,
    ) -> Self {
        Self {
            world,
            types,
            resources,
            time,
            input,
            gamepads,
            window: windows.main(),
            windows,
            commands,
            scripting,
            events,
            exec,
            last_run: Tick::new(0),
            this_run: Tick::new(0),
        }
    }

    /// The change tick this system last ran at (`Tick::new(0)` before its first run, so the
    /// first run sees everything as added and changed). Only meaningful inside a system run
    /// by the schedule.
    pub fn last_run(&self) -> Tick {
        self.last_run
    }

    /// The change tick of this run: what `&mut T` / `Mut<T>` writes through [`Ctx::query`]
    /// stamp, and what the world's [`change_tick`](World::change_tick) equals while the system
    /// runs.
    pub fn this_run(&self) -> Tick {
        self.this_run
    }

    /// Query the world with this system's change ticks, so `Changed<T>` / `Added<T>` filters
    /// compare against its last run and `&mut T` stamps its tick:
    ///
    /// ```ignore
    /// for (e, t, _) in ctx.query::<(Entity, &Transform, Changed<Transform>)>().iter() { /* ... */ }
    /// ```
    ///
    /// Only components registered with `track_changes` report changes (`Transform` and
    /// `GlobalTransform` do); filters on an untracked component match everything.
    pub fn query<Q: Query>(&self) -> QueryBorrow<'_, Q> {
        self.world.query::<Q>().with_ticks(self.last_run, self.this_run)
    }

    /// Whether component `T` of `e` was added or changed since this system's last run.
    /// `true` for a component that does not track changes; `false` if `e` or `T` is missing.
    pub fn changed<T: Component>(&self, e: Entity) -> bool {
        self.world.is_changed::<T>(e, self.last_run).unwrap_or(false)
    }

    /// Input filtered by the UI capture flags ([`InputState::game_input`]).
    pub fn game_input(&self) -> crate::engine::input::GameInput<'_> {
        self.input.game_input()
    }

    /// Whether resource `T` was inserted or changed since this system's last run (`false` if
    /// missing). Changes are `ResMut` mutable derefs (parallel systems) and `Resources::get_mut`
    /// / `insert` (exclusive code).
    pub fn res_changed<T: Send + Sync + 'static>(&self) -> bool {
        self.resources.is_changed::<T>(self.last_run, self.this_run)
    }

    /// The bytes of the mod-defined component `type_id` (an id from the [`TypeRegistry`], e.g.
    /// `types.by_name("mod:coins/Health")`) of `e`. Holds a shared column borrow until dropped.
    /// Use [`TypeRegistry::view`] for field access by name.
    pub fn dyn_get(&self, e: Entity, type_id: u32) -> Result<hecs::DynRef<'_>, crate::engine::types::CompError> {
        self.types.component(type_id)?.dyn_ref(self.world, e)
    }

    /// Like [`dyn_get`](Self::dyn_get), for writing; stamps the component changed (if it tracks
    /// changes) with the world's current tick.
    pub fn dyn_get_mut(&mut self, e: Entity, type_id: u32) -> Result<hecs::DynRefMut<'_>, crate::engine::types::CompError> {
        self.types.component(type_id)?.dyn_ref_mut(self.world, e)
    }

    /// Events of type `T` readable this frame (empty if none were ever sent).
    pub fn events<T: Send + Sync + 'static>(&self) -> &Events<T> {
        self.events.get_or_empty::<T>()
    }

    /// Queue edits of the schedule: add, enable/disable or remove systems. They are applied at
    /// the end of the current stage, after the world commands, in queue order (see
    /// [`ScheduleCommands`]).
    pub fn schedule(&mut self) -> ScheduleCommands<'_> {
        ScheduleCommands { ops: self.commands.sched_ops() }
    }

    /// Spawn an entity with `bundle`: the entity is reserved now (the handle is valid for
    /// further commands at once) and gets its components when the stage's commands apply.
    pub fn spawn(&mut self, bundle: impl DynamicBundle) -> Entity {
        self.commands.spawn(self.world, bundle)
    }

    /// Send an event; readable by every system during the next frame.
    pub fn send<T: Send + Sync + 'static>(&mut self, ev: T) {
        self.events.send(ev);
    }

    /// Send an event that is readable **now**: by every system that runs later in this frame
    /// (and by the same system if it reads after sending). It stays readable until the next
    /// frame's event update drops it, like any readable event; it is never delivered twice.
    /// Use it for events produced by an input-like system early in the frame (for example UI
    /// signals); normal game events should use [`send`](Self::send).
    pub fn send_now<T: Send + Sync + 'static>(&mut self, ev: T) {
        self.events.get_mut::<T>().extend_readable(std::iter::once(ev));
    }

    /// [`send_now`](Self::send_now) for several events, in order.
    pub fn send_batch_now<T: Send + Sync + 'static>(&mut self, evs: impl IntoIterator<Item = T>) {
        self.events.get_mut::<T>().extend_readable(evs);
    }

    /// Send the registered script event `event` (`namespace.name`) with `payload` (exactly the
    /// size of its payload struct; empty for an event without payload). It is refused, and not
    /// queued, if the event is not registered or the size is wrong
    /// ([`ScriptEventError`](crate::engine::scripting::ScriptEventError)). Readable by scripts
    /// (`engine.events.read`) and by Rust systems ([`script_events`](Self::script_events))
    /// during the next frame. Rust sends do not count against the scripts' 4096 per frame cap.
    pub fn send_script_event(&mut self, event: &str, payload: &[u8]) -> Result<(), crate::engine::scripting::ScriptEventError> {
        self.scripting.check_event(event, payload.len())?;
        self.events.send(crate::engine::scripting::ScriptEvent { event: event.to_string(), payload: payload.to_vec() });
        Ok(())
    }

    /// Like [`send_script_event`](Self::send_script_event), but only module `module` receives it
    /// (the target and its reload generation are fixed now; other modules,
    /// [`script_events`](Self::script_events), and a later reload or unload of `module` never see
    /// it). Same checks and timing: readable by that module during the next frame.
    pub fn send_script_event_to(
        &mut self,
        module: crate::engine::scripting::ModuleId,
        event: &str,
        payload: &[u8],
    ) -> Result<(), crate::engine::scripting::ScriptEventError> {
        self.scripting.check_event(event, payload.len())?;
        if let Some(generation) = self.scripting.module_generation(module) {
            self.events.send(crate::engine::scripting::TargetedScriptEvent {
                module,
                generation,
                event: crate::engine::scripting::ScriptEvent { event: event.to_string(), payload: payload.to_vec() },
            });
        }
        Ok(())
    }

    /// Like [`send_script_event_to`](Self::send_script_event_to), but readable **now** (later in
    /// the same frame), like [`send_now`](Self::send_now). Only module `module` receives it (and
    /// only if it is still loaded at the same reload generation when scripts run); other modules
    /// and [`script_events`](Self::script_events) never see it. Stays readable until the next
    /// frame's event update drops it; never delivered twice.
    pub fn send_script_event_to_now(
        &mut self,
        module: crate::engine::scripting::ModuleId,
        event: &str,
        payload: &[u8],
    ) -> Result<(), crate::engine::scripting::ScriptEventError> {
        self.scripting.check_event(event, payload.len())?;
        if let Some(generation) = self.scripting.module_generation(module) {
            self.events.get_mut::<crate::engine::scripting::TargetedScriptEvent>().extend_readable(std::iter::once(
                crate::engine::scripting::TargetedScriptEvent {
                    module,
                    generation,
                    event: crate::engine::scripting::ScriptEvent { event: event.to_string(), payload: payload.to_vec() },
                },
            ));
        }
        Ok(())
    }

    /// The payloads of the script events `event` (`namespace.name`) readable this frame, in
    /// send order (sent by scripts or by Rust last frame). Entries whose size is not the
    /// registered payload size are skipped.
    pub fn script_events<'b>(&'b self, event: &'b str) -> impl Iterator<Item = &'b [u8]> + 'b {
        let size = self.scripting.event_payload_size(event);
        self.events::<crate::engine::scripting::ScriptEvent>()
            .iter()
            .filter(move |e| e.event == event && Some(e.payload.len()) == size)
            .map(|e| e.payload.as_slice())
    }
}

/// Read-only view handed to a system's run condition ([`SystemEntry::run_if`](super::SystemEntry::run_if)).
pub struct RunCtx<'a> {
    pub world: &'a World,
    pub types: &'a TypeRegistry,
    pub resources: &'a Resources,
    pub time: &'a Time,
    pub input: &'a InputState,
    pub gamepads: &'a GamepadState,
    pub window: &'a WindowState,
    pub windows: &'a Windows,
}

impl RunCtx<'_> {
    /// Shared access to the resource `T` (`None` if absent or currently mutably borrowed).
    pub fn res<T: Send + Sync + 'static>(&self) -> Option<Res<'_, T>> {
        self.resources.get::<T>()
    }
}

/// A run condition: evaluated on the main thread, in sorted system order, before a stage's
/// batches are formed; `false` skips the system for this run.
pub type RunIf = Box<dyn Fn(&RunCtx<'_>) -> bool + Send + Sync>;

/// A boxed exclusive system function (runs alone, on the calling thread).
pub type System = Box<dyn FnMut(&mut Ctx<'_>)>;

/// A boxed parallel system function (see [`ParCtx`]).
pub type ParSystem = Box<dyn FnMut(&ParCtx<'_>) + Send>;

/// What a deferred `add_system` carries.
pub(crate) enum NewKind {
    /// `Send` so the queue ([`Commands`]) stays `Send` (parallel systems queue into it too).
    Exclusive(Box<dyn FnMut(&mut Ctx<'_>) + Send>),
    Par {
        access: Access,
        f: ParSystem,
    },
}

/// A queued schedule edit, applied at the end of the stage (see [`ScheduleCommands`]).
pub(crate) enum ScheduleOp {
    Add { stage: Stage, kind: NewKind, name: &'static str, order: i32, enabled: bool, run_if: Option<RunIf> },
    SetEnabled(String, bool),
    Remove(String),
}

impl std::fmt::Debug for ScheduleOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScheduleOp::Add { stage, name, .. } => write!(f, "Add({stage:?}, {name})"),
            ScheduleOp::SetEnabled(n, on) => write!(f, "SetEnabled({n}, {on})"),
            ScheduleOp::Remove(n) => write!(f, "Remove({n})"),
        }
    }
}

/// Deferred schedule edits ([`Ctx::schedule`], [`ParCommands`](crate::engine::commands::ParCommands)): applied at the end of the
/// current stage, after the world commands, in queue order (parallel systems' queues merge in
/// sorted system order, like commands). A system added this way gets the next registration
/// index, so with an equal order number it runs after the earlier ones, from the next run of
/// its stage on (a `Startup` system added late never runs). Names that match nothing are
/// logged and skipped. Systems added late must be `Send` (they sit in the command queue).
pub struct ScheduleCommands<'a> {
    pub(crate) ops: &'a mut Vec<ScheduleOp>,
}

/// Handle to a queued `add_system`: set its order, name, enabled flag and run condition.
pub struct PendingSystem<'a> {
    ops: &'a mut Vec<ScheduleOp>,
}

impl PendingSystem<'_> {
    fn last(&mut self) -> (&mut i32, &mut &'static str, &mut bool, &mut Option<RunIf>) {
        match self.ops.last_mut() {
            Some(ScheduleOp::Add { order, name, enabled, run_if, .. }) => (order, name, enabled, run_if),
            _ => unreachable!("PendingSystem points at its Add op"),
        }
    }
    pub fn order(mut self, o: i32) -> Self {
        *self.last().0 = o;
        self
    }
    pub fn name(mut self, n: &'static str) -> Self {
        *self.last().1 = n;
        self
    }
    pub fn enabled(mut self, on: bool) -> Self {
        *self.last().2 = on;
        self
    }
    pub fn run_if(mut self, cond: impl Fn(&RunCtx<'_>) -> bool + Send + Sync + 'static) -> Self {
        *self.last().3 = Some(Box::new(cond));
        self
    }
}

impl ScheduleCommands<'_> {
    /// Queue adding an exclusive system to `stage`.
    pub fn add_system(&mut self, stage: Stage, f: impl FnMut(&mut Ctx<'_>) + Send + 'static) -> PendingSystem<'_> {
        let name = std::any::type_name_of_val(&f);
        self.ops.push(ScheduleOp::Add {
            stage,
            kind: NewKind::Exclusive(Box::new(f)),
            name,
            order: order::USER,
            enabled: true,
            run_if: None,
        });
        PendingSystem { ops: &mut *self.ops }
    }

    /// Queue adding a parallel system to `stage`.
    pub fn add_par_system(&mut self, stage: Stage, access: Access, f: impl FnMut(&ParCtx<'_>) + Send + 'static) -> PendingSystem<'_> {
        let name = std::any::type_name_of_val(&f);
        self.ops.push(ScheduleOp::Add {
            stage,
            kind: NewKind::Par { access, f: Box::new(f) },
            name,
            order: order::USER,
            enabled: true,
            run_if: None,
        });
        PendingSystem { ops: &mut *self.ops }
    }

    /// Queue enabling or disabling every system named `name`.
    pub fn set_enabled(&mut self, name: &str, enabled: bool) {
        self.ops.push(ScheduleOp::SetEnabled(name.to_string(), enabled));
    }

    /// Queue removing every system named `name`.
    pub fn remove(&mut self, name: &str) {
        self.ops.push(ScheduleOp::Remove(name.to_string()));
    }
}

/// The schedule edit methods of [`Engine`](crate::Engine) failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScheduleError {
    #[error("no system named `{0}`")]
    UnknownSystem(String),
}
