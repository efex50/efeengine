//! Seeded randomized differential fuzzing for [`Joint3D`] sync (spawning, editing, removing
//! joints and bodies, compound child colliders, reparenting, and coexisting raw joints), comparing
//! a long-lived `Physics3D` against a fresh `Physics3D` synced once from the same `World`.

use std::collections::{HashMap, HashSet};

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::math::{Quat, Vec3};
use efeengine_core::prelude::*;
use rapier3d::dynamics::{GenericJoint, JointAxesMask, SphericalJointBuilder};
use rapier3d::math::Vector;

use super::DT;
use crate::components::{Collider3D, RigidBody3D, RigidBodyType3D};
use crate::joint_components::{Joint3D, JointKind3D, JointLimits3D, JointMotor3D};
use crate::plugin::Physics3DPlugin;
use crate::world::{Physics3D, Physics3DConfig};

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, n: usize) -> usize {
        (self.next_u64() as usize) % n
    }

    fn chance(&mut self, num: usize, den: usize) -> bool {
        self.range(den) < num
    }

    fn f32_signed(&mut self, mag: f32) -> f32 {
        let u = (self.next_u64() as f64) / (u64::MAX as f64);
        ((u * 2.0 - 1.0) as f32) * mag
    }

    fn f32_pos(&mut self, lo: f32, hi: f32) -> f32 {
        let u = (self.next_u64() as f64) / (u64::MAX as f64);
        lo + (u as f32) * (hi - lo)
    }

    fn unit_axis(&mut self) -> Vec3 {
        let v = Vec3::new(self.f32_signed(1.0), self.f32_signed(1.0), self.f32_signed(1.0));
        if v.length_squared() < 1e-4 { Vec3::Y } else { v.normalize() }
    }

    fn unit_quat(&mut self) -> Quat {
        Quat::from_axis_angle(self.unit_axis(), self.f32_signed(std::f32::consts::PI)).normalize()
    }
}

fn rand_body_type(rng: &mut Rng) -> RigidBodyType3D {
    match rng.range(4) {
        0 => RigidBodyType3D::Dynamic,
        1 => RigidBodyType3D::Fixed,
        2 => RigidBodyType3D::KinematicPositionBased,
        _ => RigidBodyType3D::KinematicVelocityBased,
    }
}

fn rand_limits(rng: &mut Rng) -> Option<JointLimits3D> {
    rng.chance(1, 2).then(|| {
        let a = rng.f32_signed(1.5);
        let b = a + rng.f32_pos(0.1, 2.0);
        JointLimits3D::new(a, b)
    })
}

fn rand_motor(rng: &mut Rng) -> Option<JointMotor3D> {
    match rng.range(3) {
        0 => None,
        1 => {
            let mf = rng.chance(1, 2).then(|| rng.f32_pos(1.0, 100.0));
            Some(JointMotor3D::Velocity { target_velocity: rng.f32_signed(5.0), strength: rng.f32_pos(0.0, 10.0), max_force: mf })
        }
        _ => {
            let mf = rng.chance(1, 2).then(|| rng.f32_pos(1.0, 100.0));
            Some(JointMotor3D::Position {
                target_position: rng.f32_signed(1.5),
                stiffness: rng.f32_pos(0.0, 50.0),
                damping: rng.f32_pos(0.0, 10.0),
                max_force: mf,
            })
        }
    }
}

fn rand_joint(rng: &mut Rng, b1: Entity, b2: Entity) -> Joint3D {
    let a1 = Vec3::new(rng.f32_signed(1.0), rng.f32_signed(1.0), rng.f32_signed(1.0));
    let a2 = Vec3::new(rng.f32_signed(1.0), rng.f32_signed(1.0), rng.f32_signed(1.0));
    let kind = match rng.range(6) {
        0 => JointKind3D::Fixed { local_rot1: rng.unit_quat(), local_rot2: rng.unit_quat() },
        1 => JointKind3D::Spherical,
        2 => JointKind3D::Revolute { axis1: rng.unit_axis(), axis2: rng.unit_axis(), limits: rand_limits(rng), motor: rand_motor(rng) },
        3 => JointKind3D::Prismatic { axis1: rng.unit_axis(), axis2: rng.unit_axis(), limits: rand_limits(rng), motor: rand_motor(rng) },
        4 => JointKind3D::Rope { max_length: rng.f32_pos(0.2, 4.0) },
        _ => JointKind3D::Spring { rest_length: rng.f32_pos(0.0, 3.0), stiffness: rng.f32_pos(0.0, 40.0), damping: rng.f32_pos(0.0, 10.0) },
    };
    Joint3D {
        body1: b1,
        body2: b2,
        local_anchor1: a1,
        local_anchor2: a2,
        kind,
        contacts_enabled: rng.chance(1, 2),
        break_force: None,
        break_impulse: None,
    }
}

