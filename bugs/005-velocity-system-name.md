# The velocity system is not registered under the name its registration gives

Found 2026-12-28 while writing `docs/gamewiki`. Confirmed by running.

## Observed

`engine.set_system_enabled("velocity_system", false)` returns `UnknownSystem`. The system's name is `velocity`.

## Cause

`crates/core/src/engine/init.rs` adds it with the name `"velocity_system"`, but `velocity_access()` in
`crates/core/src/engine/transform.rs` has `.named("velocity")`, which wins silently.

## Acceptance criteria

- One name, given in one place. Scenes and games may already use `velocity`, so keep that one.
- Check whether other built-in parallel systems have two names.
