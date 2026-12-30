//! Seeded randomized differential fuzzing comparing a long-lived `Physics2D` against a fresh
//! `Physics2D` synced once from the same `World`.

use std::collections::HashSet;

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;

use super::DT;
use crate::components::{Collider2D, ColliderShape2D, CollisionGroups2D, MassProps2D, RigidBody2D, RigidBodyType2D};
use crate::plugin::Physics2DPlugin;
use crate::world::{Physics2D, Physics2DConfig};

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
}

fn rand_transform(rng: &mut Rng) -> Transform {
    let pos = vec2(rng.f32_signed(80.0), rng.f32_signed(80.0));
    let rot = if rng.chance(1, 2) { 0.0 } else { rng.f32_signed(std::f32::consts::PI) };
    let scale = if rng.chance(2, 3) {
        Vec2::ONE
    } else if rng.chance(1, 2) {
        Vec2::splat(rng.f32_pos(0.5, 2.5))
    } else {
        vec2(rng.f32_pos(0.5, 2.0), rng.f32_pos(0.5, 2.0))
    };
    Transform { position: pos, rotation: rot, scale }
}

fn rand_collider(rng: &mut Rng) -> Collider2D {
    let shape = match rng.range(5) {
        0 => ColliderShape2D::ball(rng.f32_pos(4.0, 24.0)),
        1 => ColliderShape2D::cuboid(rng.f32_pos(4.0, 20.0), rng.f32_pos(4.0, 20.0)),
        2 => ColliderShape2D::capsule_y(rng.f32_pos(0.0, 16.0), rng.f32_pos(4.0, 12.0)),
        3 => ColliderShape2D::segment(vec2(-rng.f32_pos(5.0, 20.0), 0.0), vec2(rng.f32_pos(5.0, 20.0), rng.f32_signed(10.0))),
        _ => ColliderShape2D::heightfield(
            vec![rng.f32_signed(4.0), rng.f32_signed(4.0), rng.f32_signed(4.0)],
            vec2(rng.f32_pos(16.0, 48.0), rng.f32_pos(0.5, 2.0)),
        ),
    };
    let mut c = Collider2D::new(shape);
    c.friction = rng.f32_pos(0.0, 1.0);
    c.restitution = rng.f32_pos(0.0, 0.5);
    c.sensor = rng.chance(1, 4);
    c.one_way = !c.sensor && rng.chance(1, 5);
    c.mass_props = if rng.chance(1, 2) { MassProps2D::Density(rng.f32_pos(0.1, 2.0)) } else { MassProps2D::Mass(rng.f32_pos(0.1, 5.0)) };
    c.collision_groups = if rng.chance(3, 4) { CollisionGroups2D::all() } else { CollisionGroups2D::new(0b01, 0b01) };
    c
}

fn rand_body_type(rng: &mut Rng) -> RigidBodyType2D {
    match rng.range(4) {
        0 => RigidBodyType2D::Dynamic,
        1 => RigidBodyType2D::Fixed,
        2 => RigidBodyType2D::KinematicPositionBased,
        _ => RigidBodyType2D::KinematicVelocityBased,
    }
}

fn shapes_match(a: &dyn rapier2d::geometry::Shape, b: &dyn rapier2d::geometry::Shape) -> bool {
    if let (Some(sa), Some(sb)) = (a.as_ball(), b.as_ball()) {
        return (sa.radius - sb.radius).abs() < 1e-3;
    }
    if let (Some(sa), Some(sb)) = (a.as_cuboid(), b.as_cuboid()) {
        return (sa.half_extents - sb.half_extents).length() < 1e-3;
    }
    if let (Some(sa), Some(sb)) = (a.as_capsule(), b.as_capsule()) {
        return (sa.half_height() - sb.half_height()).abs() < 1e-3 && (sa.radius - sb.radius).abs() < 1e-3;
    }
    if let (Some(sa), Some(sb)) = (a.as_segment(), b.as_segment()) {
        return (sa.a - sb.a).length() < 1e-3 && (sa.b - sb.b).length() < 1e-3;
    }
    if let (Some(sa), Some(sb)) = (a.as_heightfield(), b.as_heightfield()) {
        return sa.heights().len() == sb.heights().len()
            && (sa.scale() - sb.scale()).length() < 1e-3
            && sa.heights().iter().zip(sb.heights()).all(|(x, y)| (x - y).abs() < 1e-3);
    }
    false
}

