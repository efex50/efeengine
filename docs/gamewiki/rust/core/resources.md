# Resources and events

A resource is one global value per type: score, settings, asset handles. An event is a message between systems that lives for one frame.

```rust
use efeengine_core::prelude::*;

#[derive(Default)]
struct Score(u32);
struct CoinTaken(u32);

fn collect(ctx: &mut Ctx<'_>) {
    if ctx.time.frame() == 0 {
        ctx.send(CoinTaken(5));
    }
}

fn count(ctx: &mut Ctx<'_>) {
    let gained: u32 = ctx.events::<CoinTaken>().iter().map(|e| e.0).sum();
    ctx.resources.get_or_insert_with(Score::default).0 += gained;
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_system(Stage::Update, collect);
    engine.add_system(Stage::Update, count);
    engine.run_frames(1, 1.0 / 60.0);
    // sent this frame, so not readable yet
    assert_eq!(engine.resources().get::<Score>().unwrap().0, 0);
    engine.run_frames(3, 1.0 / 60.0);
    assert_eq!(engine.resources().get::<Score>().unwrap().0, 5);
}
```

## Resources

| Call | Returns |
|---|---|
| `engine.insert_resource(v)` | replaces an older value of the type |
| `engine.resources().get::<T>()` | `Option<Res<T>>` |
| `ctx.resources.get::<T>()` | `Option<Res<T>>`, shared |
| `ctx.resources.get_mut::<T>()` | `Option<&mut T>` |
| `ctx.resources.get_or_insert_with(f)` | `&mut T` |
| `ctx.resources.insert(v)`, `remove::<T>()`, `contains::<T>()` | |
| `ctx.res_changed::<T>()` | inserted or written since this system last ran |

- `get_mut` borrows all of `ctx.resources`, so you cannot hold two at once. Copy what you need out of the first, or `remove` it and `insert` it back. In a parallel system `res_mut` borrows each on its own.
- `get_mut` counts as a change even if you write nothing.
- While a `get_mut` reference lives you can still use `ctx.world`, but not the `ctx` methods that borrow the whole context (`ctx.send`, `ctx.spawn`).
- The engine inserts its own: `Textures`, `RenderFrame`, `DebugDraw2D` (feature `client`).

## Events

| Call | Does |
|---|---|
| `ctx.send(ev)` | readable during the next frame, by every system |
| `ctx.events::<T>()` | `&Events<T>`: `iter()`, `len()`, `is_empty()` |
| `ctx.send_now(ev)` | readable at once by later systems of this frame |
| `engine.add_event::<T>()` | optional; sending registers the type |

- An event is readable for exactly one frame. A system that does not run that frame (disabled, `run_if`, or `FixedUpdate` in a frame with no fixed step) misses it. Keep such things in a resource.
- While the game is paused events are dropped.
- Reading does not consume: each reader sees all of them.
- Engine events: `Message` (`efeengine_core::engine::messages`), `SceneLoaded`, `SceneUnloaded` (`efeengine_core::ecs`).

Full signatures: [resources](../../reference/rust/core/resources.md), [events](../../reference/rust/core/events.md), [messages](../../reference/rust/core/messages.md). Neighbours: [systems](systems.md), [time](time.md).
