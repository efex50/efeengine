# The texture of a stopped video is never removed

Found 2026-12-28 while writing `docs/gamewiki`. **From reading the code; not measured.**

## Observed

With the native backend, `Videos::stop` and `Videos::skip` leave the player's texture in `Textures`. A game that plays many videos
or cutscenes should keep one full video frame per player in memory. The native backend also keeps the stopped `PlayerState`.
The web backend drops the player, but does not remove the texture either.

## Cause

- `crates/video/src/player.rs`: for `VideoCmd::Stop` and `VideoCmd::Skip`, `remove_player_entry` drops only the map entries
- `crates/video/src/native_backend.rs`, `stop`: stops the worker and the sound, keeps the player and the texture
- `crates/video/src/web_backend.rs`, `stop`: `cleanup()` without removing the texture
- `crates/video/src/headless.rs`, `stop`: does remove both, so headless tests do not show the problem

## Acceptance criteria

- First reproduce it: count textures after N rounds of play and stop with the native backend.
- After stop and skip the texture and the player state are gone on every backend. Removing it once in `player.rs`, for all backends,
  is probably simpler than in each backend.
- A sprite that still shows the texture must not crash or warn every frame.
- A test that fails without the fix.
