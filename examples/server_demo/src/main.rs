//! A dedicated server without a window or GPU: balls bounce in a box on the fixed step and the
//! world's state is printed once per simulated second.
//!
//! `cargo run -p server_demo -- [seconds]` (default 3).

use efeengine_core::prelude::*;

const HALF: f32 = 50.0;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seconds: u32 = match std::env::args().nth(1) {
        Some(s) => s.parse()?,
        None => 3,
    };
    let mut engine = Engine::new("server_demo")?;
    for i in 0..3 {
        let f = i as f32;
        engine.world_mut().spawn((
            Name::new(format!("ball{i}")),
            Transform::from_position(vec2(-20.0 + 20.0 * f, 0.0)),
            Velocity { linear: vec2(30.0 - 25.0 * f, 40.0), angular: 0.0 },
        ));
    }

    let mut tick = 0u32;
    engine.add_system(Stage::FixedUpdate, move |cx| {
        for (t, v) in cx.world.query_mut::<(&mut Transform, &mut Velocity)>() {
            for axis in 0..2 {
                if t.position[axis].abs() > HALF {
                    t.position[axis] = t.position[axis].clamp(-HALF, HALF);
                    v.linear[axis] = -v.linear[axis];
                }
            }
        }
        tick += 1;
        let per_second = (1.0 / cx.time.fixed_delta()).round() as u32;
        if tick.is_multiple_of(per_second) {
            let second = tick / per_second;
            let mut balls: Vec<_> =
                cx.world.query_mut::<(&Name, &Transform)>().into_iter().map(|(n, t)| (n.0.clone(), t.position)).collect();
            balls.sort_by(|a, b| a.0.cmp(&b.0));
            let state: Vec<String> = balls.iter().map(|(n, p)| format!("{n} ({:.1}, {:.1})", p.x, p.y)).collect();
            println!("t={second}s tick={tick}: {}", state.join(", "));
            if second >= seconds {
                cx.commands.quit();
            }
        }
    });

    // Without `client` this is the headless loop, paced at one frame per fixed step.
    engine.game_loop();
    Ok(())
}
