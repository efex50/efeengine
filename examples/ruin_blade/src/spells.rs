//! Read-only spell observation snapshot and `ruin_blade.spells` v1 script namespace.
//!
//! Frame order in `Stage::Update`:
//! - `-500`: menu update (`ui::menu_update`)
//! - `-450`: [`reset_spells_system`] clears per-frame events and the running flag
//! - `-400..-360`: player, enemy AI, combat (`mark_running`), coins, camera
//! - `-200`: publish snapshot from live bolts (even while paused)
//! - `-100`: scripts read the immutable published snapshot

use std::sync::{Arc, Mutex};

use efeengine_core::efevm::{ApiType, HostFn, HostOk, RegistryError};
use efeengine_core::prelude::*;

/// Game name recorded in the exported API index.
pub const GAME: &str = "ruin_blade";
/// Script namespace exposing read-only spell observations.
pub const NAMESPACE: &str = "ruin_blade.spells";
/// Script namespace API version.
pub const NAMESPACE_VERSION: u32 = 1;
/// Namespace owner recorded in the API index.
pub const OWNER: &str = "ruin_blade";

/// Spell owner code for player-cast magic bolts.
pub const OWNER_PLAYER: i32 = 1;
/// Spell owner code for enemy-cast magic orbs.
pub const OWNER_ENEMY: i32 = 2;

/// Event kind emitted when a magic bolt is spawned.
pub const EVENT_CAST: i32 = 1;
/// Event kind emitted when a magic bolt hits solid terrain or an actor.
pub const EVENT_HIT: i32 = 2;
/// Event kind emitted when a magic bolt expires (takes precedence over hit).
pub const EVENT_EXPIRED: i32 = 3;

/// Maximum number of live spells exposed in a published snapshot.
pub const MAX_ALIVE: usize = 256;
/// Maximum number of spell events exposed in a published snapshot.
pub const MAX_EVENTS: usize = 512;

/// Update order for clearing per-frame observations before gameplay systems.
pub const ORDER_RESET: i32 = -450;
/// Update order for the player system.
pub const ORDER_PLAYER: i32 = -400;
/// Update order for the enemy AI system.
pub const ORDER_ENEMY_AI: i32 = -390;
/// Update order for the combat system.
pub const ORDER_COMBAT: i32 = -380;
/// Update order for the coin and relic system.
pub const ORDER_COINS: i32 = -370;
/// Update order for the camera system.
pub const ORDER_CAMERA: i32 = -360;
/// Update order for publishing the spell snapshot before scripts run at `-100`.
pub const ORDER_PUBLISH: i32 = -200;

/// Monotonic session-unique spell identifier stored alongside `MagicBolt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpellId(pub i64);

/// Snapshot of a single magic bolt.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spell {
    /// Positive monotonic spell identifier within the session.
    pub id: i64,
    /// World-space position of the bolt.
    pub position: Vec2,
    /// World-space velocity of the bolt.
    pub velocity: Vec2,
    /// Owner code (`OWNER_PLAYER` or `OWNER_ENEMY`).
    pub owner: i32,
}

/// Snapshot of a single spell lifecycle event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpellEvent {
    /// Event kind (`EVENT_CAST`, `EVENT_HIT`, or `EVENT_EXPIRED`).
    pub kind: i32,
    /// Spell state at the moment the event occurred.
    pub spell: Spell,
}

/// Immutable per-frame spell observation snapshot exposed to scripts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpellSnapshot {
    /// Incremented on sanctuary rest and run reset.
    pub epoch: i64,
    /// True when the combat system executed during this frame.
    pub running: bool,
    /// Live spells ordered by ascending `id`, capped at [`MAX_ALIVE`].
    pub alive: Vec<Spell>,
    /// Events recorded during this frame in simulation order, capped at [`MAX_EVENTS`].
    pub events: Vec<SpellEvent>,
}

/// Shared handle to the latest published immutable [`SpellSnapshot`].
#[derive(Clone, Default)]
pub struct PublishedSpells(Arc<Mutex<Arc<SpellSnapshot>>>);

impl PublishedSpells {
    /// Return a cloned reference to the latest published snapshot without consuming it.
    pub fn get(&self) -> Arc<SpellSnapshot> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, snapshot: Arc<SpellSnapshot>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
    }
}

/// Resource accumulating spell observations for the current frame.
pub struct SpellState {
    next_id: i64,
    epoch: i64,
    frame_running: bool,
    events: Vec<SpellEvent>,
    published: PublishedSpells,
}

impl Default for SpellState {
    fn default() -> Self {
        Self { next_id: 1, epoch: 0, frame_running: false, events: Vec::new(), published: PublishedSpells::default() }
    }
}

impl SpellState {
    /// Convert a bolt's `from_player` flag into its script owner code.
    pub fn owner_of(from_player: bool) -> i32 {
        if from_player { OWNER_PLAYER } else { OWNER_ENEMY }
    }

    /// Return a shared handle to the published snapshot.
    pub fn published(&self) -> PublishedSpells {
        self.published.clone()
    }

