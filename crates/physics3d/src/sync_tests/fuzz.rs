//! Seeded randomized differential fuzzing (`PHYSICS3D_SYNC_PROFILE`, `PHYSICS3D_SYNC_SEEDS`,
//! `PHYSICS3D_SYNC_SEED_OFFSET`) comparing a long-lived `Physics3D` against a fresh `Physics3D`.

use std::collections::HashSet;

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::math::Quat;
use efeengine_core::prelude::*;

use super::DT;
use crate::components::{Collider3D, ColliderShape3D, CollisionGroups3D, MassProps3D, RigidBody3D, RigidBodyType3D};
use crate::plugin::Physics3DPlugin;
use crate::world::{Physics3D, Physics3DConfig};

/// Simple deterministic xorshift64 generator (zero extra dependencies).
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

    fn unit_quat(&mut self) -> [f32; 4] {
        let axis = Vec3::new(self.f32_signed(1.0), self.f32_signed(1.0), self.f32_signed(1.0));
        let axis = if axis.length_squared() < 1e-4 { Vec3::Y } else { axis.normalize() };
        let angle = self.f32_signed(std::f32::consts::PI);
        Quat::from_axis_angle(axis, angle).normalize().to_array()
    }
}

fn rand_transform(rng: &mut Rng) -> Transform3D {
    let pos = [rng.f32_signed(8.0), rng.f32_signed(8.0), rng.f32_signed(8.0)];
    let rot = if rng.chance(1, 2) { [0.0, 0.0, 0.0, 1.0] } else { rng.unit_quat() };
    let scale = if rng.chance(2, 3) {
        [1.0, 1.0, 1.0]
    } else if rng.chance(1, 2) {
        let s = rng.f32_pos(0.5, 2.5);
        [s, s, s]
    } else {
        [rng.f32_pos(0.5, 2.0), rng.f32_pos(0.5, 2.0), rng.f32_pos(0.5, 2.0)]
    };
    Transform3D { position: pos, rotation: rot, scale }
}

fn rand_collider(rng: &mut Rng) -> Collider3D {
    let shape = match rng.range(5) {
        0 => ColliderShape3D::ball(rng.f32_pos(0.2, 1.2)),
        1 => ColliderShape3D::cuboid(rng.f32_pos(0.2, 1.0), rng.f32_pos(0.2, 1.0), rng.f32_pos(0.2, 1.0)),
        2 => ColliderShape3D::capsule_y(rng.f32_pos(0.0, 0.8), rng.f32_pos(0.2, 0.6)),
        3 => ColliderShape3D::cylinder(rng.f32_pos(0.2, 0.8), rng.f32_pos(0.2, 0.6)),
        _ => ColliderShape3D::heightfield(
            vec![rng.f32_signed(0.2), rng.f32_signed(0.2), rng.f32_signed(0.2), rng.f32_signed(0.2)],
            2,
            2,
            vec3(rng.f32_pos(0.5, 2.0), rng.f32_pos(0.5, 2.0), rng.f32_pos(0.5, 2.0)),
        ),
    };
    let mut c = Collider3D::new(shape);
    c.friction = rng.f32_pos(0.0, 1.0);
    c.restitution = rng.f32_pos(0.0, 0.5);
    c.sensor = rng.chance(1, 4);
    c.mass_props = if rng.chance(1, 2) { MassProps3D::Density(rng.f32_pos(0.1, 2.0)) } else { MassProps3D::Mass(rng.f32_pos(0.1, 5.0)) };
    c.collision_groups = if rng.chance(3, 4) { CollisionGroups3D::all() } else { CollisionGroups3D::new(0b01, 0b01) };
    c
}

