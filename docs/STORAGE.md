# Saved scenes, prefabs and slots (`efeengine-storage`)

```rust
let mut engine = Engine::new("my game")?;
engine.add_plugin(efeengine_storage::plugin!()?)?;          // game id = crate name
engine.load_scene_file("scenes/level.ron")?;                // the player's copy, else the bundled one

efeengine_storage::save_scene(&mut engine, "scenes/level.ron")?;   // queued
let saves = engine.resources().get::<efeengine_storage::Saves>().unwrap().clone();
saves.set_ron("slot1", &progress)?;                          // queued
let progress: Option<Progress> = saves.get_ron("slot1")?;
```

## Game id

It names the player's data directory: one path segment. `plugin!()` uses the crate name, which is
also what the web page assumes. For another id, call `StoragePlugin::new("id")` and put
`efeengine_storage::web_game_id!("id");` once in the game crate.

## What a load returns

For `load_scene_file`, `find_prefab` / `load_prefab` and `prefab_names`, paths below the content root
resolve in this order:

1. explicit registrations (`Storage::register_scene`, `Engine::register_prefab`),
2. the player's saved copy (the overlay, `overlay/<path>` in the user store),
3. the bundled file.

Natively the content root is the current directory, or the argument of `StoragePlugin::with_root`.
Paths outside it are plain files. The prefab directory is `prefabs` unless the game set one.

## Saving

`save_scene`, `save_scene_data`, `save_prefab` and `delete_overlay` serialize at once and queue the
write. Loads and `Saves::get` return the new content only after the storage acknowledged it; a failed
write changes nothing. Follow it with the `StorageEvent` event (`Saving`, `Saved`, `Deleted`,
`Failed { kind, reason }`, `Ready`, `LoadFailed`, `MemoryOnly`) or the `StorageStatus` resource
(`pending`, `state(target)`, `quota_exceeded`, `load_errors`). `delete_overlay` shows the bundled
file again.

`Engine::save_scene`, `save_world_scene`, `save_prefab` and `remove_prefab` write trusted native
files synchronously (atomically replaced), as without the plugin. A saved copy in the overlay still
wins when the game loads that path. In the browser they return an error that names the functions
above.

## Loading the saved files

They are read once at startup, asynchronously. Until then loads of content files fail with an error
containing `NotReady` and `Saves` returns `ErrorKind::NotReady`. In practice:

- native: `StoragePlugin::new` / `with_root` wait for them,
- web: `main.js` calls `efeStorageLoad` before `__engine_start`,
- `StoragePlugin::with_mounts` (tools, tests) and custom web pages: wait for `StorageEvent::Ready`.

A damaged or unreadable saved file is reported (`LoadFailed`, `StorageStatus::load_errors`, the log)
and the bundled one is used. The damaged file is left in place until something overwrites it.

## Persistence

`StorageStatus::memory_only()` (and the `MemoryOnly` event) means nothing persistent is available:
show the player a warning. Browsers may evict data of sites that did not ask for persistence, so
the plugin asks once, after the first successful save (not at page load; Firefox shows a prompt).

The `efeengine_platform::fs::StorageInfo` resource holds the storage kind, whether it is protected
from eviction and the usage / quota estimate (in the browser: of the whole origin), refreshed after
saves and deletes. The debug menu's "Edits" tab shows it (the debug menu does not open on the web
yet).

## Script cache (web)

In the browser compiled `.efa` programs are kept in the cache store (`Mounts::cache`, apart from
the saves). `efeStorageLoad` reads them before the game starts, `StoragePlugin` hands them to the
engine's `ScriptCache`, and new programs are written back in the background. Every hit is verified
as on disk; anything wrong with an entry is a miss. `CacheConfig::max_disk_bytes` bounds the total
(oldest first), `CacheDir::Off` disables it and `ScriptCache::clear_disk` removes only cache
entries. Scripts loaded before `add_plugin` and pages that skip `efeStorageLoad` compile as before.

## Web boot

`templates/web/main.js` boots the platform stores for builds that contain this crate: it calls
`efePlatformBoot` with the files `boot.js` downloaded, then `efeStorageLoad`. The installed (PWA)
backend is used when the service worker holds a complete copy of the page's build
(docs/PLATFORM.md). Saves live in the same place with and without the service worker and survive
updates.

## Testing

`cargo test -p efeengine-storage`, and in Chromium and Firefox:

```sh
(cd xtask/pwa-e2e && npm ci) && node crates/storage/tests/web/run.mjs
```

Headless Firefox has no WebGL on some Linux hosts; there run it as
`HEADED=1 xvfb-run -a node crates/storage/tests/web/run.mjs firefox`.
