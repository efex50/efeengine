//! Headless smoke test for `examples/physics3d`.

use efeengine_core::prelude::*;
use physics3d::DemoState;

const DT: f64 = 1.0 / 60.0;

#[test]
fn demo_stacks_boxes_climbs_stairs_and_triggers_sensor() {
    let mut engine = physics3d::build_demo().expect("demo engine");
    engine.run_frames(181, DT);

    let state = engine.resources().get::<DemoState>().expect("DemoState");
    let feet_y = state.character_pos.y - state.controller.total_height() * 0.5;
    assert!(feet_y > 0.7, "character should climb stairs onto landing (y=0.75), got feet_y={feet_y}");
    assert!(state.character_grounded, "character should be grounded on the landing");
    assert_eq!(state.sensor_entries, 1, "character should trigger the landing sensor exactly once");

    for (i, &e) in state.boxes.iter().enumerate() {
        let t = engine.world().get::<&Transform3D>(e).expect("box transform");
        let expected_y = 0.5 + i as f32;
        assert!((t.position[1] - expected_y).abs() < 0.08, "box {i} at y={} (expected ~{expected_y})", t.position[1]);
    }
}
