mod common;

use common::*;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::*;

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

/// Spawn, despawn, change, add and remove replicated components at random.
fn scramble(world: &mut World, r: &mut Rng) {
    let all: Vec<Entity> = world.query::<(Entity, &Replicated)>().iter().map(|(e, _)| e).collect();
    let any = |r: &mut Rng| all.get(r.below(all.len())).copied();
    for _ in 0..1 + r.below(4) {
        match r.below(14) {
            0 | 9..=13 if all.len() < 40 => {
                let e = world.spawn((Replicated, Transform::from_position(vec2(r.below(100) as f32, 0.0))));
                if r.below(2) == 0 {
                    let who = any(r).map_or(0, |e| e.to_bits().get());
                    let _ = world.insert_one(e, Target { who, weight: 0.5, _pad: 0 });
                }
            }
            1 => {
                if let Some(e) = any(r) {
                    let _ = world.despawn(e);
                }
            }
            2 => {
                if let Some(e) = any(r)
                    && let Ok(mut t) = world.get::<&mut Transform>(e)
                {
                    t.position.y += 1.0;
                }
            }
            3 => {
                if let Some(e) = any(r) {
                    let _ = world
                        .insert_one(e, Health { hp: r.below(100) as i32, armor: 2, alive: (r.below(2) == 0).into(), ..Default::default() });
                }
            }
            4 => {
                if let Some(e) = any(r) {
                    let _ = world.remove_one::<Health>(e);
                }
            }
            5 => {
                if let Some(e) = any(r) {
                    let who = any(r).map_or(0, |e| e.to_bits().get());
                    let _ = world.insert_one(e, Target { who, weight: r.below(10) as f32, _pad: 0 });
                }
            }
            6 => {
                if let Some(e) = any(r) {
                    let _ = world.remove_one::<Transform>(e);
                }
            }
            7 => {
                // stops being replicated, maybe comes back later with a new id
                if let Some(e) = any(r)
                    && r.below(4) == 0
                {
                    let _ = world.remove_one::<Replicated>(e);
                }
            }
            _ => {}
        }
    }
}

/// A target that is despawned or no longer replicated is 0 on the client; the server keeps the
/// stale handle. Compare with that applied.
fn expected(server: &Engine) -> Picture {
    let mut p = picture(server);
    let ids: Vec<u64> = p.keys().copied().collect();
    for (_, _, target) in p.values_mut() {
        if let Some((id, _)) = target
            && !ids.contains(id)
        {
            *id = 0;
        }
    }
    p
}

fn client_picture(h: &Harness, i: usize) -> Picture {
    let mut p = picture(&h.clients[i]);
    let ids: Vec<u64> = p.keys().copied().collect();
    for (_, _, target) in p.values_mut() {
        if let Some((id, _)) = target
            && !ids.contains(id)
        {
            *id = 0;
        }
    }
    p
}

#[test]
fn worlds_stay_equal_over_random_changes() {
    let mut h = Harness::new(conditions(40, 30, 0.1), 2, Config::default(), Replicate::LATEST);
    h.run_until_playing();
    let mut r = Rng(99);
    for tick in 1..=1000 {
        scramble(h.server.world_mut(), &mut r);
        h.step();
        if tick % 200 == 0 {
            h.steps(120);
            let want = expected(&h.server);
            assert!(want.len() > 2, "the test must have something to compare");
            for i in 0..2 {
                assert_eq!(client_picture(&h, i), want, "client {i} at tick {tick}");
            }
        }
    }
}

#[test]
fn worlds_stay_equal_over_random_changes_under_a_budget() {
    let config = Config { budget: Some(600), ..Config::default() };
    let mut h = Harness::new(conditions(40, 30, 0.1), 2, config, Replicate::LATEST);
    h.run_until_playing();
    let mut r = Rng(1234);
    for tick in 1..=1000 {
        scramble(h.server.world_mut(), &mut r);
        h.step();
        if tick % 200 == 0 {
            h.steps(400);
            let want = expected(&h.server);
            assert!(want.len() > 2, "the test must have something to compare");
            for i in 0..2 {
                assert_eq!(client_picture(&h, i), want, "client {i} at tick {tick}");
            }
        }
    }
}

#[test]
fn an_unchanged_world_sends_empty_deltas() {
    let mut h = Harness::new(conditions(10, 0, 0.0), 1, Config::default(), Replicate::LATEST);
    h.run_until_playing();
    for i in 0..50 {
        h.server.world_mut().spawn((Replicated, Transform::from_position(vec2(i as f32, 0.0))));
    }
    h.steps(60);
    let (packets, bytes) = h.net.traffic();
    h.steps(60);
    let (p2, b2) = h.net.traffic();
    // 60 empty deltas and 60 input packets
    assert!(p2 - packets <= 121, "{}", p2 - packets);
    assert!((b2 - bytes) / (p2 - packets) < 200, "{} bytes per packet", (b2 - bytes) / (p2 - packets));
}

