# Wrong or outdated documentation

Found 2026-12-28 while writing `docs/gamewiki`. Small, can be fixed together.

- [ ] `crates/core/src/engine/prefab.rs`, module doc: the scene entry `(prefab: "Crate", ...)` does not parse ("Expected option"). It must be `prefab: Some("Crate")`. Confirmed by running.
- [ ] `crates/ui/src/plugin.rs`, docs of `UiPlugin` and `UiPlugin::new`: they say the native default is the headless backend. With a window it picks iced, or the fallback, once the graphics are up.
- [ ] `docs/MULTI_WINDOW.md`, section "Web": describes secondary windows in the browser as working. `crates/core/src/engine/window_ops.rs` returns "Not Supported" for them.

## Acceptance criteria

- The three texts match the code.
- `python3 docs/gamewiki/tools/gen_rust_reference.py` was run afterwards (it copies the doc comments).
