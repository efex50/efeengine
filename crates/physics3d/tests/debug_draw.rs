#![cfg(feature = "debug-draw")]

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::math::{Quat, vec3};
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, DebugRenderFlags3D, Physics3D, Physics3DPlugin, RigidBody3D};

fn bounds(lines: &[efeengine_physics3d::DebugLine3D]) -> (Vec3, Vec3) {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for l in lines {
        min = min.min(l.start).min(l.end);
        max = max.max(l.start).max(l.end);
    }
    (min, max)
}

fn assert_vec3_near(got: Vec3, want: Vec3, tol: f32, what: &str) {
    assert!((got - want).abs().max_element() <= tol, "{what}: got {got:?}, want {want:?} (tol {tol})");
}

#[test]
fn debug_lines_extract_collider_wireframes() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d plugin");
    engine.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed(), Collider3D::cuboid(1.0, 1.0, 1.0)));
    engine.run_frames(1, 1.0 / 60.0);

    let physics = engine.resources_mut().get_mut::<Physics3D>().unwrap();
    let lines = physics.debug_lines(DebugRenderFlags3D::COLLIDERS);
    assert!(!lines.is_empty(), "expected wireframe lines for box collider");
    for line in &lines {
        assert!(line.start.is_finite() && line.end.is_finite());
        assert!(line.color.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)));
    }
    let (min, max) = bounds(&lines);
    assert_vec3_near(min, vec3(-1.0, -1.0, -1.0), 1e-4, "unit cuboid min");
    assert_vec3_near(max, vec3(1.0, 1.0, 1.0), 1e-4, "unit cuboid max");
}

#[test]
fn debug_lines_match_translated_scaled_rotated_and_compound_shapes() {
    let shapes = [
        (
            "scaled cuboid",
            vec3(3.0, 1.0, -2.0),
            vec3(2.0, 0.5, 3.0),
            Quat::IDENTITY,
            Collider3D::cuboid(0.5, 1.0, 0.25),
            vec3(-1.0, -0.5, -0.75),
            vec3(1.0, 0.5, 0.75),
        ),
        (
            "rotated cuboid",
            vec3(0.0, 2.0, 0.0),
            Vec3::ONE,
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_4),
            Collider3D::cuboid(1.0, 0.5, 0.5),
            vec3(-1.0607, -0.5, -1.0607),
            vec3(1.0607, 0.5, 1.0607),
        ),
        (
            "ball",
            vec3(-4.0, 0.5, 1.0),
            vec3(1.5, 0.5, 1.0),
            Quat::IDENTITY,
            Collider3D::ball(0.4),
            vec3(-0.6, -0.6, -0.6),
            vec3(0.6, 0.6, 0.6),
        ),
        (
            "capsule_y",
            vec3(1.0, 0.9, 5.0),
            Vec3::ONE,
            Quat::IDENTITY,
            Collider3D::capsule_y(0.55, 0.35),
            vec3(-0.35, -0.9, -0.35),
            vec3(0.35, 0.9, 0.35),
        ),
        (
            "cylinder",
            vec3(0.0, 1.0, -5.0),
            vec3(1.0, 2.0, 1.5),
            Quat::IDENTITY,
            Collider3D::cylinder(0.5, 0.4),
            vec3(-0.6, -1.0, -0.6),
            vec3(0.6, 1.0, 0.6),
        ),
    ];

    for (name, pos, scale, rot, collider, local_min, local_max) in shapes {
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        engine.add_plugin(Physics3DPlugin::new()).expect("physics3d plugin");
        let mut tr = Transform3D::from_position(pos);
        tr.scale = scale.into();
        tr.set_rotation(rot);
        engine.world_mut().spawn((tr, RigidBody3D::fixed(), collider));
        engine.run_frames(1, 1.0 / 60.0);

        let lines = engine.resources_mut().get_mut::<Physics3D>().unwrap().debug_lines(DebugRenderFlags3D::COLLIDERS);
        assert!(!lines.is_empty(), "{name}: expected lines");
        let (min, max) = bounds(&lines);
        let tol = if name == "rotated cuboid" { 1e-3 } else { 0.02 };
        assert_vec3_near(min, pos + local_min, tol, &format!("{name} min"));
        assert_vec3_near(max, pos + local_max, tol, &format!("{name} max"));
    }

    // Compound child collider offset relative to parent body.
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d plugin");
    let body = engine.world_mut().spawn((Transform3D::from_position(vec3(2.0, 3.0, 0.0)), RigidBody3D::fixed()));
    engine.world_mut().spawn((Parent::new(body), Transform3D::from_position(vec3(1.0, -0.5, 0.0)), Collider3D::cuboid(0.5, 0.5, 0.5)));
    engine.run_frames(1, 1.0 / 60.0);
    let lines = engine.resources_mut().get_mut::<Physics3D>().unwrap().debug_lines(DebugRenderFlags3D::COLLIDERS);
    let (min, max) = bounds(&lines);
    assert_vec3_near(min, vec3(2.5, 2.0, -0.5), 1e-4, "compound child min");
    assert_vec3_near(max, vec3(3.5, 3.0, 0.5), 1e-4, "compound child max");
}
