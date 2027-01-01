//! `ScriptHost`: the host state every script call sees (`HostRegistry<ScriptHost>`), and the
//! table of loaded modules used for cross-module calls.

mod run;
mod slot;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use hecs::{Entity, World};

pub(crate) use self::run::{CopyIn, ProvideCall};
#[cfg(not(target_family = "wasm"))]
pub(crate) use self::slot::Watch;
pub(crate) use self::slot::{
    CallResults, FrameView, MAX_EVENTS, MAX_LOG_LINES, MAX_POOL, MIN_POOL, ModuleSlot, RunError, format_trap, function_name, seed_for,
};
use super::types::{LogLevel, LogLine, ModuleId, ScriptEvent, ScriptEventError, SpawnedBy};
use crate::engine::{
    commands::Commands,
    input::InputState,
    time::Time,
    types::{CompError, TypeRegistry},
};

/// The state host functions see while a lane of scripts runs (the `H` of the VM).
///
/// Every lane has its own value: the world is the frozen snapshot ([`FrameView`]); `set` is
/// buffered (with read-your-own-writes) and applied at the merge, structural changes go through
/// `commands`, spawns come from a pre-reserved pool per module. Nothing here is shared between
/// lanes, so lanes can run on different threads without any ordering dependence.
pub struct ScriptHost {
    pub(crate) frame: Arc<FrameView>,
    /// Index of this lane in `Scripting::lanes`.
    pub(crate) lane_id: usize,
    /// Shared map from module id to `(lane_id, local_slot_index)`.
    pub(crate) module_owner: Arc<[(u32, u32)]>,
    /// The slots of this lane's modules only (dense; `None` only while outside a script phase).
    pub(crate) slots: Vec<Option<ModuleSlot>>,
    /// Buffered `engine.world.set` calls, in call order.
    pub(crate) writes: Vec<(Entity, u32, Vec<u8>)>,
    /// Latest entry of `writes` per `(entity, component)`, for read-your-own-writes.
    pub(crate) write_index: HashMap<(Entity, u32), usize>,
    /// While true, pending `init`s stay pending (the editor is frozen in Edit / Pause).
    pub(crate) defer_init: bool,
    pub(crate) commands: Commands,
    /// New `Script.state` values, applied at the merge.
    pub(crate) script_state: Vec<(Entity, i64)>,
    /// Script events sent this frame (readable next frame), capped per lane.
    pub(crate) events_out: Vec<ScriptEvent>,
    /// Sends refused by the cap in this lane.
    pub(crate) dropped_events: usize,
    pub(crate) logs: Vec<LogLine>,
    /// `(key, text)` warnings that are logged once per key (deduplicated at the merge).
    pub(crate) warns: Vec<(String, String)>,
    /// Spawns refused because the module's pool was empty, per module.
    pub(crate) overflow: BTreeMap<ModuleId, u64>,
    pub(crate) current: Option<ModuleId>,
    /// Reusable temporary buffers for cross-mod calls that copy slice/struct arguments.
    pub(crate) provide_scratch: Vec<super::provides::ProvideScratch>,
}

impl ScriptHost {
    pub(crate) fn lane(frame: Arc<FrameView>, lane_id: usize, module_owner: Arc<[(u32, u32)]>, slots_cap: usize, defer_init: bool) -> Self {
        ScriptHost {
            frame,
            lane_id,
            module_owner,
            slots: Vec::with_capacity(slots_cap),
            writes: Vec::new(),
            write_index: HashMap::new(),
            defer_init,
            commands: Commands::new(),
            script_state: Vec::new(),
            events_out: Vec::new(),
            dropped_events: 0,
            logs: Vec::new(),
            warns: Vec::new(),
            overflow: BTreeMap::new(),
            current: None,
            provide_scratch: Vec::new(),
        }
    }

    /// Clears per-frame output buffers while retaining allocations for reuse in the next frame.
    pub(crate) fn prepare_for_frame(&mut self, frame: Arc<FrameView>, lane_id: usize, module_owner: Arc<[(u32, u32)]>, defer_init: bool) {
        self.frame = frame;
        self.lane_id = lane_id;
        self.module_owner = module_owner;
        self.defer_init = defer_init;
        self.slots.clear();
        self.writes.clear();
        self.write_index.clear();
        self.script_state.clear();
        self.events_out.clear();
        self.dropped_events = 0;
        self.logs.clear();
        self.warns.clear();
        self.overflow.clear();
        self.current = None;
    }

    /// Releases this lane's reference to the active frame snapshot, keeping buffer capacities.
    pub(crate) fn release_frame(&mut self, empty: Arc<FrameView>) {
        self.frame = empty;
    }

    /// Local slot index of module `id` if it belongs to this lane.
    pub(crate) fn local_index(&self, id: ModuleId) -> Option<usize> {
        let &(lane, local) = self.module_owner.get(id.0 as usize)?;
        (lane as usize == self.lane_id).then_some(local as usize)
    }

