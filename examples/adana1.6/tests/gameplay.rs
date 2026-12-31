//! Integration tests for Adana 1.6: maps, combat, Defuse/Deathmatch rules, bots, and multiplayer sync.

use std::time::Duration;

use adana_1_6::map::ActiveMap;
use adana_1_6::protocol::{
    BOMB_CARRIED, BOMB_PLANTED, BTN_FIRE, BTN_USE, FIXED_DT, MAP_ASSAULT, MAP_DUST2,
    MODE_DEATHMATCH, MODE_DEFUSE, NetMatch, NetPlayer, PHASE_LIVE, PlayerBody, PlayerInput,
    TEAM_CT, TEAM_T, name_bytes, validate_input,
};
use adana_1_6::sim::{SimState, init_match, spawn_player, step_simulation};
use adana_1_6::weapons::{BuyItem, WeaponId, compute_damage};
use adana_1_6::{net_config, register_net};
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::{ClientSession, ClientStatus, LocalInput, MultiplayerPlugin, NetAppExt};

#[test]
fn maps_have_valid_spawns_sites_and_nav_graphs() {
    for id in [MAP_DUST2, MAP_ASSAULT] {
        let map = ActiveMap::from_id(id);
        assert!(!map.boxes.is_empty());
        assert!(!map.t_spawns.is_empty());
        assert!(!map.ct_spawns.is_empty());
        assert!(!map.dm_spawns.is_empty());
        assert!(!map.waypoints.is_empty());
        assert_eq!(map.bomb_site_at(map.site_a.center()), 1, "{} site A", map.name);
        assert_eq!(map.bomb_site_at(map.site_b.center()), 2, "{} site B", map.name);
        // Every waypoint has at least one neighbor
        for (i, wp) in map.waypoints.iter().enumerate() {
            assert!(!wp.neighbors.is_empty(), "{} waypoint {i} isolated", map.name);
        }
    }
}

#[test]
fn weapon_damage_and_headshot_math() {
    let (ak_hs, _) = compute_damage(WeaponId::Ak47, 15.0, true, 100, true, 1.0);
    assert!(ak_hs >= 100, "AK-47 headshot must one-tap through helmet: got {ak_hs}");

    let (awp_body, _) = compute_damage(WeaponId::Awp, 35.0, false, 100, true, 1.0);
    assert!(awp_body >= 100, "AWP body shot must one-shot: got {awp_body}");

    let (usp_body, armor_dmg) = compute_damage(WeaponId::Usp, 10.0, false, 100, true, 1.0);
    assert!(usp_body < 34 && armor_dmg > 0);
}

#[test]
fn input_validator_rejects_hostile_inputs() {
    let mut good = PlayerInput { forward: 1.0, strafe: -0.5, yaw: 1.2, pitch: -0.3, ..Default::default() };
    assert!(validate_input(&mut good));

    let mut nan_inp = PlayerInput { yaw: f32::NAN, ..Default::default() };
    assert!(!validate_input(&mut nan_inp));

    let mut bad_btn = PlayerInput { buttons: 0x8000, ..Default::default() };
    assert!(!validate_input(&mut bad_btn));
}

#[test]
fn defuse_c4_plant_and_buy_flow() {
    let map = ActiveMap::from_id(MAP_DUST2);
    let mut world = World::new();
    let mut sim = SimState::new(MODE_DEFUSE, MAP_DUST2, 2, 42);
    init_match(&mut world, &mut sim, &map);

    let t_ent = spawn_player(&mut world, &mut sim, &map, TEAM_T, false, "BombGuy");
    // Give money + C4 + teleport to Site A during live phase
    {
        let mut m = world.get::<&mut NetMatch>(sim.match_entity.unwrap()).unwrap();
        m.phase = PHASE_LIVE;
        m.bomb_state = BOMB_CARRIED;
    }
    // First test buying an AK-47 inside T buy zone
    {
        let mut p = world.get::<&mut NetPlayer>(t_ent).unwrap();
        p.money = 4000;
        p.has_c4 = 1;
    }
    let buy_in = PlayerInput { buy_req: BuyItem::Ak47 as u8, ..Default::default() };
    step_simulation(&mut world, &mut sim, &map, Some((t_ent, buy_in)), FIXED_DT as f32);
    {
        let p = world.get::<&NetPlayer>(t_ent).unwrap();
        assert_eq!(p.weapon_id(), WeaponId::Ak47);
        assert_eq!(p.money, 1500);
    }

    // Move to Site A floor (open default plant spot) and hold E to plant C4
    {
        let mut b = world.get::<&mut PlayerBody>(t_ent).unwrap();
        b.set_pos(vec3(22.2, 2.68, -32.2));
        b.grounded = 1;
    }
    let plant_in = PlayerInput { buttons: BTN_USE, ..Default::default() };
    for _ in 0..205 {
        step_simulation(&mut world, &mut sim, &map, Some((t_ent, plant_in.clone())), FIXED_DT as f32);
    }
    let m = world.get::<&NetMatch>(sim.match_entity.unwrap()).unwrap();
    assert_eq!(m.bomb_state, BOMB_PLANTED, "C4 should be planted after 3.2s");
    assert_eq!(m.bomb_site, 1);
}

#[test]
fn deathmatch_bots_fight_without_panicking() {
    let map = ActiveMap::from_id(MAP_ASSAULT);
    let mut world = World::new();
    let mut sim = SimState::new(MODE_DEATHMATCH, MAP_ASSAULT, 6, 99);
    init_match(&mut world, &mut sim, &map);
    for _ in 0..240 {
        step_simulation(&mut world, &mut sim, &map, None, FIXED_DT as f32);
    }
    assert_eq!(world.query::<&NetPlayer>().iter().count(), 6);
}

