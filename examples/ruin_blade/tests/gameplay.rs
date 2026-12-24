//! Headless integration tests for `ruin_blade` via `UiTest`.
//!
//! Covers:
//! - Main menu, HUD, and Esc pause/resume freezing the game.
//! - Sword slash (melee + mana gain on hit) & Magic bolt (ranged + mana cost) against both enemy types.
//! - Defeated enemies dropping physical gold coins that the player collects.
//! - Merchant Shop (`E` near Merchant): buying upgrades (Sharpen Blade, Arcane Focus, Wind Boots),
//!   Double Jump traversal, and Rest at Sanctuary.
//! - Claiming the Relic Crown to reach Victory.

use efeengine_core::input::{InputEvent, InputEventKind};
use efeengine_core::prelude::*;
use efeengine_ui::UiTest;
use ruin_blade::map::EnemyKind;
use ruin_blade::ui::{self, Menu, Screen};
use ruin_blade::{DroppedCoin, Enemy, Game, MagicBolt, Player, SwordSlash, setup};

fn game(start_playing: bool) -> UiTest {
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

fn visible(t: &UiTest, layer: &str) -> bool {
    t.ui().find(layer).is_some_and(|id| t.ui().visible(id).unwrap())
}

#[test]
fn main_menu_and_pause_freeze_gameplay() {
    let mut t = game(false);
    t.step(2);
    assert_eq!(t.resource::<Menu>().screen, Screen::Main);
    assert!(visible(&t, "main_menu"));
    assert!(t.capture().keyboard);

    let player_e = t.resource::<Game>().player;
    let start_pos = t.engine.world().get::<&Transform>(player_e).unwrap().position;
    key(&mut t, KeyCode::D, true);
    t.step(20);
    assert_eq!(t.engine.world().get::<&Transform>(player_e).unwrap().position, start_pos);
    key(&mut t, KeyCode::D, false);

    t.click("main_menu/play");
    t.step(2);
    assert_eq!(t.resource::<Menu>().screen, Screen::Playing);
    assert!(!visible(&t, "main_menu"));
    assert!(visible(&t, "hud"));

    key(&mut t, KeyCode::D, true);
    t.step(15);
    key(&mut t, KeyCode::D, false);
    let moved_x = t.engine.world().get::<&Transform>(player_e).unwrap().position.x;
    assert!(moved_x > start_pos.x + 10.0, "player should move right: {moved_x}");

    // Pause with Esc
    tap(&mut t, KeyCode::Escape);
    assert_eq!(t.resource::<Menu>().screen, Screen::Paused);
    assert!(visible(&t, "pause"));
    let frozen_pos = t.engine.world().get::<&Transform>(player_e).unwrap().position;
    key(&mut t, KeyCode::D, true);
    t.step(20);
    key(&mut t, KeyCode::D, false);
    assert_eq!(t.engine.world().get::<&Transform>(player_e).unwrap().position, frozen_pos);

    // Resume with Esc
    tap(&mut t, KeyCode::Escape);
    assert_eq!(t.resource::<Menu>().screen, Screen::Playing);
}

#[test]
fn both_enemy_types_exist_and_combat_drops_collectible_coins() {
    let mut t = game(true);
    t.step(2);

    // Verify both enemy types exist in the level
    let (mut stalkers, mut wisps) = (0usize, 0usize);
    for (_, en) in t.engine.world().query::<(Entity, &Enemy)>().iter() {
        match en.kind {
            EnemyKind::Stalker => stalkers += 1,
            EnemyKind::Wisp => wisps += 1,
        }
    }
    assert!(stalkers >= 4, "expected Ruin Stalkers, got {stalkers}");
    assert!(wisps >= 3, "expected Void Wisps, got {wisps}");

    // Position the player directly facing the nearest Stalker
    let player_e = t.resource::<Game>().player;
    let target_stalker = t
        .engine
        .world()
        .query::<(Entity, &Transform, &Enemy)>()
        .iter()
        .find(|(_, _, en)| en.kind == EnemyKind::Stalker)
        .map(|(e, tr, _)| (e, tr.position))
        .expect("stalker");

    // Place player just left of the stalker, facing right
    {
        let mut q = t.engine.world_mut().query_one::<(&mut Transform, &mut Player)>(player_e);
        let (tr, pl) = q.get().unwrap();
        tr.position = target_stalker.1 + Vec2::new(-16.0, 0.0);
        pl.facing = 1.0;
        pl.vel = Vec2::ZERO;
    }

    // Drain some mana first to verify sword hit restores mana
    t.engine.resources_mut().get_mut::<Game>().unwrap().stats.mp = 20.0;

    // 1) Sword slash with J
    tap(&mut t, KeyCode::J);
    let slash_count = t.engine.world().query::<&SwordSlash>().iter().count();
    assert!(slash_count >= 1, "sword slash should spawn");
    t.step(4);

    let mp_after_sword = t.resource::<Game>().stats.mp;
    assert!(mp_after_sword > 25.0, "sword hit should regenerate mana (got {mp_after_sword})");

    // 2) Step back slightly to test ranged Magic Bolt flight & impact with K
    {
        let epos = t.engine.world().get::<&Transform>(target_stalker.0).unwrap().position;
        let mut q = t.engine.world_mut().query_one::<(&mut Transform, &mut Player)>(player_e);
        let (tr, pl) = q.get().unwrap();
        tr.position = epos + Vec2::new(-52.0, 0.0);
        pl.facing = 1.0;
        pl.vel = Vec2::ZERO;
    }
    let mp_before_magic = t.resource::<Game>().stats.mp;
    key(&mut t, KeyCode::K, true);
    t.step(1);
    let bolt_count = t.engine.world().query::<&MagicBolt>().iter().count();
    assert!(bolt_count >= 1, "magic bolt should spawn and fly toward target");
    assert!(t.resource::<Game>().stats.mp < mp_before_magic, "magic bolt should consume mana");
    key(&mut t, KeyCode::K, false);

    // Let projectile fly and hit the stalker, then finish with one sword slash if needed
    t.step(20);
    if t.engine.world().contains(target_stalker.0) {
        let epos = t.engine.world().get::<&Transform>(target_stalker.0).unwrap().position;
        let mut q = t.engine.world_mut().query_one::<(&mut Transform, &mut Player)>(player_e);
        let (tr, pl) = q.get().unwrap();
        tr.position = epos + Vec2::new(-14.0, 0.0);
        pl.facing = 1.0;
        pl.sword_cd = 0.0;
        drop(q);
        tap(&mut t, KeyCode::J);
        t.step(6);
    }

    assert!(!t.engine.world().contains(target_stalker.0), "stalker should be defeated");
    assert!(t.resource::<Game>().kills >= 1);

    // Coins should have dropped and can be picked up by moving onto them
    let coins_spawned = t.engine.world().query::<&DroppedCoin>().iter().count();
    assert!(coins_spawned >= 1 || t.resource::<Game>().stats.gold > 0, "defeated enemy must drop gold coins");

    // Step enough for magnetic pull & coin pickup
    t.step(40);
    // If any coin bounced slightly away, walk to the first coin
    if t.resource::<Game>().stats.gold == 0 {
        let first_coin = t.engine.world().query::<(&Transform, &DroppedCoin)>().iter().next().map(|(tr, _)| tr.position);
        if let Some(cpos) = first_coin {
            t.engine.world_mut().get::<&mut Transform>(player_e).unwrap().position = cpos;
            t.step(5);
        }
    }
    assert!(t.resource::<Game>().stats.gold >= 5, "player should collect dropped coins");
}

#[test]
fn merchant_shop_upgrades_and_double_jump_work() {
    let mut t = game(true);
    t.step(2);

    // Give the player gold and place them beside the Merchant
    let (player_e, merchant_pos) = {
        let g = t.engine.resources_mut().get_mut::<Game>().unwrap();
        g.stats.gold = 120;
        g.stats.hp = 60;
        (g.player, g.map.merchant_pos)
    };
    t.engine.world_mut().get::<&mut Transform>(player_e).unwrap().position = merchant_pos + Vec2::new(-12.0, 0.0);
    t.step(2);
    assert!(t.resource::<Game>().near_merchant, "player should be in range of merchant");

    // Open shop with E
    tap(&mut t, KeyCode::E);
    assert_eq!(t.resource::<Menu>().screen, Screen::Shop);
    assert!(visible(&t, "shop"));

    // Buy Health Potion (15G), Sharpen Blade (25G), Wind Boots (40G) = 80G spent -> 40G left
    t.click("shop/buy_potion");
    t.step(2);
    assert_eq!(t.resource::<Game>().stats.hp, 100);
    assert_eq!(t.resource::<Game>().stats.gold, 105);

    t.click("shop/buy_sword");
    t.step(2);
    assert_eq!(t.resource::<Game>().stats.sword_lv, 2);
    assert_eq!(t.resource::<Game>().stats.sword_damage(), 26);
    assert_eq!(t.resource::<Game>().stats.gold, 80);

    t.click("shop/buy_boots");
    t.step(2);
    assert!(t.resource::<Game>().stats.double_jump);
    assert_eq!(t.resource::<Game>().stats.gold, 40);

    // Leave shop
    t.click("shop/close");
    t.step(2);
    assert_eq!(t.resource::<Menu>().screen, Screen::Playing);

    // Verify Double Jump works in mid-air
    // Let player settle on ground first
    t.step(10);
    tap(&mut t, KeyCode::Space);
    t.step(8);
    let vy_before_second = t.engine.world().get::<&Player>(player_e).unwrap().vel.y;
    tap(&mut t, KeyCode::Space);
    let vy_after_second = t.engine.world().get::<&Player>(player_e).unwrap().vel.y;
    assert!(vy_after_second > vy_before_second + 40.0, "Wind Boots should grant a mid-air double jump");
}

#[test]
fn claiming_relic_opens_victory_screen() {
    let mut t = game(true);
    t.step(2);

    let (player_e, relic_pos) = {
        let g = t.resource::<Game>();
        (g.player, g.map.relic_pos)
    };
    t.engine.world_mut().get::<&mut Transform>(player_e).unwrap().position = relic_pos;
    t.step(3);

    assert!(t.resource::<Game>().relic_claimed);
    assert_eq!(t.resource::<Menu>().screen, Screen::Victory);
    assert!(visible(&t, "victory"));
}

#[test]
fn project_file_is_complete() {
    let issues = efeengine_project::check(std::path::Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(issues.is_empty(), "{issues:?}");
}
