//! Regression tests for character controller sinking (Bug 1) and `Physics3D::set_gravity` waking
//! sleeping dynamic bodies (Bug 2).

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::math::Quat;
use efeengine_core::prelude::*;
use efeengine_physics3d::{CharacterController3D, Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D};

const DT: f32 = 1.0 / 60.0;
const OFFSETS: [f32; 5] = [0.005, 0.01, 0.02, 0.05, 0.1];
const DYS: [f32; 12] = [-0.0005, -0.001, -0.0025, -0.005, -0.01, -0.02, -0.05, -0.067, -0.1, -0.2, -0.35, -0.5];

fn headless_engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("plugin");
    e
}

fn spawn_box_floor(engine: &mut Engine, center: Vec3, half: Vec3) {
    engine.world_mut().spawn((Transform3D::from_position(center), RigidBody3D::fixed(), Collider3D::cuboid(half.x, half.y, half.z)));
}

#[test]
fn character_flat_floor_sweep_does_not_sink() {
    let mut engine = headless_engine();
    spawn_box_floor(&mut engine, vec3(0.0, -0.5, 0.0), vec3(15.0, 0.5, 15.0));
    engine.run_frames(1, DT as f64);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let filter = QueryFilter3D::new();

    for offset in OFFSETS {
        for snap in [Some(0.25), None] {
            for step_height in [Some(0.35), None] {
                let ctrl = CharacterController3D { offset, snap_to_ground: snap, step_height, ..CharacterController3D::default() };
                let half_h = ctrl.total_height() * 0.5;
                let max_drift = offset + 1e-3;

                // 12 constant downward displacements.
                for dy in DYS {
                    let mut pos = vec3(0.0, half_h + offset, 0.0);
                    let mut min_feet = pos.y - half_h;
                    let mut max_feet = min_feet;
                    for step in 0..600 {
                        let res = ctrl.move_pure(&physics, pos, vec3(0.0, dy, 0.0), DT, &filter).unwrap();
                        pos = res.position;
                        let feet = pos.y - half_h;
                        min_feet = min_feet.min(feet);
                        max_feet = max_feet.max(feet);
                        assert!(
                            feet >= -1e-3 && feet <= max_drift,
                            "flat floor sink/drift: offset={offset} snap={snap:?} step={step_height:?} dy={dy} iter={step} feet={feet} min={min_feet} max={max_feet}"
                        );
                        assert!(
                            res.grounded,
                            "lost grounded on flat floor: offset={offset} snap={snap:?} step={step_height:?} dy={dy} iter={step}"
                        );
                    }
                }

                // Integrated gravity (accumulating velocity downward while grounded).
                let mut pos = vec3(0.0, half_h + offset, 0.0);
                let mut vy = 0.0_f32;
                for step in 0..600 {
                    vy = (vy - 9.81 * DT).max(-20.0);
                    let res = ctrl.move_pure(&physics, pos, vec3(0.0, vy * DT, 0.0), DT, &filter).unwrap();
                    pos = res.position;
                    let feet = pos.y - half_h;
                    assert!(
                        feet >= -1e-3 && feet <= max_drift,
                        "flat floor integrated gravity drift: offset={offset} snap={snap:?} step={step_height:?} iter={step} vy={vy} feet={feet}"
                    );
                    assert!(res.grounded, "lost grounded under gravity: offset={offset} snap={snap:?} step={step_height:?} iter={step}");
                }
            }
        }
    }
}

