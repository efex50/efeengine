//! The rules without the engine: walking, patrols, coins, hits, rounds, the bot.

use coin_dash_3d::level::{HALF, OBSTACLES};
use coin_dash_3d::rules::{COIN_RADIUS, ENEMY_RADIUS, Event, IMMUNITY, LANES, PLAYER_RADIUS, PLAYER_SPEED, START, Sim, coins_in_round};
use coin_dash_3d::walk::slide;
use coin_dash_3d::{bot, camera, touch};
use efeengine_core::prelude::*;

fn run(sim: &mut Sim, hz: u32, seconds: f32, wish: Vec2) -> Vec<Event> {
    let mut events = Vec::new();
    for _ in 0..(seconds * hz as f32).round() as u32 {
        sim.step(1.0 / hz as f32, wish, &mut events);
    }
    events
}

#[test]
fn walking_is_about_the_wanted_speed_and_analog() {
    let mut sim = Sim::new(1);
    sim.coins.iter_mut().for_each(|c| c.pos = Vec2::new(-12.0, -8.0));
    run(&mut sim, 60, 0.3, Vec2::X);
    assert!((sim.player.vel.x - PLAYER_SPEED).abs() < 0.2, "quick to full speed: {}", sim.player.vel);
    assert!((sim.player.yaw - std::f32::consts::FRAC_PI_2).abs() < 0.05, "faces where it walks: {}", sim.player.yaw);
    run(&mut sim, 60, 0.4, Vec2::new(0.0, -0.5));
    assert!((sim.player.vel.length() - PLAYER_SPEED / 2.0).abs() < 0.1);
}

#[test]
fn the_frame_rate_changes_nothing() {
    let drive = |hz| {
        let mut sim = Sim::new(7);
        let mut events = run(&mut sim, hz, 1.0, Vec2::new(-1.0, -0.4).normalize());
        events.extend(run(&mut sim, hz, 2.0, Vec2::new(-0.2, -1.0).normalize()));
        (sim, events)
    };
    let (slow, a) = drive(30);
    let (fast, b) = drive(144);
    assert!(slow.player.pos.distance(fast.player.pos) < 0.05, "{} {}", slow.player.pos, fast.player.pos);
    for (x, y) in slow.enemies.iter().zip(&fast.enemies) {
        assert!(x.pos().distance(y.pos()) < 0.05, "{} {}", x.pos(), y.pos());
    }
    assert_eq!((slow.score, slow.coins.len()), (fast.score, fast.coins.len()));
    assert_eq!(a.len(), b.len());
}

#[test]
fn obstacles_and_the_border_block_and_are_slid_along() {
    for o in OBSTACLES {
        // straight at it, a little off centre
        let mut p = o.at + Vec2::new(-(o.radius + 1.0), 0.15);
        for _ in 0..120 {
            p = slide(p, Vec2::new(0.05, 0.0), PLAYER_RADIUS);
            assert!(p.distance(o.at) >= o.radius + PLAYER_RADIUS - 1e-3, "inside {o:?}: {p}");
        }
        assert!(p.x > o.at.x + o.radius, "slid round {o:?}: {p}");
    }
    let p = slide(HALF - Vec2::splat(0.5), Vec2::new(3.0, 3.0), PLAYER_RADIUS);
    assert_eq!(p, HALF - Vec2::splat(PLAYER_RADIUS));
    let p = slide(Vec2::new(0.0, HALF.y - PLAYER_RADIUS), Vec2::new(0.1, 0.1), PLAYER_RADIUS);
    assert!(p.x > 0.09, "slides along the border: {p}");
}

#[test]
fn lanes_miss_every_obstacle_and_the_start() {
    for lane in LANES {
        assert!((2.0..=3.0).contains(&lane.speed));
        for i in 0..=200 {
            let p = lane.origin + lane.axis * (lane.range * (i as f32 / 100.0 - 1.0));
            assert!(p.distance(START) > ENEMY_RADIUS + PLAYER_RADIUS + 0.5, "{lane:?} at the start: {p}");
            assert!(p.x.abs() < HALF.x - ENEMY_RADIUS && p.y.abs() < HALF.y - ENEMY_RADIUS);
            for o in OBSTACLES {
                assert!(p.distance(o.at) > o.radius + ENEMY_RADIUS + 0.1, "{lane:?} into {o:?} at {p}");
            }
        }
    }
}