fn shapes_match(a: &dyn rapier3d::geometry::Shape, b: &dyn rapier3d::geometry::Shape) -> bool {
    if let (Some(sa), Some(sb)) = (a.as_ball(), b.as_ball()) {
        return (sa.radius - sb.radius).abs() < 1e-3;
    }
    if let (Some(sa), Some(sb)) = (a.as_cuboid(), b.as_cuboid()) {
        return (sa.half_extents - sb.half_extents).length() < 1e-3;
    }
    if let (Some(sa), Some(sb)) = (a.as_capsule(), b.as_capsule()) {
        return (sa.half_height() - sb.half_height()).abs() < 1e-3 && (sa.radius - sb.radius).abs() < 1e-3;
    }
    if let (Some(sa), Some(sb)) = (a.as_cylinder(), b.as_cylinder()) {
        return (sa.half_height - sb.half_height).abs() < 1e-3 && (sa.radius - sb.radius).abs() < 1e-3;
    }
    if let (Some(sa), Some(sb)) = (a.as_heightfield(), b.as_heightfield()) {
        return sa.nrows() == sb.nrows()
            && sa.ncols() == sb.ncols()
            && (sa.scale() - sb.scale()).length() < 1e-3
            && (0..sa.nrows()).all(|r| (0..sa.ncols()).all(|c| (sa.heights()[(r, c)] - sb.heights()[(r, c)]).abs() < 1e-3));
    }
    false
}

fn sanitize_world(world: &mut World) {
    let ents: Vec<Entity> = world.iter().map(|r| r.entity()).collect();
    for e in ents {
        let bad_t = world.get::<&Transform3D>(e).is_ok_and(|t| {
            !Vec3::from_array(t.position).is_finite()
                || Quat::from_array(t.rotation).length_squared() <= 1e-10
                || !Quat::from_array(t.rotation).is_finite()
                || t.scale.iter().any(|&s| !s.is_finite() || s < 0.25 || s > 4.0)
        });
        if bad_t && let Ok(mut t) = world.get::<&mut Transform3D>(e) {
            t.position = [1.0, 2.0, -1.0];
            t.rotation = [0.0, 0.0, 0.0, 1.0];
            t.scale = [1.0, 1.0, 1.0];
        }
        let bad_b = world.get::<&RigidBody3D>(e).is_ok_and(|b| {
            !b.gravity_scale.is_finite()
                || !b.linear_damping.is_finite()
                || b.linear_damping < 0.0
                || !b.angular_damping.is_finite()
                || b.angular_damping < 0.0
        });
        if bad_b && let Ok(mut b) = world.get::<&mut RigidBody3D>(e) {
            b.gravity_scale = 0.0;
            b.linear_damping = 0.0;
            b.angular_damping = 0.0;
        }
        let bad_c = world.get::<&Collider3D>(e).is_ok_and(|c| {
            !c.friction.is_finite()
                || c.friction < 0.0
                || !c.restitution.is_finite()
                || c.restitution < 0.0
                || match c.mass_props {
                    MassProps3D::Density(d) => !d.is_finite() || d < 0.0,
                    MassProps3D::Mass(m) => !m.is_finite() || m < 0.0,
                }
                || match &c.shape {
                    ColliderShape3D::Ball { radius } => !radius.is_finite() || *radius <= 0.0,
                    ColliderShape3D::Box { half_extents } => {
                        !half_extents.is_finite() || half_extents.x <= 0.0 || half_extents.y <= 0.0 || half_extents.z <= 0.0
                    }
                    ColliderShape3D::Capsule { half_height, radius } => {
                        !half_height.is_finite() || *half_height < 0.0 || !radius.is_finite() || *radius <= 0.0
                    }
                    ColliderShape3D::Cylinder { half_height, radius } => {
                        !half_height.is_finite() || *half_height <= 0.0 || !radius.is_finite() || *radius <= 0.0
                    }
                    ColliderShape3D::HeightField { heights, rows, cols, scale } => {
                        *rows < 2
                            || *cols < 2
                            || heights.len() != rows * cols
                            || !scale.is_finite()
                            || scale.x <= 0.0
                            || scale.y <= 0.0
                            || scale.z <= 0.0
                            || heights.iter().any(|h| !h.is_finite() || !(h * scale.y).is_finite())
                    }
                    _ => true,
                }
        });
        if bad_c && let Ok(mut c) = world.get::<&mut Collider3D>(e) {
            *c = Collider3D::ball(0.5);
        }
    }
    // Also repair any near-singular combined ancestor scale chains by normalizing extreme scales.
    for e in world.iter().map(|r| r.entity()).collect::<Vec<_>>() {
        if let Ok(mut t) = world.get::<&mut Transform3D>(e) {
            for s in &mut t.scale {
                if *s < 0.4 {
                    *s = 1.0;
                }
            }
        }
    }
}

