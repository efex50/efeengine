# Core: `efeengine-core`

| You want to | Read |
|---|---|
| spawn entities, query components, parent them | [world.md](world.md) |
| run code every frame, order it, run it in parallel | [systems.md](systems.md) |
| keep global state, send events | [resources.md](resources.md) |
| read keys, mouse, touch, gamepads | [input.md](input.md) |
| delta time, fixed steps, timers | [time.md](time.md) |
| load levels, prefabs, save and restore | [scenes.md](scenes.md) |
| title, cursor, fullscreen, more windows, clipboard | [windows.md](windows.md) |
| background jobs, logging | [threads.md](threads.md) |

## Facts for all of them

- `Engine` is used in setup and in tests. Inside a system you get `Ctx` (exclusive) or `ParCtx` (parallel) instead.
- Changes of structure (spawn, despawn, insert, remove) made from a system are queued and applied when its stage ends.
- A frame is: events swap, input, `Startup` (first frame), `PreUpdate`, `FixedUpdate` (0 to 8 times), `Update`, `PostUpdate`, `RenderExtract`, draw.
- A paused engine (`Message::Stop`) still reads window events but runs no stage.

Back to [the Rust hub](../index.md). Full signatures: [core reference](../../reference/rust/core/index.md).
