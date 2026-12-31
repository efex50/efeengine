//! Deterministic 2D physics fixtures and predicted 2D character fixture.

use std::collections::BTreeMap;

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_net_physics::{
    CharacterInput2d, CharacterMotor2d, CharacterMotorConfig2d, StaticCollider2d, StaticCollision2d, predict_character_2d,
};
use efeengine_physics2d::rapier2d::dynamics::{ImpulseJointHandle, RevoluteJointBuilder};
use efeengine_physics2d::{
    CharacterController2D, Collider2D, CollisionEvent2D, CollisionGroups2D, DEFAULT_LENGTH_UNIT, Physics2D, Physics2DConfig,
    Physics2DPlugin, QueryFilter2D, RigidBody2D, SensorEvent2D,
};
use efeengine_platform::time::Instant;

use crate::schema::{BodySnapshot, DT, FixtureRecorder, FixtureReport, Rng, StateHasher, json_f32};

const LU: f32 = DEFAULT_LENGTH_UNIT;

fn make_physics_2d(config: Physics2DConfig, build: impl FnOnce(&mut World)) -> (Physics2D, World) {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics2DPlugin::with_config(config)).expect("physics2d plugin");
    build(engine.world_mut());
    // Sync all initial entities into Rapier without advancing simulation time.
    engine.run_frames(1, 0.0);
    let physics = engine.resources_mut().remove::<Physics2D>().expect("Physics2D resource");
    let world = std::mem::take(engine.world_mut());
    (physics, world)
}

fn hash_bodies_2d(physics: &Physics2D, bodies: &[Entity], h: &mut StateHasher) {
    for &e in bodies {
        let handle = physics.body_handle(e).expect("tracked body handle");
        let rb = physics.bodies().get(handle).expect("rapier body");
        let t = rb.translation();
        let v = rb.linvel();
        h.vec2([t.x, t.y]);
        h.f32(rb.rotation().angle());
        h.vec2([v.x, v.y]);
        h.f32(rb.angvel());
        h.bool(rb.is_sleeping());
    }
}

fn snapshot_bodies_2d(physics: &Physics2D, bodies: &[Entity]) -> Vec<BodySnapshot> {
    bodies
        .iter()
        .map(|&e| {
            let handle = physics.body_handle(e).expect("tracked body handle");
            let rb = physics.bodies().get(handle).expect("rapier body");
            let t = rb.translation();
            let v = rb.linvel();
            BodySnapshot { pos: [json_f32(t.x), json_f32(t.y), 0.0], vel: [json_f32(v.x), json_f32(v.y), 0.0] }
        })
        .collect()
}

fn hash_events_2d(
    collisions: &[CollisionEvent2D],
    sensors: &[SensorEvent2D],
    index_map: &BTreeMap<Entity, u32>,
    h: &mut StateHasher,
) -> u64 {
    h.u32(collisions.len() as u32);
    for ev in collisions {
        match *ev {
            CollisionEvent2D::Started { a, b, .. } => {
                h.u8(1);
                h.u32(*index_map.get(&a).unwrap_or(&u32::MAX));
                h.u32(*index_map.get(&b).unwrap_or(&u32::MAX));
            }
            CollisionEvent2D::Stopped { a, b, .. } => {
                h.u8(2);
                h.u32(*index_map.get(&a).unwrap_or(&u32::MAX));
                h.u32(*index_map.get(&b).unwrap_or(&u32::MAX));
            }
        }
    }
    h.u32(sensors.len() as u32);
    for ev in sensors {
        match *ev {
            SensorEvent2D::Entered { sensor, other, .. } => {
                h.u8(3);
                h.u32(*index_map.get(&sensor).unwrap_or(&u32::MAX));
                h.u32(*index_map.get(&other).unwrap_or(&u32::MAX));
            }
            SensorEvent2D::Exited { sensor, other, .. } => {
                h.u8(4);
                h.u32(*index_map.get(&sensor).unwrap_or(&u32::MAX));
                h.u32(*index_map.get(&other).unwrap_or(&u32::MAX));
            }
        }
    }
    (collisions.len() + sensors.len()) as u64
}

fn entity_index_map(entities: &[Entity]) -> BTreeMap<Entity, u32> {
    entities.iter().enumerate().map(|(i, &e)| (e, i as u32)).collect()
}