    /// Return the latest published snapshot.
    pub fn snapshot(&self) -> Arc<SpellSnapshot> {
        self.published.get()
    }

    /// Return the current epoch counter.
    pub fn epoch(&self) -> i64 {
        self.epoch
    }

    /// Allocate the next monotonic positive spell identifier (never recycled).
    pub fn alloc_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    /// Clear per-frame events and reset the running flag before gameplay systems run.
    pub fn begin_frame(&mut self) {
        self.frame_running = false;
        self.events.clear();
    }

    /// Mark that gameplay combat executed during the current frame.
    ///
    /// Core evaluates all `run_if` conditions before `menu_update` can open a menu, so tracking
    /// execution here ensures a hit in the frame a menu opens is still published with `running()`.
    pub fn mark_running(&mut self) {
        self.frame_running = true;
    }

    /// Record a spell lifecycle event if below [`MAX_EVENTS`].
    pub fn record(&mut self, kind: i32, spell: Spell) {
        if self.events.len() < MAX_EVENTS {
            self.events.push(SpellEvent { kind, spell });
        }
    }

    /// Allocate a spell ID, record a [`EVENT_CAST`] event, and return its [`SpellId`].
    pub fn spawn_cast(&mut self, position: Vec2, velocity: Vec2, from_player: bool) -> SpellId {
        let id = self.alloc_id();
        self.record(EVENT_CAST, Spell { id, position, velocity, owner: Self::owner_of(from_player) });
        SpellId(id)
    }

    /// Increment the epoch on sanctuary rest or run reset and drop pending observations.
    ///
    /// Does not reset `next_id`, so spell IDs remain unique across the entire session.
    pub fn reset_epoch(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
        self.frame_running = false;
        self.events.clear();
        self.published.set(Arc::new(SpellSnapshot { epoch: self.epoch, running: false, alive: Vec::new(), events: Vec::new() }));
    }

    /// Sort live spells by ID, cap at [`MAX_ALIVE`], and publish an immutable snapshot.
    pub fn publish(&self, mut alive: Vec<Spell>) {
        alive.sort_by_key(|s| s.id);
        alive.truncate(MAX_ALIVE);
        self.published.set(Arc::new(SpellSnapshot { epoch: self.epoch, running: self.frame_running, alive, events: self.events.clone() }));
    }
}

/// Clear per-frame spell events and reset the running flag before gameplay runs.
pub fn reset_spells_system(cx: &mut Ctx<'_>) {
    if let Some(state) = cx.resources.get_mut::<SpellState>() {
        state.begin_frame();
    }
}

fn alive_at(snap: &SpellSnapshot, raw: i32) -> Option<&Spell> {
    usize::try_from(raw).ok().and_then(|i| snap.alive.get(i))
}

fn event_at(snap: &SpellSnapshot, raw: i32) -> Option<&SpellEvent> {
    usize::try_from(raw).ok().and_then(|i| snap.events.get(i))
}

fn register_idx_i32<F>(engine: &mut Engine, name: &str, doc: &str, handle: &PublishedSpells, read: F) -> Result<(), RegistryError>
where
    F: Fn(&SpellSnapshot, i32) -> i32 + Send + Sync + 'static,
{
    let h = handle.clone();
    engine.register_host_fn(HostFn::new(NAMESPACE, name).doc(doc).param("i", ApiType::I32).result(name, ApiType::I32), move |_c, a, r| {
        let snap = h.get();
        r.set_i32(0, read(&snap, a.i32(0)?))?;
        Ok(HostOk::Continue)
    })
}

fn register_idx_i64<F>(engine: &mut Engine, name: &str, doc: &str, handle: &PublishedSpells, read: F) -> Result<(), RegistryError>
where
    F: Fn(&SpellSnapshot, i32) -> i64 + Send + Sync + 'static,
{
    let h = handle.clone();
    engine.register_host_fn(HostFn::new(NAMESPACE, name).doc(doc).param("i", ApiType::I32).result(name, ApiType::I64), move |_c, a, r| {
        let snap = h.get();
        r.set_i64(0, read(&snap, a.i32(0)?))?;
        Ok(HostOk::Continue)
    })
}

fn register_idx_f32<F>(engine: &mut Engine, name: &str, doc: &str, handle: &PublishedSpells, read: F) -> Result<(), RegistryError>
where
    F: Fn(&SpellSnapshot, i32) -> f32 + Send + Sync + 'static,
{
    let h = handle.clone();
    engine.register_host_fn(HostFn::new(NAMESPACE, name).doc(doc).param("i", ApiType::I32).result(name, ApiType::F32), move |_c, a, r| {
        let snap = h.get();
        r.set_f32(0, read(&snap, a.i32(0)?))?;
        Ok(HostOk::Continue)
    })
}

