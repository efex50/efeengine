# Scenes, prefabs, snapshots

A scene is a RON file of entities and their components. Loading one spawns them; loading the next removes them. A prefab is a group of entities a scene places many times. A snapshot is an in-memory copy to restore.

```rust
use efeengine_core::ecs::Scene;
use efeengine_core::prelude::*;

const LEVEL: &str = r#"Scene(
    format: 1,
    name: "level_1",
    systems: ["spin"],
    entities: [
        (name: Some("rock"), components: {
            "Transform": { "position": [10.0, 0.0], "rotation": 0.0, "scale": [1.0, 1.0] },
        }),
    ],
)"#;

fn spin(ctx: &mut Ctx<'_>) {
    let dt = ctx.time.delta();
    for t in ctx.world.query::<&mut Transform>().iter() {
        t.rotation += dt;
    }
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_system(Stage::Update, spin).name("spin").enabled(false);
    let spawned = engine.load_scene_str(LEVEL).expect("valid scene");
    assert_eq!(engine.current_scene(), Some("level_1"));
    assert_eq!(engine.world().get::<&Name>(spawned[0]).unwrap().0, "rock");
    assert_eq!(engine.is_system_enabled("spin"), Some(true));

    engine.load_scene(&Scene::from_ron(r#"Scene(format: 1, name: "menu")"#).unwrap()).unwrap();
    assert!(!engine.world().contains(spawned[0]));
    assert_eq!(engine.is_system_enabled("spin"), Some(false));
}
```

## Calls

| Call | Does |
|---|---|
| `engine.load_scene_str(text)`, `load_scene_file(path)`, `load_scene(&scene)` | switch scene, returns the entities |
| `ctx.commands.load_scene(scene)` | the same from a system, at the end of the stage; an error is only logged |
| `engine.unload_scene()`, `ctx.commands.unload_scene()` | remove the scene |
| `engine.current_scene()` | its name |
| `engine.validate_scene(&scene)` | check without loading |
| `engine.capture_scene(name)`, `save_scene(path)` | the scene-owned entities |
| `engine.capture_world_scene(name)`, `save_world_scene(path)` | every entity with a registered component |
| `engine.spawn_scene_owned()` | an entity that leaves with the scene |
| `engine.set_global_system(name)` | scene switches leave it alone |

Events `SceneLoaded` and `SceneUnloaded` (in `efeengine_core::ecs`) are readable the next frame.

## Rules

- Components are named by their registry name. Your own must be `#[script_component]` and registered before loading ([world](world.md)).
- A field you leave out of a scene file is **zero**, not the `Default`: a `Transform` without `scale` is invisible. An unknown field or component is an error and nothing is loaded.
- A switch despawns only entities the old scene spawned. What your code spawned stays.
- `systems` lists system names or `plugin:<name>`. A switch disables what the old scene listed and the new one does not, and enables the new list. Systems no scene lists are never touched. `requires` lists plugins or mods that must be present.
- Entity references survive only when entries have an `id` (`capture_world_scene` and snapshots write ids; `capture_scene` does not).
- Files do not exist in the browser: use `include_str!` with `load_scene_str`, or the [storage plugin](../online/storage.md).

## Prefabs

```rust
use efeengine_core::ecs::Scene;
use efeengine_core::engine::prefab::Prefab;
use efeengine_core::prelude::*;

const CRATE: &str = r#"Prefab(format: 1, name: "Crate", entities: [
    (id: Some(1), components: {
        "Transform": { "position": [0.0, 0.0], "rotation": 0.0, "scale": [1.0, 1.0] },
    }),
])"#;

const LEVEL: &str = r#"Scene(format: 1, name: "yard", entities: [
    (prefab: Some("Crate"), overrides: { "Transform": { "position": [3.0, 4.0] } }),
])"#;

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.register_prefab(Prefab::from_ron(CRATE).unwrap()).unwrap();
    let spawned = engine.load_scene(&Scene::from_ron(LEVEL).unwrap()).unwrap();
    let t = *engine.world().get::<&Transform>(spawned[0]).unwrap();
    assert_eq!((t.position, t.scale), (vec2(3.0, 4.0), Vec2::ONE));
}
```

A file is `<dir>/Crate.ron`. The first entity is the root; a child has `"Parent": { "entity": 1 }` with the parent's local id. A scene places it with a `prefab:` entry; `overrides` changes fields of the root (`#<id>:Component` for another entity).

| Call | Does |
|---|---|
| `engine.set_prefab_dir(dir)` | where prefab files are |
| `engine.register_prefab(prefab)` | in memory, without files |
| `engine.place_prefab("Crate")` | spawn one copy, root first |
| `engine.prefab_names()`, `load_prefab(name)`, `save_prefab(&p)` | |

## Snapshots

`let snap = engine.snapshot();` then `engine.restore(&snap)?` puts entities, scene and system flags back.

- Restored entities have **new** `Entity` ids. Handles you stored in Rust resources are stale; `Entity` fields inside registered components are remapped.
- Only registered components are kept; other Rust components are lost.
- Resources come back only after `engine.register_snapshot_resource::<T>()` (`T: Clone`).

Full signatures: [scene](../../reference/rust/core/scene.md), [scene format](../../reference/rust/core/scene_format.md), [prefab](../../reference/rust/core/prefab.md), [scene files](../../reference/rust/core/scene_files.md). More: [scenes guide](../../../SCENES.md).