#[test]
fn multiplayer_handshake_and_prediction_over_sim_network() {
    let headless = || {
        Engine::with_config(EngineConfig { fixed_dt: FIXED_DT, ..EngineConfig::headless() })
            .expect("headless engine")
    };
    let net = SimNetwork::new(Conditions::default(), 7);

    let mut server = headless();
    server
        .add_plugin(MultiplayerPlugin::<PlayerInput>::server(net.server(), net_config(8)))
        .unwrap();
    register_net(&mut server).unwrap();
    let map = ActiveMap::from_id(MAP_DUST2);
    let mut sim = SimState::new(MODE_DEATHMATCH, MAP_DUST2, 2, 123);
    init_match(server.world_mut(), &mut sim, &map);
    server.insert_resource(map);
    server.insert_resource(sim);
    server
        .on_join::<PlayerInput>(|engine, _peer| {
            let map = engine.resources().get::<ActiveMap>().map(|m| (*m).clone()).unwrap();
            let mut sim = engine.resources_mut().remove::<SimState>().unwrap();
            let e = spawn_player(engine.world_mut(), &mut sim, &map, TEAM_CT, false, "Efe");
            engine.insert_resource(sim);
            e
        })
        .unwrap();

    let mut client = headless();
    client
        .add_plugin(MultiplayerPlugin::<PlayerInput>::client(net.connect(), net_config(8)))
        .unwrap();
    register_net(&mut client).unwrap();
    client.insert_resource(ActiveMap::from_id(MAP_DUST2));
    client.insert_resource(LocalInput(PlayerInput {
        forward: 1.0,
        buttons: BTN_FIRE,
        name: name_bytes("Efe"),
        ..Default::default()
    }));

    for _ in 0..120 {
        net.advance(Duration::from_secs_f64(FIXED_DT));
        server.run_frames(1, FIXED_DT);
        client.run_frames(1, FIXED_DT);
    }

    let session = client.resources().get::<ClientSession<PlayerInput>>().unwrap();
    assert_eq!(session.status(), ClientStatus::Playing);
    assert!(session.avatar().is_some());
    assert!(client.world().query::<&NetMatch>().iter().next().is_some());
    assert!(client.world().query::<&NetPlayer>().iter().count() >= 3);
}

#[cfg(feature = "client")]
#[test]
fn skinned_soldiers_pass_glb_import() {
    use adana_1_6::assets::character::soldier_model;
    use efeengine_render3d::contract::ImportLimits;
    use efeengine_render3d::fixtures::write_glb;
    use efeengine_render3d::import::import_glb;

    for is_t in [false, true] {
        let model = soldier_model(is_t);
        let glb = write_glb(&model);
        let imported = import_glb(&glb, &ImportLimits::trusted()).expect("valid skinned soldier GLB");
        assert_eq!(imported.model.rig.skins.len(), 1);
        assert_eq!(imported.model.rig.skins[0].joints.len(), 16);
        assert_eq!(imported.model.rig.clips.len(), 3);
    }
}

#[cfg(feature = "client")]
#[test]
fn opengameart_m4a1_glb_and_wav_sfx_load_cleanly() {
    use adana_1_6::assets::audio::decode_wav_mono;
    use efeengine_render3d::contract::ImportLimits;
    use efeengine_render3d::import::import_glb;

    let glb = include_bytes!("../src/assets/models/m4a1.glb");
    let imported = import_glb(glb, &ImportLimits::trusted()).expect("valid M4A1 GLB");
    assert_eq!(imported.model.materials.len(), 3);
    assert_eq!(imported.model.parts.len(), 3);

    for wav in [
        include_bytes!("../src/assets/sfx/clipload1.wav").as_slice(),
        include_bytes!("../src/assets/sfx/clipload2.wav").as_slice(),
        include_bytes!("../src/assets/sfx/gun_fire.wav").as_slice(),
        include_bytes!("../src/assets/sfx/gun_fire2.wav").as_slice(),
        include_bytes!("../src/assets/sfx/singlebullet1.wav").as_slice(),
    ] {
        let pcm = decode_wav_mono(wav);
        assert!(pcm.len() > 2000, "decoded WAV too short: {}", pcm.len());
        let peak = pcm.iter().fold(0.0_f32, |a, &v| a.max(v.abs()));
        assert!(peak > 0.1, "decoded WAV unexpectedly silent: peak={peak}");
    }
}

#[cfg(feature = "client")]
#[test]
fn tactical_radio_wavs_decode_at_source_rate() {
    use adana_1_6::assets::audio::decode_wav_mono_with_rate;

    for (name, wav) in [
        ("go", include_bytes!("../src/assets/sfx/radio_go.wav").as_slice()),
        ("fire in the hole", include_bytes!("../src/assets/sfx/radio_fire_in_hole.wav").as_slice()),
        ("bomb planted", include_bytes!("../src/assets/sfx/radio_bomb_planted.wav").as_slice()),
        ("bomb defused", include_bytes!("../src/assets/sfx/radio_bomb_defused.wav").as_slice()),
        ("CT win", include_bytes!("../src/assets/sfx/radio_ct_win.wav").as_slice()),
        ("T win", include_bytes!("../src/assets/sfx/radio_t_win.wav").as_slice()),
    ] {
        let (pcm, rate) = decode_wav_mono_with_rate(wav);
        assert_eq!(rate, 16_000, "{name}");
        assert!(pcm.len() > 4_000, "{name}: decoded only {} samples", pcm.len());
        let peak = pcm.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.15, "{name}: decoded peak was {peak}");
    }
}
