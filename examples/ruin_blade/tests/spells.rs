//! Integration tests for `ruin_blade`'s spell observation snapshot, system ordering, and
//! `ruin_blade.spells` v1 script namespace.

use std::collections::BTreeMap;

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efa::asm::MemSource;
use efeengine_core::efevm::{ApiIndex, ApiType};
use efeengine_core::input::{InputEvent, InputEventKind};
use efeengine_core::mods::LoadInput;
use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efeengine_ui::UiTest;
use ruin_blade::map::EnemyKind;
use ruin_blade::spells::{
    EVENT_CAST, EVENT_EXPIRED, EVENT_HIT, MAX_ALIVE, MAX_EVENTS, NAMESPACE, NAMESPACE_VERSION, OWNER, OWNER_ENEMY, OWNER_PLAYER, Spell,
    SpellId, SpellState,
};
use ruin_blade::ui::{self, Menu, Screen};
use ruin_blade::{Enemy, Game, MagicBolt, Player, setup};

const DT: f64 = 1.0 / 60.0;

fn ui_game(start_playing: bool) -> UiTest {
    UiTest::new(|e| {
        setup(e);
        ui::setup(e, start_playing);
    })
}

fn key(t: &mut UiTest, k: KeyCode, down: bool) {
    let kind = if down { InputEventKind::key_pressed(k) } else { InputEventKind::key_released(k) };
    t.engine.inject(InputEvent::new(kind));
}

fn tap(t: &mut UiTest, k: KeyCode) {
    key(t, k, true);
    t.step(1);
    key(t, k, false);
    t.step(1);
}

fn clear_enemies(t: &mut UiTest) {
    let list: Vec<Entity> = t.engine.world().query::<(Entity, &Enemy)>().iter().flat_map(|(e, en)| [e, en.hp_bar]).collect();
    for e in list {
        let _ = t.engine.world_mut().despawn(e);
    }
}

fn clear_bolts(t: &mut UiTest) {
    let list: Vec<Entity> = t.engine.world().query::<(Entity, &MagicBolt)>().iter().map(|(e, _)| e).collect();
    for e in list {
        let _ = t.engine.world_mut().despawn(e);
    }
}

fn spawn_tracked_bolt(t: &mut UiTest, pos: Vec2, vel: Vec2, life: f32, from_player: bool) -> (Entity, SpellId) {
    let id = t.engine.resources_mut().get_mut::<SpellState>().expect("SpellState").spawn_cast(pos, vel, from_player);
    let e = t.engine.world_mut().spawn((Transform::from_position(pos), MagicBolt { vel, damage: 10, life, from_player }, id));
    (e, id)
}

#[test]
fn api_index_exports_exact_spells_namespace() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    setup(&mut engine);
    let api = ApiIndex::from_json(&engine.export_api_index()).expect("exported api index parses");

    assert_eq!(api.game, "ruin_blade");
    let ns = api.namespaces.iter().find(|n| n.name == NAMESPACE).expect("ruin_blade.spells namespace");
    assert_eq!(ns.version, NAMESPACE_VERSION);
    assert_eq!(ns.owner, OWNER);

    let got: BTreeMap<&str, (Vec<ApiType>, Vec<ApiType>)> = api
        .functions
        .iter()
        .filter(|f| f.namespace == NAMESPACE)
        .map(|f| (f.name.as_str(), (f.params.iter().map(|p| p.ty.clone()).collect(), f.results.iter().map(|r| r.ty.clone()).collect())))
        .collect();

    let expected: BTreeMap<&str, (Vec<ApiType>, Vec<ApiType>)> = BTreeMap::from([
        ("running", (vec![], vec![ApiType::Bool])),
        ("epoch", (vec![], vec![ApiType::I64])),
        ("count", (vec![], vec![ApiType::I32])),
        ("id", (vec![ApiType::I32], vec![ApiType::I64])),
        ("owner", (vec![ApiType::I32], vec![ApiType::I32])),
        ("x", (vec![ApiType::I32], vec![ApiType::F32])),
        ("y", (vec![ApiType::I32], vec![ApiType::F32])),
        ("vx", (vec![ApiType::I32], vec![ApiType::F32])),
        ("vy", (vec![ApiType::I32], vec![ApiType::F32])),
        ("event_count", (vec![], vec![ApiType::I32])),
        ("event_kind", (vec![ApiType::I32], vec![ApiType::I32])),
        ("event_id", (vec![ApiType::I32], vec![ApiType::I64])),
        ("event_owner", (vec![ApiType::I32], vec![ApiType::I32])),
        ("event_x", (vec![ApiType::I32], vec![ApiType::F32])),
        ("event_y", (vec![ApiType::I32], vec![ApiType::F32])),
        ("event_vx", (vec![ApiType::I32], vec![ApiType::F32])),
        ("event_vy", (vec![ApiType::I32], vec![ApiType::F32])),
    ]);

    assert_eq!(got, expected);
}