#[test]
fn an_expired_baseline_gets_a_full_snapshot() {
    let config = Config { expiry_ticks: 30, idle_timeout: std::time::Duration::from_secs(60), ..Config::default() };
    let mut h = Harness::new(conditions(10, 0, 0.0), 1, config, Replicate::LATEST);
    h.run_until_playing();
    let doomed = h.server.world_mut().spawn((Replicated, Transform::default()));
    h.steps(20);
    assert_eq!(picture(&h.clients[0]).len(), 2);
    let fulls = h.client(0).stats().full_snapshots;
    // every unreliable packet is lost for longer than the expiry
    h.net.set_conditions(Conditions { loss: 1.0, latency: std::time::Duration::from_millis(10), ..Conditions::default() });
    h.server.world_mut().despawn(doomed).unwrap();
    h.steps(120);
    h.net.set_conditions(conditions(10, 0, 0.0));
    h.steps(60);
    assert!(h.client(0).stats().full_snapshots > fulls);
    assert_eq!(picture(&h.clients[0]), picture(&h.server));
}

#[test]
fn a_large_world_is_fragmented_and_arrives() {
    let mut h = Harness::new(conditions(20, 10, 0.05), 0, Config::default(), Replicate::LATEST);
    for i in 0..600 {
        h.server.world_mut().spawn((Replicated, Transform::from_position(vec2(i as f32, 1.0))));
    }
    h.clients.push(client_with(h.net.connect(), Config::default(), Replicate::LATEST));
    h.run_until_playing();
    h.steps(120);
    assert_eq!(picture(&h.clients[0]), picture(&h.server));
    assert_eq!(picture(&h.server).len(), 601);
}

#[test]
fn leaving_removes_the_avatar_everywhere() {
    let mut h = Harness::new(conditions(30, 0, 0.0), 2, Config::default(), Replicate::LATEST);
    h.run_until_playing();
    h.steps(30);
    assert_eq!(picture(&h.clients[1]).len(), 2);
    h.clients[0].resources_mut().get_mut::<ClientSession<Move>>().unwrap().disconnect();
    h.steps(30);
    assert_eq!(h.session().clients().count(), 1);
    assert_eq!(picture(&h.server).len(), 1);
    assert_eq!(picture(&h.clients[1]), picture(&h.server));
}

#[test]
fn a_silent_client_times_out() {
    let config = Config { idle_timeout: std::time::Duration::from_secs(1), ..Config::default() };
    let mut h = Harness::new(conditions(10, 0, 0.0), 1, config, Replicate::LATEST);
    h.run_until_playing();
    let gone = h.clients.remove(0);
    h.steps(90);
    assert_eq!(h.session().clients().count(), 0);
    assert_eq!(picture(&h.server).len(), 0);
    drop(gone);
}

#[test]
fn handshake_refuses_a_different_game_schema_or_scene() {
    let refused = |client: Config, transform: Replicate| {
        let net = SimNetwork::new(conditions(5, 0, 0.0), 1);
        let mut h = Harness { server: server(&net, Config::default(), Replicate::LATEST), clients: vec![], net };
        h.clients.push(client_with(h.net.connect(), client, transform));
        h.steps(30);
        let status = h.client(0).status();
        h.clients.clear();
        status
    };
    let other_game = refused(Config { game: "other".into(), ..Config::default() }, Replicate::LATEST);
    assert_eq!(other_game, ClientStatus::Rejected(Reason::Schema));
    assert_eq!(refused(Config::default(), Replicate::PREDICTED), ClientStatus::Rejected(Reason::Schema));
    let scene = refused(Config { scene: "arena".into(), ..Config::default() }, Replicate::LATEST);
    assert_eq!(scene, ClientStatus::Rejected(Reason::Scene));
    assert_eq!(refused(Config::default(), Replicate::LATEST), ClientStatus::Playing);
}

#[test]
fn hostile_packets_drop_the_client_without_panicking() {
    let net = SimNetwork::new(conditions(5, 0, 0.0), 3);
    let mut h = Harness { server: server(&net, Config::default(), Replicate::LATEST), clients: vec![], net };
    let mut evil = h.net.connect();
    let mut r = Rng(5);
    for _ in 0..200 {
        let mut junk: Vec<u8> = b"EFEN\x01\x00".to_vec();
        junk.extend((0..r.below(80)).map(|_| r.below(256) as u8));
        evil.send(transport::simulated::SERVER, Channel::Input, junk.into()).unwrap();
        h.step();
    }
    assert_eq!(h.session().clients().count(), 0);
    let mut disconnected = false;
    h.steps(10);
    while let Ok(Some(e)) = evil.poll() {
        disconnected |= matches!(e, TransportEvent::Disconnected(_));
    }
    assert!(disconnected);
}
