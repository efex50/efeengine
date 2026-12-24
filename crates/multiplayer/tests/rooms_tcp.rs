//! Rooms over real loopback TCP.

#![cfg(not(target_family = "wasm"))]

mod common;

use std::time::{Duration, Instant};

use common::*;
use efeengine_core::engine::Engine;
use efeengine_core::prelude::*;
use efeengine_multiplayer::rooms::*;
use efeengine_multiplayer::transport::tcp::{TcpClient, TcpServer};
use efeengine_multiplayer::*;

fn catalogue() -> SceneCatalogue {
    SceneCatalogue::new().with("arena", |_| Ok(()))
}

fn factory(spec: &RoomSpec) -> Result<Engine, String> {
    let mut e = headless();
    e.add_plugin(spec.plugin::<Move>()).map_err(|e| e.to_string())?;
    register(&mut e, Replicate::PREDICTED);
    e.on_join::<Move>(|e, _| {
        let room = e.resources().get::<RoomInfo>().expect("room info").id as i32;
        e.world_mut().spawn((Transform::default(), Health { hp: room, ..Default::default() }))
    })
    .map_err(|e| e.to_string())?;
    Ok(e)
}

/// The `Health::hp` of every replicated entity a client sees: the room of each.
fn seen(e: &Engine) -> Vec<i32> {
    e.world().query::<&Health>().iter().map(|h| h.hp).collect()
}

fn step(server: &mut RoomServer<Move>, clients: &mut [Engine]) {
    server.update(DT);
    for c in clients {
        c.run_frames(1, DT);
    }
    // the kernel delivers in real time
    std::thread::sleep(Duration::from_millis(1));
}

fn until(what: &str, server: &mut RoomServer<Move>, clients: &mut [Engine], done: impl Fn(&[Engine]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(clients) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        step(server, clients);
    }
}

#[test]
fn two_rooms_over_tcp_stay_apart() {
    let listener = TcpServer::listen("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = listener.local_addr().unwrap();
    let mut server: RoomServer<Move> = RoomServer::new(listener, RoomsConfig::default(), catalogue(), factory);
    let mut clients: Vec<Engine> = (0..3)
        .map(|_| {
            let mut e = headless();
            let transport = TcpClient::connect(addr).unwrap();
            RoomClient::install::<Move>(&mut e, transport, Config::default(), catalogue()).unwrap();
            register(&mut e, Replicate::PREDICTED);
            e
        })
        .collect();
    let join = |c: &mut Engine, target| c.resources_mut().get_mut::<RoomClient>().unwrap().join(target).unwrap();
    let create = || JoinTarget::Create { kind: "duel".into(), scene: "arena".into() };
    join(&mut clients[0], create());
    until("the first room", &mut server, &mut clients, |c| seen(&c[0]) == [1]);
    join(&mut clients[1], JoinTarget::Id(1));
    join(&mut clients[2], create());
    until("all playing", &mut server, &mut clients, |c| seen(&c[0]) == [1, 1] && seen(&c[1]) == [1, 1] && seen(&c[2]) == [2]);
    assert_eq!(server.rooms().count(), 2);

    clients[0].insert_resource(LocalInput(Move { dir: vec2(1.0, 0.0), fire: false }));
    until("movement reaches the roommate", &mut server, &mut clients, |c| {
        c[1].world().query::<&Transform>().iter().any(|t| t.position.x > 10.0)
    });
    assert!(clients[2].world().query::<&Transform>().iter().all(|t| t.position.x == 0.0));

    drop(clients.remove(0));
    until("the leaver's avatar goes", &mut server, &mut clients, |c| seen(&c[0]) == [1]);
}
