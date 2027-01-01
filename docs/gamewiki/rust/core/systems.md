# Systems

A system is a function the engine runs in a stage, every frame. `add_system` gives it exclusive access (`Ctx`); `add_par_system` gives it declared access (`ParCtx`) so that it can run beside others.

```rust
use efeengine_core::prelude::*;

struct Bullet;
struct Paused(bool);

fn shoot(ctx: &mut Ctx<'_>) {
    ctx.spawn((Bullet, Transform::default()));
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.insert_resource(Paused(false));
    engine
        .add_system(Stage::Update, shoot)
        .run_if(|cx| cx.res::<Paused>().is_some_and(|p| !p.0))
        .name("shoot");
    engine.run_frames(3, 1.0 / 60.0);
    engine.set_system_enabled("shoot", false).unwrap();
    engine.run_frames(3, 1.0 / 60.0);
    assert_eq!(engine.world().query::<&Bullet>().iter().count(), 3);
}
```

## Stages

| Stage | Runs |
|---|---|
| `Startup` | once, in the first frame |
| `PreUpdate` | every frame, first |
| `FixedUpdate` | 0 or more times per frame, step `fixed_dt`: physics |
| `Update` | every frame: game logic |
| `PostUpdate` | after logic; transforms are propagated here |
| `RenderExtract` | builds what is drawn |
| `Shutdown` | once, when the game quits |

## Order

Within a stage systems run by `(order, registration order)`. Set it with `.order(n)`. Constants in `order`: `INPUT` -1000, `EARLY` -500, `SCRIPTS` -100, `USER` 0 (default), `PHYSICS` 500, `TRANSFORM` 900, `LATE` 1000. 

The engine's own `velocity` system moves each `Transform` by its `Velocity` in `FixedUpdate` at `order::PHYSICS - 1`: logic in `FixedUpdate` with the default order runs before the move, logic in `Update` after all of the frame's steps.

A camera follow that reads `GlobalTransform` goes in `PostUpdate` with `order::LATE`.

## The entry returned by `add_system`

| Method | Does |
|---|---|
| `.order(i32)` | position in the stage |
| `.name("x")` | name for enable, remove and scene lists (default: the function's full type path) |
| `.run_if(\|cx\| bool)` | condition, checked each run with read-only `RunCtx` |
| `.enabled(false)` | add it switched off |

Later: `engine.set_system_enabled(name, on)`, `engine.remove_system(name)`, or from a system `ctx.schedule()`. Several systems with the same name are all affected.

## `Ctx`

| Member | What |
|---|---|
| `ctx.world` | the world: query and change components |
| `ctx.resources` | [resources](resources.md) |
| `ctx.time`, `ctx.input`, `ctx.gamepads` | [time](time.md), [input](input.md) |
| `ctx.window`, `ctx.windows` | [windows](windows.md) |
| `ctx.query::<Q>()` | query with change ticks |
| `ctx.spawn(bundle)` | returns the `Entity` at once; alive when the stage ends |
| `ctx.commands.despawn(e)`, `.insert(e, c)`, `.remove::<T>(e)` | queued |
| `ctx.commands.quit()`, `.load_scene(s)`, `.set_title(t)` | engine requests, done after the system returns. `quit` ends the game: `Shutdown` runs, `engine.is_running()` becomes `false` |
| `ctx.send(ev)`, `ctx.events::<T>()` | events |

Commands apply when the stage ends (each fixed step too). A later system of the same stage does not see a spawned entity yet. A command on a dead entity is ignored.

## Parallel systems

```rust,no_run
use efeengine_core::prelude::*;

struct Gravity(f32);

fn fall(ctx: &ParCtx<'_>) {
    let pull = ctx.res::<Gravity>().0 * ctx.time.delta();
    ctx.par_for_each::<&mut Velocity, _>(256, |v| v.linear.y -= pull);
}

fn main() {
    let mut engine = Engine::new("fall").expect("engine");
    engine.insert_resource(Gravity(500.0));
    engine.add_par_system(Stage::FixedUpdate, Access::new().res::<Gravity>().write::<Velocity>(), fall).name("fall");
    engine.game_loop();
}
```

- Declare everything: `read::<C>()`, `write::<C>()` for components, `res::<R>()`, `res_mut::<R>()` for resources. An undeclared resource panics; an undeclared component panics in debug builds.
- Systems whose access does not conflict may run together. The result is the same for every thread count.
- `ParCtx` has `query`, `query_one`, `get`, `par_for_each`, `res`, `res_mut`, `try_res`, `commands()`, `send`, `events`. Its `commands().spawn` returns no entity.
- The closure of `par_for_each` must touch only its query items.

## Plugins

Group a feature as a `Plugin`: its `build(&self, engine)` registers components, resources and systems.

```rust,no_run
use efeengine_core::prelude::*;

struct Score(u32);
struct ScorePlugin;

impl Plugin for ScorePlugin {
    fn build(&self, engine: &mut Engine) {
        engine.insert_resource(Score(0));
        engine.add_system(Stage::Update, |ctx: &mut Ctx<'_>| {
            let _score = ctx.resources.get::<Score>();
        });
    }
}

fn main() {
    let mut engine = Engine::new("score").expect("engine");
    engine.add_plugin(ScorePlugin).expect("added once");
    engine.game_loop();
}
```

Override `name()` and `dependencies()` when other plugins rely on it.

Full signatures: [schedule](../../reference/rust/core/schedule.md), [parallel](../../reference/rust/core/parallel.md), [commands](../../reference/rust/core/commands.md), [order](../../reference/rust/core/order.md), [plugin](../../reference/rust/core/plugin.md). More: [systems guide](../../../SYSTEMS.md), [threading guide](../../../THREADING.md).
