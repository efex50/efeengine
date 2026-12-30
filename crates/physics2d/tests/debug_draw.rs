#![cfg(feature = "debug-draw")]

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics2d::{Collider2D, DebugRenderFlags2D, Physics2D, Physics2DPlugin, RigidBody2D};

#[test]
fn debug_lines_extract_segments_headlessly() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics2DPlugin::new()).expect("plugin");
    e.world_mut().spawn((Transform::default(), RigidBody2D::fixed(), Collider2D::cuboid(64.0, 16.0)));
    e.world_mut().spawn((Transform::from_position(vec2(0.0, 48.0)), RigidBody2D::dynamic(), Collider2D::ball(16.0)));
    e.run_frames(1, 1.0 / 60.0);
    let mut p = e.resources_mut().remove::<Physics2D>().unwrap();
    let lines = p.debug_lines(DebugRenderFlags2D::COLLIDERS.or(DebugRenderFlags2D::AABBS));
    assert!(!lines.is_empty());
    assert!(lines.iter().all(|l| l.start.is_finite() && l.end.is_finite()));
}
