# World, entities, components

The world holds entities; an entity is a set of components; a component is any `Send + Sync + 'static` Rust value. It is `hecs` (a fork), re-exported as `efeengine_core::hecs`.

```rust
use efeengine_core::prelude::*;

struct Enemy;
struct Health(i32);

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    let world = engine.world_mut();
    let ship = world.spawn((Enemy, Health(10), Transform::from_position(vec2(100.0, 0.0))));
    let gun = world.spawn((Transform::from_position(vec2(0.0, 8.0)), Parent::new(ship)));

    for (_entity, health, _) in world.query::<(Entity, &mut Health, &Enemy)>().iter() {
        health.0 -= 3;
    }
    assert_eq!(world.get::<&Health>(ship).unwrap().0, 7);

    engine.run_frames(1, 1.0 / 60.0);
    let global = *engine.world().get::<&GlobalTransform>(gun).unwrap();
    assert_eq!(global.position(), vec2(100.0, 8.0));

    // Despawning a parent does not despawn the children: they become roots.
    engine.world_mut().despawn(ship).unwrap();
    engine.run_frames(1, 1.0 / 60.0);
    assert!(engine.world().contains(gun));
    assert_eq!(engine.world().get::<&GlobalTransform>(gun).unwrap().position(), vec2(0.0, 8.0));
}
```

## Calls

| Call | Does |
|---|---|
| `world.spawn((a, b))` | new entity, returns `Entity` |
| `world.despawn(e)` | `Err` if it is already gone |
| `world.get::<&T>(e)`, `get::<&mut T>(e)` | one component, `Err` if missing |
| `world.insert_one(e, c)`, `remove_one::<T>(e)` | add, replace or remove |
| `world.query::<(Entity, &A, &mut B)>().iter()` | every entity with A and B |
| `.with::<&T>()`, `.without::<&T>()` | filter the query |
| `Option<&T>` in a query | component that may be missing |
| `world.query_one::<&T>(e).get()` | a query on one entity |

`Changed<T>` and `Added<T>` filter rows only as an item of the query, as in `world.query::<(Entity, &A, Changed<A>)>()`. `.with::<Changed<A>>()` tests only that the component exists and returns unchanged rows too.

The items of a query hold `Entity` only when you ask for it. In a system use `ctx.world` for the same calls, and `ctx.spawn` / `ctx.commands` for structural changes (see [systems](systems.md)).

## Built-in components

| Component | Fields, meaning |
|---|---|
| `Transform` | `position`, `rotation` (radians), `scale`; relative to the parent |
| `GlobalTransform` | computed, read-only: `position()`, `rotation()`, `affine()` |
| `Velocity` | `linear`, `angular` per second; applied to `Transform` in `FixedUpdate` |
| `Transform3D`, `GlobalTransform3D` | the 3D pair |
| `PreviousTransform3D` | opt-in `FixedUpdate` render interpolation for `Transform3D` (blends into `GlobalTransform3D` via `interpolate_transform_3d` and `Time::alpha`; call `.teleport()` or set `snap_distance` to snap) |
| `Parent` | `Parent::new(entity)`; `entity()` |
| `Children` | computed: `entities()`, `iter()`, `len()` |
| `Name` | `Name::new("boss")`; saved in scenes |
| `EditorId` | stable id `id: u64`, kept by scenes |
| `Camera`, `Sprite`, `Visibility`, `TextureHandle`, `MeshHandle` | rendering (feature `client`), see [sprites](../render/sprites.md) |

`Transform` vs `GlobalTransform`: write `Transform`. `GlobalTransform` and `Children` are rebuilt in `PostUpdate`, so they are missing on a new entity and one frame old in `Update`. A `Parent` cycle is broken and logged once.

## Your own component

A plain struct needs nothing. Use `#[script_component]` when scripts, mods, scene files or snapshots must see it.

```rust
use efeengine_core::prelude::*;

#[script_component]
#[derive(Debug, Default)]
struct Health {
    hp: i32,
    alive: ScriptBool,
    _pad: [u8; 3],
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.register::<Health>().expect("register in setup");
    engine.world_mut().spawn((Health { hp: 3, alive: true.into(), _pad: [0; 3] },));
}
```

- The macro adds `repr(C)`, `Clone`, `Copy` and `ScriptType`. Fields are numbers, `Vec2`-style vectors, arrays, `ScriptBool` (not `bool`); there must be no padding bytes. An entity reference is a `u64` marked `#[script(entity)]`.
- Call `engine.register::<T>()` in setup or `Plugin::build`. It fails after the game loop starts. Without it scenes and scripts do not know the type.
- Options: `#[script_component(name = "Hp", tracked, readonly)]`.

## Change filters

`Changed<T>` and `Added<T>` work only for tracked components (`Transform`, `GlobalTransform`, `tracked` ones, or `engine.track_changes::<T>()`). On any other component the filter matches everything. Query through `ctx.query` so that "changed" means since this system's last run.

Full signatures: [components](../../reference/rust/core/components.md), [types](../../reference/rust/core/types.md), [ecs reference](../../reference/rust/ecs/index.md). Neighbours: [systems](systems.md), [scenes](scenes.md).
