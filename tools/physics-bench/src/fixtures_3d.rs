//! Deterministic 3D physics fixtures and predicted 3D character fixture.

use std::collections::BTreeMap;
use std::f32::consts::PI;

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::math::Quat;
use efeengine_core::prelude::*;
use efeengine_net_physics::{
    CharacterInput3d, CharacterMotor3d, CharacterMotorConfig3d, StaticCollider3d, StaticCollision3d, predict_character_3d,
};
use efeengine_physics3d::{
    CharacterController3D, Collider3D, CollisionEvent3D, CollisionGroups3D, Impact3D, Joint3D, JointMotor3D, Physics3D, Physics3DConfig,
    Physics3DPlugin, QueryFilter3D, RigidBody3D, SensorEvent3D,
};
use efeengine_platform::time::Instant;

use crate::schema::{BodySnapshot, DT, FixtureRecorder, FixtureReport, Rng, StateHasher, json_f32};

fn make_physics_3d(config: Physics3DConfig, build: impl FnOnce(&mut World)) -> (Physics3D, World) {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics3DPlugin::with_config(config)).expect("physics3d plugin");
    build(engine.world_mut());
    // Sync all initial entities (including Joint3D) into Rapier without advancing simulation time.
    engine.run_frames(1, 0.0);
    let physics = engine.resources_mut().remove::<Physics3D>().expect("Physics3D resource");
    let world = std::mem::take(engine.world_mut());
    (physics, world)
}

fn hash_bodies_3d(physics: &Physics3D, bodies: &[Entity], h: &mut StateHasher) {
    for &e in bodies {
        let handle = physics.body_handle(e).expect("tracked body handle");
        let rb = physics.bodies().get(handle).expect("rapier body");
        let t = rb.translation();
        let r = rb.rotation();
        let v = rb.linvel();
        let w = rb.angvel();
        h.vec3([t.x, t.y, t.z]);
        h.quat([r.x, r.y, r.z, r.w]);
        h.vec3([v.x, v.y, v.z]);
        h.vec3([w.x, w.y, w.z]);
        h.bool(rb.is_sleeping());
    }
}

fn snapshot_bodies_3d(physics: &Physics3D, bodies: &[Entity]) -> Vec<BodySnapshot> {
    bodies
        .iter()
        .map(|&e| {
            let handle = physics.body_handle(e).expect("tracked body handle");
            let rb = physics.bodies().get(handle).expect("rapier body");
            let t = rb.translation();
            let v = rb.linvel();
            BodySnapshot { pos: [json_f32(t.x), json_f32(t.y), json_f32(t.z)], vel: [json_f32(v.x), json_f32(v.y), json_f32(v.z)] }
        })
        .collect()
}

fn hash_events_3d(
    collisions: &[CollisionEvent3D],
    sensors: &[SensorEvent3D],
    impacts: &[Impact3D],
    index_map: &BTreeMap<Entity, u32>,
    h: &mut StateHasher,
) -> u64 {
    h.u32(collisions.len() as u32);
    for ev in collisions {
        match *ev {
            CollisionEvent3D::Started { a, b, .. } => {
                h.u8(1);
                h.u32(*index_map.get(&a).unwrap_or(&u32::MAX));
                h.u32(*index_map.get(&b).unwrap_or(&u32::MAX));
            }
            CollisionEvent3D::Stopped { a, b, .. } => {
                h.u8(2);
                h.u32(*index_map.get(&a).unwrap_or(&u32::MAX));
                h.u32(*index_map.get(&b).unwrap_or(&u32::MAX));
            }
        }
    }
    h.u32(sensors.len() as u32);
    for ev in sensors {
        match *ev {
            SensorEvent3D::Entered { sensor, other, .. } => {
                h.u8(3);
                h.u32(*index_map.get(&sensor).unwrap_or(&u32::MAX));
                h.u32(*index_map.get(&other).unwrap_or(&u32::MAX));
            }
            SensorEvent3D::Exited { sensor, other, .. } => {
                h.u8(4);
                h.u32(*index_map.get(&sensor).unwrap_or(&u32::MAX));
                h.u32(*index_map.get(&other).unwrap_or(&u32::MAX));
            }
        }
    }
    h.u32(impacts.len() as u32);
    for imp in impacts {
        h.u32(*index_map.get(&imp.a).unwrap_or(&u32::MAX));
        h.u32(*index_map.get(&imp.b).unwrap_or(&u32::MAX));
        h.f32(imp.impulse);
    }
    (collisions.len() + sensors.len() + impacts.len()) as u64
}

