//! Headless physics tests for `physics_playground` (no window or GPU required).

use efeengine_core::math::{Vec3, vec3};
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, RigidBody3D};
use physics_playground::controls::Controls;
use physics_playground::level::{BALL_RADIUS, DOMINO_HALF, PYRAMID_CENTER, TRIGGER_CENTER, pyramid_positions};
use physics_playground::sim::{Playground, ScriptVisual, setup_headless};

fn headless_engine(controls: Controls) -> Engine {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    setup_headless(&mut engine, &controls);
    engine
}

#[test]
fn pyramid_boxes_rest_stably_on_floor() {
    let mut engine = headless_engine(Controls::default());
    let start_positions = pyramid_positions();
    engine.run_frames(180, 1.0 / 60.0);

    let boxes = engine.resources().get::<Playground>().expect("pg").pyramid_boxes.clone();
    assert_eq!(boxes.len(), start_positions.len());
    for (e, start) in boxes.into_iter().zip(start_positions) {
        let pos = Vec3::from_array(engine.world().get::<&Transform3D>(e).expect("box alive").position);
        assert!(pos.y > 0.35, "box sank below floor: {pos:?}");
        assert!(pos.distance(start) < 0.12, "box drifted while resting: got {pos:?}, start {start:?}");
    }
}

#[test]
fn shot_topples_pyramid_stack() {
    let mut engine = headless_engine(Controls::default());
    let start_positions = pyramid_positions();
    engine.run_frames(30, 1.0 / 60.0);

    // Aim player directly at the middle row of the pyramid.
    let (player_e, cam_e) = {
        let pg = engine.resources().get::<Playground>().unwrap();
        (pg.player, pg.camera)
    };
    let eye = Vec3::from_array(engine.world().get::<&Transform3D>(player_e).unwrap().position) + vec3(0.0, 0.7, 0.0);
    let target = PYRAMID_CENTER + vec3(0.0, 0.45, 0.0);
    let d = target - eye;
    let horiz = (d.x * d.x + d.z * d.z).sqrt();
    let yaw = (-d.x).atan2(-d.z);
    let pitch = (d.y / horiz).atan();
    {
        let mut p = engine.world_mut().get::<&mut physics_playground::sim::Player>(player_e).unwrap();
        p.yaw = yaw;
        p.pitch = pitch;
    }
    engine
        .world_mut()
        .get::<&mut Transform3D>(cam_e)
        .unwrap()
        .set_rotation(efeengine_core::math::Quat::from_rotation_y(yaw) * efeengine_core::math::Quat::from_rotation_x(pitch));
    for _ in 0..3 {
        engine.resources_mut().get_mut::<Playground>().unwrap().pending_shots += 1;
        engine.run_frames(4, 1.0 / 60.0);
    }
    engine.run_frames(150, 1.0 / 60.0);

    let boxes = engine.resources().get::<Playground>().unwrap().pyramid_boxes.clone();
    let max_move = boxes
        .into_iter()
        .zip(start_positions)
        .map(|(e, s)| Vec3::from_array(engine.world().get::<&Transform3D>(e).unwrap().position).distance(s))
        .fold(0.0f32, f32::max);
    assert!(max_move > 0.35, "expected raycast shot to move pyramid stack, max_move = {max_move}");
}