    /// Local slot index of module `id`, or the reason it is not available.
    pub(crate) fn slot_index(&self, id: ModuleId) -> Result<usize, RunError> {
        let Some(&(lane, local)) = self.module_owner.get(id.0 as usize) else {
            return Err(RunError::NoModule);
        };
        if lane as usize != self.lane_id {
            return Err(RunError::OtherLane(self.frame.module_names.get(id.0 as usize).cloned().unwrap_or_default()));
        }
        let local = local as usize;
        if self.slots.get(local).and_then(Option::as_ref).is_some() { Ok(local) } else { Err(RunError::NoModule) }
    }

    /// The slot of module `id` if it belongs to this lane.
    pub(crate) fn slot(&self, id: ModuleId) -> Option<&ModuleSlot> {
        let local = self.local_index(id)?;
        self.slots.get(local).and_then(Option::as_ref)
    }

    /// The mutable slot of module `id` if it belongs to this lane.
    pub(crate) fn slot_mut(&mut self, id: ModuleId) -> Option<&mut ModuleSlot> {
        let local = self.local_index(id)?;
        self.slots.get_mut(local).and_then(Option::as_mut)
    }

    /// The slot of module `id`, or the reason it is not available.
    pub(crate) fn slot_checked(&self, id: ModuleId) -> Result<&ModuleSlot, RunError> {
        let local = self.slot_index(id)?;
        Ok(self.slots[local].as_ref().expect("checked above"))
    }

    pub(crate) fn take_provide_scratch(&mut self) -> super::provides::ProvideScratch {
        self.provide_scratch.pop().unwrap_or_default()
    }

    pub(crate) fn return_provide_scratch(&mut self, scratch: super::provides::ProvideScratch) {
        if self.provide_scratch.len() < 8 {
            self.provide_scratch.push(scratch);
        }
    }

    /// The next pseudo-random 64 bits of the current module's stream (xorshift64*; never 0).
    pub(crate) fn next_random(&mut self) -> u64 {
        let Some(id) = self.current else { return 0 };
        let Some(slot) = self.slot_mut(id) else { return 0 };
        let mut x = slot.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        slot.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Reseed the current module's `engine.random` stream. Seed 0 is mapped to a fixed non-zero value.
    pub(crate) fn seed_random(&mut self, seed: u64) {
        if let Some(id) = self.current
            && let Some(slot) = self.slot_mut(id)
        {
            slot.rng = if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed };
        }
    }

    /// The world snapshot (the state at the start of the script phase; empty outside it).
    pub fn world(&self) -> &World {
        &self.frame.world
    }

    /// Overwrite, in place, the existing component `id` of `e` with `bytes`. Buffered: the
    /// write is applied when the lanes merge, but this lane reads it back at once (reading your
    /// own writes); other lanes see the start-of-phase value. The checks run against the
    /// snapshot (structure is frozen during the phase, so they still hold at the merge).
    pub fn set_component(&mut self, e: Entity, id: u32, bytes: &[u8]) -> Result<(), CompError> {
        let frame = self.frame.clone();
        if !frame.world.contains(e) {
            return Err(CompError::NoEntity);
        }
        let entry = frame.types.component(id)?;
        if !entry.has(&frame.world, e) {
            return Err(CompError::Missing(entry.name().to_string()));
        }
        if bytes.len() != entry.size() as usize {
            return Err(CompError::WrongSize { name: entry.name().to_string(), expected: entry.size(), got: bytes.len() });
        }
        self.write_index.insert((e, id), self.writes.len());
        self.writes.push((e, id, bytes.to_vec()));
        Ok(())
    }

    /// The bytes of component `id` of `e`: this lane's latest buffered write, else the snapshot.
    pub(crate) fn read_component(&self, e: Entity, id: u32) -> Result<Vec<u8>, CompError> {
        let entry = self.frame.types.component(id)?;
        if !self.frame.world.contains(e) {
            return Err(CompError::NoEntity);
        }
        if let Some(&i) = self.write_index.get(&(e, id)) {
            return Ok(self.writes[i].2.clone());
        }
        let mut buf = vec![0u8; entry.size() as usize];
        entry.read(&self.frame.world, e, &mut buf)?;
        Ok(buf)
    }

    /// Deferred world changes; applied after the stage, in order.
    pub fn commands_mut(&mut self) -> &mut Commands {
        &mut self.commands
    }

    /// Take an entity from the current module's pre-reserved spawn pool and queue making it
    /// alive (empty). `None` when the pool is empty (counted as an overflow, warned once per
    /// frame and module) or no module is running.
    pub fn spawn(&mut self) -> Option<Entity> {
        let id = self.current?;
        let e = self.slot_mut(id).and_then(|s| s.spawn_pool.pop_front());
        match e {
            Some(e) => {
                self.commands.spawn_reserved_with(e, (SpawnedBy::new(id),));
                Some(e)
            }
            None => {
                let n = self.overflow.entry(id).or_insert(0);
                *n += 1;
                if *n == 1 {
                    let name = self.module_name(id).unwrap_or("?").to_string();
                    self.log(
                        LogLevel::Warn,
                        format!(
                            "[{name}] spawn pool is empty; engine.world.spawn returns the null handle (the pool grows for the next frame)"
                        ),
                    );
                }
                None
            }
        }
    }

