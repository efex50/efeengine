# Mods

A mod is a folder:

```text
my_mod/
  mod.toml
  src/main.buke     one file, no imports between files
  assets/           optional
```

```toml
[mod]
id = "my_mod"
version = "1.0.0"
name = "My Mod"
description = "What it does."
game = "coin_dash_buke"

[dependencies]
dash_core = "^1"

[permissions]
namespaces = ["engine.world", "engine.events", "engine.random"]

[build]
entry = "src/main.buke"
```

List every `engine.*` and game namespace you call under `namespaces`. The game decides whether to grant it. Custom shaders also request flags under `[permissions.shader]` (`vertex`, `fragment`, `compute`, `loops`, `textures` — all `false` by default; see [[shaders]]).

A mod can do everything a script can ([[game-scripts]]), and it can declare things for others:

```buke mod
from engine import world, events, Transform

@component
class Health:
    """How much an entity can take."""
    value: i32
    max: i32

@event
class Died:
    """An entity ran out of health."""
    who: Entity

var deaths: int = 0

@provide
func hurt(e: Entity, amount: int) -> bool:
    """Takes health away. True if the entity died."""
    var h := world.get(e, Health)
    if h == null:
        return false
    h.value -= amount
    world.set(e, h)
    if h.value > 0:
        return false
    events.send(Died(who = e))
    world.despawn(e)
    return true

func frame(dt: float):
    for ev in events.read(Died):
        deaths += 1
```

| Decorator | Declares | Rules |
|---|---|---|
| `@component` | data on an entity | fields without `var`, with exact types: `i32`, `u32`, `i64`, `f32`, `f64`, `bool`, `Entity`, `Vec2`, ... |
| `@event` | a message | the same; an event may have no fields (`pass`) |
| `@provide` | a function for other mods | needs types; no `await`, no `spawn_task` |

`@provide` takes and returns numbers, `bool`, `Entity`, `str`, `bytes`, vectors and engine structs. Lists, dicts and your classes cannot cross between mods.

Another mod uses them by the mod's id, after listing it in `[dependencies]`:

```buke mod
from dash_core import Coin, RoundStarted, pickup
from engine import world, events

func frame(dt: float):
    for ev in events.read(RoundStarted):
        print(f"round {ev.number}")
        for c in world.query(Coin):
            pickup(c)
```

Two complete mods: `examples/coin_dash_buke/mods/`. Packing: [[workflow]].