/// Register the read-only `ruin_blade.spells` v1 namespace bound to `published`.
///
/// Safe to call during startup before `EFE_API_EXPORT`; host closures capture only the immutable
/// snapshot handle and receive no world access.
pub fn register(engine: &mut Engine, published: &PublishedSpells) -> Result<(), RegistryError> {
    engine.set_game_name(GAME);
    engine.define_namespace(
        NAMESPACE,
        NAMESPACE_VERSION,
        OWNER,
        "Read-only snapshot of live magic bolts and spell events in Ruin Blade.",
    )?;

    let h = published.clone();
    engine.register_host_fn(
        HostFn::new(NAMESPACE, "running")
            .doc("True if combat simulation ran during the latest published frame.")
            .result("running", ApiType::Bool),
        move |_c, _a, r| {
            r.set_bool(0, h.get().running)?;
            Ok(HostOk::Continue)
        },
    )?;

    let h = published.clone();
    engine.register_host_fn(
        HostFn::new(NAMESPACE, "epoch").doc("Session epoch, incremented on sanctuary rest and run reset.").result("epoch", ApiType::I64),
        move |_c, _a, r| {
            r.set_i64(0, h.get().epoch)?;
            Ok(HostOk::Continue)
        },
    )?;

    let h = published.clone();
    engine.register_host_fn(
        HostFn::new(NAMESPACE, "count")
            .doc("Number of live spells in the published snapshot (capped at 256).")
            .result("count", ApiType::I32),
        move |_c, _a, r| {
            r.set_i32(0, h.get().alive.len() as i32)?;
            Ok(HostOk::Continue)
        },
    )?;

    register_idx_i64(engine, "id", "Positive monotonic ID of live spell `i`, or 0 if out of range.", published, |s, i| {
        alive_at(s, i).map_or(0, |sp| sp.id)
    })?;
    register_idx_i32(engine, "owner", "Owner of live spell `i` (1 player, 2 enemy), or 0 if out of range.", published, |s, i| {
        alive_at(s, i).map_or(0, |sp| sp.owner)
    })?;
    register_idx_f32(engine, "x", "World X position of live spell `i`, or 0.0 if out of range.", published, |s, i| {
        alive_at(s, i).map_or(0.0, |sp| sp.position.x)
    })?;
    register_idx_f32(engine, "y", "World Y position of live spell `i`, or 0.0 if out of range.", published, |s, i| {
        alive_at(s, i).map_or(0.0, |sp| sp.position.y)
    })?;
    register_idx_f32(engine, "vx", "World X velocity of live spell `i`, or 0.0 if out of range.", published, |s, i| {
        alive_at(s, i).map_or(0.0, |sp| sp.velocity.x)
    })?;
    register_idx_f32(engine, "vy", "World Y velocity of live spell `i`, or 0.0 if out of range.", published, |s, i| {
        alive_at(s, i).map_or(0.0, |sp| sp.velocity.y)
    })?;

    let h = published.clone();
    engine.register_host_fn(
        HostFn::new(NAMESPACE, "event_count")
            .doc("Number of spell events in the published snapshot (capped at 512).")
            .result("event_count", ApiType::I32),
        move |_c, _a, r| {
            r.set_i32(0, h.get().events.len() as i32)?;
            Ok(HostOk::Continue)
        },
    )?;

    register_idx_i32(engine, "event_kind", "Kind of event `i` (1 cast, 2 hit, 3 expired), or 0 if out of range.", published, |s, i| {
        event_at(s, i).map_or(0, |ev| ev.kind)
    })?;
    register_idx_i64(engine, "event_id", "Spell ID of event `i`, or 0 if out of range.", published, |s, i| {
        event_at(s, i).map_or(0, |ev| ev.spell.id)
    })?;
    register_idx_i32(engine, "event_owner", "Spell owner of event `i` (1 player, 2 enemy), or 0 if out of range.", published, |s, i| {
        event_at(s, i).map_or(0, |ev| ev.spell.owner)
    })?;
    register_idx_f32(engine, "event_x", "World X position of event `i`, or 0.0 if out of range.", published, |s, i| {
        event_at(s, i).map_or(0.0, |ev| ev.spell.position.x)
    })?;
    register_idx_f32(engine, "event_y", "World Y position of event `i`, or 0.0 if out of range.", published, |s, i| {
        event_at(s, i).map_or(0.0, |ev| ev.spell.position.y)
    })?;
    register_idx_f32(engine, "event_vx", "World X velocity of event `i`, or 0.0 if out of range.", published, |s, i| {
        event_at(s, i).map_or(0.0, |ev| ev.spell.velocity.x)
    })?;
    register_idx_f32(engine, "event_vy", "World Y velocity of event `i`, or 0.0 if out of range.", published, |s, i| {
        event_at(s, i).map_or(0.0, |ev| ev.spell.velocity.y)
    })?;

    Ok(())
}

/// Insert [`SpellState`], register `ruin_blade.spells` v1, and schedule the `-450` reset system.
pub fn setup(engine: &mut Engine) {
    let state = SpellState::default();
    let published = state.published();
    engine.insert_resource(state);
    register(engine, &published).expect("register ruin_blade.spells");
    engine.add_system(Stage::Update, reset_spells_system).order(ORDER_RESET).name("ruin_blade_spells_reset");
}