fn check_internal_invariants(p: &Physics3D, world: &World, after_step: bool, seed: u64, step: usize) {
    assert_eq!(p.bodies.len(), p.body_records.len(), "seed={seed} step={step}: bodies len mismatch");
    assert_eq!(p.colliders.len(), p.collider_records.len(), "seed={seed} step={step}: colliders len mismatch");
    if after_step {
        assert_eq!(
            p.collider_entities.len(),
            p.collider_records.len(),
            "seed={seed} step={step}: leftover collider_entities after step_raw"
        );
    }
    for (&e, rec) in p.body_records.iter() {
        assert!(world.get::<&RigidBody3D>(e).is_ok(), "seed={seed} step={step}: stale body_record {e:?}");
        assert!(p.bodies.get(rec.handle).is_some(), "seed={seed} step={step}: dangling body handle {e:?}");
    }
    for (&e, rec) in p.collider_records.iter() {
        assert!(world.get::<&Collider3D>(e).is_ok(), "seed={seed} step={step}: stale collider_record {e:?}");
        let co = p.colliders.get(rec.handle).unwrap_or_else(|| panic!("seed={seed} step={step}: dangling collider handle {e:?}"));
        let expected_parent_handle = rec.parent_body.map(|b| p.body_records[&b].handle);
        assert_eq!(
            co.parent(),
            expected_parent_handle,
            "seed={seed} step={step}: live Rapier parent mismatch for {e:?}: recorded={:?}",
            rec.parent_body
        );
        if after_step {
            let &(ent, owner, sensor) = p.collider_entities.get(&rec.handle).expect("collider_entities entry");
            assert_eq!(
                (ent, owner, sensor),
                (e, rec.parent_body, co.is_sensor()),
                "seed={seed} step={step}: collider_entities mismatch for {e:?}"
            );
        }
    }
}

fn ancestor_has_non_uniform_scale(world: &World, e: Entity) -> bool {
    let mut cur = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
    let mut seen = HashSet::new();
    while let Some(p) = cur {
        if !seen.insert(p) {
            break;
        }
        let Ok(t) = world.get::<&Transform3D>(p) else {
            break;
        };
        let [sx, sy, sz] = t.scale;
        if (sx - sy).abs() > 1e-4 || (sy - sz).abs() > 1e-4 {
            return true;
        }
        cur = world.get::<&Parent>(p).ok().and_then(|pp| pp.entity());
    }
    false
}

/// Largest translation magnitude across `entity` and its `Parent` chain (cycle-guarded).
fn ancestor_chain_max_mag(world: &World, entity: Entity) -> f32 {
    let mut max_mag = 0.0_f32;
    let mut cur = Some(entity);
    let mut seen = HashSet::new();
    while let Some(node) = cur {
        if !seen.insert(node) {
            break;
        }
        let Ok(t) = world.get::<&Transform3D>(node) else {
            break;
        };
        max_mag = max_mag.max(Vec3::from_array(t.position).length());
        cur = world.get::<&Parent>(node).ok().and_then(|p| p.entity());
    }
    max_mag
}