    pub fn types(&self) -> &TypeRegistry {
        &self.frame.types
    }

    /// A copy of the engine's time for this frame.
    pub fn time(&self) -> &Time {
        &self.frame.time
    }

    /// A copy of the engine's input state for this frame.
    pub fn input(&self) -> &InputState {
        &self.frame.input
    }

    /// Broadcast script events readable this frame. Events sent to one module
    /// ([`Ctx::send_script_event_to`](crate::engine::schedule::Ctx::send_script_event_to),
    /// [`Ctx::send_script_event_to_now`](crate::engine::schedule::Ctx::send_script_event_to_now))
    /// are not included; [`events_named`](Self::events_named) yields them for the module they
    /// target.
    pub fn events(&self) -> &[ScriptEvent] {
        &self.frame.events_in
    }

    /// The payloads of the script events `event` (`namespace.name`) readable this frame, in
    /// send order: the broadcast ones, then those sent to the running module with
    /// `send_script_event_to` or `send_script_event_to_now`. Entries whose length differs from
    /// the registered payload size are skipped.
    pub fn events_named<'a>(&'a self, event: &'a str) -> impl Iterator<Item = &'a [u8]> + 'a {
        let size = self.frame.event_sizes.get(event).copied();
        let me = self.current.map(|m| m.0);
        let broadcast = self.frame.events_in.iter();
        let targeted = self.frame.events_to.iter().filter(move |(m, _)| Some(*m) == me).map(|(_, e)| e);
        broadcast.chain(targeted).filter(move |e| e.event == event && Some(e.payload.len()) == size).map(|e| e.payload.as_slice())
    }

    /// Send the script event `event` (`namespace.name`, registered) with `payload` (exactly the
    /// registered payload struct's size; empty for an event without payload); readable next
    /// frame by scripts and Rust systems. An unregistered event or a payload of the wrong size
    /// is refused. Counts against the 4096 events per frame cap like a script's send: beyond
    /// it the event is dropped (and counted, `Scripting::dropped_events_last_frame`), which is
    /// not an error. The cap is applied when the lanes merge, in lane order.
    pub fn send_event(&mut self, event: &str, payload: &[u8]) -> Result<(), ScriptEventError> {
        match self.frame.event_sizes.get(event) {
            None => return Err(ScriptEventError::Unknown { event: event.to_string() }),
            Some(&n) if n != payload.len() => {
                return Err(ScriptEventError::Payload { event: event.to_string(), expected: n, got: payload.len() });
            }
            Some(_) => {}
        }
        self.queue_event(ScriptEvent { event: event.to_string(), payload: payload.to_vec() });
        Ok(())
    }

    /// Whether scripts may not send the event `qualified` (see `Scripting::set_host_only_event`).
    pub(crate) fn is_host_only_event(&self, qualified: &str) -> bool {
        self.frame.host_only.contains(qualified)
    }

    /// Queue an already checked event, or count it as dropped over the cap.
    pub(crate) fn queue_event(&mut self, ev: ScriptEvent) {
        if self.events_out.len() < MAX_EVENTS {
            self.events_out.push(ev);
        } else {
            self.dropped_events += 1;
        }
    }

    /// The module whose code is running now, if any.
    pub fn current_module(&self) -> Option<ModuleId> {
        self.current
    }

    /// Whether module `id` is a mod, that is, limited to the namespaces of its grant (a game
    /// module may import anything). Host functions of plugins use this for their own access rules.
    pub fn is_mod(&self, id: ModuleId) -> bool {
        self.slot(id).is_some_and(|s| s.allowed.is_some())
    }

    /// Name of module `id`.
    pub fn module_name(&self, id: ModuleId) -> Option<&str> {
        self.frame.module_names.get(id.0 as usize).map(String::as_str)
    }

    /// Reload generation of module `id` (if loaded in this lane). Changes on every in-place
    /// reload, so plugins can drop handles and state from an older instance.
    pub fn module_generation(&self, id: ModuleId) -> Option<u64> {
        self.slot(id).filter(|s| s.loaded).map(|s| s.generation)
    }

    /// Log a line (emitted through the engine logger after the stage).
    pub fn log(&mut self, level: LogLevel, text: impl Into<String>) {
        if self.logs.len() < MAX_LOG_LINES {
            self.logs.push(LogLine { level, text: text.into() });
        }
    }

    /// A warning logged once per `key` (ever), however many lanes ask.
    pub(crate) fn warn_once(&mut self, key: String, text: String) {
        self.warns.push((key, text));
    }
}