#[test]
fn character_walking_on_box_heightfield_and_trimesh_floors_does_not_sink() {
    for kind in ["box", "heightfield", "trimesh"] {
        let mut engine = headless_engine();
        match kind {
            "box" => spawn_box_floor(&mut engine, vec3(0.0, -0.5, 0.0), vec3(15.0, 0.5, 15.0)),
            "heightfield" => {
                // 4x4 grid of flat y=0 heights spanning 30x30.
                let heights = vec![0.0_f32; 16];
                engine.world_mut().spawn((
                    Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
                    RigidBody3D::fixed(),
                    Collider3D::heightfield(heights, 4, 4, vec3(30.0, 1.0, 30.0)),
                ));
            }
            "trimesh" => {
                // Flat y=0 quad split into 2 upward-facing (CCW from +Y) triangles spanning 30x30.
                let vertices = vec![vec3(-15.0, 0.0, -15.0), vec3(-15.0, 0.0, 15.0), vec3(15.0, 0.0, 15.0), vec3(15.0, 0.0, -15.0)];
                let indices = vec![[0, 1, 2], [0, 2, 3]];
                engine.world_mut().spawn((
                    Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
                    RigidBody3D::fixed(),
                    Collider3D::trimesh(vertices, indices),
                ));
            }
            _ => unreachable!(),
        }
        engine.run_frames(1, DT as f64);
        let physics = engine.resources().get::<Physics3D>().unwrap();
        let filter = QueryFilter3D::new();

        for offset in OFFSETS {
            for snap in [Some(0.25), None] {
                for dy in [-0.0005, -0.0025, -0.02, -0.2] {
                    let ctrl = CharacterController3D { offset, snap_to_ground: snap, ..CharacterController3D::default() };
                    let half_h = ctrl.total_height() * 0.5;
                    let mut pos = vec3(0.0, half_h + offset, 0.0);
                    for step in 0..600 {
                        // Reverse periodically so the character stays well inside the 30x30 floor.
                        let dx = if (step / 120) % 2 == 0 { 0.04 } else { -0.04 };
                        let res = ctrl.move_pure(&physics, pos, vec3(dx, dy, 0.0), DT, &filter).unwrap();
                        pos = res.position;
                        let feet = pos.y - half_h;
                        assert!(
                            feet >= -1e-3 && feet <= offset + 1e-3,
                            "{kind} floor walk drift: offset={offset} snap={snap:?} dy={dy} step={step} feet={feet}"
                        );
                        assert!(res.grounded, "{kind} floor walk lost grounded: offset={offset} snap={snap:?} dy={dy} step={step}");
                    }
                }
            }
        }
    }
}

#[test]
fn character_slope_30_degrees_does_not_sink() {
    let mut engine = headless_engine();
    let angle = 30.0_f32.to_radians();
    let rot = Quat::from_rotation_z(angle);
    let n = rot * Vec3::Y;
    let center = vec3(0.0, 0.0, 0.0);
    let half = vec3(15.0, 0.5, 15.0);
    let mut t = Transform3D::from_position(center);
    t.set_rotation(rot);
    engine.world_mut().spawn((t, RigidBody3D::fixed(), Collider3D::cuboid(half.x, half.y, half.z)));
    engine.run_frames(1, DT as f64);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let filter = QueryFilter3D::new();

    // Point on top surface of the slope plane: `(p - top_origin).dot(n) == 0`.
    let top_origin = center + n * half.y;
    // Signed distance from capsule surface to slope plane (center offset along +n includes
    // half_height projection onto `n` plus radius).
    let capsule_dist_to_plane =
        |pos: Vec3, ctrl: &CharacterController3D| -> f32 { (pos - top_origin).dot(n) - (ctrl.half_height * n.y.abs() + ctrl.radius) };

    for offset in OFFSETS {
        for snap in [Some(0.25), None] {
            let ctrl = CharacterController3D { offset, snap_to_ground: snap, ..CharacterController3D::default() };
            let start_dist = ctrl.half_height * n.y.abs() + ctrl.radius + offset;
            // Push straight down (no horizontal move).
            for dy in [-0.0005, -0.0025, -0.02, -0.2] {
                let mut pos = top_origin + n * start_dist;
                for step in 0..600 {
                    let res = ctrl.move_pure(&physics, pos, vec3(0.0, dy, 0.0), DT, &filter).unwrap();
                    pos = res.position;
                    let gap = capsule_dist_to_plane(pos, &ctrl);
                    assert!(
                        gap >= -1e-3 && gap <= offset + 1e-3,
                        "slope30 static drift: offset={offset} snap={snap:?} dy={dy} step={step} gap={gap}"
                    );
                }
            }
            // Walk up and down the slope.
            let mut pos = top_origin + n * start_dist;
            for step in 0..600 {
                let dx = if (step / 120) % 2 == 0 { 0.03 } else { -0.03 };
                let res = ctrl.move_pure(&physics, pos, vec3(dx, -0.05, 0.0), DT, &filter).unwrap();
                pos = res.position;
                let gap = capsule_dist_to_plane(pos, &ctrl);
                assert!(
                    gap >= -1e-3 && gap <= offset + 1e-3,
                    "slope30 walk drift: offset={offset} snap={snap:?} step={step} gap={gap} pos={pos:?}"
                );
            }
        }
    }
}

