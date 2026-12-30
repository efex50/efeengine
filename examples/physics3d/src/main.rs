//! Runs the headless 3D physics example for a given number of seconds (default 3).
//!
//! `cargo run -p physics3d -- [seconds]`

use efeengine_core::prelude::*;
use physics3d::DemoState;

const DT: f64 = 1.0 / 60.0;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seconds: u32 = match std::env::args().nth(1) {
        Some(s) => s.parse()?,
        None => 3,
    };
    let mut engine = physics3d::build_demo()?;
    engine.run_frames(1, DT);
    for second in 1..=seconds {
        engine.run_frames(60, DT);
        let state = engine.resources().get::<DemoState>().expect("DemoState");
        let top_box_y = state.boxes.last().and_then(|&e| engine.world().get::<&Transform3D>(e).ok().map(|t| t.position[1])).unwrap_or(0.0);
        println!(
            "t={second}s tick={}: char=({:.2}, {:.2}, {:.2}) grounded={} top_box_y={:.2} sensor_entries={}",
            state.ticks,
            state.character_pos.x,
            state.character_pos.y,
            state.character_pos.z,
            state.character_grounded,
            top_box_y,
            state.sensor_entries
        );
    }
    Ok(())
}