fn compare_with_fresh(engine: &Engine, config: Physics2DConfig, seed: u64, step: usize) {
    let mut fresh = Physics2D::new(config);
    fresh.sync(engine.world());
    let live = engine.resources().get::<Physics2D>().unwrap();

    assert_eq!(live.body_count(), fresh.body_count(), "seed={seed} step={step}: body_count mismatch");
    assert_eq!(live.collider_count(), fresh.collider_count(), "seed={seed} step={step}: collider_count mismatch");
    assert_eq!(live.one_way_colliders.len(), fresh.one_way_colliders.len(), "seed={seed} step={step}: one_way count mismatch");

    let live_bodies: HashSet<Entity> = live.body_records.keys().copied().collect();
    let fresh_bodies: HashSet<Entity> = fresh.body_records.keys().copied().collect();
    assert_eq!(live_bodies, fresh_bodies, "seed={seed} step={step}: body entity set mismatch");

    for e in &live_bodies {
        let lb = live.bodies().get(live.body_handle(*e).unwrap()).unwrap();
        let fb = fresh.bodies().get(fresh.body_handle(*e).unwrap()).unwrap();
        assert_eq!(lb.body_type(), fb.body_type(), "seed={seed} step={step} e={e:?}: body_type mismatch");
        assert!((lb.gravity_scale() - fb.gravity_scale()).abs() < 1e-4, "seed={seed} step={step} e={e:?}: gravity_scale");
        assert_eq!(lb.locked_axes(), fb.locked_axes(), "seed={seed} step={step} e={e:?}: locked_axes");
        let lpos = if lb.body_type() == rapier2d::dynamics::RigidBodyType::KinematicPositionBased
            && live.body_records.get(e).is_some_and(|r| r.pending_kinematic_pose)
        {
            lb.next_position().translation
        } else {
            lb.translation()
        };
        let dp = (lpos - fb.translation()).length();
        assert!(
            dp < 5e-2,
            "seed={seed} step={step} e={e:?}: pos diff {dp} ty={:?} live={:?} next={:?} fresh={:?}",
            lb.body_type(),
            lb.translation(),
            lb.next_position().translation,
            fb.translation(),
        );
    }

    let live_cols: HashSet<Entity> = live.collider_records.keys().copied().collect();
    let fresh_cols: HashSet<Entity> = fresh.collider_records.keys().copied().collect();
    assert_eq!(live_cols, fresh_cols, "seed={seed} step={step}: collider entity set mismatch");

    for e in &live_cols {
        let lh = live.collider_handle(*e).unwrap();
        let fh = fresh.collider_handle(*e).unwrap();
        let lc = live.colliders().get(lh).unwrap();
        let fc = fresh.colliders().get(fh).unwrap();
        assert_eq!(lc.is_sensor(), fc.is_sensor(), "seed={seed} step={step} e={e:?}: sensor mismatch");
        assert_eq!(live.one_way_colliders.contains(&lh), fresh.one_way_colliders.contains(&fh), "seed={seed} step={step} e={e:?}: one_way");
        assert_eq!(lc.collision_groups(), fc.collision_groups(), "seed={seed} step={step} e={e:?}: groups");
        assert!((lc.friction() - fc.friction()).abs() < 1e-4, "seed={seed} step={step} e={e:?}: friction");
        assert!((lc.restitution() - fc.restitution()).abs() < 1e-4, "seed={seed} step={step} e={e:?}: restitution");
        assert!(
            shapes_match(lc.shape(), fc.shape()),
            "seed={seed} step={step} e={e:?}: shape mismatch live={:?} fresh={:?}",
            lc.shape().shape_type(),
            fc.shape().shape_type()
        );
        assert_eq!(
            live.collider_entities.get(&lh).map(|x| x.1),
            fresh.collider_entities.get(&fh).map(|x| x.1),
            "seed={seed} step={step} e={e:?}: owning body mismatch"
        );
    }
}