#[test]
fn patrols_stay_on_their_lanes_and_turn_smoothly() {
    let mut sim = Sim::new(3);
    let mut yaws = sim.enemies.map(|e| e.yaw);
    let mut turned = [false; 3];
    for _ in 0..60 * 30 {
        sim.step(1.0 / 60.0, Vec2::ZERO, &mut Vec::new());
        for (i, e) in sim.enemies.iter().enumerate() {
            assert!(e.along.abs() <= e.lane.range);
            let d = (e.yaw - yaws[i] + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            assert!(d.abs() < 0.45, "snapped by {d}");
            yaws[i] = e.yaw;
            turned[i] |= e.speed < 0.0;
        }
    }
    assert_eq!(turned, [true; 3]);
}

#[test]
fn coins_spawn_in_the_open_and_apart() {
    assert_eq!([1, 2, 3, 9, 10, 100].map(coins_in_round), [5, 8, 11, 29, 30, 30]);
    for seed in 1..200 {
        let mut sim = Sim::new(seed);
        for round in [1, 10] {
            sim.round = round;
            sim.coins.clear();
            sim.coins.push(coin_dash_3d::rules::Coin { id: 0, pos: sim.player.pos, phase: 0.0 });
            // taking the last coin spawns the next round
            sim.step(1.0 / 60.0, Vec2::ZERO, &mut Vec::new());
            assert_eq!(sim.coins.len() as u32, coins_in_round(round + 1));
            for (i, c) in sim.coins.iter().enumerate() {
                assert!(c.pos.x.abs() < HALF.x - COIN_RADIUS && c.pos.y.abs() < HALF.y - COIN_RADIUS);
                assert!(c.pos.distance(sim.player.pos) > 2.0, "next to the player");
                assert!(OBSTACLES.iter().all(|o| c.pos.distance(o.at) > o.radius + COIN_RADIUS), "in an obstacle: {}", c.pos);
                assert!(sim.coins[..i].iter().all(|d| d.pos.distance(c.pos) > 0.7), "on another coin");
            }
        }
    }
}

#[test]
fn a_hit_takes_the_score_and_gives_immunity() {
    let mut sim = Sim::new(5);
    sim.score = 4;
    let coins = sim.coins.len();
    let put_on_enemy = |sim: &mut Sim| sim.player.pos = sim.enemies[0].pos();
    put_on_enemy(&mut sim);
    let mut events = Vec::new();
    sim.step(1.0 / 60.0, Vec2::ZERO, &mut events);
    assert_eq!(sim.score, 4, "immune at the start");
    sim.immune = 0.0;
    sim.step(1.0 / 60.0, Vec2::ZERO, &mut events);
    assert_eq!((sim.score, sim.player.pos), (0, START));
    assert!(sim.immune > IMMUNITY - 0.02);
    assert!(matches!(events[..], [Event::Hit { .. }]));
    put_on_enemy(&mut sim);
    sim.step(1.0 / 60.0, Vec2::ZERO, &mut events);
    assert_eq!(events.len(), 1, "immune after a hit");
    assert!(sim.coins.len() <= coins);
}

#[test]
fn the_bot_reaches_round_two() {
    for seed in [coin_dash_3d::session::SEED, 1, 2, 3, 4] {
        let mut sim = Sim::new(seed);
        let mut events = Vec::new();
        for _ in 0..60 * 60 {
            let wish = bot::steer(&sim);
            sim.step(1.0 / 60.0, wish, &mut events);
            if sim.round >= 3 {
                break;
            }
        }
        let hits = events.iter().filter(|e| matches!(e, Event::Hit { .. })).count();
        assert!(sim.round >= 3, "seed {seed}: round {} with {} coins left, {hits} hits", sim.round, sim.coins.len());
        assert!(hits <= 3, "seed {seed}: {hits} hits");
    }
}

#[test]
fn the_stick_is_analog_with_a_dead_zone() {
    let o = Vec2::new(100.0, 500.0);
    assert_eq!(touch::value(o, o), Vec2::ZERO);
    assert_eq!(touch::value(o, o + Vec2::new(4.0, 0.0)), Vec2::ZERO);
    let half = touch::value(o, o + Vec2::new(touch::REACH / 2.0, 0.0));
    assert!(half.x > 0.3 && half.x < 0.6 && half.y == 0.0, "{half}");
    assert!((touch::value(o, o + Vec2::new(0.0, -500.0)) - Vec2::new(0.0, -1.0)).length() < 1e-5);
    let size = Vec2::new(390.0, 844.0);
    assert!(touch::takes_stick(Vec2::new(10.0, 600.0), size));
    assert!(!touch::takes_stick(Vec2::new(10.0, 100.0), size));

    use efeengine_core::input::TouchPhase::{Cancelled, Ended, Moved, Started};
    let mut stick = touch::Stick::default();
    let reach = touch::reach_for(size);
    stick.finger(1, Started, o, size);
    assert_eq!(stick.base(), Some(o));
    stick.finger(2, Started, o + Vec2::X, size);
    stick.finger(2, Moved, o + Vec2::splat(90.0), size);
    assert_eq!(stick.value(), Vec2::ZERO, "the second finger does nothing");
    stick.finger(1, Moved, o + Vec2::new(reach + 40.0, 0.0), size);
    assert_eq!(stick.value(), Vec2::X);
    assert!((stick.base().unwrap() - (o + Vec2::new(40.0, 0.0))).length() < 1e-4, "base follows past reach");
    assert!((stick.offset().length() - reach).abs() < 1e-4, "knob stays on ring");
    stick.finger(1, Ended, o + Vec2::new(reach + 40.0, 0.0), size);
    assert_eq!(stick.value(), Vec2::ZERO);
    assert!(stick.base().is_some(), "keeps centre until eased back");
    let rest = touch::rest_pos(size, [0.0; 4], reach);
    stick.step(0.05, rest);
    let mid = stick.base().unwrap();
    assert!(mid.distance(rest) < (o + Vec2::new(40.0, 0.0)).distance(rest), "eases toward rest");
    stick.step(1.0, rest);
    assert_eq!(stick.base(), Some(rest));
    assert_eq!(stick.offset(), Vec2::ZERO);

    stick.finger(1, Started, o, size);
    stick.finger(1, Moved, o + Vec2::new(reach, 0.0), size);
    stick.finger(1, Cancelled, o, size);
    assert!(!stick.is_held());
    assert_eq!(stick.base(), None);
    assert_eq!(stick.offset(), Vec2::ZERO);
    assert_eq!(stick.value(), Vec2::ZERO);
}

#[test]
fn floating_stick_geometry_and_inset_layout() {
    let portrait = Vec2::new(390.0, 844.0);
    let landscape = Vec2::new(844.0, 390.0);
    let rp = touch::reach_for(portrait);
    assert!(rp > touch::REACH && rp <= touch::MAX_REACH, "bigger on phones: {rp}");
    assert_eq!(rp, touch::reach_for(landscape), "uses shorter side");
    assert_eq!(touch::reach_for(Vec2::new(1280.0, 720.0)), touch::MAX_REACH);

    let origin = Vec2::new(100.0, 500.0);
    assert_eq!(touch::follow_base(origin, origin + Vec2::new(30.0, 0.0), rp), origin);
    let dragged = origin + Vec2::new(rp + 50.0, 0.0);
    let moved = touch::follow_base(origin, dragged, rp);
    assert!((moved - (origin + Vec2::new(50.0, 0.0))).length() < 1e-4);
    assert!((dragged.distance(moved) - rp).abs() < 1e-4);
    assert_eq!(touch::pull(Vec2::ZERO, rp), 0.0);
    assert_eq!(touch::pull(Vec2::new(rp * 2.0, 0.0), rp), 1.0);
    assert!((touch::value_with_reach(origin, origin + Vec2::new(rp, 0.0), rp) - Vec2::X).length() < 1e-5);

    let insets = [44.0, 28.0, 32.0, 34.0];
    for size in [portrait, landscape] {
        let rest = touch::rest_pos(size, insets, rp);
        assert!(rest.x - rp >= insets[0], "left edge clears left inset on {size}: {rest}");
        assert!(rest.y + rp <= size.y - insets[3], "bottom edge clears bottom inset on {size}: {rest}");
        assert!(rest.x < size.x * 0.5 && rest.y > size.y * 0.5, "lower left on {size}: {rest}");
    }

    let hud = coin_dash_3d::hud::hud_padding(insets);
    assert_eq!((hud.top, hud.left), (insets[1] + 10.0, insets[0] + 10.0));
    let pause = coin_dash_3d::hud::pause_padding(insets);
    assert_eq!(pause.right, insets[2] + 10.0);
    assert!(pause.top >= insets[1] + 10.0);
    let banner = coin_dash_3d::hud::banner_padding(insets);
    assert_eq!((banner.left, banner.top, banner.right), (insets[0], insets[1] + 130.0, insets[2]));
}

#[test]
fn the_camera_shows_enough_width_and_keeps_the_player_in_view() {
    for size in [Vec2::new(1280.0, 720.0), Vec2::new(390.0, 844.0), Vec2::new(800.0, 800.0), Vec2::new(2400.0, 700.0)] {
        let aspect = size.x / size.y;
        for player in [Vec2::ZERO, HALF, -HALF, Vec2::new(HALF.x, -HALF.y), Vec2::new(-HALF.x, HALF.y)] {
            let target = camera::target_for(player, aspect);
            let (eye, rotation) = camera::pose(target, aspect);
            let at = camera::project(Vec3::new(player.x, 0.5, player.y), eye, rotation, size).expect("in front");
            assert!(at.x > 10.0 && at.x < size.x - 10.0 && at.y > 10.0 && at.y < size.y - 10.0, "{size} {player}: {at}");
        }
        let (eye, rotation) = camera::pose(Vec2::ZERO, aspect);
        let x = |m| camera::project(Vec3::new(m, 0.0, 0.0), eye, rotation, size).expect("in front").x;
        assert!(x(-4.5) >= -0.5 && x(4.5) <= size.x + 0.5, "9 m across {size}");
    }
}
