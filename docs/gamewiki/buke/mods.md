# Mods

A mod is a folder that the game loads with limited rights. Only mods can declare components,
events and functions for others. Language rules: [mods in the language guide](../../buke/mods.md).

```text
health/
  mod.toml
  src/main.buke          one file
  assets/items.txt       optional
```

```toml
[mod]
id = "health"
version = "1.0.0"
name = "Health"
# game = "my_game"                # optional: other games then refuse the mod

[permissions]
namespaces = ["engine.world", "engine.events", "engine.mods"]

[meta.health]
start = 100

[build]
entry = "src/main.buke"
```

```buke mod
from engine import world, events, mods

@component
class Health:
    """Hit points."""
    value: i32

@event
class Died:
    """Something ran out of hit points."""
    who: Entity

@provide
func give(e: Entity):
    """Gives an entity full health."""
    world.insert(e, Health(value = int(mods.meta_f64("health.start", 100.0))))

@provide
func hurt(e: Entity, amount: int) -> bool:
    """Takes health. True if the entity died."""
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

func init():
    var buffer := bytes(256)
    var n := mods.asset_len("items.txt")            # -1: no such asset
    if n >= 0:
        mods.asset_read("items.txt", buffer)        # copies as much as fits
```

Another mod lists `health = "^1"` under `[dependencies]` and imports by the mod id
(not compiled here: it needs the first mod's API):

```text
from engine import world, events
from health import Health, Died, give, hurt

var target: Entity

func init():
    target = world.spawn()
    give(target)                  # the component exists from the next frame

func frame(dt: float):
    if world.has(target, Health):
        hurt(target, 1)
    for d in events.read(Died):
        print("dead")
```

## System sides

Mark frame functions or `@script` classes with `@server_system`, `@client_system` or
`@hybrid_system` (one `dt: float` parameter and no return value on free functions; at most one side
decorator per declaration). Untagged `frame` and untagged `@script` entries default to `Hybrid`:

| System side | Server role | Client role | No role |
|---|---|---|---|
| `@server_system` | Run | Skip | Run |
| `@client_system` | Skip | Run | Run |
| `@hybrid_system` (or untagged `frame` / `@script`) | Run | Run | Run |

- `init` is always role-neutral and runs once per load/reload so globals stay initialized on every role.
- Side decorators schedule automatic execution only: they do **not** block another mod from calling
  a `@provide` function on a side where the provider's own systems are disabled, and they do not
  hide bytecode from a client.
- On a role switch, tasks spawned by an ineligible side are cancelled before resuming and
  `Script.state` resets for entity entries leaving or re-entering eligibility; shared globals survive
  until reload.
- Details and package format 2 rules: [System sides in MOD_LOADING](../../MOD_LOADING.md#system-sides-package-format-2)
  and [Büke mods syntax](../../buke/mods.md).

## Permissions

- A mod gets the overlap of what its manifest asks and what the game's policy grants. Importing
  something outside it **refuses the whole mod** at load. Without a policy the game grants nothing.
- Names: `engine.world`, `engine.events`, `engine.random`, ... one by one (or `engine` for all),
  `audio`, `ui`, `video`, `physics2d`, `physics3d`, `engine.particles2d`, `engine.text2d`, `engine.native`, `nav`, and the game's own, for example `game`.
- Reading an engine event needs both `engine.events` and its namespace (`audio`, `ui`, `physics2d`, `physics3d`, `nav`).
- Dependencies need no entry: listing them in `[dependencies]` is enough.
- Shader stages are asked in `[permissions.shader]` ([shader](shader.md)).
- Games can pick a permission level in one line with `PresetPolicy`:

| Preset | Engine & plugin namespaces | Shader permissions |
|---|---|---|
| `restricted` | `engine.log`, `engine.math`, `engine.time`, `engine.random`, `engine.mods`, plus game namespaces named by the host | none |
| `visual` | same as `restricted` | `shader.vertex`, `shader.fragment` |
| `trusted` | `restricted` + `engine.world`, `engine.input`, `engine.events`, `engine.script`, `audio`, `ui`, `video`, `physics2d`, `physics3d` | `vertex`, `fragment`, `compute`, `loops`, `textures` |

  `console`, `engine.native`, `engine.particles2d`, `engine.text2d` and `nav` are opt-in via `.with(...)` even in `trusted`. Unknown/future namespaces are never granted silently.
  Engine mods have no host file access (`engine.mods` reads only the mod's own package assets and
  `[meta]`; `std.fs` is only in the standalone `efescript` CLI). Full table and Rust API:
  [mods in Rust](../rust/scripting/mods.md#presets-and-permissions).

## Limits and calls

| Call | |
|---|---|
| `mods.asset_len(path)` | bytes in the mod's own `assets/`, -1 if missing |
| `mods.asset_read(path, buffer)` | full length, -1 if missing |
| `mods.meta_f64(key, default)` | number (or bool as 1/0) from `[meta]`, dotted key |

For a game script these return -1, -1 and the default. A mod declares at most 16 component types
of 256 bytes each, unless the game allows more. `@provide` cannot `await` or `spawn_task`, and
passes no lists, dicts or classes.

Two different things are called native: `[permissions] native = true` with a `[native]` table ships a native library, which the player must approve; the namespace `engine.native` only lets the mod load, unload and call that library by hand ([native mods](../../NATIVE_MODS.md)).

Packing: [workflow](../../buke/workflow.md). Keys of `mod.toml`: [package format](../../../crates/efevm/MOD_PACKAGE.md). Loading and policy in Rust: [mods](../rust/scripting/mods.md).
Full signatures: [engine.mods](../reference/buke/engine/engine.mods.md). Neighbours: [events](events.md).
