mod common;

use common::*;
use efeengine_core::prelude::*;
use efeengine_multiplayer::*;

const RIGHT: Vec2 = vec2(1.0, 0.0);

fn go(dir: Vec2) -> Move {
    Move { dir, fire: false }
}

/// 150 ms one way, some jitter, 5 % loss.
fn harness(clients: usize) -> Harness {
    Harness::new(conditions(150, 10, 0.05), clients, Config::default(), Replicate::PREDICTED.interpolated())
}

fn own_position(h: &Harness, i: usize) -> Vec2 {
    position(&h.clients[i], h.client(i).avatar().unwrap())
}

fn server_position(h: &Harness, i: usize) -> Vec2 {
    let peer = h.session().clients().nth(i).unwrap();
    position(&h.server, h.session().avatar(peer).unwrap())
}

#[test]
fn the_server_applies_an_input_at_its_tick() {
    let mut h = Harness::new(conditions(30, 0, 0.0), 1, Config::default(), Replicate::LATEST);
    h.run_until_playing();
    h.steps(120);
    let ahead = h.client(0).tick() - h.session().tick();
    assert!((1..=8).contains(&ahead), "client runs {ahead} ticks ahead");
    h.input(0, go(RIGHT));
    let first = h.client(0).tick() + 1;
    let step = SPEED * DT as f32;
    while h.session().tick() < first + 10 {
        h.step();
        let moved = server_position(&h, 0).x;
        let ticks = (i64::from(h.session().tick()) - i64::from(first) + 1).max(0);
        assert!((moved - step * ticks as f32).abs() < 1e-3, "tick {}: {moved}", h.session().tick());
    }
}

#[test]
fn a_clean_link_gives_back_the_tick_it_does_not_need() {
    let mut h = Harness::new(conditions(0, 0, 0.0), 1, Config::default(), Replicate::LATEST);
    h.run_until_playing();
    h.steps(300);
    let peer = h.session().clients().next().unwrap();
    let missed = |h: &Harness| h.session().peer_stats(peer).unwrap().missed_inputs;
    // those of the join, before the first input could arrive
    let joining = missed(&h);
    h.input(0, go(RIGHT));
    let mut steps = 0;
    while server_position(&h, 0).x == 0.0 {
        h.step();
        steps += 1;
    }
    // sampled, then delivered, then the two ticks of margin
    assert_eq!(steps, 4);
    h.steps(300);
    assert_eq!(missed(&h), joining);
}

#[test]
fn the_server_validates_inputs() {
    let mut h = Harness::new(conditions(20, 0, 0.0), 1, Config::default(), Replicate::LATEST);
    // range: clamp long directions; rate: one shot per 10 ticks
    let mut last_shot = 0;
    h.server
        .set_input_validator::<Move>(move |info, m| {
            if !m.dir.is_finite() {
                return false;
            }
            m.dir = m.dir.clamp_length_max(1.0);
            if m.fire {
                m.fire = info.tick >= last_shot + 10;
                if m.fire {
                    last_shot = info.tick;
                }
            }
            true
        })
        .unwrap();
    h.run_until_playing();
    h.input(0, Move { dir: vec2(1000.0, 0.0), fire: true });
    h.steps(100);
    let x = server_position(&h, 0).x;
    assert!(x > 0.0 && x <= SPEED * 100.0 * DT as f32 + 0.01, "{x}");
    let shots = h.server.resources().get::<Shots>().unwrap().0.clone();
    assert!(shots.len() >= 5, "{shots:?}");
    assert!(shots.windows(2).all(|w| w[1] - w[0] >= 10), "{shots:?}");
}

#[test]
fn the_predicted_avatar_moves_at_once_and_converges() {
    let mut h = harness(1);
    h.run_until_playing();
    h.steps(240);
    assert_eq!(own_position(&h, 0), Vec2::ZERO);

    h.input(0, go(RIGHT));
    h.step();
    let step = SPEED * DT as f32;
    assert!((own_position(&h, 0).x - step).abs() < 1e-3, "moved in the same step: {}", own_position(&h, 0));
    assert_eq!(server_position(&h, 0), Vec2::ZERO, "the server has not heard of it yet");

    // no visible snapping: the avatar follows its input step by step
    let mut previous = own_position(&h, 0).x;
    let mut worst: f32 = 0.0;
    for _ in 0..600 {
        h.step();
        let x = own_position(&h, 0).x;
        worst = worst.max((x - previous - step).abs());
        previous = x;
    }
    assert!(worst <= 3.0 * step + 1e-3, "largest jump off the path: {worst} (step {step})");

    h.input(0, Move::default());
    h.steps(120);
    let (mine, truth) = (own_position(&h, 0), server_position(&h, 0));
    assert_eq!(mine, truth, "converged");
    assert!(truth.x > 500.0 * step);
    let predicted = h.clients[0].resources().get::<Distance>().unwrap().0;
    assert!((predicted - mine.x).abs() < 1.0, "predicted resources roll back with the replay: {predicted} vs {mine}");
}

#[test]
fn a_server_correction_replays_and_side_effects_run_once() {
    let mut h = harness(1);
    h.run_until_playing();
    h.steps(240);
    h.input(0, Move { dir: RIGHT, fire: true });
    h.steps(60);
    // the server teleports the avatar: the client must take it and replay its inputs on top
    let peer = h.session().clients().next().unwrap();
    let avatar = h.session().avatar(peer).unwrap();
    h.server.world_mut().get::<&mut Transform>(avatar).unwrap().position.y = 500.0;
    let before = h.client(0).stats();
    h.steps(60);
    let after = h.client(0).stats();
    assert!(after.corrections > before.corrections);
    assert!(after.replayed_ticks > before.replayed_ticks + 10);
    assert_eq!(own_position(&h, 0).y, 500.0);

    h.input(0, Move::default());
    h.steps(120);
    assert_eq!(own_position(&h, 0), server_position(&h, 0));
    let shots = h.clients[0].resources().get::<Shots>().unwrap().0.clone();
    let mut unique = shots.clone();
    unique.dedup();
    assert_eq!(shots, unique, "a replayed tick did not fire again");
    assert!(shots.len() >= 100);
}

#[test]
fn remote_avatars_move_smoothly() {
    let mut h = harness(2);
    h.run_until_playing();
    h.steps(240);
    let step = SPEED * DT as f32;
    let other = |h: &Harness| {
        let mut q = h.clients[1].world().query::<(Entity, &NetId)>();
        let mine = h.client(1).avatar().unwrap();
        q.iter().map(|(e, _)| e).find(|&e| e != mine).unwrap()
    };
    let remote = other(&h);
    h.input(0, go(RIGHT));
    h.steps(90);
    let mut previous = position(&h.clients[1], remote).x;
    let start = previous;
    let mut largest: f32 = 0.0;
    for _ in 0..300 {
        h.step();
        let x = position(&h.clients[1], remote).x;
        assert!(x >= previous - 1e-3, "never goes back: {previous} -> {x}");
        largest = largest.max(x - previous);
        previous = x;
    }
    assert!(largest <= 2.0 * step, "largest step {largest}, normal {step}");
    assert!(previous - start > 250.0 * step, "and it keeps up");
    assert!(previous < server_position(&h, 0).x, "it is shown in the past");
}
