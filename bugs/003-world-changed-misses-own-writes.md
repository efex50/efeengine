# `world.changed` with the documented use misses a module's own writes

Found 2026-12-28 while writing `docs/gamewiki`. Confirmed by running.

## Observed

The doc of `engine.world.tick` says: store it and pass it to `changed` next frame. The doc of `engine.world.changed` says a module's
own writes show up as changed on the next frame. Together they do not work: a component the module `set` in frame N is reported as
unchanged in frame N+1. Passing `world.tick() - 1` works.

## Cause

The buffered writes of a frame are stamped with that frame's tick, the value `world.tick()` returned, and `changed` tests strictly
newer (`is_newer_than`).

- `crates/core/src/engine/scripting/api_engine.rs`: `changed` and `tick` in the `engine.world` namespace

## Acceptance criteria

- Storing `world.tick()` and passing it next frame reports the module's own writes of the frame in between, **or** the docs of both
  functions describe the correct use. Decide which: changing the comparison also affects changes made before the script ran in the
  same tick (they would be reported twice).
- A test for: own write, write by another module, write by a Rust system, no write.
- `docs/gamewiki/buke/world.md` matches, and the Büke reference is regenerated.