#[test]
fn character_wall_corner_and_ceiling_do_not_creep() {
    let mut engine = headless_engine();
    spawn_box_floor(&mut engine, vec3(0.0, -0.5, 0.0), vec3(15.0, 0.5, 15.0));
    // Wall facing -X at x = 2.0.
    spawn_box_floor(&mut engine, vec3(2.5, 1.5, 0.0), vec3(0.5, 2.0, 10.0));
    // Perpendicular wall facing -Z at z = 2.0 (forms a corner at x = 2.0, z = 2.0).
    spawn_box_floor(&mut engine, vec3(0.0, 1.5, 2.5), vec3(10.0, 2.0, 0.5));
    // Flat ceiling facing -Y at y = 2.0.
    spawn_box_floor(&mut engine, vec3(-5.0, 2.5, -5.0), vec3(4.0, 0.5, 4.0));
    engine.run_frames(1, DT as f64);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let filter = QueryFilter3D::new();

    for offset in OFFSETS {
        let ctrl = CharacterController3D { offset, ..CharacterController3D::default() };
        let half_h = ctrl.total_height() * 0.5;
        let max_x = 2.0 - ctrl.radius;
        let max_z = 2.0 - ctrl.radius;
        let max_y = 2.0 - half_h;

        // Push into wall at x = 2.0 across small and large speeds.
        for dx in [0.0005, 0.0025, 0.02, 0.2, 0.5] {
            let mut pos = vec3(max_x - offset, half_h + offset, -2.0);
            for step in 0..600 {
                let res = ctrl.move_pure(&physics, pos, vec3(dx, -0.02, 0.0), DT, &filter).unwrap();
                pos = res.position;
                let wall_gap = max_x - pos.x;
                assert!(
                    wall_gap >= -1e-3 && wall_gap <= offset + 1e-3,
                    "wall creep: offset={offset} dx={dx} step={step} wall_gap={wall_gap}"
                );
                let feet = pos.y - half_h;
                assert!(feet >= -1e-3 && feet <= offset + 1e-3, "wall floor sink: offset={offset} dx={dx} step={step} feet={feet}");
            }
        }

        // Push diagonally into corner (x = 2.0, z = 2.0).
        for d in [0.0025, 0.02, 0.2] {
            let mut pos = vec3(max_x - offset, half_h + offset, max_z - offset);
            for step in 0..600 {
                let res = ctrl.move_pure(&physics, pos, vec3(d, -0.02, d), DT, &filter).unwrap();
                pos = res.position;
                let gx = max_x - pos.x;
                let gz = max_z - pos.z;
                let gy = pos.y - half_h;
                assert!(
                    gx >= -1e-3 && gx <= offset + 1e-3 && gz >= -1e-3 && gz <= offset + 1e-3 && gy >= -1e-3 && gy <= offset + 1e-3,
                    "corner creep: offset={offset} d={d} step={step} gx={gx} gz={gz} gy={gy}"
                );
            }
        }

        // Push upward against ceiling at y = 2.0.
        for dy in [0.0005, 0.0025, 0.02, 0.2, 0.5] {
            let mut pos = vec3(-5.0, max_y - offset, -5.0);
            for step in 0..600 {
                let res = ctrl.move_pure(&physics, pos, vec3(0.0, dy, 0.0), DT, &filter).unwrap();
                pos = res.position;
                let ceil_gap = max_y - pos.y;
                assert!(
                    ceil_gap >= -1e-3 && ceil_gap <= offset + 1e-3,
                    "ceiling creep: offset={offset} dy={dy} step={step} ceil_gap={ceil_gap}"
                );
            }
        }
    }
}

