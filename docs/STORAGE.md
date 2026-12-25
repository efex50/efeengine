# Saved scenes, prefabs, slots and imported mods (`efeengine-storage`)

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

In the browser a bundled scene or prefab must be under `scenes/` or `prefabs/`: the page loads only
those before the game starts (`templates/web/boot.js`), and a file elsewhere reads as `NotReady`.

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

## Mods

```rust
engine.add_plugin(efeengine_storage::plugin!()?)?;
let mods = efeengine_storage::add_mods(&mut engine)?;    // before load_mods
engine.set_mod_policy(my_policy);                        // imported mods never run on the JIT
engine.load_mods();

efeengine_storage::import_mod(&mut engine, &bytes, "cool.efmod")?;   // native: import_mod_file
mods.list()?;                          // bundled and imported: id, version, enabled, problem
mods.set_enabled("cool", false)?;      // kept over restarts
mods.remove("cool")?;                  // imported ones only
```

`add_mods` registers one [`ModSource`](MOD_LOADING.md#mod-sources): the packages that ship with the
game (`mods/*.efmod` of the asset store, or the source given in `ModsConfig::bundled`, for example a
`DirSource` for hot reload) plus the imported ones (`mods/<id>.efmod` in the user store, native and
web alike). The disabled ids are in `mods/disabled.ron`.

**Import checks** happen before anything is stored: the size and package limits
(`ModsConfig::limits`, at most `ReadLimits::HARD`), the package reader, the game name, id clashes,
the game's `ModPolicy` and grant, the asset handlers' `check`, and dependency resolution against
the bundled and the enabled imported mods. An import that would stop a mod that loads now (an
incompatible new version of a library) is refused too. The error message says why. Linking errors
only show when the mod loads, in the load report.

The write is queued: `Import::stored` completes, and `StorageEvent::Saved(Target::Mod(..))` is sent,
once the store has it. The plugin then queues `reload_mods` (`ModsConfig::auto_reload`). The same
goes for removals and enable changes.

**Same id.** A mod that ships with the game wins: importing its id is refused, and an imported mod
that a later build of the game turned into a duplicate is not loaded (`list` says why). So an import
cannot take over the grant a policy gives a bundled id. Importing an imported id again replaces it
and enables it.

**Rights.** An imported mod is an ordinary mod: it goes through the game's policy, never as game
code. A policy that grants by manifest id also grants it to an imported mod with that id when the
game ships none, so grant unknown ids little (`coin_dash_mods`: log and clock). The JIT is the
exception that needs nothing from the game: the source lists imports as
[`ModItem::user_provided`](MOD_LOADING.md#mod-sources), and the engine clears `Grant::jit` for them,
on every load and reload, libraries imported for them included. A bundled library that an imported
mod depends on keeps its grant. A policy that wants to give imports less of other things asks
`Mods::is_user_mod`.

**In the browser** `templates/web/mods.js` feeds the same import: an "Add mod" button, drag and
drop onto the page, and, for the installed app, opening an `.efmod` file (`file_handlers` in the
manifest, added to builds that ship mods; `launchQueue`). It appears only for games that called
`add_mods`. The exports are `efeImportMod(name, bytes)`, `efeListMods()`, `efeRemoveMod(id)`,
`efeSetModEnabled(id, on)` and `efeModsEnabled()`.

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

Imported mods have their own test, `node examples/coin_dash_mods/tests/web/run.mjs`.

Headless Firefox has no WebGL on some Linux hosts; there run it as
`HEADED=1 xvfb-run -a node crates/storage/tests/web/run.mjs firefox`.