#[test]
fn same_frame_cast_and_wall_hit_and_monotonic_ids() {
    let mut t = ui_game(true);
    clear_enemies(&mut t);
    t.step(1);

    let player_e = t.resource::<Game>().player;
    // Place the player right of the left wall (tx=0 spans x=0..16), facing left.
    {
        let mut q = t.engine.world_mut().query_one::<(&mut Transform, &mut Player)>(player_e);
        let (tr, pl) = q.get().unwrap();
        tr.position = Vec2::new(30.0, 42.0);
        pl.facing = -1.0;
        pl.vel = Vec2::ZERO;
        pl.magic_cd = 0.0;
    }
    t.engine.resources_mut().get_mut::<Game>().unwrap().stats.mp = 60.0;

    key(&mut t, KeyCode::K, true);
    t.step(1);
    key(&mut t, KeyCode::K, false);

    let snap = t.resource::<SpellState>().snapshot();
    assert!(snap.running);
    assert!(snap.alive.is_empty(), "bolt that hits wall in same frame must not remain alive");
    assert_eq!(snap.events.len(), 2, "expected Cast + Hit in same frame: {snap:?}");

    let cast = snap.events[0];
    let hit = snap.events[1];
    assert_eq!(cast.kind, EVENT_CAST);
    assert_eq!(hit.kind, EVENT_HIT);
    assert_eq!(cast.spell.id, 1);
    assert_eq!(hit.spell.id, 1);
    assert_eq!(cast.spell.owner, OWNER_PLAYER);
    assert_eq!(hit.spell.owner, OWNER_PLAYER);
    assert!((cast.spell.position.x - 18.0).abs() < 0.01, "spawn pos: {:?}", cast.spell.position);
    assert!(cast.spell.velocity.x < 0.0);
    let expected_hit = cast.spell.position + cast.spell.velocity * (DT as f32);
    assert!(hit.spell.position.distance(expected_hit) < 0.01, "hit pos {:?} != {expected_hit:?}", hit.spell.position);
    assert!(t.resource::<Game>().map.is_solid_at(hit.spell.position));

    // A second cast away from the wall gets id 2 and stays alive.
    {
        let mut q = t.engine.world_mut().query_one::<(&mut Transform, &mut Player)>(player_e);
        let (tr, pl) = q.get().unwrap();
        tr.position = Vec2::new(88.0, 42.0);
        pl.facing = 1.0;
        pl.vel = Vec2::ZERO;
        pl.magic_cd = 0.0;
    }
    key(&mut t, KeyCode::K, true);
    t.step(1);
    key(&mut t, KeyCode::K, false);

    let snap = t.resource::<SpellState>().snapshot();
    assert_eq!(snap.events.len(), 1);
    assert_eq!(snap.events[0].kind, EVENT_CAST);
    assert_eq!(snap.events[0].spell.id, 2);
    assert_eq!(snap.alive.len(), 1);
    assert_eq!(snap.alive[0].id, 2);
    assert_eq!(snap.alive[0].owner, OWNER_PLAYER);
}