/// Ordered list of 2D fixture names.
pub const FIXTURE_NAMES_2D: &[&str] = &[
    "resting_stack_2d",
    "collapsing_stack_2d",
    "dynamic_pile_2d",
    "joint_chain_2d",
    "character_slopes_stairs_2d",
    "one_way_platforms_2d",
    "character_dynamic_2d",
    "events_ordering_2d",
    "impulse_explosion_2d",
    "predicted_character_2d",
];

/// Run one 2D fixture by name, or return `None` if unknown.
pub fn run_fixture_2d(name: &str, ticks: u64, checkpoint_every: u64, seed: u64, all_ticks: bool) -> Option<FixtureReport> {
    let report = match name {
        "resting_stack_2d" => resting_stack_2d(ticks, checkpoint_every, all_ticks),
        "collapsing_stack_2d" => collapsing_stack_2d(ticks, checkpoint_every, all_ticks),
        "dynamic_pile_2d" => dynamic_pile_2d(ticks, checkpoint_every, seed, all_ticks),
        "joint_chain_2d" => joint_chain_2d(ticks, checkpoint_every, all_ticks),
        "character_slopes_stairs_2d" => character_slopes_stairs_2d(ticks, checkpoint_every, all_ticks),
        "one_way_platforms_2d" => one_way_platforms_2d(ticks, checkpoint_every, all_ticks),
        "character_dynamic_2d" => character_dynamic_2d(ticks, checkpoint_every, all_ticks),
        "events_ordering_2d" => events_ordering_2d(ticks, checkpoint_every, seed, all_ticks),
        "impulse_explosion_2d" => impulse_explosion_2d(ticks, checkpoint_every, seed, all_ticks),
        "predicted_character_2d" => predicted_character_2d(ticks, checkpoint_every, all_ticks),
        _ => return None,
    };
    Some(report)
}