fn generic_joints_match(a: &GenericJoint, b: &GenericJoint) -> bool {
    let pos_ok = (a.local_anchor1() - b.local_anchor1()).length() < 1e-4 && (a.local_anchor2() - b.local_anchor2()).length() < 1e-4;
    let rot_ok = a.local_frame1.rotation.dot(b.local_frame1.rotation).abs() > 1.0 - 1e-5
        && a.local_frame2.rotation.dot(b.local_frame2.rotation).abs() > 1.0 - 1e-5;
    if !pos_ok
        || !rot_ok
        || a.locked_axes != b.locked_axes
        || a.limit_axes != b.limit_axes
        || a.motor_axes != b.motor_axes
        || a.coupled_axes != b.coupled_axes
        || a.contacts_enabled != b.contacts_enabled
        || a.is_enabled() != b.is_enabled()
    {
        return false;
    }
    let masks = [
        (0, JointAxesMask::LIN_X),
        (1, JointAxesMask::LIN_Y),
        (2, JointAxesMask::LIN_Z),
        (3, JointAxesMask::ANG_X),
        (4, JointAxesMask::ANG_Y),
        (5, JointAxesMask::ANG_Z),
    ];
    for (i, mask) in masks {
        if a.limit_axes.contains(mask)
            && ((a.limits[i].min - b.limits[i].min).abs() > 1e-5 || (a.limits[i].max - b.limits[i].max).abs() > 1e-5)
        {
            return false;
        }
        if a.motor_axes.contains(mask) {
            let (ma, mb) = (&a.motors[i], &b.motors[i]);
            if ma.model != mb.model
                || (ma.target_pos - mb.target_pos).abs() > 1e-5
                || (ma.target_vel - mb.target_vel).abs() > 1e-5
                || (ma.stiffness - mb.stiffness).abs() > 1e-5
                || (ma.damping - mb.damping).abs() > 1e-5
                || (ma.max_force - mb.max_force).abs() > 1e-4
            {
                return false;
            }
        }
    }
    true
}

fn assert_joints_match_fresh(seed: u64, step: usize, world: &World, live: &Physics3D, raw_count: usize) {
    let mut fresh = Physics3D::new(Physics3DConfig::default());
    fresh.sync(world);

    let live_active: HashMap<Entity, (Entity, Entity, GenericJoint)> = live
        .joints
        .records
        .iter()
        .filter_map(|(&je, rec)| {
            let h = rec.handle?;
            let rj = live.impulse_joints().get(h).unwrap_or_else(|| panic!("seed={seed} step={step}: dangling handle on {je:?}"));
            assert_eq!(rj.body1(), live.body_handle(rec.body1).unwrap());
            assert_eq!(rj.body2(), live.body_handle(rec.body2).unwrap());
            Some((je, (rec.body1, rec.body2, rj.data)))
        })
        .collect();

    let fresh_active: HashMap<Entity, (Entity, Entity, GenericJoint)> = fresh
        .joints
        .records
        .iter()
        .filter_map(|(&je, rec)| {
            let h = rec.handle?;
            let rj = fresh.impulse_joints().get(h).unwrap();
            Some((je, (rec.body1, rec.body2, rj.data)))
        })
        .collect();

    assert_eq!(
        live.impulse_joints().len(),
        live_active.len() + raw_count,
        "seed={seed} step={step}: leftover/missing Rapier joints (live={}, active={}, raw={raw_count})",
        live.impulse_joints().len(),
        live_active.len()
    );
    assert_eq!(
        live_active.len(),
        fresh_active.len(),
        "seed={seed} step={step}: active joint count mismatch (live={}, fresh={})",
        live_active.len(),
        fresh_active.len()
    );
    let live_keys: HashSet<_> = live_active.keys().copied().collect();
    let fresh_keys: HashSet<_> = fresh_active.keys().copied().collect();
    assert_eq!(live_keys, fresh_keys, "seed={seed} step={step}: active joint entity sets differ");

    for (je, (lb1, lb2, ldata)) in &live_active {
        let (fb1, fb2, fdata) = &fresh_active[je];
        assert_eq!((lb1, lb2), (fb1, fb2), "seed={seed} step={step}: joint {je:?} resolved bodies differ");
        assert!(
            generic_joints_match(ldata, fdata),
            "seed={seed} step={step}: joint {je:?} data differs:\n  live={ldata:?}\n  fresh={fdata:?}"
        );
    }
    assert_eq!(live.tracked_joint_count(), fresh.tracked_joint_count(), "seed={seed} step={step}: tracked_joint_count differs");
}

