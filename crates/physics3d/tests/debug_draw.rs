#![cfg(feature = "debug-draw")]

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, DebugRenderFlags3D, Physics3D, Physics3DPlugin, RigidBody3D};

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
}