#[test]
fn enemy_hit_player_hit_and_expiry_precedence() {
    let mut t = ui_game(true);
    t.step(1);

    // 1) Keep only one Stalker and hit it with a player bolt.
    let target = t
        .engine
        .world()
        .query::<(Entity, &Transform, &Enemy)>()
        .iter()
        .find(|(_, _, en)| en.kind == EnemyKind::Stalker)
        .map(|(e, tr, en)| (e, en.hp_bar, tr.position))
        .expect("stalker");
    let drop_enemies: Vec<Entity> =
        t.engine.world().query::<(Entity, &Enemy)>().iter().filter(|(e, _)| *e != target.0).flat_map(|(e, en)| [e, en.hp_bar]).collect();
    for e in drop_enemies {
        let _ = t.engine.world_mut().despawn(e);
    }

    let player_e = t.resource::<Game>().player;
    t.engine.world_mut().get::<&mut Transform>(player_e).unwrap().position = Vec2::new(88.0, 42.0);

    let enemy_pos = target.2;
    let bolt_vel = Vec2::new(240.0, 0.0);
    let bolt_start = enemy_pos + Vec2::new(-8.0, 0.0);
    let (_, eid) = spawn_tracked_bolt(&mut t, bolt_start, bolt_vel, 1.0, true);
    t.step(1);

    let snap = t.resource::<SpellState>().snapshot();
    assert!(snap.alive.is_empty());
    let hit = snap.events.iter().find(|ev| ev.spell.id == eid.0).expect("enemy hit event");
    assert_eq!(hit.kind, EVENT_HIT);
    assert_eq!(hit.spell.owner, OWNER_PLAYER);
    assert!((hit.spell.position.x - (bolt_start.x + bolt_vel.x * DT as f32)).abs() < 0.01);

    // 2) Enemy orb hitting player (even while player is invulnerable) emits Hit with owner 2.
    clear_bolts(&mut t);
    let ppos = {
        let mut q = t.engine.world_mut().query_one::<(&mut Transform, &mut Player)>(player_e);
        let (tr, pl) = q.get().unwrap();
        tr.position = Vec2::new(88.0, 42.0);
        pl.vel = Vec2::ZERO;
        pl.invuln = 1.0;
        tr.position
    };
    let orb_vel = Vec2::new(-120.0, 0.0);
    let orb_start = ppos + Vec2::new(6.0, 0.0);
    let (_, oid) = spawn_tracked_bolt(&mut t, orb_start, orb_vel, 2.0, false);
    t.step(1);

    let snap = t.resource::<SpellState>().snapshot();
    assert!(snap.alive.is_empty());
    let hit = snap.events.iter().find(|ev| ev.spell.id == oid.0).expect("player hit event");
    assert_eq!(hit.kind, EVENT_HIT);
    assert_eq!(hit.spell.owner, OWNER_ENEMY);
    assert!((hit.spell.position.x - (orb_start.x + orb_vel.x * DT as f32)).abs() < 0.01);

    // 3) Lifetime exhaustion takes precedence over both wall and enemy collisions.
    clear_bolts(&mut t);
    let wall_pos = Vec2::new(10.0, 42.0); // already inside tx=0 solid stone
    let wall_vel = Vec2::new(-100.0, 0.0);
    let (_, xid) = spawn_tracked_bolt(&mut t, wall_pos, wall_vel, 0.005, true);
    t.step(1);

    let snap = t.resource::<SpellState>().snapshot();
    assert!(snap.alive.is_empty());
    let ev = snap.events.iter().find(|ev| ev.spell.id == xid.0).expect("expired event");
    assert_eq!(ev.kind, EVENT_EXPIRED);
    assert_eq!(ev.spell.owner, OWNER_PLAYER);
    assert!((ev.spell.position.x - (wall_pos.x + wall_vel.x * DT as f32)).abs() < 0.01);
}

#[test]
fn hit_in_frame_pause_menu_opens_is_not_lost() {
    let mut t = ui_game(true);
    clear_enemies(&mut t);
    t.step(1);

    // Spawn a bolt right next to the left wall so the next tick hits it.
    let start = Vec2::new(18.0, 44.0);
    let vel = Vec2::new(-285.0, 0.0);
    let (_, bid) = spawn_tracked_bolt(&mut t, start, vel, 1.0, true);
    // Also spawn a second bolt in open space so we can confirm alive bolts freeze while paused.
    let alive_start = Vec2::new(160.0, 44.0);
    let alive_vel = Vec2::new(60.0, 0.0);
    let (_, aid) = spawn_tracked_bolt(&mut t, alive_start, alive_vel, 5.0, true);

    // Press Esc on the same frame the first bolt impacts the wall.
    key(&mut t, KeyCode::Escape, true);
    t.step(1);
    key(&mut t, KeyCode::Escape, false);

    assert_eq!(t.resource::<Menu>().screen, Screen::Paused);
    let snap = t.resource::<SpellState>().snapshot();
    assert!(snap.running, "combat ran this frame even though pause opened");
    assert_eq!(snap.events.len(), 1, "hit event in pause-opening frame must not be lost");
    assert_eq!(snap.events[0].kind, EVENT_HIT);
    assert_eq!(snap.events[0].spell.id, bid.0);
    assert_eq!(snap.alive.len(), 1);
    assert_eq!(snap.alive[0].id, aid.0);
    let frozen_pos = snap.alive[0].position;

    // Subsequent frame while paused publishes running=false, no events, and frozen alive state.
    t.step(1);
    let snap = t.resource::<SpellState>().snapshot();
    assert!(!snap.running);
    assert!(snap.events.is_empty());
    assert_eq!(snap.alive.len(), 1);
    assert_eq!(snap.alive[0].position, frozen_pos);
}