fn resting_stack_2d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut dynamic = Vec::with_capacity(10);
    let (mut physics, _world) = make_physics_2d(Physics2DConfig::default(), |w| {
        w.spawn((Transform::from_position(vec2(0.0, -0.5 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(20.0 * LU, 0.5 * LU)));
        for i in 0..10 {
            let y = (0.5 + i as f32) * LU;
            dynamic.push(w.spawn((
                Transform::from_position(vec2(0.0, y)),
                RigidBody2D::dynamic(),
                Collider2D::cuboid(0.5 * LU, 0.5 * LU).with_friction(0.6).with_restitution(0.0),
            )));
        }
    });
    let mut rec = FixtureRecorder::new("resting_stack_2d", 2, "stack", ticks, cp, LU, dynamic.len(), all_ticks);
    for tick in 1..=ticks {
        let t0 = Instant::now();
        let (c, s) = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        hash_bodies_2d(&physics, &dynamic, &mut h);
        rec.record_tick(tick, ns, h, (c.len() + s.len()) as u64, || snapshot_bodies_2d(&physics, &dynamic));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn collapsing_stack_2d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut dynamic = Vec::with_capacity(13);
    let mut ball = Entity::DANGLING;
    let (mut physics, _world) = make_physics_2d(Physics2DConfig::default(), |w| {
        w.spawn((Transform::from_position(vec2(0.0, -0.5 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(30.0 * LU, 0.5 * LU)));
        w.spawn((Transform::from_position(vec2(-20.0 * LU, 6.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(0.5 * LU, 8.0 * LU)));
        w.spawn((Transform::from_position(vec2(20.0 * LU, 6.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(0.5 * LU, 8.0 * LU)));
        // Offset 12-box tower (3 columns x 4 rows with progressive x-offset).
        for row in 0..4 {
            for col in 0..3 {
                let x = (col as f32 - 1.0) * 1.05 * LU + row as f32 * 0.14 * LU;
                let y = (0.5 + row as f32 * 1.01) * LU;
                dynamic.push(w.spawn((
                    Transform::from_position(vec2(x, y)),
                    RigidBody2D::dynamic(),
                    Collider2D::cuboid(0.45 * LU, 0.48 * LU).with_friction(0.5).with_restitution(0.05),
                )));
            }
        }
        ball = w.spawn((
            Transform::from_position(vec2(-8.0 * LU, 2.0 * LU)),
            RigidBody2D::dynamic().with_ccd(true),
            Collider2D::ball(0.55 * LU).with_density(3.0).with_restitution(0.25),
        ));
        dynamic.push(ball);
    });
    let mut rec = FixtureRecorder::new("collapsing_stack_2d", 2, "stack", ticks, cp, LU, dynamic.len(), all_ticks);
    for tick in 1..=ticks {
        if tick == 60 {
            let _ = physics.set_linear_velocity(ball, vec2(18.0 * LU, 1.5 * LU));
        } else if tick % 1000 == 0 {
            let sign = if (tick / 1000) % 2 == 0 { -1.0 } else { 1.0 };
            let _ = physics.apply_impulse(ball, vec2(sign * 22.0 * LU, 9.0 * LU));
        }
        let t0 = Instant::now();
        let (c, s) = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        hash_bodies_2d(&physics, &dynamic, &mut h);
        rec.record_tick(tick, ns, h, (c.len() + s.len()) as u64, || snapshot_bodies_2d(&physics, &dynamic));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn dynamic_pile_2d(ticks: u64, cp: u64, seed: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut rng = Rng::new(seed ^ 0x2D_01);
    let mut dynamic = Vec::with_capacity(20);
    let (mut physics, _world) = make_physics_2d(Physics2DConfig::default(), |w| {
        // Fixed U-shaped bin.
        w.spawn((Transform::from_position(vec2(0.0, -0.5 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(7.0 * LU, 0.5 * LU)));
        w.spawn((Transform::from_position(vec2(-6.5 * LU, 6.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(0.5 * LU, 7.0 * LU)));
        w.spawn((Transform::from_position(vec2(6.5 * LU, 6.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(0.5 * LU, 7.0 * LU)));
        for i in 0..20 {
            let col = (i % 5) as f32 - 2.0;
            let row = (i / 5) as f32;
            let x = col * 1.4 * LU + rng.range_f32(-0.2, 0.2) * LU;
            let y = (1.5 + row * 1.5) * LU + rng.range_f32(0.0, 0.25) * LU;
            let rot = rng.range_f32(-0.35, 0.35);
            let col_shape = if i % 3 == 0 {
                Collider2D::ball(0.45 * LU).with_friction(0.4).with_restitution(0.2)
            } else {
                Collider2D::cuboid(0.45 * LU, 0.42 * LU).with_friction(0.55).with_restitution(0.05)
            };
            dynamic.push(w.spawn((
                Transform { position: vec2(x, y), rotation: rot, ..Transform::default() },
                RigidBody2D::dynamic(),
                col_shape,
            )));
        }
    });
    let mut rec = FixtureRecorder::new("dynamic_pile_2d", 2, "pile", ticks, cp, LU, dynamic.len(), all_ticks);
    for tick in 1..=ticks {
        if tick % 2000 == 0 {
            for (i, &e) in dynamic.iter().enumerate() {
                let dir = if i % 2 == 0 { 1.0 } else { -1.0 };
                let _ = physics.apply_impulse(e, vec2(dir * 2.5 * LU, 7.5 * LU));
            }
        }
        let t0 = Instant::now();
        let (c, s) = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        hash_bodies_2d(&physics, &dynamic, &mut h);
        rec.record_tick(tick, ns, h, (c.len() + s.len()) as u64, || snapshot_bodies_2d(&physics, &dynamic));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn joint_chain_2d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut hook = Entity::DANGLING;
    let mut links = Vec::with_capacity(6);
    let (mut physics, _world) = make_physics_2d(Physics2DConfig::default(), |w| {
        hook = w.spawn((Transform::from_position(vec2(0.0, 10.0 * LU)), RigidBody2D::fixed()));
        for i in 0..6 {
            let y = (10.0 - (i as f32 + 1.0) * 1.2) * LU;
            links.push(
                w.spawn((
                    Transform::from_position(vec2(0.0, y)),
                    RigidBody2D::dynamic().with_linear_damping(0.05).with_angular_damping(0.05),
                    Collider2D::cuboid(0.2 * LU, 0.55 * LU)
                        .with_density(if i == 5 { 3.0 } else { 1.0 })
                        .with_collision_groups(CollisionGroups2D::new(0b1, 0b10)),
                )),
            );
        }
        w.spawn((Transform::from_position(vec2(0.0, -2.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(30.0 * LU, 0.5 * LU)));
    });
    let mut joints: Vec<Option<ImpulseJointHandle>> = Vec::with_capacity(6);
    let hook_h = physics.body_handle(hook).expect("hook handle");
    for i in 0..6 {
        let a = if i == 0 { hook_h } else { physics.body_handle(links[i - 1]).expect("prev link") };
        let b = physics.body_handle(links[i]).expect("link");
        let mut builder = RevoluteJointBuilder::new()
            .local_anchor1(if i == 0 {
                efeengine_physics2d::rapier2d::math::Vector::ZERO
            } else {
                efeengine_physics2d::rapier2d::math::Vector::new(0.0, -0.6 * LU)
            })
            .local_anchor2(efeengine_physics2d::rapier2d::math::Vector::new(0.0, 0.6 * LU));
        if i == 0 {
            builder = builder.motor_velocity(3.5, 25.0).motor_max_force(200.0 * LU * LU);
        }
        joints.push(Some(physics.impulse_joints_mut().insert(a, b, builder, true)));
    }
    let mut broken_count = 0u64;
    let mut rec = FixtureRecorder::new("joint_chain_2d", 2, "joint", ticks, cp, LU, links.len(), all_ticks);
    for tick in 1..=ticks {
        if tick % 300 == 0
            && let Some(jh) = joints[0]
            && let Some(j) = physics.impulse_joints_mut().get_mut(jh, true)
        {
            let target = if (tick / 300) % 2 == 0 { 3.5 } else { -3.5 };
            j.data.set_motor_velocity(efeengine_physics2d::rapier2d::dynamics::JointAxis::AngX, target, 25.0);
        }
        let t0 = Instant::now();
        let _ = physics.step_raw(DT);
        // Mirror physics3d break threshold logic on link 3 (index 3).
        let mut events_this_tick = 0u64;
        if let Some(jh) = joints[3]
            && let Some(j) = physics.impulse_joints().get(jh)
        {
            let substeps = physics.integration_parameters().num_solver_iterations.max(1) as f32;
            let force = j.impulses.x.hypot(j.impulses.y) * substeps / DT;
            if tick >= 180 && force > 0.0 {
                physics.impulse_joints_mut().remove(jh, true);
                joints[3] = None;
                broken_count += 1;
                events_this_tick += 1;
            }
        }
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        let mask: u32 = joints.iter().enumerate().fold(0u32, |m, (i, j)| if j.is_some() { m | (1 << i) } else { m });
        h.u32(mask);
        h.u64(broken_count);
        hash_bodies_2d(&physics, &links, &mut h);
        rec.record_tick(tick, ns, h, events_this_tick, || snapshot_bodies_2d(&physics, &links));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn character_slopes_stairs_2d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let (physics, _world) = make_physics_2d(Physics2DConfig::default(), |w| {
        // Flat start floor.
        w.spawn((Transform::from_position(vec2(0.0, -0.5 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(30.0 * LU, 0.5 * LU)));
        // Left/right bounding walls.
        w.spawn((Transform::from_position(vec2(-16.0 * LU, 6.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(0.5 * LU, 8.0 * LU)));
        w.spawn((Transform::from_position(vec2(24.0 * LU, 6.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(0.5 * LU, 8.0 * LU)));
        // Walkable ramp (25 deg).
        w.spawn((
            Transform { position: vec2(4.0 * LU, 0.9 * LU), rotation: 25.0_f32.to_radians(), ..Transform::default() },
            RigidBody2D::fixed(),
            Collider2D::cuboid(3.0 * LU, 0.25 * LU),
        ));
        // Steep slide slope (60 deg).
        w.spawn((
            Transform { position: vec2(-6.0 * LU, 1.8 * LU), rotation: -60.0_f32.to_radians(), ..Transform::default() },
            RigidBody2D::fixed(),
            Collider2D::cuboid(2.8 * LU, 0.25 * LU),
        ));
        // 5 stairs ascending to the right.
        for s in 0..5 {
            let h_step = (s as f32 + 1.0) * 0.25 * LU;
            w.spawn((
                Transform::from_position(vec2((9.0 + s as f32 * 0.9) * LU, h_step * 0.5)),
                RigidBody2D::fixed(),
                Collider2D::cuboid(0.45 * LU, h_step * 0.5),
            ));
        }
    });
    let ctrl = CharacterController2D::new(0.55 * LU, 0.35 * LU);
    let half_h = ctrl.total_height() * 0.5;
    let filter = QueryFilter2D::new();
    let mut pos = vec2(-2.0 * LU, half_h + ctrl.offset);
    let mut vy = 0.0_f32;
    let mut grounded = false;
    let mut rec = FixtureRecorder::new("character_slopes_stairs_2d", 2, "character", ticks, cp, LU, 1, all_ticks);
    for tick in 1..=ticks {
        let phase = (tick / 240) % 4;
        let move_x = match phase {
            0 | 1 => 1.0,
            _ => -1.0,
        };
        if grounded && tick % 180 == 30 {
            vy = 6.5 * LU;
        }
        vy = (vy - 9.81 * LU * DT).max(-25.0 * LU);
        let desired = vec2(move_x * 6.0 * LU * DT, vy * DT);
        let t0 = Instant::now();
        let res = physics.move_character_pure(&ctrl, pos, desired, DT, &filter).expect("move_character_pure 2d");
        let ns = t0.elapsed().as_nanos() as u64;
        pos = res.position;
        grounded = res.grounded;
        if grounded && vy < 0.0 {
            vy = 0.0;
        }
        let mut h = StateHasher::new();
        h.vec2([pos.x, pos.y]);
        h.f32(vy);
        h.bool(res.grounded);
        h.bool(res.is_sliding_down_slope);
        h.u32(res.collisions.len() as u32);
        for c in &res.collisions {
            h.vec2([c.point.x, c.point.y]);
            h.vec2([c.normal.x, c.normal.y]);
        }
        rec.record_tick(tick, ns, h, res.collisions.len() as u64, || {
            vec![BodySnapshot { pos: [json_f32(pos.x), json_f32(pos.y), 0.0], vel: [json_f32(move_x * 6.0 * LU), json_f32(vy), 0.0] }]
        });
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn one_way_platforms_2d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut balls = Vec::with_capacity(4);
    let mut plat1 = Entity::DANGLING;
    let (mut physics, _world) = make_physics_2d(Physics2DConfig::default(), |w| {
        w.spawn((Transform::from_position(vec2(0.0, -0.5 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(12.0 * LU, 0.5 * LU)));
        plat1 = w.spawn((
            Transform::from_position(vec2(0.0, 1.8 * LU)),
            RigidBody2D::fixed(),
            Collider2D::cuboid(7.0 * LU, 0.12 * LU).with_one_way(true),
        ));
        w.spawn((
            Transform::from_position(vec2(0.0, 3.8 * LU)),
            RigidBody2D::fixed(),
            Collider2D::cuboid(5.0 * LU, 0.12 * LU).with_one_way(true),
        ));
        for i in 0..4 {
            let x = (i as f32 - 1.5) * 1.6 * LU;
            balls.push(w.spawn((
                Transform::from_position(vec2(x, 0.6 * LU)),
                RigidBody2D::dynamic(),
                Collider2D::ball(0.35 * LU).with_restitution(0.2),
            )));
        }
    });
    let ctrl = CharacterController2D::new(0.55 * LU, 0.35 * LU);
    let half_h = ctrl.total_height() * 0.5;
    let mut pos = vec2(0.0, half_h + ctrl.offset);
    let mut vy = 0.0_f32;
    let mut grounded = false;
    let mut rec = FixtureRecorder::new("one_way_platforms_2d", 2, "one_way", ticks, cp, LU, balls.len() + 1, all_ticks);
    for tick in 1..=ticks {
        if tick % 300 == 10 {
            for (i, &b) in balls.iter().enumerate() {
                let speed = if i % 2 == 0 { 10.5 } else { 13.0 };
                let _ = physics.set_linear_velocity(b, vec2(0.0, speed * LU));
            }
        }
        let drop_through = (tick % 360) >= 240 && (tick % 360) < 270;
        let filter = if drop_through { QueryFilter2D::new().exclude(plat1) } else { QueryFilter2D::new() };
        if grounded && tick % 360 == 20 {
            vy = 10.0 * LU;
        }
        vy = (vy - 9.81 * LU * DT).max(-25.0 * LU);
        let move_x = if (tick / 180) % 2 == 0 { 1.0 } else { -1.0 };
        let t0 = Instant::now();
        let (c, s) = physics.step_raw(DT);
        let res = physics.move_character_pure(&ctrl, pos, vec2(move_x * 2.5 * LU * DT, vy * DT), DT, &filter).expect("one_way char");
        let ns = t0.elapsed().as_nanos() as u64;
        pos = res.position;
        if pos.x.abs() > 4.0 * LU {
            pos.x = pos.x.clamp(-4.0 * LU, 4.0 * LU);
        }
        grounded = res.grounded;
        if grounded && vy < 0.0 {
            vy = 0.0;
        }
        let mut h = StateHasher::new();
        hash_bodies_2d(&physics, &balls, &mut h);
        h.vec2([pos.x, pos.y]);
        h.f32(vy);
        h.bool(res.grounded);
        rec.record_tick(tick, ns, h, (c.len() + s.len() + res.collisions.len()) as u64, || {
            let mut snaps = snapshot_bodies_2d(&physics, &balls);
            snaps
                .push(BodySnapshot { pos: [json_f32(pos.x), json_f32(pos.y), 0.0], vel: [json_f32(move_x * 2.5 * LU), json_f32(vy), 0.0] });
            snaps
        });
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn character_dynamic_2d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut dynamic = Vec::with_capacity(6);
    let (mut physics, _world) = make_physics_2d(Physics2DConfig::default(), |w| {
        w.spawn((Transform::from_position(vec2(0.0, -0.5 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(14.0 * LU, 0.5 * LU)));
        w.spawn((Transform::from_position(vec2(-10.0 * LU, 4.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(0.5 * LU, 5.0 * LU)));
        w.spawn((Transform::from_position(vec2(10.0 * LU, 4.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(0.5 * LU, 5.0 * LU)));
        for i in 0..6 {
            let x = (i as f32 - 2.5) * 1.5 * LU;
            let shape = if i % 2 == 0 { Collider2D::cuboid(0.45 * LU, 0.45 * LU) } else { Collider2D::ball(0.4 * LU) };
            dynamic.push(w.spawn((Transform::from_position(vec2(x, 0.6 * LU)), RigidBody2D::dynamic(), shape.with_friction(0.45))));
        }
    });
    let mut ctrl = CharacterController2D::new(0.55 * LU, 0.35 * LU);
    ctrl.push_dynamic_bodies = true;
    let half_h = ctrl.total_height() * 0.5;
    let filter = QueryFilter2D::new();
    let mut pos = vec2(-7.0 * LU, half_h + ctrl.offset);
    let mut vy = 0.0_f32;
    let mut grounded = false;
    let mut rec = FixtureRecorder::new("character_dynamic_2d", 2, "character", ticks, cp, LU, dynamic.len() + 1, all_ticks);
    for tick in 1..=ticks {
        let dir = if (tick / 200) % 2 == 0 { 1.0 } else { -1.0 };
        if grounded && tick % 250 == 120 {
            vy = 5.5 * LU;
        }
        vy = (vy - 9.81 * LU * DT).max(-25.0 * LU);
        let t0 = Instant::now();
        let res = physics.move_character(&ctrl, pos, vec2(dir * 6.5 * LU * DT, vy * DT), DT, &filter).expect("move_character 2d");
        let (c, s) = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        pos = res.position;
        grounded = res.grounded;
        if grounded && vy < 0.0 {
            vy = 0.0;
        }
        let mut h = StateHasher::new();
        hash_bodies_2d(&physics, &dynamic, &mut h);
        h.vec2([pos.x, pos.y]);
        h.f32(vy);
        h.bool(res.grounded);
        rec.record_tick(tick, ns, h, (c.len() + s.len() + res.collisions.len()) as u64, || {
            let mut snaps = snapshot_bodies_2d(&physics, &dynamic);
            snaps.push(BodySnapshot { pos: [json_f32(pos.x), json_f32(pos.y), 0.0], vel: [json_f32(dir * 6.5 * LU), json_f32(vy), 0.0] });
            snaps
        });
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn events_ordering_2d(ticks: u64, cp: u64, seed: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut rng = Rng::new(seed ^ 0x2D_02);
    let mut all_entities = Vec::with_capacity(20);
    let mut balls = Vec::with_capacity(10);
    let (mut physics, _world) = make_physics_2d(Physics2DConfig::default(), |w| {
        all_entities.push(w.spawn((
            Transform::from_position(vec2(0.0, -0.5 * LU)),
            RigidBody2D::fixed(),
            Collider2D::cuboid(10.0 * LU, 0.5 * LU).with_events(true),
        )));
        all_entities.push(w.spawn((
            Transform::from_position(vec2(-8.0 * LU, 4.0 * LU)),
            RigidBody2D::fixed(),
            Collider2D::cuboid(0.5 * LU, 5.0 * LU).with_events(true),
        )));
        all_entities.push(w.spawn((
            Transform::from_position(vec2(8.0 * LU, 4.0 * LU)),
            RigidBody2D::fixed(),
            Collider2D::cuboid(0.5 * LU, 5.0 * LU).with_events(true),
        )));
        for bx in [-2.5_f32, 2.5] {
            all_entities.push(w.spawn((
                Transform::from_position(vec2(bx * LU, 1.5 * LU)),
                RigidBody2D::fixed(),
                Collider2D::ball(0.75 * LU).with_restitution(0.8).with_events(true),
            )));
        }
        for sy in [1.2_f32, 2.4, 3.6] {
            all_entities.push(w.spawn((
                Transform::from_position(vec2(0.0, sy * LU)),
                RigidBody2D::fixed(),
                Collider2D::cuboid(6.5 * LU, 0.8 * LU).with_sensor(true).with_events(true),
            )));
        }
        for i in 0..10 {
            let x = (i as f32 - 4.5) * 1.1 * LU;
            let y = 5.2 * LU + rng.range_f32(0.0, 0.05) * LU;
            let b = w.spawn((
                Transform::from_position(vec2(x, y)),
                RigidBody2D::dynamic(),
                Collider2D::ball(0.35 * LU).with_restitution(0.6).with_events(true),
            ));
            balls.push(b);
            all_entities.push(b);
        }
    });
    let index_map = entity_index_map(&all_entities);
    let mut rec = FixtureRecorder::new("events_ordering_2d", 2, "events", ticks, cp, LU, balls.len(), all_ticks);
    for tick in 1..=ticks {
        if tick % 400 == 0 {
            for (i, &b) in balls.iter().enumerate() {
                let vx = (i as f32 - 4.5) * 0.6 * LU;
                let _ = physics.set_linear_velocity(b, vec2(vx, 10.0 * LU));
            }
        }
        let t0 = Instant::now();
        let (c, s) = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        let ev_count = hash_events_2d(&c, &s, &index_map, &mut h);
        hash_bodies_2d(&physics, &balls, &mut h);
        rec.record_tick(tick, ns, h, ev_count, || snapshot_bodies_2d(&physics, &balls));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn impulse_explosion_2d(ticks: u64, cp: u64, seed: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut rng = Rng::new(seed ^ 0x2D_03);
    let mut dynamic = Vec::with_capacity(16);
    let (mut physics, _world) = make_physics_2d(Physics2DConfig::default(), |w| {
        w.spawn((Transform::from_position(vec2(0.0, -0.5 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(18.0 * LU, 0.5 * LU)));
        w.spawn((Transform::from_position(vec2(-16.0 * LU, 8.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(0.5 * LU, 9.0 * LU)));
        w.spawn((Transform::from_position(vec2(16.0 * LU, 8.0 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(0.5 * LU, 9.0 * LU)));
        w.spawn((Transform::from_position(vec2(0.0, 16.5 * LU)), RigidBody2D::fixed(), Collider2D::cuboid(18.0 * LU, 0.5 * LU)));
        for i in 0..16 {
            let x = ((i % 4) as f32 - 1.5) * 1.6 * LU;
            let y = (0.8 + (i / 4) as f32 * 1.4) * LU;
            let rot = rng.range_f32(-0.2, 0.2);
            dynamic.push(w.spawn((
                Transform { position: vec2(x, y), rotation: rot, ..Transform::default() },
                RigidBody2D::dynamic(),
                Collider2D::cuboid(0.45 * LU, 0.45 * LU).with_restitution(0.2),
            )));
        }
    });
    let mut rec = FixtureRecorder::new("impulse_explosion_2d", 2, "explosion", ticks, cp, LU, dynamic.len(), all_ticks);
    for tick in 1..=ticks {
        let mut events = 0u64;
        if tick % 500 == 50 {
            let phase = (tick / 500) % 4;
            let center = vec2((phase as f32 - 1.5) * 2.0 * LU, 0.5 * LU);
            let radius = 14.0 * LU;
            let strength = 22.0 * LU;
            for &e in &dynamic {
                if let Some(handle) = physics.body_handle(e)
                    && let Some(rb) = physics.bodies().get(handle)
                {
                    let com = rb.center_of_mass();
                    let delta = vec2(com.x, com.y) - center;
                    let dist = delta.length();
                    if dist < radius {
                        let dir = if dist > 1.0e-6 { delta / dist } else { Vec2::Y };
                        let mag = strength * (1.0 - dist / radius);
                        let _ = physics.apply_impulse(e, dir * mag);
                        events += 1;
                    }
                }
            }
        }
        let t0 = Instant::now();
        let _ = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        hash_bodies_2d(&physics, &dynamic, &mut h);
        rec.record_tick(tick, ns, h, events, || snapshot_bodies_2d(&physics, &dynamic));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn predicted_character_2d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut colliders = vec![
        StaticCollider2d::new(1, vec2(0.0, -0.5 * LU), Collider2D::cuboid(30.0 * LU, 0.5 * LU)),
        StaticCollider2d::new(2, vec2(-16.0 * LU, 6.0 * LU), Collider2D::cuboid(0.5 * LU, 8.0 * LU)),
        StaticCollider2d::new(3, vec2(24.0 * LU, 6.0 * LU), Collider2D::cuboid(0.5 * LU, 8.0 * LU)),
        StaticCollider2d::new(4, vec2(4.0 * LU, 0.9 * LU), Collider2D::cuboid(3.0 * LU, 0.25 * LU)).with_rotation(25.0_f32.to_radians()),
        StaticCollider2d::new(5, vec2(-6.0 * LU, 1.8 * LU), Collider2D::cuboid(2.8 * LU, 0.25 * LU)).with_rotation(-60.0_f32.to_radians()),
        StaticCollider2d::new(6, vec2(0.0, 2.2 * LU), Collider2D::cuboid(4.0 * LU, 0.12 * LU).with_one_way(true)),
    ];
    for s in 0..5 {
        let h_step = (s as f32 + 1.0) * 0.25 * LU;
        colliders.push(StaticCollider2d::new(
            10 + s as u64,
            vec2((9.0 + s as f32 * 0.9) * LU, h_step * 0.5),
            Collider2D::cuboid(0.45 * LU, h_step * 0.5),
        ));
    }
    let collision = StaticCollision2d::new(Physics2DConfig::default(), 1, colliders).expect("StaticCollision2d");
    let mut cfg = CharacterMotorConfig2d::pixels(LU);
    cfg.max_jumps = 2;
    let half_h = cfg.controller.total_height() * 0.5;
    let mut motor = CharacterMotor2d::at(vec2(-2.0 * LU, half_h + cfg.controller.offset));
    let mut rec = FixtureRecorder::new("predicted_character_2d", 2, "predicted_character", ticks, cp, LU, 1, all_ticks);
    for tick in 1..=ticks {
        let phase = (tick / 220) % 4;
        let move_x = if phase < 2 { 1.0 } else { -1.0 };
        let jump_pressed = tick % 110 == 15 || tick % 110 == 38;
        let jump_held = (tick % 110) >= 15 && (tick % 110) < 48;
        let input = CharacterInput2d { move_x, jump_held, jump_pressed };
        let t0 = Instant::now();
        let res = predict_character_2d(&mut motor, input, &collision, &cfg, DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        h.vec2(motor.position);
        h.vec2(motor.velocity);
        h.u32(motor.grounded);
        h.u32(motor.jumps_left);
        h.u32(motor.coyote_ticks);
        h.u32(motor.jump_buffer_ticks);
        h.u32(motor.flags);
        h.u32(motor.discontinuity);
        h.bool(res.is_sliding_down_slope);
        let ev = u64::from(res.jumped) + u64::from(res.landed) + u64::from(res.ceiling_hit);
        rec.record_tick(tick, ns, h, ev, || {
            vec![BodySnapshot {
                pos: [json_f32(motor.position[0]), json_f32(motor.position[1]), 0.0],
                vel: [json_f32(motor.velocity[0]), json_f32(motor.velocity[1]), 0.0],
            }]
        });
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}
