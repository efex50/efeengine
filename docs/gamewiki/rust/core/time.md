# Time

`ctx.time` gives the frame delta and the clock. Multiply anything per second by `delta()`; put physics in `FixedUpdate`.

```rust
use efeengine_core::prelude::*;

struct Spawner {
    wait: f32,
    spawned: u32,
}

fn tick(ctx: &mut Ctx<'_>) {
    let dt = ctx.time.delta();
    let Some(s) = ctx.resources.get_mut::<Spawner>() else { return };
    s.wait -= dt;
    if s.wait <= 0.0 {
        s.wait += 0.5;
        s.spawned += 1;
    }
}

fn main() {
    const DT: f64 = 1.0 / 64.0;
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.insert_resource(Spawner { wait: 0.5, spawned: 0 });
    engine.add_system(Stage::Update, tick);
    engine.run_frames(129, DT); // the first frame has delta 0: exactly 2 seconds
    assert_eq!(engine.resources().get::<Spawner>().unwrap().spawned, 4);
    assert_eq!(engine.time().elapsed(), 2.0);
    assert_eq!(engine.time().frame(), 128);
}
```

## Calls

| Call | Returns |
|---|---|
| `delta()`, `delta_f64()` | seconds of this frame; in `FixedUpdate` the fixed step |
| `fixed_delta()` | the fixed step |
| `elapsed()` | `f64`, sum of the deltas since the first frame |
| `frame()` | 0 in the first frame |
| `alpha()` | 0..1, how far into the next fixed step: used by `PreviousTransform3D` / `interpolate_transform_3d` |

There is no timer type: count down in a component or resource as above.

## Rules

- The delta of one frame is at most 0.25 s, so after a stall the game slows down instead of jumping.
- At most 8 fixed steps run per frame; the rest is dropped.
- The first frame has delta 0 and no fixed step.
- `elapsed` is game time: it stands still while the engine is paused.
- Set the step with `EngineConfig { fixed_dt, .. }` (default 1/60).
- Cap the frame rate with `EngineConfig::max_fps` or `ctx.commands.set_frame_rate(fps)` (`0` removes the cap).
- Do not use `std::time::Instant` or `SystemTime` for game logic: they ignore pause and captures, and do not work in the browser. For real time use `efeengine_platform::time`.

Full signatures: [time](../../reference/rust/core/time.md). Neighbours: [systems](systems.md), [input](input.md).