#[test]
fn differential_sync_fuzz_matches_fresh_world() {
    let config = Physics2DConfig::default();
    for seed in 1u64..=12 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
        engine.add_plugin(Physics2DPlugin::with_config(config)).expect("plugin");
        let mut entities: Vec<Entity> = Vec::new();

        for step in 0..40 {
            let ops = 1 + rng.range(6);
            for _ in 0..ops {
                match rng.range(10) {
                    0..=2 => {
                        let t = rand_transform(&mut rng);
                        let rb = RigidBody2D { body_type: rand_body_type(&mut rng), ..RigidBody2D::default() };
                        let e = if rng.chance(2, 3) {
                            engine.world_mut().spawn((t, rb, rand_collider(&mut rng)))
                        } else {
                            engine.world_mut().spawn((t, rb))
                        };
                        if !entities.is_empty() && rng.chance(1, 3) {
                            let p = entities[rng.range(entities.len())];
                            let _ = engine.world_mut().insert_one(e, Parent::new(p));
                        }
                        entities.push(e);
                    }
                    3 if !entities.is_empty() => {
                        let idx = rng.range(entities.len());
                        let e = entities.swap_remove(idx);
                        let _ = engine.world_mut().despawn(e);
                    }
                    4 if !entities.is_empty() => {
                        let e = entities[rng.range(entities.len())];
                        if let Ok(mut t) = engine.world_mut().get::<&mut Transform>(e) {
                            *t = rand_transform(&mut rng);
                        }
                    }
                    5 if !entities.is_empty() => {
                        let e = entities[rng.range(entities.len())];
                        if rng.chance(1, 2) {
                            let _ = engine.world_mut().insert_one(e, rand_collider(&mut rng));
                        } else {
                            let _ = engine.world_mut().remove_one::<Collider2D>(e);
                        }
                    }
                    6 if !entities.is_empty() => {
                        let e = entities[rng.range(entities.len())];
                        if rng.chance(1, 2) {
                            let rb = RigidBody2D {
                                body_type: rand_body_type(&mut rng),
                                gravity_scale: rng.f32_signed(2.0),
                                ..RigidBody2D::default()
                            };
                            let _ = engine.world_mut().insert_one(e, rb);
                        } else {
                            let _ = engine.world_mut().remove_one::<RigidBody2D>(e);
                        }
                    }
                    7 if entities.len() >= 2 => {
                        let e = entities[rng.range(entities.len())];
                        let p = entities[rng.range(entities.len())];
                        if rng.chance(1, 2) {
                            let _ = engine.world_mut().insert_one(e, Parent::new(p));
                        } else {
                            let _ = engine.world_mut().remove_one::<Parent>(e);
                        }
                    }
                    8 if !entities.is_empty() => {
                        // Spawn/remove same tick replacement.
                        let e = entities[rng.range(entities.len())];
                        let _ = engine.world_mut().remove_one::<Collider2D>(e);
                        let _ = engine.world_mut().insert_one(e, rand_collider(&mut rng));
                    }
                    9 if !entities.is_empty() => {
                        let e = entities[rng.range(entities.len())];
                        if let Ok(mut c) = engine.world_mut().get::<&mut Collider2D>(e) {
                            c.sensor = !c.sensor;
                            c.one_way = !c.sensor && rng.chance(1, 2);
                        }
                    }
                    _ => {}
                }
            }
            // Verify sync matches a freshly built world before and after stepping+resyncing.
            {
                let mut p = engine.resources_mut().remove::<Physics2D>().unwrap();
                p.sync(engine.world());
                engine.resources_mut().insert(p);
            }
            compare_with_fresh(&engine, config, seed, step);
            if step % 3 == 0 {
                engine.run_frames(1, DT);
                let mut p = engine.resources_mut().remove::<Physics2D>().unwrap();
                p.sync(engine.world());
                engine.resources_mut().insert(p);
                compare_with_fresh(&engine, config, seed, step);
            }
        }
    }
}