#[test]
fn character_scaled_and_large_world_position_do_not_sink() {
    let mut engine = headless_engine();
    // Scaled floor (top at y = 0, world size 30x1x30 via Transform3D scale).
    let mut scaled_t = Transform3D::from_position(vec3(0.0, -0.5, 0.0));
    scaled_t.scale = [10.0, 4.0, 10.0];
    engine.world_mut().spawn((scaled_t, RigidBody3D::fixed(), Collider3D::cuboid(1.5, 0.125, 1.5)));
    // Far-from-origin floor at (500, -0.5, 500) — ~50x larger coordinate range.
    spawn_box_floor(&mut engine, vec3(500.0, -0.5, 500.0), vec3(15.0, 0.5, 15.0));
    // Large floor spanning around (50, -5, 50) centered at origin (so pos12 is also large).
    spawn_box_floor(&mut engine, vec3(0.0, -5.0, 150.0), vec3(100.0, 5.0, 100.0));
    engine.run_frames(1, DT as f64);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let filter = QueryFilter3D::new();

    for (label, origin) in
        [("scaled", vec3(0.0, 0.0, 0.0)), ("far_500", vec3(500.0, 0.0, 500.0)), ("offset_pos_150", vec3(50.0, 0.0, 150.0))]
    {
        for offset in OFFSETS {
            for dy in [-0.0025, -0.02, -0.2] {
                let ctrl = CharacterController3D { offset, ..CharacterController3D::default() };
                let half_h = ctrl.total_height() * 0.5;
                let mut pos = origin + vec3(0.0, half_h + offset, 0.0);
                for step in 0..600 {
                    let res = ctrl.move_pure(&physics, pos, vec3(0.0, dy, 0.0), DT, &filter).unwrap();
                    pos = res.position;
                    let feet = pos.y - half_h;
                    assert!(feet >= -1e-3 && feet <= offset + 1e-3, "{label} sink: offset={offset} dy={dy} step={step} feet={feet}");
                }
            }
        }
    }
}

#[test]
fn character_fast_fall_onto_thin_floor_does_not_tunnel() {
    let mut engine = headless_engine();
    // Very thin 0.04m thick floor with top at y = 0.0.
    spawn_box_floor(&mut engine, vec3(0.0, -0.02, 0.0), vec3(15.0, 0.02, 15.0));
    engine.run_frames(1, DT as f64);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let filter = QueryFilter3D::new();

    for offset in OFFSETS {
        let ctrl = CharacterController3D { offset, ..CharacterController3D::default() };
        let half_h = ctrl.total_height() * 0.5;
        for start_y in [0.0002_f32, 0.05, 0.5, 1.37, 2.0, 3.9] {
            let mut pos = vec3(0.0, half_h + start_y, 0.0);
            for step in 0..30 {
                let res = ctrl.move_pure(&physics, pos, vec3(0.0, -2.0, 0.0), DT, &filter).unwrap();
                pos = res.position;
                let feet = pos.y - half_h;
                assert!(feet >= -1e-3, "tunneled thin floor: offset={offset} start_y={start_y} step={step} feet={feet}");
            }
            let feet = pos.y - half_h;
            assert!(feet <= offset + 1e-3, "floating after fast fall: offset={offset} start_y={start_y} feet={feet}");
        }
    }
}