#[test]
fn joint_sync_differential_fuzz() {
    let seeds: usize = std::env::var("PHYSICS3D_JOINT_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(16);
    let offset: u64 = std::env::var("PHYSICS3D_SYNC_SEED_OFFSET").ok().and_then(|s| s.parse().ok()).unwrap_or(0);

    for s in 0..seeds {
        let seed = 0x9E37_79B9_u64.wrapping_add(offset + s as u64);
        let mut rng = Rng(seed);
        let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        e.add_plugin(Physics3DPlugin::new()).expect("plugin");

        // Dedicated permanent body pair hosting a raw joint created via impulse_joints_mut().
        let raw_a = e.world_mut().spawn((Transform3D::from_position(vec3(-50.0, 0.0, 0.0)), RigidBody3D::fixed()));
        let raw_b = e.world_mut().spawn((Transform3D::from_position(vec3(-49.0, 0.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.2)));
        e.run_frames(1, DT);
        let raw_h = {
            let p = e.resources_mut().get_mut::<Physics3D>().unwrap();
            let (ha, hb) = (p.body_handle(raw_a).unwrap(), p.body_handle(raw_b).unwrap());
            p.impulse_joints_mut().insert(ha, hb, SphericalJointBuilder::new().local_anchor1(Vector::new(1.0, 0.0, 0.0)), false)
        };

        let mut bodies: Vec<Entity> = Vec::new();
        let mut joints: Vec<Entity> = Vec::new();

        for step in 0..60 {
            for _ in 0..6 {
                match rng.range(10) {
                    0..=1 if bodies.len() < 12 => {
                        let pos = [rng.f32_signed(5.0), rng.f32_signed(5.0), rng.f32_signed(5.0)];
                        let scale = if rng.chance(1, 3) {
                            let sc = rng.f32_pos(0.5, 2.0);
                            [sc, sc, sc]
                        } else {
                            [1.0, 1.0, 1.0]
                        };
                        let t = Transform3D { position: pos, rotation: rng.unit_quat().to_array(), scale };
                        let ent = match rng.range(3) {
                            0 => e.world_mut().spawn((
                                t,
                                RigidBody3D { body_type: rand_body_type(&mut rng), ..RigidBody3D::default() },
                                Collider3D::ball(0.3),
                            )),
                            1 if !bodies.is_empty() => {
                                let parent = bodies[rng.range(bodies.len())];
                                e.world_mut().spawn((Parent::new(parent), t, Collider3D::ball(0.25)))
                            }
                            _ => e.world_mut().spawn((t,)),
                        };
                        bodies.push(ent);
                    }
                    2 if !bodies.is_empty() => {
                        let ent = bodies[rng.range(bodies.len())];
                        if e.world().get::<&RigidBody3D>(ent).is_ok() {
                            if rng.chance(1, 2) {
                                let _ = e.world_mut().remove_one::<RigidBody3D>(ent);
                            } else {
                                let _ = e.world_mut().get::<&mut RigidBody3D>(ent).map(|mut rb| rb.body_type = rand_body_type(&mut rng));
                            }
                        } else {
                            let _ = e
                                .world_mut()
                                .insert_one(ent, RigidBody3D { body_type: rand_body_type(&mut rng), ..RigidBody3D::default() });
                        }
                    }
                    3 if bodies.len() >= 2 && joints.len() < 14 => {
                        let b1 = bodies[rng.range(bodies.len())];
                        let b2 = bodies[rng.range(bodies.len())];
                        let jspec = rand_joint(&mut rng, b1, b2);
                        let je = if rng.chance(1, 3) {
                            let _ = e.world_mut().insert_one(b1, jspec);
                            b1
                        } else {
                            e.world_mut().spawn((jspec,))
                        };
                        if !joints.contains(&je) {
                            joints.push(je);
                        }
                    }
                    4 if !joints.is_empty() => {
                        let je = joints[rng.range(joints.len())];
                        if e.world().get::<&Joint3D>(je).is_ok() && !bodies.is_empty() {
                            let b1 = if rng.chance(1, 3) {
                                bodies[rng.range(bodies.len())]
                            } else {
                                e.world().get::<&Joint3D>(je).unwrap().body1
                            };
                            let b2 = if rng.chance(1, 3) {
                                bodies[rng.range(bodies.len())]
                            } else {
                                e.world().get::<&Joint3D>(je).unwrap().body2
                            };
                            if rng.chance(1, 2) {
                                let mut j = e.world_mut().get::<&mut Joint3D>(je).unwrap();
                                match &mut j.kind {
                                    JointKind3D::Revolute { limits, motor, .. } | JointKind3D::Prismatic { limits, motor, .. } => {
                                        *limits = rand_limits(&mut rng);
                                        *motor = rand_motor(&mut rng);
                                    }
                                    _ => *j = rand_joint(&mut rng, b1, b2),
                                }
                            } else {
                                let _ = e.world_mut().insert_one(je, rand_joint(&mut rng, b1, b2));
                            }
                        }
                    }
                    5 if !joints.is_empty() => {
                        let idx = rng.range(joints.len());
                        let je = joints[idx];
                        if bodies.contains(&je) {
                            let _ = e.world_mut().remove_one::<Joint3D>(je);
                            joints.swap_remove(idx);
                        } else {
                            let _ = e.world_mut().despawn(je);
                            joints.swap_remove(idx);
                        }
                    }
                    6 if !bodies.is_empty() => {
                        let ent = bodies[rng.range(bodies.len())];
                        let parent = bodies[rng.range(bodies.len())];
                        if parent != ent && rng.chance(1, 2) {
                            let _ = e.world_mut().insert_one(ent, Parent::new(parent));
                        } else {
                            let _ = e.world_mut().remove_one::<Parent>(ent);
                        }
                    }
                    7 if !bodies.is_empty() => {
                        let ent = bodies[rng.range(bodies.len())];
                        if let Ok(mut t) = e.world_mut().get::<&mut Transform3D>(ent) {
                            t.position = [rng.f32_signed(5.0), rng.f32_signed(5.0), rng.f32_signed(5.0)];
                            let sc = rng.f32_pos(0.5, 2.0);
                            t.scale = [sc, sc, sc];
                        }
                    }
                    8 if bodies.len() > 2 => {
                        let idx = rng.range(bodies.len());
                        let ent = bodies.swap_remove(idx);
                        let _ = e.world_mut().despawn(ent);
                        joints.retain(|&j| j != ent);
                    }
                    _ => {
                        let _ = e.world_mut().increment_change_tick();
                    }
                }
            }

            if rng.chance(1, 3) {
                let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
                p.sync(e.world());
                e.insert_resource(p);
            } else {
                e.run_frames(1, DT);
            }

            let live = e.resources().get::<Physics3D>().unwrap();
            assert!(live.impulse_joints().contains(raw_h), "seed={seed} step={step}: raw joint was disturbed");
            assert_joints_match_fresh(seed, step, e.world(), &live, 1);
        }
    }
}
