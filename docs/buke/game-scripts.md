# Game scripts

A game script is one `.buke` file that the game loads. Functions with these names are called by the engine:

| Function | When |
|---|---|
| `init()` | once, when the script is loaded |
| `frame(dt: float)` | every frame; `dt` is the time since the last one in seconds |
| methods of a `@script` class | every frame, for each entity it is attached to |

```buke script
from engine import world, script, input, Transform, Sprite

const SPEED := 160.0

@script
class Player:
    var jumps: int = 0          # kept between frames, one per entity

    func ready(e: Entity):
        print("player is here")

    func update(e: Entity, dt: float):
        var t := world.get(e, Transform)
        if t == null:
            return
        if input.key_down("D"):
            t.position.x += SPEED * dt
        if input.key_down("A"):
            t.position.x -= SPEED * dt
        if input.key_pressed("Space"):
            self.jumps += 1
        world.set(e, t)         # without this nothing moves

func init():
    var p := world.spawn()
    world.insert(p, Transform(position = Vec2(0.0, 0.0), scale = Vec2(1.0, 1.0)))
    world.insert(p, Sprite(color = Vec4(0.3, 0.8, 1.0, 1.0), size = Vec2(16.0, 16.0)))
    script.attach(p, "Player")
```

- `script.attach(entity, "ClassName")` takes the class name as text.
- `ready` and `update` are both optional. You never create a `@script` object yourself.
- Fields you leave out of a component are zero. That is why `scale` must be given: a scale of `0` is invisible.
- In `update` and `frame` you cannot `await`: [[tasks]].

## System sides

The compiler accepts `@server_system`, `@client_system` and `@hybrid_system` on free functions (one `dt: float` or `Any` parameter, no return value, same `await`/`spawn_task` rules as `frame`) and on `@script` classes (either order with `@script`). A side decorator on `frame` is allowed. Untagged `frame` and untagged `@script` entries default to `Hybrid` (they run on `Server`, `Client`, and when no role is set). `init` is always role-neutral. The engine runs each of them only where its side runs ([side model](../MULTIPLAYER.md#the-side-model)), in a game script as in a mod.

The engine functions are in [[engine-api]]. A complete game: `examples/coin_dash_buke/scripts/main.buke`. To declare your own components and events you need a mod: [[mods]].