#[test]
fn trigger_counts_entries_and_lights_up() {
    let mut engine = headless_engine(Controls::default());
    engine.run_frames(5, 1.0 / 60.0);
    assert!(!engine.resources().get::<Playground>().unwrap().is_trigger_active());
    assert_eq!(engine.resources().get::<Playground>().unwrap().trigger_entries, 0);

    // Drop a ball into the trigger volume.
    let probe = engine.world_mut().spawn((
        Transform3D::from_position(TRIGGER_CENTER + vec3(0.0, 2.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(BALL_RADIUS),
    ));
    engine.run_frames(60, 1.0 / 60.0);
    {
        let pg = engine.resources().get::<Playground>().unwrap();
        assert!(pg.trigger_entries >= 1, "expected trigger entry count >= 1");
        assert!(pg.is_trigger_active(), "expected trigger to stay lit while ball is inside");
    }

    // Despawning the ball turns the trigger back off.
    let _ = engine.world_mut().despawn(probe);
    engine.run_frames(10, 1.0 / 60.0);
    assert!(!engine.resources().get::<Playground>().unwrap().is_trigger_active());
}

#[test]
fn buke_script_spawns_caps_reacts_and_patrols() {
    let mut engine = headless_engine(Controls::default());
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for frame in 0..900 {
        if frame == 60 {
            // Drop a ball into the trigger zone so `SensorEntered` fires for the script too.
            engine.world_mut().spawn((
                Transform3D::from_position(TRIGGER_CENTER + vec3(0.0, 1.5, 0.0)),
                RigidBody3D::dynamic(),
                Collider3D::ball(0.25),
            ));
        }
        engine.run_frames(1, 1.0 / 60.0);
        let pg = engine.resources().get::<Playground>().unwrap();
        let (bx, by) = pg.bridge.bot_position();
        if bx != 0.0 || by != 0.0 {
            min_x = min_x.min(bx);
            max_x = max_x.max(bx);
            max_y = max_y.max(by);
        }
        let live_balls = engine.world().query::<&ScriptVisual>().iter().filter(|sv| sv.kind == 1).count();
        assert!(live_balls <= 12, "script exceeded ball cap: {live_balls}");
    }

    let pg = engine.resources().get::<Playground>().unwrap();
    assert!(pg.bridge.script_balls() >= 10 && pg.bridge.script_balls() <= 12, "script ball count = {}", pg.bridge.script_balls());
    assert!(pg.bridge.script_reactions() >= 1, "expected script to react to SensorEntered");
    assert!(max_x - min_x > 2.0, "expected patrol bot to move horizontally: [{min_x}, {max_x}]");
    assert!(max_y > 1.35, "expected patrol bot to jump: max_y = {max_y}");
}

#[test]
fn autopilot_visits_stops_and_toggles_wireframe() {
    let mut engine = headless_engine(Controls { autoplay: true, ..Controls::default() });
    let start_positions = pyramid_positions();
    engine.run_frames(1200, 1.0 / 60.0);

    let pg = engine.resources().get::<Playground>().unwrap();
    assert!(pg.bot.visited_trigger, "autopilot should walk into trigger zone");
    assert!(pg.bot.climbed_stairs, "autopilot should climb the stairs");
    assert!(pg.bot.enabled_wireframe, "autopilot should turn wireframes on");
    assert!(pg.bot.shots_fired >= 4, "autopilot should shoot pyramid and domino");
    assert!(pg.bot.balls_thrown >= 1, "autopilot should throw a ball");
    assert!(pg.trigger_entries >= 1, "autopilot should increment trigger counter");
    let fallen = pg.dominoes.iter().filter(|&&e| engine.world().get::<&Transform3D>(e).unwrap().position[1] < DOMINO_HALF.y * 0.8).count();
    assert!(fallen >= 6, "the domino row should fall: {fallen}");

    let max_move = pg
        .pyramid_boxes
        .iter()
        .copied()
        .zip(start_positions)
        .map(|(e, s)| Vec3::from_array(engine.world().get::<&Transform3D>(e).unwrap().position).distance(s))
        .fold(0.0f32, f32::max);
    assert!(max_move > 0.3, "autopilot shot should displace pyramid stack: {max_move}");
}

#[test]
fn reset_restores_clean_state() {
    let mut engine = headless_engine(Controls::default());
    let start_positions = pyramid_positions();
    engine.run_frames(30, 1.0 / 60.0);

    // Dirty the scene: throw balls, trigger sensor, displace a box.
    engine.resources_mut().get_mut::<Playground>().unwrap().pending_throws = 3;
    let probe = engine.world_mut().spawn((
        physics_playground::sim::ArenaTag::LooseBall,
        Transform3D::from_position(TRIGGER_CENTER),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.25),
    ));
    engine.run_frames(20, 1.0 / 60.0);
    assert!(engine.resources().get::<Playground>().unwrap().trigger_entries >= 1);
    assert_eq!(engine.resources().get::<Playground>().unwrap().thrown_balls.len(), 3);

    // Reset.
    engine.resources_mut().get_mut::<Playground>().unwrap().pending_reset = true;
    engine.run_frames(15, 1.0 / 60.0);
    assert!(!engine.world().contains(probe));

    let pg = engine.resources().get::<Playground>().unwrap();
    assert_eq!(pg.trigger_entries, 0);
    assert!(!pg.is_trigger_active());
    assert!(pg.thrown_balls.is_empty());
    assert_eq!(pg.reset_count, 1);
    for (e, s) in pg.pyramid_boxes.iter().copied().zip(start_positions) {
        let pos = Vec3::from_array(engine.world().get::<&Transform3D>(e).unwrap().position);
        assert!(pos.distance(s) < 0.08, "box not reset cleanly: {pos:?} vs {s:?}");
    }
    let bot_count = engine.world().query::<&ScriptVisual>().iter().filter(|sv| sv.kind == 2).count();
    assert_eq!(bot_count, 1, "expected fresh patrol bot after reset");
}
