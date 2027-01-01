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

List every `engine.*` and game namespace you call under `namespaces`. `print` and component types imported from `engine` need no entry, only calls do. The game decides whether to grant it (never more than you request). Games commonly choose a `PresetPolicy` level (`restricted`, `visual`, or `trusted`):

| Preset | Engine & plugin namespaces | Shader permissions |
|---|---|---|
| `restricted` | `engine.log`, `engine.math`, `engine.time`, `engine.random`, `engine.mods`, plus game namespaces named by the host | none |
| `visual` | same as `restricted` | `vertex`, `fragment` |
| `trusted` | `restricted` + `engine.world`, `engine.input`, `engine.events`, `engine.script`, `audio`, `ui`, `video`, `physics2d`, `physics3d` | `vertex`, `fragment`, `compute`, `loops`, `textures` |

Custom shaders request their flags under `[permissions.shader]` (all `false` by default; see [[shaders]]). `console`, `engine.native`, `engine.particles2d`, `engine.text2d` and `nav` are opt-in even in `trusted`, and unknown/future namespaces are never granted silently. Engine mods have no host file access (`engine.mods` reads only the mod's own package assets and `[meta]`; `std.fs` is only in the standalone `efescript` CLI). Full table: `docs/gamewiki/rust/scripting/mods.md`.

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
| `@component` | data on an entity | fields without `var`, only of these types: `i32`, `u32`, `i64`, `f32`, `f64`, `int`, `float`, `bool`, `Entity`, `Vec2`, `Vec3`, `Vec4` (no `str`, lists or classes) |
| `@event` | a message | the same; an event may have no fields (`pass`) |
| `@provide` | a function for other mods | needs types; no `await`, no `spawn_task` |
| `@server_system`, `@client_system`, `@hybrid_system` | the side of a frame function or `@script` class | one `dt: float` (or `Any`) parameter and no return value on free functions; at most one per declaration; no arguments; no `await`. Folder builds and `efescript pack` emit them into format version 2 packages (a `system` array of tables in `mod.toml` for the same export is an error naming both files, even if it matches). The engine runs each system only where its side runs ([side model](../MULTIPLAYER.md#the-side-model)) |

`@provide` takes and returns numbers, `bool`, `Entity`, `str`, `bytes`, vectors and engine structs. Lists, dicts and your classes cannot cross between mods.

A native mod with a portable EFVM fallback uses the same imports with no platform checks or `cfg` branches. If an optional native mod has no library for the current platform and no fallback, calling one of its imports traps with a readable message saying the provider is unavailable.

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

Two complete mods: `examples/coin_dash_buke/mods/`. Packing: [[workflow]]. Every key of `mod.toml`: [package format](../../crates/efevm/MOD_PACKAGE.md), section on `mod.toml`; an unknown key is an error.