#[test]
fn epoch_increments_on_rest_and_reset_without_recycling_ids() {
    let mut t = ui_game(true);
    clear_enemies(&mut t);
    t.step(1);

    let (player_e, merchant_pos) = {
        let g = t.resource::<Game>();
        (g.player, g.map.merchant_pos)
    };
    {
        let mut q = t.engine.world_mut().query_one::<(&mut Transform, &mut Player)>(player_e);
        let (tr, pl) = q.get().unwrap();
        tr.position = merchant_pos + Vec2::new(-12.0, 0.0);
        pl.facing = 1.0;
        pl.vel = Vec2::ZERO;
    }
    t.step(1);
    assert_eq!(t.resource::<SpellState>().snapshot().epoch, 0);

    // Spawn a live bolt (id = 1).
    let (_, id1) = spawn_tracked_bolt(&mut t, Vec2::new(150.0, 44.0), Vec2::new(50.0, 0.0), 5.0, true);
    assert_eq!(id1.0, 1);
    t.step(1);
    assert_eq!(t.resource::<SpellState>().snapshot().alive.len(), 1);

    // Open Shop and rest: despawns bolts with no artificial impact events, increments epoch.
    tap(&mut t, KeyCode::E);
    assert_eq!(t.resource::<Menu>().screen, Screen::Shop);
    t.click("shop/rest");
    t.step(1);

    let snap = t.resource::<SpellState>().snapshot();
    assert_eq!(snap.epoch, 1);
    assert!(!snap.running);
    assert!(snap.alive.is_empty());
    assert!(snap.events.is_empty(), "administrative despawn must not emit hit/expired");

    // Next bolt after rest gets id = 2 (never recycled).
    let (_, id2) = spawn_tracked_bolt(&mut t, Vec2::new(150.0, 44.0), Vec2::new(50.0, 0.0), 5.0, true);
    assert_eq!(id2.0, 2);

    // Leave shop, open Pause, trigger New Run.
    t.click("shop/close");
    t.step(1);
    tap(&mut t, KeyCode::Escape);
    assert_eq!(t.resource::<Menu>().screen, Screen::Paused);
    t.click("pause/new_run");
    t.step(1);

    let snap = t.resource::<SpellState>().snapshot();
    assert_eq!(snap.epoch, 2);
    assert!(snap.alive.is_empty());
    assert!(snap.events.is_empty());

    // Next bolt after New Run gets id = 3 (never recycled).
    let (_, id3) = spawn_tracked_bolt(&mut t, Vec2::new(150.0, 44.0), Vec2::new(50.0, 0.0), 5.0, true);
    assert_eq!(id3.0, 3);
}

#[test]
fn caps_ordering_and_immutable_repeated_reads() {
    let mut state = SpellState::default();
    for i in 1..=(MAX_EVENTS as i64 + 12) {
        state.record(EVENT_CAST, Spell { id: i, position: Vec2::new(i as f32, 0.0), velocity: Vec2::X, owner: OWNER_PLAYER });
    }
    let alive: Vec<Spell> = (1..=(MAX_ALIVE as i64 + 20))
        .rev()
        .map(|i| Spell { id: i, position: Vec2::new(i as f32, 1.0), velocity: Vec2::Y, owner: OWNER_ENEMY })
        .collect();
    state.mark_running();
    state.publish(alive);

    let s1 = state.snapshot();
    let s2 = state.snapshot();
    assert_eq!(s1, s2, "repeated reads must be identical and non-consuming");
    assert!(s1.running);
    assert_eq!(s1.alive.len(), MAX_ALIVE);
    assert_eq!(s1.alive.first().unwrap().id, 1);
    assert_eq!(s1.alive.last().unwrap().id, MAX_ALIVE as i64);
    assert_eq!(s1.events.len(), MAX_EVENTS);
    assert_eq!(s1.events.first().unwrap().spell.id, 1);
    assert_eq!(s1.events.last().unwrap().spell.id, MAX_EVENTS as i64);
}

#[test]
fn buke_script_imports_and_reads_ruin_blade_spells() {
    let cfg =
        EngineConfig { fixed_dt: DT, script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() }, ..EngineConfig::headless() };
    let mut engine = Engine::with_config(cfg).expect("headless engine");
    engine.add_plugin(efeengine_ui::UiPlugin::headless()).expect("UiPlugin");
    setup(&mut engine);
    ui::setup(&mut engine, true);

    let enemies: Vec<Entity> = engine.world().query::<(Entity, &Enemy)>().iter().flat_map(|(e, en)| [e, en.hp_bar]).collect();
    for e in enemies {
        let _ = engine.world_mut().despawn(e);
    }

    let script = r#"
from ruin_blade import spells