#[test]
fn character_zero_move_near_floor_does_not_launch_downward() {
    let mut engine = headless_engine();
    spawn_box_floor(&mut engine, vec3(0.0, -0.5, 0.0), vec3(15.0, 0.5, 15.0));
    engine.run_frames(1, DT as f64);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let ctrl = CharacterController3D::default();
    let half_h = ctrl.total_height() * 0.5;
    // Distance 0.0002 triggers EPA inversion in parry3d `contact()`.
    let pos = vec3(0.0, half_h + 0.0002, 0.0);
    let res = ctrl.move_pure(&physics, pos, Vec3::ZERO, DT, &QueryFilter3D::new()).unwrap();
    let feet = res.position.y - half_h;
    assert!(feet >= 0.0, "zero move near floor pushed capsule downward: feet={feet}");
}

#[test]
fn set_gravity_wakes_sleeping_bodies_only_when_changed() {
    let mut engine = headless_engine();
    spawn_box_floor(&mut engine, vec3(0.0, -0.5, 0.0), vec3(10.0, 0.5, 10.0));
    let box_e = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.5, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));
    let fixed_e = engine.world_mut().spawn((
        Transform3D::from_position(vec3(3.0, 0.5, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));
    // Step until the dynamic box settles and falls asleep.
    engine.run_frames(240, DT as f64);
    assert_eq!(engine.resources().get::<Physics3D>().unwrap().is_sleeping(box_e), Some(true), "box should be sleeping before test");

    let resting_y = engine.world().get::<&Transform3D>(box_e).unwrap().position[1];

    // Setting the exact same gravity (including -0.0 == 0.0) must keep the box asleep.
    {
        let p = engine.resources_mut().get_mut::<Physics3D>().unwrap();
        p.set_gravity(vec3(0.0, -9.81, 0.0)).unwrap();
        assert_eq!(p.is_sleeping(box_e), Some(true), "same gravity must not wake sleeping box");
        p.set_gravity(vec3(-0.0, -9.81, -0.0)).unwrap();
        assert_eq!(p.is_sleeping(box_e), Some(true), "-0.0 gravity must not wake sleeping box");
    }
    for _ in 0..30 {
        engine.resources_mut().get_mut::<Physics3D>().unwrap().set_gravity(vec3(0.0, -9.81, 0.0)).unwrap();
        engine.run_frames(1, DT as f64);
    }
    assert_eq!(engine.resources().get::<Physics3D>().unwrap().is_sleeping(box_e), Some(true), "repeated same gravity woke sleeping box");

    // Non-finite gravity must fail without waking or changing gravity.
    {
        let p = engine.resources_mut().get_mut::<Physics3D>().unwrap();
        assert!(p.set_gravity(vec3(0.0, f32::NAN, 0.0)).is_err());
        assert_eq!(p.gravity(), vec3(0.0, -9.81, 0.0));
        assert_eq!(p.is_sleeping(box_e), Some(true));
    }

    // Flipping gravity must wake the sleeping box and make it rise.
    {
        let p = engine.resources_mut().get_mut::<Physics3D>().unwrap();
        p.set_gravity(vec3(0.0, 9.81, 0.0)).unwrap();
        assert_eq!(p.is_sleeping(box_e), Some(false), "flipped gravity must wake sleeping box immediately");
        assert_eq!(p.is_sleeping(fixed_e), Some(false));
    }
    engine.run_frames(60, DT as f64);
    let flipped_y = engine.world().get::<&Transform3D>(box_e).unwrap().position[1];
    assert!(flipped_y > resting_y + 2.0, "box did not rise after flipping gravity: resting_y={resting_y} flipped_y={flipped_y}");
}
