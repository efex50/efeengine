# efeengine-storage

A plugin and resources that connect the platform stores to the engine's scene and prefab files
and mod sources.
User guide: `docs/STORAGE.md`.

```text
src/
  status.rs   StorageEvent, StorageStatus
  state.rs    the acknowledged copy of saved files and slots, queued writes, startup load,
              resolution order
  files.rs    SceneFiles over it
  saves.rs    Saves (named slots)
  save.rs     save_scene / save_prefab / delete_overlay
  web.rs      (wasm) efeStorageLoad
  mods.rs     import_mod, Mods (list, remove, enable, restrict)
  mods_web.rs (wasm) efeImportMod, efeListMods, efeRemoveMod, efeSetModEnabled
  mods_source.rs  add_mods: the ModSource over bundled and imported packages
  lib.rs      StoragePlugin, Storage, plugin! / web_game_id!
examples/save_game.rs   the game of the browser test
tests/storage.rs        headless native tests
tests/mods.rs           import, refusals, same id, disable, restart, removal
tests/web/run.mjs       Playwright: reload, offline, update
```

`status` <- `state` <- `files`, `saves`, `save`, `web`, `mods` <- `mods_web` <- `mods_source`
<- `lib`.
