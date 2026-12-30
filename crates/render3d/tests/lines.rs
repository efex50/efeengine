//! CPU tests for `DebugLines3D`: NaN filtering, segment cap with single warning, and extraction
//! clearing (both with and without an active 3D camera).

use efeengine_core::glam::Vec3;
use efeengine_core::prelude::*;
use efeengine_core::render::RenderFrame;
use efeengine_render3d::contract::Scene3DFrame;
use efeengine_render3d::{DebugLines3D, MAX_DEBUG_LINE_SEGMENTS, Render3DPlugin};

#[test]
fn drops_nan_and_infinite_segments() {
    let mut lines = DebugLines3D::new();
    lines.line(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::X, [1.0; 4]);
    lines.line(Vec3::ZERO, Vec3::new(0.0, f32::INFINITY, 0.0), [1.0; 4]);
    lines.line(Vec3::ZERO, Vec3::X, [1.0, f32::NAN, 0.0, 1.0]);
    lines.line(Vec3::ZERO, Vec3::X, [1.0, 0.0, 0.0, f32::NEG_INFINITY]);
    assert!(lines.is_empty());

    lines.line(Vec3::ZERO, Vec3::X, [0.2, 0.4, 0.8, 1.0]);
    assert_eq!(lines.len(), 1);
    assert!(!lines.on_top, "depth tested by default");
}

#[test]
fn caps_segments_and_extends() {
    let mut lines = DebugLines3D::new();
    lines.extend((0..MAX_DEBUG_LINE_SEGMENTS + 25).map(|i| {
        let x = i as f32 * 0.01;
        (Vec3::new(x, 0.0, 0.0), Vec3::new(x, 1.0, 0.0), [1.0, 1.0, 1.0, 1.0])
    }));
    assert_eq!(lines.len(), MAX_DEBUG_LINE_SEGMENTS);
}

#[test]
fn plugin_installs_and_extract_clears_resource() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    engine.add_plugin(Render3DPlugin::default()).unwrap();

    // Without a 3D camera, queued lines are still cleared after extraction.
    {
        let lines = engine.resources_mut().get_mut::<DebugLines3D>().unwrap();
        lines.line(Vec3::ZERO, Vec3::Y, [0.0, 1.0, 0.0, 1.0]);
    }
    engine.run_frames(1, 1.0 / 60.0);
    assert!(engine.resources().get::<DebugLines3D>().unwrap().is_empty());

    // With a 3D camera, extracted Scene3DFrame receives the vertices and on_top switch.
    engine.world_mut().spawn((Camera::perspective_3d(), Transform3D::from_position(vec3(0.0, 0.0, 4.0))));
    {
        let lines = engine.resources_mut().get_mut::<DebugLines3D>().unwrap();
        lines.on_top = true;
        lines.line(Vec3::NEG_X, Vec3::X, [1.0, 0.0, 0.0, 0.5]);
    }
    engine.run_frames(1, 1.0 / 60.0);
    assert!(engine.resources().get::<DebugLines3D>().unwrap().is_empty());
    let frame = engine.resources().get::<RenderFrame>().unwrap();
    let scene = frame.d3.data::<Scene3DFrame>().expect("scene extracted");
    assert!(scene.debug_lines_on_top);
    assert_eq!(scene.debug_lines.len(), 2);
    assert_eq!(scene.debug_lines[0].color, [1.0, 0.0, 0.0, 0.5]);
}
