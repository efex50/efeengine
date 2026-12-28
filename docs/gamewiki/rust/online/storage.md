# Saves and storage

`efeengine-storage` keeps the player's data: named save slots, saved copies of scenes and prefabs, and imported mods, natively and in the browser.

```rust
use efeengine_core::prelude::*;
use efeengine_platform::fs::{Backend, Capabilities, MemoryAssets, MemoryStorage, Mounts, Persistence};
use efeengine_storage::{Saves, StoragePlugin};
use std::sync::Arc;

fn main() {
    // A game writes `engine.add_plugin(efeengine_storage::plugin!()?)?`.
    // These in-memory stores are for tests and tools.
    let mounts = Mounts {
        assets: Arc::new(MemoryAssets::default()),
        user: Arc::new(MemoryStorage::new()),
        cache: Arc::new(MemoryStorage::new()),
        capabilities: Capabilities {
            backend: Backend::Native,
            persistence: Persistence::NativeDisk,
            offline_bundle: true,
            eviction_protected: true,
        },
    };
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    engine.add_plugin(StoragePlugin::with_mounts(mounts)).unwrap();
    engine.run_frames(2, 1.0 / 60.0); // loading finishes

    let saves = engine.resources().get::<Saves>().unwrap().clone();
    saves.set_ron("slot1", &42u32).unwrap();
    assert_eq!(saves.get_ron::<u32>("slot1").unwrap(), None); // only queued
    engine.run_frames(2, 1.0 / 60.0);
    assert_eq!(saves.get_ron::<u32>("slot1").unwrap(), Some(42));
}
```

## Setup

| Call | Use |
|---|---|
| `efeengine_storage::plugin!()?` | game id = the calling crate's name |
| `StoragePlugin::new(id)?` | another id (one path segment); on the web also write `efeengine_storage::web_game_id!("id");` once |
| `StoragePlugin::with_root(id, dir)?` | native: where the bundled files are (default: current directory) |
| `StoragePlugin::with_mounts(mounts)` | tests, tools |

The game id names the player's data directory. Add the plugin early: before `load_scene_file`, `add_mods`, and before scripts you want cached on the web.

## Save slots: resource `Saves`

`get(name)` / `get_ron::<T>(name)` (`Ok(None)` if empty), `set(name, bytes)` / `set_ron(name, &value)`, `delete(name)`, `names()`. A slot name has no `/`. `Saves` is cheap to clone.

## Scenes and prefabs

`engine.load_scene_file(path)` and prefab loading return, in this order: an explicit registration (`Storage::register_scene`, `Engine::register_prefab`), the player's saved copy, the bundled file.

| Function (in `efeengine_storage`) | Saves |
|---|---|
| `save_scene(&mut engine, path)` | the scene-owned entities ([scenes](../core/scenes.md)) |
| `save_scene_data(&mut engine, path, &scene)` | a `Scene` value |
| `save_prefab(&mut engine, &prefab)` | `<prefab dir>/<name>.ron` |
| `delete_overlay(&mut engine, path)` | removes the player's copy; the bundled file shows again |

`path` must be below the content root. `Engine::save_scene` and `save_prefab` write the bundled files directly (developer tools only; they fail in the browser).

## Knowing when it is done

- Every write is queued. Reads return the old value until the store acknowledged it; a failed write changes nothing.
- Events `StorageEvent` (`ctx.events::<StorageEvent>()`): `Ready`, `Saving(Target)`, `Saved(Target)`, `Deleted(Target)`, `Failed { target, kind, reason }`, `LoadFailed { .. }`, `MemoryOnly`. `Target` is `File(key)`, `Slot(name)` or `Mod(file)`.
- Resource `StorageStatus`: `is_ready()`, `pending()`, `state(&target)`, `quota_exceeded()`, `memory_only()`, `load_errors()`.
- Before quitting, wait until `pending() == 0`.
- If `memory_only()` is true, nothing persists: warn the player.

## Loading at startup

Saved files are read once, asynchronously. Before that, `Saves` returns `ErrorKind::NotReady` and content loads fail with `NotReady`. `plugin!`, `new` and `with_root` wait for it natively (at most 10 s). On the web the generated page loads them before the game starts. With `with_mounts` or your own web page, wait for `StorageEvent::Ready`.

In the browser, bundled scenes and prefabs must be under `scenes/` or `prefabs/`: other files read as `NotReady`.

A damaged saved file is reported (`LoadFailed`) and the bundled one is used.

## Player-imported mods

```rust,no_run
use efeengine_core::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut engine = Engine::new("game")?;
    engine.add_plugin(efeengine_storage::plugin!()?)?;
    let mods = efeengine_storage::add_mods(&mut engine)?; // before load_mods
    engine.load_mods();
    for info in mods.list()? {
        global_info(&format!("{} enabled={}", info.id, info.enabled));
    }
    engine.game_loop();
    Ok(())
}
```

- `add_mods` registers the bundled `mods/*.efmod` plus the imported ones as a mod source and returns the `Mods` resource: `list()`, `set_enabled(id, bool)`, `remove(id)`, `is_user_mod(id)`. `set_enabled` and `remove` return a `Request<()>`.
- `import_mod(&mut engine, bytes, name)` checks a package like a load (policy included) and stores it; `import_mod_file(&mut engine, path)` is native. The result is `Import { id, version, stored }`.
- A bundled mod cannot be replaced or removed by an import, only disabled. Imported mods never get `jit`.
- With `ModsConfig::auto_reload` (default, `add_mods_with`) a change queues `reload_mods`. Set the [mod policy](../scripting/mods.md) yourself.
- On the web the generated page offers the upload; it calls these for you.

Full signatures: [plugin and resources](../../reference/rust/storage/root.md), [saves](../../reference/rust/storage/saves.md), [save](../../reference/rust/storage/save.md), [status](../../reference/rust/storage/status.md), [mods](../../reference/rust/storage/mods.md), [mods source](../../reference/rust/storage/mods_source.md).