fn entity_index_map(entities: &[Entity]) -> BTreeMap<Entity, u32> {
    entities.iter().enumerate().map(|(i, &e)| (e, i as u32)).collect()
}

/// Ordered list of 3D fixture names.
pub const FIXTURE_NAMES_3D: &[&str] = &[
    "resting_stack_3d",
    "collapsing_stack_3d",
    "dynamic_pile_3d",
    "joint_chain_3d",
    "character_slopes_stairs_3d",
    "character_dynamic_3d",
    "events_ordering_3d",
    "impulse_explosion_3d",
    "predicted_character_3d",
];

/// Run one 3D fixture by name, or return `None` if unknown.
pub fn run_fixture_3d(name: &str, ticks: u64, checkpoint_every: u64, seed: u64, all_ticks: bool) -> Option<FixtureReport> {
    let report = match name {
        "resting_stack_3d" => resting_stack_3d(ticks, checkpoint_every, all_ticks),
        "collapsing_stack_3d" => collapsing_stack_3d(ticks, checkpoint_every, all_ticks),
        "dynamic_pile_3d" => dynamic_pile_3d(ticks, checkpoint_every, seed, all_ticks),
        "joint_chain_3d" => joint_chain_3d(ticks, checkpoint_every, all_ticks),
        "character_slopes_stairs_3d" => character_slopes_stairs_3d(ticks, checkpoint_every, all_ticks),
        "character_dynamic_3d" => character_dynamic_3d(ticks, checkpoint_every, all_ticks),
        "events_ordering_3d" => events_ordering_3d(ticks, checkpoint_every, seed, all_ticks),
        "impulse_explosion_3d" => impulse_explosion_3d(ticks, checkpoint_every, seed, all_ticks),
        "predicted_character_3d" => predicted_character_3d(ticks, checkpoint_every, all_ticks),
        _ => return None,
    };
    Some(report)
}