var saw_running := false
var saw_alive := false
var saw_cast := false
var saw_hit := false
var bad_checked := false
var bad_zero := true
var stable_ok := true
var saw_epoch_1 := false

func check_invalid(i: int) -> bool:
    return (
        spells.id(i) == 0
        and spells.owner(i) == 0
        and spells.x(i) == 0.0
        and spells.y(i) == 0.0
        and spells.vx(i) == 0.0
        and spells.vy(i) == 0.0
        and spells.event_kind(i) == 0
        and spells.event_id(i) == 0
        and spells.event_owner(i) == 0
        and spells.event_x(i) == 0.0
        and spells.event_y(i) == 0.0
        and spells.event_vx(i) == 0.0
        and spells.event_vy(i) == 0.0
    )

func frame(dt: float):
    if spells.running():
        saw_running = true
    if spells.epoch() == 1:
        saw_epoch_1 = true

    var n := spells.count()
    var ec := spells.event_count()
    if not bad_checked:
        bad_checked = true
        if not (check_invalid(-1) and check_invalid(-2147483648) and check_invalid(n) and check_invalid(ec) and check_invalid(2147483647)):
            bad_zero = false

    for i in 0..n:
        var id1 := spells.id(i)
        var id2 := spells.id(i)
        if id1 != id2 or spells.x(i) != spells.x(i):
            stable_ok = false
        if id1 > 0 and spells.owner(i) == 1 and spells.vx(i) > 0.0:
            var px := spells.x(i)
            var py := spells.y(i)
            var vy := spells.vy(i)
            if px > 0.0 and py > 0.0 and vy == 0.0:
                saw_alive = true

    for i in 0..ec:
        var kind := spells.event_kind(i)
        var eid := spells.event_id(i)
        var eowner := spells.event_owner(i)
        var ex := spells.event_x(i)
        var ey := spells.event_y(i)
        var evx := spells.event_vx(i)
        var evy := spells.event_vy(i)
        if kind == 1 and eid > 0 and eowner == 1 and ex > 0.0 and ey > 0.0 and evx > 0.0 and evy == 0.0:
            saw_cast = true
        if kind == 2 and eid > 0 and eowner == 1 and ex > 0.0 and ey > 0.0 and evx < 0.0 and evy == 0.0:
            saw_hit = true

    if saw_running and saw_alive and saw_cast and saw_hit and bad_zero and stable_ok and saw_epoch_1:
        print("buke_spells_ok")
"#;

    let files = MemSource::new().with("probe.buke", script);
    engine.load_input(LoadInput::Buke { name: "probe", files: &files, root: "probe.buke" }).expect("buke script compiles and loads");

    let player_e = engine.resources().get::<Game>().unwrap().player;
    {
        let mut q = engine.world_mut().query_one::<(&mut Transform, &mut Player)>(player_e);
        let (tr, pl) = q.get().unwrap();
        tr.position = Vec2::new(88.0, 42.0);
        pl.facing = 1.0;
        pl.vel = Vec2::ZERO;
        pl.magic_cd = 0.0;
    }

    // Cast a right-flying bolt (stays alive and emits Cast).
    engine.inject(InputEvent::new(InputEventKind::key_pressed(KeyCode::K)));
    engine.run_frames(1, DT);
    engine.inject(InputEvent::new(InputEventKind::key_released(KeyCode::K)));
    engine.run_frames(1, DT);

    // Cast a left-flying bolt into the left wall (emits Hit).
    {
        let mut q = engine.world_mut().query_one::<(&mut Transform, &mut Player)>(player_e);
        let (tr, pl) = q.get().unwrap();
        tr.position = Vec2::new(30.0, 42.0);
        pl.facing = -1.0;
        pl.vel = Vec2::ZERO;
        pl.magic_cd = 0.0;
    }
    engine.inject(InputEvent::new(InputEventKind::key_pressed(KeyCode::K)));
    engine.run_frames(1, DT);
    engine.inject(InputEvent::new(InputEventKind::key_released(KeyCode::K)));
    engine.run_frames(1, DT);

    // Bump epoch via a direct rest system tick.
    engine.resources_mut().get_mut::<SpellState>().unwrap().reset_epoch();
    engine.run_frames(1, DT);

    let errors: Vec<String> = engine.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect();
    assert!(errors.is_empty(), "script errors: {errors:?}");
    let infos: Vec<String> = engine.scripting().log_lines().filter(|l| l.level == LogLevel::Info).map(|l| l.text.clone()).collect();
    assert!(infos.iter().any(|l| l == "[probe] buke_spells_ok"), "expected [probe] buke_spells_ok in logs, got {infos:?}");
}
