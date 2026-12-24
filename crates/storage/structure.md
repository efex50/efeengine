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
  info.rs     the StorageInfo resource; asks for persistence after the first save
  web.rs      (wasm) efeStorageLoad: the saves, and the script cache's entries
  mods.rs     import_mod, Mods (list, remove, enable, restrict)
  mods_web.rs (wasm) efeImportMod, efeListMods, efeRemoveMod, efeSetModEnabled
  mods_source.rs  add_mods: the ModSource over bundled and imported packages
  lib.rs      StoragePlugin, Storage, plugin! / web_game_id!
examples/save_game.rs   the game of the browser test
tests/storage.rs        headless native tests
tests/mods.rs           import, refusals, same id, disable, restart, removal
tests/web/run.mjs       Playwright: reload, offline, update, script cache, persistence request
```

`status` <- `state` <- `files`, `saves`, `save`, `web`, `info`, `mods` <- `mods_web`
<- `mods_source` <- `lib`.