fn resting_stack_3d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut dynamic = Vec::with_capacity(8);
    let (mut physics, _world) = make_physics_3d(Physics3DConfig::default(), |w| {
        w.spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(20.0, 0.5, 20.0)));
        for i in 0..8 {
            dynamic.push(w.spawn((
                Transform3D::from_position(vec3(0.0, 0.5 + i as f32, 0.0)),
                RigidBody3D::dynamic(),
                Collider3D::cuboid(0.5, 0.5, 0.5).with_friction(0.6).with_restitution(0.0),
            )));
        }
    });
    let mut rec = FixtureRecorder::new("resting_stack_3d", 3, "stack", ticks, cp, 1.0, dynamic.len(), all_ticks);
    for tick in 1..=ticks {
        let t0 = Instant::now();
        let (c, s) = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        hash_bodies_3d(&physics, &dynamic, &mut h);
        rec.record_tick(tick, ns, h, (c.len() + s.len()) as u64, || snapshot_bodies_3d(&physics, &dynamic));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn collapsing_stack_3d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut dynamic = Vec::with_capacity(13);
    let mut ball = Entity::DANGLING;
    let (mut physics, _world) = make_physics_3d(Physics3DConfig::default(), |w| {
        w.spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(24.0, 0.5, 24.0)));
        for (px, pz, hx, hz) in [(-18.0, 0.0, 0.5, 18.0), (18.0, 0.0, 0.5, 18.0), (0.0, -18.0, 18.0, 0.5), (0.0, 18.0, 18.0, 0.5)] {
            w.spawn((Transform3D::from_position(vec3(px, 5.0, pz)), RigidBody3D::fixed(), Collider3D::cuboid(hx, 6.0, hz)));
        }
        for row in 0..4 {
            for col in 0..3 {
                let x = (col as f32 - 1.0) * 1.06 + row as f32 * 0.12;
                let y = 0.5 + row as f32 * 1.01;
                let z = (row as f32 - 1.5) * 0.08;
                dynamic.push(w.spawn((
                    Transform3D::from_position(vec3(x, y, z)),
                    RigidBody3D::dynamic(),
                    Collider3D::cuboid(0.45, 0.48, 0.45).with_friction(0.5).with_restitution(0.05),
                )));
            }
        }
        ball = w.spawn((
            Transform3D::from_position(vec3(-8.0, 2.0, 0.15)),
            RigidBody3D::dynamic().with_ccd(true),
            Collider3D::ball(0.55).with_density(3.0).with_restitution(0.25),
        ));
        dynamic.push(ball);
    });
    let mut rec = FixtureRecorder::new("collapsing_stack_3d", 3, "stack", ticks, cp, 1.0, dynamic.len(), all_ticks);
    for tick in 1..=ticks {
        if tick == 60 {
            let _ = physics.set_linear_velocity(ball, vec3(18.0, 1.5, -0.5));
        } else if tick % 1000 == 0 {
            let sign = if (tick / 1000) % 2 == 0 { -1.0 } else { 1.0 };
            let _ = physics.apply_impulse(ball, vec3(sign * 20.0, 9.0, sign * 5.0));
        }
        let t0 = Instant::now();
        let (c, s) = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        hash_bodies_3d(&physics, &dynamic, &mut h);
        rec.record_tick(tick, ns, h, (c.len() + s.len()) as u64, || snapshot_bodies_3d(&physics, &dynamic));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn dynamic_pile_3d(ticks: u64, cp: u64, seed: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut rng = Rng::new(seed ^ 0x3D_01);
    let mut dynamic = Vec::with_capacity(16);
    let (mut physics, _world) = make_physics_3d(Physics3DConfig::default(), |w| {
        w.spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(5.0, 0.5, 5.0)));
        for (px, pz, hx, hz) in [(-4.5, 0.0, 0.5, 5.0), (4.5, 0.0, 0.5, 5.0), (0.0, -4.5, 5.0, 0.5), (0.0, 4.5, 5.0, 0.5)] {
            w.spawn((Transform3D::from_position(vec3(px, 5.0, pz)), RigidBody3D::fixed(), Collider3D::cuboid(hx, 6.0, hz)));
        }
        for i in 0..16 {
            let x = ((i % 2) as f32 - 0.5) * 1.5 + rng.range_f32(-0.2, 0.2);
            let z = (((i / 2) % 2) as f32 - 0.5) * 1.5 + rng.range_f32(-0.2, 0.2);
            let y = 1.4 + (i / 4) as f32 * 1.4 + rng.range_f32(0.0, 0.2);
            let rot = rot_y(rng.range_f32(-0.4, 0.4)) * rot_x(rng.range_f32(-0.3, 0.3)) * rot_z(rng.range_f32(-0.3, 0.3));
            let shape = if i % 3 == 0 {
                Collider3D::ball(0.42).with_friction(0.4).with_restitution(0.2)
            } else {
                Collider3D::cuboid(0.42, 0.4, 0.42).with_friction(0.55).with_restitution(0.05)
            };
            dynamic.push(w.spawn((Transform3D::from_position(vec3(x, y, z)).set_rotation(rot), RigidBody3D::dynamic(), shape)));
        }
    });
    let mut rec = FixtureRecorder::new("dynamic_pile_3d", 3, "pile", ticks, cp, 1.0, dynamic.len(), all_ticks);
    for tick in 1..=ticks {
        if tick % 2000 == 0 {
            for (i, &e) in dynamic.iter().enumerate() {
                let dir = if i % 2 == 0 { 1.0 } else { -1.0 };
                let _ = physics.apply_impulse(e, vec3(dir * 2.0, 7.0, -dir * 1.5));
            }
        }
        let t0 = Instant::now();
        let (c, s) = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        hash_bodies_3d(&physics, &dynamic, &mut h);
        rec.record_tick(tick, ns, h, (c.len() + s.len()) as u64, || snapshot_bodies_3d(&physics, &dynamic));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn joint_chain_3d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut links = Vec::with_capacity(6);
    let mut joint_entities = Vec::with_capacity(6);
    let (mut physics, _world) = make_physics_3d(Physics3DConfig::default(), |w| {
        w.spawn((Transform3D::from_position(vec3(0.0, -2.0, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(30.0, 0.5, 30.0)));
        let hook = w.spawn((Transform3D::from_position(vec3(0.0, 10.0, 0.0)), RigidBody3D::fixed()));
        for i in 0..6 {
            let y = 10.0 - (i as f32 + 1.0) * 1.2;
            links.push(
                w.spawn((
                    Transform3D::from_position(vec3(0.0, y, 0.0)),
                    RigidBody3D::dynamic().with_linear_damping(0.05).with_angular_damping(0.05),
                    Collider3D::cuboid(0.2, 0.55, 0.2)
                        .with_density(if i == 5 { 3.0 } else { 1.0 })
                        .with_collision_groups(CollisionGroups3D::new(0b1, 0b10)),
                )),
            );
        }
        for i in 0..6 {
            let b1 = if i == 0 { hook } else { links[i - 1] };
            let b2 = links[i];
            let anchor1 = if i == 0 { Vec3::ZERO } else { vec3(0.0, -0.6, 0.0) };
            let mut joint =
                Joint3D::revolute(b1, b2, Vec3::Z).with_local_anchors(anchor1, vec3(0.0, 0.6, 0.0)).with_contacts_enabled(false);
            if i == 0 {
                joint = joint.with_motor(JointMotor3D::velocity(3.5, 25.0).with_max_force(200.0));
            }
            if i == 3 {
                joint = joint.with_break_force(18.0);
            }
            joint_entities.push(w.spawn((joint,)));
        }
    });
    let mut broken_count = 0u64;
    let mut rec = FixtureRecorder::new("joint_chain_3d", 3, "joint", ticks, cp, 1.0, links.len(), all_ticks);
    for tick in 1..=ticks {
        if tick % 300 == 0
            && let Some(jh) = physics.joint_handle(joint_entities[0])
            && let Some(j) = physics.impulse_joints_mut().get_mut(jh, true)
        {
            let target = if (tick / 300) % 2 == 0 { 3.5 } else { -3.5 };
            j.data.set_motor_velocity(efeengine_physics3d::rapier3d::dynamics::JointAxis::AngX, target, 25.0);
        }
        let t0 = Instant::now();
        let _ = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let broken_now = physics.last_broken_joint_events().len() as u64;
        broken_count += broken_now;
        let mut h = StateHasher::new();
        let mask: u32 =
            joint_entities.iter().enumerate().fold(0u32, |m, (i, &je)| if physics.joint_handle(je).is_some() { m | (1 << i) } else { m });
        h.u32(mask);
        h.u64(broken_count);
        hash_bodies_3d(&physics, &links, &mut h);
        rec.record_tick(tick, ns, h, broken_now, || snapshot_bodies_3d(&physics, &links));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn character_slopes_stairs_3d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let (physics, _world) = make_physics_3d(Physics3DConfig::default(), |w| {
        w.spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(30.0, 0.5, 16.0)));
        for (px, pz, hx, hz) in [(-16.0, 0.0, 0.5, 16.0), (24.0, 0.0, 0.5, 16.0), (0.0, -10.0, 30.0, 0.5), (0.0, 10.0, 30.0, 0.5)] {
            w.spawn((Transform3D::from_position(vec3(px, 5.0, pz)), RigidBody3D::fixed(), Collider3D::cuboid(hx, 6.0, hz)));
        }
        w.spawn((
            Transform3D::from_position(vec3(4.0, 0.9, 0.0)).set_rotation(rot_z(25.0_f32.to_radians())),
            RigidBody3D::fixed(),
            Collider3D::cuboid(3.0, 0.25, 4.0),
        ));
        w.spawn((
            Transform3D::from_position(vec3(-6.0, 1.8, 0.0)).set_rotation(rot_z(-60.0_f32.to_radians())),
            RigidBody3D::fixed(),
            Collider3D::cuboid(2.8, 0.25, 4.0),
        ));
        for s in 0..5 {
            let h_step = (s as f32 + 1.0) * 0.25;
            w.spawn((
                Transform3D::from_position(vec3(9.0 + s as f32 * 0.9, h_step * 0.5, 0.0)),
                RigidBody3D::fixed(),
                Collider3D::cuboid(0.45, h_step * 0.5, 4.0),
            ));
        }
    });
    let ctrl = CharacterController3D::default();
    let half_h = ctrl.total_height() * 0.5;
    let filter = QueryFilter3D::new();
    let mut pos = vec3(-2.0, half_h + ctrl.offset, 0.0);
    let mut vy = 0.0_f32;
    let mut grounded = false;
    let mut rec = FixtureRecorder::new("character_slopes_stairs_3d", 3, "character", ticks, cp, 1.0, 1, all_ticks);
    for tick in 1..=ticks {
        let phase = (tick / 240) % 4;
        let move_x = if phase < 2 { 1.0 } else { -1.0 };
        let move_z = libm::sinf((tick as f32) * 0.01) * 0.25;
        if grounded && tick % 180 == 30 {
            vy = 6.5;
        }
        vy = (vy - 9.81 * DT).max(-25.0);
        let desired = vec3(move_x * 6.0 * DT, vy * DT, move_z * 6.0 * DT);
        let t0 = Instant::now();
        let res = physics.move_character_pure(&ctrl, pos, desired, DT, &filter).expect("move_character_pure 3d");
        let ns = t0.elapsed().as_nanos() as u64;
        pos = res.position;
        grounded = res.grounded;
        if grounded && vy < 0.0 {
            vy = 0.0;
        }
        let mut h = StateHasher::new();
        h.vec3([pos.x, pos.y, pos.z]);
        h.f32(vy);
        h.bool(res.grounded);
        h.bool(res.is_sliding_down_slope);
        h.u32(res.collisions.len() as u32);
        for c in &res.collisions {
            h.vec3([c.point.x, c.point.y, c.point.z]);
            h.vec3([c.normal.x, c.normal.y, c.normal.z]);
        }
        rec.record_tick(tick, ns, h, res.collisions.len() as u64, || {
            vec![BodySnapshot {
                pos: [json_f32(pos.x), json_f32(pos.y), json_f32(pos.z)],
                vel: [json_f32(move_x * 6.0), json_f32(vy), json_f32(move_z * 6.0)],
            }]
        });
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn character_dynamic_3d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut dynamic = Vec::with_capacity(5);
    let (mut physics, _world) = make_physics_3d(Physics3DConfig::default(), |w| {
        w.spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(14.0, 0.5, 10.0)));
        for (px, pz, hx, hz) in [(-10.0, 0.0, 0.5, 10.0), (10.0, 0.0, 0.5, 10.0), (0.0, -6.0, 14.0, 0.5), (0.0, 6.0, 14.0, 0.5)] {
            w.spawn((Transform3D::from_position(vec3(px, 4.0, pz)), RigidBody3D::fixed(), Collider3D::cuboid(hx, 5.0, hz)));
        }
        for i in 0..5 {
            let x = (i as f32 - 2.0) * 1.6;
            let shape = if i % 2 == 0 { Collider3D::cuboid(0.45, 0.45, 0.45) } else { Collider3D::ball(0.4) };
            dynamic.push(w.spawn((Transform3D::from_position(vec3(x, 0.6, 0.0)), RigidBody3D::dynamic(), shape.with_friction(0.45))));
        }
    });
    let ctrl = CharacterController3D { push_dynamic_bodies: true, ..Default::default() };
    let half_h = ctrl.total_height() * 0.5;
    let filter = QueryFilter3D::new();
    let mut pos = vec3(-7.0, half_h + ctrl.offset, 0.0);
    let mut vy = 0.0_f32;
    let mut grounded = false;
    let mut rec = FixtureRecorder::new("character_dynamic_3d", 3, "character", ticks, cp, 1.0, dynamic.len() + 1, all_ticks);
    for tick in 1..=ticks {
        let dir = if (tick / 200) % 2 == 0 { 1.0 } else { -1.0 };
        if grounded && tick % 250 == 120 {
            vy = 5.5;
        }
        vy = (vy - 9.81 * DT).max(-25.0);
        let t0 = Instant::now();
        let res = physics.move_character(&ctrl, pos, vec3(dir * 6.5 * DT, vy * DT, 0.0), DT, &filter).expect("move_character 3d");
        let (c, s) = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        pos = res.position;
        grounded = res.grounded;
        if grounded && vy < 0.0 {
            vy = 0.0;
        }
        let mut h = StateHasher::new();
        hash_bodies_3d(&physics, &dynamic, &mut h);
        h.vec3([pos.x, pos.y, pos.z]);
        h.f32(vy);
        h.bool(res.grounded);
        rec.record_tick(tick, ns, h, (c.len() + s.len() + res.collisions.len()) as u64, || {
            let mut snaps = snapshot_bodies_3d(&physics, &dynamic);
            snaps.push(BodySnapshot {
                pos: [json_f32(pos.x), json_f32(pos.y), json_f32(pos.z)],
                vel: [json_f32(dir * 6.5), json_f32(vy), 0.0],
            });
            snaps
        });
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn events_ordering_3d(ticks: u64, cp: u64, seed: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut rng = Rng::new(seed ^ 0x3D_02);
    let mut all_entities = Vec::with_capacity(22);
    let mut balls = Vec::with_capacity(10);
    let (mut physics, _world) = make_physics_3d(Physics3DConfig::default(), |w| {
        all_entities.push(w.spawn((
            Transform3D::from_position(vec3(0.0, -0.5, 0.0)),
            RigidBody3D::fixed(),
            Collider3D::cuboid(10.0, 0.5, 10.0).with_events(true).with_impact_events(true).with_impact_threshold(0.5),
        )));
        for (px, pz, hx, hz) in [(-8.0, 0.0, 0.5, 10.0), (8.0, 0.0, 0.5, 10.0), (0.0, -8.0, 10.0, 0.5), (0.0, 8.0, 10.0, 0.5)] {
            all_entities.push(w.spawn((
                Transform3D::from_position(vec3(px, 4.0, pz)),
                RigidBody3D::fixed(),
                Collider3D::cuboid(hx, 5.0, hz).with_events(true),
            )));
        }
        for bx in [-2.5_f32, 2.5] {
            all_entities.push(w.spawn((
                Transform3D::from_position(vec3(bx, 1.5, 0.0)),
                RigidBody3D::fixed(),
                Collider3D::ball(0.75).with_restitution(0.8).with_events(true).with_impact_events(true).with_impact_threshold(0.5),
            )));
        }
        for sy in [1.2_f32, 2.4, 3.6] {
            all_entities.push(w.spawn((
                Transform3D::from_position(vec3(0.0, sy, 0.0)),
                RigidBody3D::fixed(),
                Collider3D::cuboid(6.5, 0.8, 6.5).with_sensor(true).with_events(true),
            )));
        }
        for i in 0..10 {
            let x = (i as f32 - 4.5) * 1.1;
            let z = ((i % 2) as f32 - 0.5) * 0.4;
            let y = 5.2 + rng.range_f32(0.0, 0.05);
            let b = w.spawn((
                Transform3D::from_position(vec3(x, y, z)),
                RigidBody3D::dynamic(),
                Collider3D::ball(0.35).with_restitution(0.6).with_events(true).with_impact_events(true).with_impact_threshold(0.5),
            ));
            balls.push(b);
            all_entities.push(b);
        }
    });
    let index_map = entity_index_map(&all_entities);
    let mut rec = FixtureRecorder::new("events_ordering_3d", 3, "events", ticks, cp, 1.0, balls.len(), all_ticks);
    for tick in 1..=ticks {
        if tick % 400 == 0 {
            for (i, &b) in balls.iter().enumerate() {
                let vx = (i as f32 - 4.5) * 0.6;
                let vz = if i % 2 == 0 { 0.8 } else { -0.8 };
                let _ = physics.set_linear_velocity(b, vec3(vx, 10.0, vz));
            }
        }
        let t0 = Instant::now();
        let (c, s) = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let impacts = physics.last_impact_events();
        let mut h = StateHasher::new();
        let ev_count = hash_events_3d(&c, &s, impacts, &index_map, &mut h);
        hash_bodies_3d(&physics, &balls, &mut h);
        rec.record_tick(tick, ns, h, ev_count, || snapshot_bodies_3d(&physics, &balls));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn impulse_explosion_3d(ticks: u64, cp: u64, seed: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut rng = Rng::new(seed ^ 0x3D_03);
    let mut dynamic = Vec::with_capacity(16);
    let (mut physics, _world) = make_physics_3d(Physics3DConfig::default(), |w| {
        w.spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(18.0, 0.5, 18.0)));
        w.spawn((Transform3D::from_position(vec3(0.0, 16.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(18.0, 0.5, 18.0)));
        for (px, pz, hx, hz) in [(-16.0, 0.0, 0.5, 18.0), (16.0, 0.0, 0.5, 18.0), (0.0, -16.0, 18.0, 0.5), (0.0, 16.0, 18.0, 0.5)] {
            w.spawn((Transform3D::from_position(vec3(px, 8.0, pz)), RigidBody3D::fixed(), Collider3D::cuboid(hx, 9.0, hz)));
        }
        for i in 0..16 {
            let x = ((i % 4) as f32 - 1.5) * 1.6;
            let z = ((i / 4) as f32 - 1.5) * 1.6;
            let rot = rot_y(rng.range_f32(-0.3, 0.3));
            dynamic.push(w.spawn((
                Transform3D::from_position(vec3(x, 0.8, z)).set_rotation(rot),
                RigidBody3D::dynamic(),
                Collider3D::cuboid(0.45, 0.45, 0.45).with_restitution(0.2),
            )));
        }
    });
    let filter = QueryFilter3D::new();
    let mut rec = FixtureRecorder::new("impulse_explosion_3d", 3, "explosion", ticks, cp, 1.0, dynamic.len(), all_ticks);
    for tick in 1..=ticks {
        let mut events = 0u64;
        if tick % 500 == 50 {
            let phase = (tick / 500) % 4;
            let center = vec3((phase as f32 - 1.5) * 2.0, 0.5, ((phase % 2) as f32 - 0.5) * 2.0);
            let hits = physics.explosion(center, 14.0, 22.0, &filter).expect("explosion 3d");
            events = hits.len() as u64;
        }
        let t0 = Instant::now();
        let _ = physics.step_raw(DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        hash_bodies_3d(&physics, &dynamic, &mut h);
        rec.record_tick(tick, ns, h, events, || snapshot_bodies_3d(&physics, &dynamic));
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

fn predicted_character_3d(ticks: u64, cp: u64, all_ticks: bool) -> FixtureReport {
    let wall_start = Instant::now();
    let mut colliders = vec![
        StaticCollider3d::new(1, vec3(0.0, -0.5, 0.0), Collider3D::cuboid(30.0, 0.5, 16.0)),
        StaticCollider3d::new(2, vec3(-16.0, 5.0, 0.0), Collider3D::cuboid(0.5, 6.0, 16.0)),
        StaticCollider3d::new(3, vec3(24.0, 5.0, 0.0), Collider3D::cuboid(0.5, 6.0, 16.0)),
        StaticCollider3d::new(4, vec3(0.0, 5.0, -10.0), Collider3D::cuboid(30.0, 6.0, 0.5)),
        StaticCollider3d::new(5, vec3(0.0, 5.0, 10.0), Collider3D::cuboid(30.0, 6.0, 0.5)),
        StaticCollider3d::new(6, vec3(4.0, 0.9, 0.0), Collider3D::cuboid(3.0, 0.25, 4.0)).with_rotation(rot_z(25.0_f32.to_radians())),
        StaticCollider3d::new(7, vec3(-6.0, 1.8, 0.0), Collider3D::cuboid(2.8, 0.25, 4.0)).with_rotation(rot_z(-60.0_f32.to_radians())),
        StaticCollider3d::new(8, vec3(0.0, 3.3, 0.0), Collider3D::cuboid(3.0, 0.2, 4.0)),
    ];
    for s in 0..5 {
        let h_step = (s as f32 + 1.0) * 0.25;
        colliders.push(StaticCollider3d::new(
            10 + s as u64,
            vec3(9.0 + s as f32 * 0.9, h_step * 0.5, 0.0),
            Collider3D::cuboid(0.45, h_step * 0.5, 4.0),
        ));
    }
    let collision = StaticCollision3d::new(Physics3DConfig::default(), 1, colliders).expect("StaticCollision3d");
    let mut cfg = CharacterMotorConfig3d::meters();
    cfg.max_jumps = 2;
    let half_h = cfg.controller.total_height() * 0.5;
    let mut motor = CharacterMotor3d::at(vec3(-2.0, half_h + cfg.controller.offset, 0.0));
    let mut rec = FixtureRecorder::new("predicted_character_3d", 3, "predicted_character", ticks, cp, 1.0, 1, all_ticks);
    for tick in 1..=ticks {
        let yaw = libm::sinf((tick as f32) * 0.017) * PI * 0.95;
        let phase = (tick / 200) % 4;
        let (move_x, move_z) = match phase {
            0 => (0.6, 0.8),
            1 => (-0.5, 0.9),
            2 => (0.3, -0.9),
            _ => (-0.8, -0.4),
        };
        let jump_pressed = tick % 110 == 15 || tick % 110 == 38;
        let jump_held = (tick % 110) >= 15 && (tick % 110) < 48;
        let input = CharacterInput3d { move_x, move_z, yaw, jump_held, jump_pressed };
        let t0 = Instant::now();
        let res = predict_character_3d(&mut motor, input, &collision, &cfg, DT);
        let ns = t0.elapsed().as_nanos() as u64;
        let mut h = StateHasher::new();
        h.vec3(motor.position);
        h.vec3(motor.velocity);
        h.f32(motor.yaw);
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
                pos: [json_f32(motor.position[0]), json_f32(motor.position[1]), json_f32(motor.position[2])],
                vel: [json_f32(motor.velocity[0]), json_f32(motor.velocity[1]), json_f32(motor.velocity[2])],
            }]
        });
    }
    rec.finish(wall_start.elapsed().as_secs_f64() * 1000.0)
}

// The fixtures' own angles must not depend on the platform either.
fn rot_x(angle: f32) -> Quat {
    let (sin, cos) = libm::sincosf(angle * 0.5);
    Quat::from_xyzw(sin, 0.0, 0.0, cos)
}

fn rot_y(angle: f32) -> Quat {
    let (sin, cos) = libm::sincosf(angle * 0.5);
    Quat::from_xyzw(0.0, sin, 0.0, cos)
}

fn rot_z(angle: f32) -> Quat {
    let (sin, cos) = libm::sincosf(angle * 0.5);
    Quat::from_xyzw(0.0, 0.0, sin, cos)
}