fn check_differential(p: &Physics3D, world: &World, seed: u64, step: usize) {
    let mut fresh = Physics3D::new(Physics3DConfig { gravity: Vec3::ZERO });
    fresh.sync(world);

    let p_bodies: HashSet<Entity> = p.body_records.keys().copied().collect();
    let f_bodies: HashSet<Entity> = fresh.body_records.keys().copied().collect();
    assert_eq!(p_bodies, f_bodies, "seed={seed} step={step}: body entity sets differ");

    let p_cols: HashSet<Entity> = p.collider_records.keys().copied().collect();
    let f_cols: HashSet<Entity> = fresh.collider_records.keys().copied().collect();
    assert_eq!(p_cols, f_cols, "seed={seed} step={step}: collider entity sets differ");

    for &e in &p_bodies {
        let pr = &p.body_records[&e];
        let fr = &fresh.body_records[&e];
        let pb = p.bodies.get(pr.handle).unwrap();
        let fb = fresh.bodies.get(fr.handle).unwrap();
        assert_eq!(pb.body_type(), fb.body_type(), "seed={seed} step={step}: body_type mismatch for {e:?}");
        let has_t = world.get::<&Transform3D>(e).is_ok();
        let can_compare_pose = has_t && !ancestor_has_non_uniform_scale(world, e);
        if can_compare_pose {
            let dp = (pb.translation() - fb.translation()).length();
            // Use the largest translation magnitude in the ancestor chain, not just the final
            // result: e.g. a ~2e5 parent and ~2e5 local translation can cancel down to ~400 where
            // f32 ULPs (~0.015625) exceed 2e-2 even though the result itself is small (as verified
            // in f64 for velocity seed 3748188708970094022 step 99). Small worlds (<= 2e4) keep
            // the fixed 2e-2 bound unchanged.
            let mag = pb.translation().length().max(fb.translation().length()).max(ancestor_chain_max_mag(world, e));
            let tol = 2e-2_f32.max(mag * 1e-6);
            assert!(
                dp < tol,
                "seed={seed} step={step}: body {e:?} type={:?} has_err={} raw_p={:?} local_t={:?} parent_t={:?} pos mismatch: long={:?} fresh={:?} (diff={dp}, tol={tol})",
                pb.body_type(),
                pr.has_error,
                pr.raw_parent,
                world.get::<&Transform3D>(e).ok().map(|t| *t),
                pr.raw_parent.and_then(|pe| world.get::<&Transform3D>(pe).ok().map(|t| *t)),
                pb.translation(),
                fb.translation()
            );
            let rq = pb.rotation();
            let fq = fb.rotation();
            let dot = (rq.x * fq.x + rq.y * fq.y + rq.z * fq.z + rq.w * fq.w).abs();
            assert!(dot > 0.999, "seed={seed} step={step}: body {e:?} rot mismatch: long={rq:?} fresh={fq:?} (dot={dot})");
        }
    }

    for &e in &p_cols {
        let pr = &p.collider_records[&e];
        let fr = &fresh.collider_records[&e];
        assert_eq!(
            pr.parent_body, fr.parent_body,
            "seed={seed} step={step}: collider {e:?} owner mismatch: long={:?} fresh={:?}",
            pr.parent_body, fr.parent_body
        );
        let pc = p.colliders.get(pr.handle).unwrap();
        let fc = fresh.colliders.get(fr.handle).unwrap();
        assert_eq!(pc.is_sensor(), fc.is_sensor(), "seed={seed} step={step}: sensor mismatch for {e:?}");
        assert_eq!(pc.collision_groups(), fc.collision_groups(), "seed={seed} step={step}: groups mismatch for {e:?}");
        assert!(
            shapes_match(pc.shape(), fc.shape()),
            "seed={seed} step={step}: shape mismatch for {e:?}: long={:?} fresh={:?}",
            pc.shape().shape_type(),
            fc.shape().shape_type()
        );
        let pose_entity = pr.parent_body.unwrap_or(e);
        let owner_has_t = world.get::<&Transform3D>(pose_entity).is_ok();
        let can_compare_col_pose =
            owner_has_t && !ancestor_has_non_uniform_scale(world, e) && !ancestor_has_non_uniform_scale(world, pose_entity);
        if can_compare_col_pose {
            let dp = (pc.translation() - fc.translation()).length();
            // Same f32 ancestor-chain cancellation allowance as body poses above.
            let mag = pc
                .translation()
                .length()
                .max(fc.translation().length())
                .max(ancestor_chain_max_mag(world, e))
                .max(ancestor_chain_max_mag(world, pose_entity));
            let tol = 2e-2_f32.max(mag * 1e-6);
            assert!(
                dp < tol,
                "seed={seed} step={step}: collider {e:?} owner={:?} has_err={} raw_p={:?} owner_body_type={:?} local_t={:?} world pos mismatch: long={:?} fresh={:?} (diff={dp}, tol={tol})",
                pr.parent_body,
                pr.has_error,
                pr.raw_parent,
                pr.parent_body.map(|b| p.bodies[p.body_records[&b].handle].body_type()),
                world.get::<&Transform3D>(e).ok().map(|t| *t),
                pc.translation(),
                fc.translation()
            );
            let rq = pc.rotation();
            let fq = fc.rotation();
            let dot = (rq.x * fq.x + rq.y * fq.y + rq.z * fq.z + rq.w * fq.w).abs();
            assert!(dot > 0.999, "seed={seed} step={step}: collider {e:?} world rot mismatch: long={rq:?} fresh={fq:?} (dot={dot})");
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FuzzProfile {
    Default,
    ParentsAndCycles,
    InvalidAndRepairs,
    RespawnsAndReuse,
    ZeroGravityVelocity,
}

impl FuzzProfile {
    fn from_env() -> Self {
        match std::env::var("PHYSICS3D_SYNC_PROFILE").as_deref() {
            Ok("parents") => Self::ParentsAndCycles,
            Ok("invalid") => Self::InvalidAndRepairs,
            Ok("respawns") => Self::RespawnsAndReuse,
            Ok("velocity") => Self::ZeroGravityVelocity,
            Ok("default") | Err(_) => Self::Default,
            Ok(other) => panic!("unknown PHYSICS3D_SYNC_PROFILE={other:?}"),
        }
    }
}

fn configured_seeds() -> Vec<u64> {
    if let Ok(raw) = std::env::var("PHYSICS3D_SYNC_SEEDS") {
        let count: u64 = raw.trim().parse().expect("PHYSICS3D_SYNC_SEEDS must be a positive integer");
        assert!(count > 0, "PHYSICS3D_SYNC_SEEDS must be > 0");
        let start: u64 = std::env::var("PHYSICS3D_SYNC_SEED_OFFSET")
            .ok()
            .map_or(1, |s| s.trim().parse().expect("PHYSICS3D_SYNC_SEED_OFFSET must be a u64"));
        return (start..start.saturating_add(count)).map(|i| i.wrapping_mul(0x9e37_79b9_7f4a_7c15)).collect();
    }
    // Default to 4 fixed seeds so debug `cargo test` finishes comfortably under 3 s.
    vec![0x1234_5678_9abc_def0_u64, 0xdead_beef_cafe_babe, 0x0f0f_f0f0_3333_cccc, 0x9e37_79b9_7f4a_7c15]
}

fn rand_body(rng: &mut Rng, with_velocity: bool) -> RigidBody3D {
    let ty = match rng.range(4) {
        0 => RigidBodyType3D::Dynamic,
        1 => RigidBodyType3D::Fixed,
        2 => RigidBodyType3D::KinematicPositionBased,
        _ => RigidBodyType3D::KinematicVelocityBased,
    };
    let initial_linear_velocity = if with_velocity && ty != RigidBodyType3D::Fixed && rng.chance(3, 4) {
        Vec3::new(rng.f32_signed(4.0), rng.f32_signed(4.0), rng.f32_signed(4.0))
    } else {
        Vec3::ZERO
    };
    let initial_angular_velocity = if with_velocity && ty != RigidBodyType3D::Fixed && rng.chance(1, 2) {
        Vec3::new(rng.f32_signed(2.0), rng.f32_signed(2.0), rng.f32_signed(2.0))
    } else {
        Vec3::ZERO
    };
    RigidBody3D {
        body_type: ty,
        gravity_scale: 0.0,
        linear_damping: rng.f32_pos(0.0, 2.0),
        angular_damping: rng.f32_pos(0.0, 2.0),
        ccd_enabled: rng.chance(1, 4),
        locked_axes: crate::LockedAxes3D::NONE,
        initial_linear_velocity,
        initial_angular_velocity,
        can_sleep: rng.chance(1, 2),
    }
}

fn pick_op(rng: &mut Rng, profile: FuzzProfile) -> usize {
    match profile {
        FuzzProfile::Default | FuzzProfile::ZeroGravityVelocity => rng.range(16),
        FuzzProfile::ParentsAndCycles => match rng.range(24) {
            0..=7 => 9,  // Parent churn / cycles
            8..=9 => 10, // Parent churn / cycles
            10..=11 => 0,
            12 => 2,
            13 => 3,
            14 => 4,
            15 => 5,
            16 => 6,
            17 => 7,
            18 => 8,
            19 => 11,
            20 => 12,
            21 => 13,
            22 => 14,
            _ => 15,
        },
        FuzzProfile::InvalidAndRepairs => match rng.range(24) {
            0..=7 => 13, // Inject invalid values aggressively
            8..=9 => 11, // Edit transforms
            10 => 12,    // Edit bodies/colliders
            11..=12 => 0,
            13 => 2,
            14 => 3,
            15 => 4,
            16 => 5,
            17 => 6,
            18 => 7,
            19 => 8,
            20..=21 => 9,
            22 => 14,
            _ => 15,
        },
        FuzzProfile::RespawnsAndReuse => match rng.range(24) {
            0..=7 => 3,  // Respawn in place with ID reuse
            8..=10 => 2, // Despawn
            11..=12 => 0,
            13 => 4,
            14 => 5,
            15 => 6,
            16 => 7,
            17 => 8,
            18 => 9,
            19 => 11,
            20 => 12,
            21 => 13,
            22 => 14,
            _ => 15,
        },
    }
}

#[test]
fn randomized_differential_sync_matches_fresh_world() {
    let profile = FuzzProfile::from_env();
    let with_velocity = profile == FuzzProfile::ZeroGravityVelocity;
    let seeds = configured_seeds();
    for &seed in &seeds {
        let mut rng = Rng(seed);
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        engine.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: Vec3::ZERO })).expect("plugin");
        let fixed_runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fixed_runs_c = fixed_runs.clone();
        engine.add_system(Stage::FixedUpdate, move |_| {
            fixed_runs_c.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        let mut live: Vec<Entity> = Vec::new();
        let mut dead_pool: Vec<Entity> = Vec::new();

        for step in 0..350 {
            let ops = 1 + rng.range(6);
            let mut injected_invalid = false;
            for _ in 0..ops {
                let op = pick_op(&mut rng, profile);
                match op {
                    // Spawn (up to 32 entities)
                    0..=1 if live.len() < 32 => {
                        let e = engine.world_mut().spawn(());
                        if rng.chance(4, 5) {
                            let _ = engine.world_mut().insert_one(e, rand_transform(&mut rng));
                        }
                        if rng.chance(2, 3) {
                            let _ = engine.world_mut().insert_one(e, rand_body(&mut rng, with_velocity));
                        }
                        if rng.chance(2, 3) {
                            let _ = engine.world_mut().insert_one(e, rand_collider(&mut rng));
                        }
                        if rng.chance(
                            if profile == FuzzProfile::ParentsAndCycles { 4 } else { 1 },
                            if profile == FuzzProfile::ParentsAndCycles { 5 } else { 2 },
                        ) {
                            let p = if rng.chance(1, 8) {
                                Parent::default()
                            } else if !live.is_empty() {
                                Parent::new(live[rng.range(live.len())])
                            } else {
                                Parent::default()
                            };
                            let _ = engine.world_mut().insert_one(e, p);
                        }
                        live.push(e);
                    }
                    // Despawn
                    2 if !live.is_empty() => {
                        let idx = rng.range(live.len());
                        let e = live.swap_remove(idx);
                        let _ = engine.world_mut().despawn(e);
                        dead_pool.push(e);
                        if dead_pool.len() > 16 {
                            dead_pool.remove(0);
                        }
                    }
                    // Respawn in place (ID reuse)
                    3 if !live.is_empty() => {
                        let idx = rng.range(live.len());
                        let e = live.swap_remove(idx);
                        let _ = engine.world_mut().despawn(e);
                        let n = engine.world_mut().spawn((
                            rand_transform(&mut rng),
                            rand_body(&mut rng, with_velocity),
                            rand_collider(&mut rng),
                        ));
                        live.push(n);
                    }
                    // Insert/replace RigidBody3D
                    4 if !live.is_empty() => {
                        let e = live[rng.range(live.len())];
                        let _ = engine.world_mut().insert_one(e, rand_body(&mut rng, with_velocity));
                    }
                    // Remove RigidBody3D
                    5 if !live.is_empty() => {
                        let e = live[rng.range(live.len())];
                        let _ = engine.world_mut().remove_one::<RigidBody3D>(e);
                    }
                    // Insert/replace Collider3D
                    6 if !live.is_empty() => {
                        let e = live[rng.range(live.len())];
                        let _ = engine.world_mut().insert_one(e, rand_collider(&mut rng));
                    }
                    // Remove Collider3D
                    7 if !live.is_empty() => {
                        let e = live[rng.range(live.len())];
                        let _ = engine.world_mut().remove_one::<Collider3D>(e);
                    }
                    // Insert/replace/remove Transform3D
                    8 if !live.is_empty() => {
                        let e = live[rng.range(live.len())];
                        if rng.chance(1, 4) {
                            let _ = engine.world_mut().remove_one::<Transform3D>(e);
                        } else {
                            let _ = engine.world_mut().insert_one(e, rand_transform(&mut rng));
                        }
                    }
                    // Insert/replace/remove Parent (including Parent::default(), cycles, dead parents)
                    9..=10 if !live.is_empty() => {
                        let e = live[rng.range(live.len())];
                        match rng.range(5) {
                            0 => {
                                let _ = engine.world_mut().remove_one::<Parent>(e);
                            }
                            1 => {
                                let _ = engine.world_mut().insert_one(e, Parent::default());
                            }
                            2 if !dead_pool.is_empty() => {
                                let dp = dead_pool[rng.range(dead_pool.len())];
                                let _ = engine.world_mut().insert_one(e, Parent::new(dp));
                            }
                            _ => {
                                let target = live[rng.range(live.len())];
                                let _ = engine.world_mut().insert_one(e, Parent::new(target));
                            }
                        }
                    }
                    // Edit Transform3D pose or scale in place
                    11 if !live.is_empty() => {
                        let e = live[rng.range(live.len())];
                        if let Ok(mut t) = engine.world_mut().get::<&mut Transform3D>(e) {
                            match rng.range(4) {
                                0 | 1 => {
                                    t.position = [rng.f32_signed(8.0), rng.f32_signed(8.0), rng.f32_signed(8.0)];
                                    if rng.chance(1, 8) {
                                        t.position[0] = -0.0;
                                    }
                                }
                                2 => {
                                    t.rotation = rng.unit_quat();
                                }
                                _ => {
                                    let s = rng.f32_pos(0.5, 2.5);
                                    t.scale = [s, s, s];
                                }
                            }
                        }
                    }
                    // Edit RigidBody3D / Collider3D in place (including heightfield sample edit)
                    12 if !live.is_empty() => {
                        let e = live[rng.range(live.len())];
                        if rng.chance(1, 2) {
                            if let Ok(mut b) = engine.world_mut().get::<&mut RigidBody3D>(e) {
                                b.can_sleep = !b.can_sleep;
                                b.ccd_enabled = !b.ccd_enabled;
                            }
                        } else if let Ok(mut c) = engine.world_mut().get::<&mut Collider3D>(e) {
                            if let ColliderShape3D::HeightField { heights, .. } = &mut c.shape {
                                heights[0] = rng.f32_signed(0.3);
                            } else {
                                c.friction = rng.f32_pos(0.0, 1.0);
                                c.sensor = !c.sensor;
                            }
                        }
                    }
                    // Inject invalid values
                    13 if !live.is_empty() => {
                        injected_invalid = true;
                        let e = live[rng.range(live.len())];
                        match rng.range(5) {
                            0 => {
                                if let Ok(mut t) = engine.world_mut().get::<&mut Transform3D>(e) {
                                    t.position = [f32::NAN, 0.0, 0.0];
                                }
                            }
                            1 => {
                                if let Ok(mut t) = engine.world_mut().get::<&mut Transform3D>(e) {
                                    t.rotation = [0.0, 0.0, 0.0, 0.0];
                                }
                            }
                            2 => {
                                if let Ok(mut t) = engine.world_mut().get::<&mut Transform3D>(e) {
                                    t.scale = [1e-4, 1e-4, 1e-4];
                                }
                            }
                            3 => {
                                if let Ok(mut b) = engine.world_mut().get::<&mut RigidBody3D>(e) {
                                    b.gravity_scale = f32::NAN;
                                }
                            }
                            _ => {
                                if let Ok(mut c) = engine.world_mut().get::<&mut Collider3D>(e) {
                                    c.shape = ColliderShape3D::ball(-1.0);
                                }
                            }
                        }
                    }
                    // Manual sync call
                    14 => {
                        let mut p = engine.resources_mut().remove::<Physics3D>().unwrap();
                        p.sync(engine.world());
                        engine.resources_mut().insert(p);
                    }
                    _ => {}
                }
            }

            // Step with 0, 1, or several fixed substeps.
            let dt = match rng.range(4) {
                0 => 0.0001,
                1 | 2 => DT,
                _ => DT * 3.5,
            };
            let before_steps = fixed_runs.load(std::sync::atomic::Ordering::Relaxed);
            engine.run_frames(1, dt);
            let stepped = fixed_runs.load(std::sync::atomic::Ordering::Relaxed) > before_steps;
            {
                let p = engine.resources().get::<Physics3D>().unwrap();
                check_internal_invariants(&p, engine.world(), stepped, seed, step);
            }

            // Periodically repair all invalid values, run a clean frame, and compare against a fresh Physics3D.
            if injected_invalid || step % 10 == 0 {
                sanitize_world(engine.world_mut());
                // Zero linear/angular velocities on the default profiles so the comparison step only settles poses cleanly.
                if !with_velocity {
                    let p = engine.resources_mut().get_mut::<Physics3D>().unwrap();
                    let handles: Vec<_> = p.bodies.iter().map(|(h, _)| h).collect();
                    for h in handles {
                        if let Some(rb) = p.bodies.get_mut(h) {
                            rb.set_linvel(rapier3d::math::Vector::ZERO, false);
                            rb.set_angvel(rapier3d::math::Vector::ZERO, false);
                        }
                    }
                }
                let before_cmp_step = fixed_runs.load(std::sync::atomic::Ordering::Relaxed);
                while fixed_runs.load(std::sync::atomic::Ordering::Relaxed) == before_cmp_step {
                    engine.run_frames(1, DT);
                }
                // Re-sync after writeback to compare quiescent long-lived vs fresh world.
                let mut p = engine.resources_mut().remove::<Physics3D>().unwrap();
                p.sync(engine.world());
                check_internal_invariants(&p, engine.world(), false, seed, step);
                // Compare against fresh Physics3D built from the exact same world.
                // Note: skip entities that just had dynamic contact push during the single step above by
                // calling `check_differential` only after ensuring all entities match after sync.
                check_differential(&p, engine.world(), seed, step);
                engine.resources_mut().insert(p);
            }
        }

        // Despawn everything and verify zero leftovers in Rapier and every internal map.
        for e in live.drain(..) {
            let _ = engine.world_mut().despawn(e);
        }
        engine.run_frames(2, DT);
        let p = engine.resources().get::<Physics3D>().unwrap();
        assert_eq!(p.body_count(), 0, "seed={seed}: leaked bodies");
        assert_eq!(p.collider_count(), 0, "seed={seed}: leaked colliders");
        assert_eq!(p.tracked_body_count(), 0, "seed={seed}: leaked body_records");
        assert_eq!(p.tracked_collider_count(), 0, "seed={seed}: leaked collider_records");
        assert!(p.collider_entities.is_empty(), "seed={seed}: leaked collider_entities");
        assert_eq!(p.warnings.active_len(), 0, "seed={seed}: leaked warning latches");
        assert!(!p.warnings.parent_cycle, "seed={seed}: leaked parent_cycle flag");
        assert!(p.teleported_bodies.is_empty(), "seed={seed}: leaked teleported_bodies");
        assert!(p.quarantined_bodies.is_empty(), "seed={seed}: leaked quarantined_bodies");
        assert!(p.quarantined_colliders.is_empty(), "seed={seed}: leaked quarantined_colliders");
        assert!(!p.has_parented_bodies, "seed={seed}: stale has_parented_bodies");
    }
}
