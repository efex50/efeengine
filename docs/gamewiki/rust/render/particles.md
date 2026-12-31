# 2D particles

`efeengine-particles` simulates 2D CPU particle emitters and pushes them into `Quads2D` at rank
`10` (after sprites of the same layer, before text at `20` and shader hooks). Because they are
plain `Quad2D` batches, wgpu and SDL draw them the same way on desktop and web.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_particles::{ParticleEmitter2D, Particles2D, Particles2DPlugin};

fn main() {
    let mut engine = Engine::new("particles").expect("engine");
    engine.add_plugin(Particles2DPlugin).expect("particles2d");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let emitter = engine.world_mut().spawn((
        Transform::default(),
        ParticleEmitter2D {
            rate: 0.0,
            lifetime: Vec2::new(0.6, 1.2),
            speed: Vec2::new(40.0, 90.0),
            spread: std::f32::consts::PI,
            gravity: Vec2::new(0.0, -120.0),
            drag: 0.5,
            size: Vec2::new(8.0, 2.0),
            color_start: [1.0, 0.85, 0.3, 1.0],
            color_end: [1.0, 0.25, 0.05, 0.0],
            additive: 1,
            ..ParticleEmitter2D::default()
        },
    ));
    if let Some(particles) = engine.resources_mut().get_mut::<Particles2D>() {
        particles.burst(emitter, 24);
    }
    engine.game_loop();
}
```

## How it works

- `ParticleEmitter2D` holds only the emitter settings (`#[script_component]`, 116 bytes). Live
  particles are stored in the `Particles2D` resource (structure of arrays, `swap_remove` when
  dead) and are dropped automatically when the entity is despawned or loses its component.
- `PostUpdate` (`order::TRANSFORM + 10`) steps every emitter using `Time::delta`. When `drag == 0`
  the step uses exact constant-acceleration kinematics; when `drag > 0` it uses closed-form
  exponential damping.
- `Stage::RenderExtract` (`order::USER + 50`) reads all active 2D cameras (main and secondary
  windows) from `RenderFrame`, culls particles by circumradius, and pushes one `Quads2D` batch per
  visible emitter. Without any camera, nothing is pushed.
- `Visibility { visible: 0 }` hides an emitter while keeping simulation running. `paused != 0`
  freezes simulation and spawning while keeping live particles.
- `local_space == 0` (world space) leaves born particles where they spawned when the emitter moves;
  `local_space != 0` transforms particles by the emitter's full `GlobalTransform`.

## Zero fields and colours

- `ParticleEmitter2D::default()` in Rust produces a visible white emitter (`max_particles = 256`,
  `size = Vec2::splat(8.0)`, `color_start = [1.0; 4]`, `color_end = [1.0, 1.0, 1.0, 0.0]`).
- When a script leaves fields out, Büke fills them with zero: `max_particles == 0` means `256`,
  `paused == 0` means running, `additive == 0` uses alpha blending, and `local_space == 0` uses
  world space. `size`, `color_start` and `color_end` have **no hidden defaults** and must be set.
- Colours are linear RGBA with straight alpha, like `Sprite::color`.

## Limits

- At most `8,192` live particles per emitter and `32,768` across all emitters. Above the global
  limit all emitters share one lower ceiling: emitters that ask for less keep their full count, so the
  huge emitters of a mod do not starve the game's small effects.
- `efeengine-render3d` depends on `efeengine-particles` with `default-features = false` to share
  the core-free `spawn` module (RNG, spawn clock and range helpers).
- From Büke, use [`engine.particles2d`](../../buke/particles2d.md).
