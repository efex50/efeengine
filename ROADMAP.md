# efeengine roadmap

Living document. Tick items off (`- [x]`) as they land and edit freely. Each task
lists the main files it touches and how to tell it's done.
Tags: **[N]** native (SDL3) · **[W]** web (wasm) · **[S]** shared by both.

_Last updated: 2026-12-31_

**Order:** IO → game systems → hecs world → rendering (wgpu: 2D first, then 3D) → UI (Phase 6) → editor and live iteration (Phase 7, last). Scripting (Phase 5) needs only the world, so it can run alongside rendering. UI needs the Phase 4 renderer.
Rendering is deliberately last: until Phase 4 the current wgpu code stays as a
**placeholder**. The native triangle keeps working as it does now, and on the web
nothing is drawn, which is fine. Earlier phases are tested through logs, the
native window and headless unit tests, not through rendering.

## Where to focus now

**Editor first.** Finish the native editor UI with a Figma prototype and a playable workflow test. Then connect the native game to remote builds, live updates and marker tasks. See [7.8–7.9](#editor-ui-and-remote-development).

**Phases 1–3 and 4A are done; scripting (Phase 5) is done up to the JIT and wasm mods.** Next:
1. **In-game editor** (Phase 7, [`docs/IN_GAME_EDITOR.md`](docs/IN_GAME_EDITOR.md)): done: modes, hierarchy, inspector, editing, undo/redo, scene save/load, editor camera, picking, gizmos, detached window, prefabs, the scene system list, scroll-to in the hierarchy, rebuild-and-restart (7.7). Open: nested prefabs (WIP).
2. **Make a game on the engine** and let it decide the next engine work (prefabs, 2D text 4A.16, physics, audio).
3. **Manual checks still open:** input paths by hand (`input_test` native and web, with a gamepad), `script_demo` in a window and as a web dist, the cross-platform render check (4A.18).
4. 3D (Phase 4B) is done: 4B.1–4B.10, decided on 2026-12-25, guide in [`docs/RENDER3D.md`](docs/RENDER3D.md). No 3D item is open; transparency, reflections and morph targets are not planned items (see the guide), and the browser checks ran on software adapters only. Multiplayer (mostly built, see [`docs/MULTIPLAYER.md`](docs/MULTIPLAYER.md)), the Büke language (`buke/buke_lang_en.md`) and native mods ([`docs/NATIVE_MODS.md`](docs/NATIVE_MODS.md)) are no longer blocks to start; their open items are listed in their own docs.

Input now flows through the engine, not the global message queue, and is polled and applied in the same frame it is used.

## Phase 0: Housekeeping (small, do alongside Phase 1)

- [x] 0.1 Commit or finish the work in progress in `engine.rs`, `thread_pool.rs`, `systems/mod.rs` and `Cargo.toml` (the `init_global_pool_auto` refactor). _Done: committed (thread pool refactor, pyo3 removal)._
- [x] 0.2 Stop the console flood: `sdl_backend.rs` calls `global_alert("event got!")` for every unhandled SDL event, including each mouse move. Turn it into a debug-level log, or remove it. _Done: unhandled SDL events are silent now._
- [x] 0.3 Refresh `crates/core/structure.md`: it still lists hecs as dev-only. _Done: structure.md refreshed; hecs is documented as the planned game-world ECS and re-exported as `efeengine_core::hecs`._
- [x] 0.4 Fix CI (`.github/workflows/rust.yml`). It needs nightly + `rust-src`, SDL3 dev packages, and a wasm `cargo check` step; it should also run `cargo fmt --check` and `clippy`. _Done: native check+test run in a Fedora container with SDL3-devel (Ubuntu 24.04 has no SDL3, and `--static` is broken: sdl3-src ships without SDL's `test/` dir); wasm check with build-std; fmt+clippy job is `continue-on-error` until the code is formatted (~730 rustfmt diffs today)._
- [x] 0.5 Results of the health scan (2026-11-14). Native and wasm `cargo check` both pass.
  - The `Engine::new` doc example (`engine.rs:53`) is stale and makes `cargo test` fail: it passes 2 arguments, and the function takes 1. _Fixed._
  - Remove or use the unused dependencies `env_logger`, `serde_json` and `console_log`. `hecs` is used only in a test until Phase 3. _Done: env_logger/console_log now route the `log` crate (wgpu errors) to the terminal / browser console; serde_json is a dev-dependency; hecs is re-exported._
  - Unused `Rc`/`RefCell` import on wasm (`lib.rs:16`). _Fixed._
  - Install clippy for nightly: `rustup component add --toolchain nightly clippy`. _Done (clippy + rustfmt installed)._
  - Baseline in `crates/core/src` (2,417 lines): 38 `unwrap`, 11 `expect`, 30 `unsafe`, 9 statics, 0 `todo!()` (the web pool resize is implemented), 17 `println!`/`dbg!`.
- [x] 0.6 Run `cargo fmt --all` once (one big formatting commit), fix clippy warnings, then remove `continue-on-error` from the lint job in `.github/workflows/rust.yml`. _Done: `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check` pass, the lint job is blocking and runs with `-D warnings`; the web libs (core, ui, audio, video) are clippy-clean on wasm apart from rustc's unstable `atomics` target-feature notice._

## Phase 1: IO system (window + input), SDL3 and web

Goal: one platform-agnostic window, event and input-state API that behaves the same in both builds. No rendering work.

### Window size and window events
- [x] 1.1 **[W] Real canvas.** `WebWindow` resolves the `HtmlCanvasElement` once (id from `SetCanvasId`, default `"canvas"`). It sets the backing-store size to CSS size × `devicePixelRatio`, and `size()` returns those physical pixels instead of `(0,0)`. _Done (size is synced every frame instead of a ResizeObserver; renderer uses the same canvas)._
  - Add `web-sys` as a direct dependency with the features this phase needs: `Document`, `HtmlCanvasElement`, `KeyboardEvent`, `PointerEvent`, `WheelEvent`, `FocusEvent`, `ResizeObserver*`, `MediaQueryList`, `AddEventListenerOptions`, …
  - The placeholder renderer keeps its own `getElementById` until Phase 4.

  _Files:_ `Cargo.toml`, `window/web_backend.rs`. _Done:_ the logged size matches the canvas at DPR 1 and 2.
- [x] 1.2 **[S] Window events.** _Done. Native scale changes are caught through the window `DisplayChanged` and the SDL `Display { ContentScaleChanged }` events (sdl3 0.14 has no window-level DisplayScaleChanged). Engine keeps size/scale/focus in `EngineState.window`._
  - Native uses `size_in_pixels()` and the SDL `PixelSizeChanged`/`DisplayChanged`/`ContentScaleChanged`, focus and close events.
  - Web polls the canvas size every frame (CSS size × `devicePixelRatio`; no `ResizeObserver`), and uses `focus`/`blur` and `visibilitychange`.
  - Both send `Resized`, `ScaleFactorChanged`, `Focused` and `CloseRequested`, plus an initial `Resized` at startup. The engine stores the current size and scale.

  Connecting this to `renderer.resize()` is task 4A.4. _Files:_ `sdl_backend.rs`, `web_backend.rs`, `engine.rs`. _Done:_ resizing the window or the tab logs correct sizes.

### Shared foundation
- [x] 1.3 **[S] Event types.** _Done: `engine/input/{keys,events}.rs` (`InputEvent` wraps `InputEventKind` with timestamp and `WindowId`); `window/events.rs`, `KeyMod`, `raw: u16` and the aliases are gone._ Add an `InputEvent` enum (sketch below) and the types it uses: `Modifiers`, `ElementState`, a logical `Key` (`Named(NamedKey) | Character(String)`), `WindowId`, and a `timestamp_ns` normalised across platforms. Keep `KeyCode` as the *physical* key only, and add the keys it's missing (IntlBackslash, PrintScreen, ContextMenu, F13–F24, media keys). Remove the SDL-specific `raw: u16` and the unused `WindowEvent` stub. _Files:_ `window/events.rs` (or a new `input/` module).

  ```text
  InputEvent = Key { physical, logical, state, repeat, mods }
             | Text(String)
             | MouseMotion { pos, delta } | MouseButton | MouseWheel { delta, unit }
             | Touch { id, phase, pos }
             | Window(Resized | ScaleFactorChanged | Focused | CloseRequested)
  ```
- [x] 1.4 **[S] `InputState` resource.** _Done: `engine/input/state.rs`, unit-tested, lives at `EngineState.input` (also `cx.input`)._
  - `begin_frame()`, `apply(&InputEvent)`.
  - Queries: `pressed`, `just_pressed`, `just_released`, `mouse_pos`, `mouse_delta`, `wheel`, `text`, `modifiers`, `focused`.
  - Key repeats must not count as `just_pressed`, and losing focus clears held keys.
  - Unit-tested, with no window needed.

  _Files:_ new `engine/input.rs`, `engine.rs`, `prelude.rs`.
- [x] 1.5 **[S] Engine-owned input path.** _Done: `Message::WindowEvent` is removed; input is polled and applied in the same frame it is used; `GameWindowManager::inject` feeds tests._
  - `InnerWindow::poll_events(&mut self, out: &mut Vec<InputEvent>)`.
  - Tick order: `begin_frame`, then poll, then apply, then update.
  - Remove `Message::WindowEvent` and the "Todo window event" handler, so input no longer goes through the global queue and the one-tick delay disappears. `Message` stays for control commands and the JS bridge.

  _Files:_ `window/mod.rs`, `messages.rs`, `engine.rs`.

### Native (SDL3)
- [x] 1.6 **[N] Full SDL mapping.** _Done: keys (physical and logical, with a `SDL_GetKeyFromScancode` fallback), text, mouse, wheel, touch (never `Cancelled`: sdl3 0.14.42 has no finger-cancel event), one `CloseRequested` per poll. Compile-checked only, not run in a native window._
  - Keys with `repeat`, and a logical key from the keycode, which is layout-aware.
  - Text input: call `start_text_input`.
  - Mouse motion, buttons and wheel.
  - Touch.
  - Map `Quit` to `CloseRequested`.

  _Files:_ `sdl_backend.rs`, `sdl_impls.rs`.
- [x] 1.7 **[N] Thread-safety cleanup.** _Done: Kill now breaks the loop so Drop runs._
  - Drop `Send + Sync` from `InnerWindow`, and remove the `unsafe impl Send/Sync` on the window types (SDL is main-thread only).
  - Delete the unused `Mutex<Sdl>`.
  - On Kill, end the loop cleanly instead of calling `process::exit(0)`, so `Drop` runs.

### Web (DOM)
- [x] 1.8 **[W] Keyboard and focus.** _Done (code in `web_backend.rs` / `web_impls.rs`; held keys are released as KeyUp on blur/hidden)._
  - Listeners for `keydown`/`keyup`: `code` gives the physical key, `key` the logical key, plus `repeat` and the modifiers.
  - Clear held keys on `blur` and `visibilitychange`.
  - Canvas gets `tabindex=0` and takes focus on pointerdown.
  - Call `preventDefault` selectively, for arrows, Space and Tab.
  - Register the listeners from Rust with `web-sys` closures stored in `WebWindow`; don't add a JS shim.

  _Files:_ new `window/web_input.rs`, `templates/web/index.html`.
- [x] 1.9 **[W] Pointer and wheel.** _Done: pointer events with capture (touch -> `Touch`, mouse/pen -> mouse events), non-passive wheel, `contextmenu` suppressed, `touch-action: none` in `templates/web/index.html`. Compile-checked only, not run in a browser._
  - Pointer events (mouse, touch and pen) with `setPointerCapture`, and coordinates in canvas physical pixels.
  - Wheel events using `deltaMode`.
  - Suppress `contextmenu`, and add `touch-action: none` to the canvas CSS.
- [x] 1.10 **[W] DPR changes and text input.** _Done: DPR changes come from a `matchMedia` listener (re-armed from the per-frame poll) plus the per-frame poll; text comes from the keydown `key` (single grapheme, no Ctrl/Meta) and `compositionend`, with no `beforeinput` or hidden-input IME path. Compile-checked only, not run in a browser._ Detect zoom and DPR changes with a `matchMedia` listener. Take text from the keydown `key` value for printable keys and from `compositionend`.

### Polish
- [x] 1.11 **[S] Window API.** _Done: `scale_factor()`, `logical_size()`, `set_title` (also `document.title`), cursor visibility, grab/pointer lock, `set_text_input`, exposed as `EngineCommands`. Native window and browser behaviour is compile-checked only._
  - `scale_factor()` and `logical_size()`.
  - `set_title` that also changes `document.title` on web.
  - Cursor visibility and grab, and pointer lock (relative mouse mode on native, `requestPointerLock` on web).
- [x] 1.12 **[S] Gamepad (can wait).** SDL's gamepad subsystem on native, and polling `navigator.getGamepads()` once per frame on web. _Done: GamepadState (input/gamepad.rs), polled once per frame (SDL gamepad subsystem with hotplug; navigator.getGamepads() with the "standard" mapping only); read via cx.gamepads. Compile-checked only (no pad was available)._
- [x] 1.13 **[S] Input test example.** _Done: `examples/input_test` (`cargo xtask run input_test native|web`), `structure.md` files updated; the manual run in a native window and a browser is still to be done by hand (compile-checked only)._ An example that logs `InputState` changes (keys, mouse, focus, size), so the same manual test runs natively and in the browser console. Unit tests cover `InputState`. Update `structure.md`.

## Phase 2: Engine loop and game systems

Goal: games run their own code each frame, with time, input and resources available.

- [x] 2.1 **[S] Errors and config.** _Done: `EngineError` (`error.rs`), `Engine::new` / `with_config` return `Result`; `EngineConfig` (in `config.rs`) also has `max_fps` and `headless`, and fills `threads` / `canvas_id` from the startup config._
  - `EngineError` (thiserror), with `Engine::new` returning `Result`.
  - `EngineConfig { title, size, vsync, fixed_dt, threads, canvas_id }`; the 800×600 size and the `"canvas"` id are hard-coded today.
- [x] 2.2 **[S] `Time` and frame loop.** _Done: `time.rs`; `Engine::frame(now)` is shared, delta is clamped to 0.25 s, at most 8 fixed steps per frame; native frame limiter honours `SetFrameRate`, web uses the rAF timestamp._
  - `Time` resource: delta, fixed delta, elapsed time, frame count and interpolation alpha.
  - A shared `Engine::frame(now)` with clamped delta time and a fixed-step accumulator.
  - Native uses `Instant` and replaces the fixed `sleep(10ms)` with a frame limiter that honours `Message::SetFrameRate`. vsync-based pacing comes with the renderer in Phase 4.
  - Web uses the rAF timestamp; `Instant` and `sleep` panic on wasm (or use `web-time`).
- [x] 2.3 **[S] Resources and `Ctx`.** _Done: `resources.rs`, `schedule.rs` (`Ctx`, `EngineCommands`)._ A type-indexed resource store, and a `Ctx` that gives a system access to the world, resources, time, input, commands and events.
- [x] 2.4 **[S] Schedule.** _Done: `Stage`, `Schedule`, `Engine::add_system`; `GameSystem`, the old `add_system` and `GameRunner` are deleted._
  - Stages: `Startup`, `PreUpdate`, `FixedUpdate`, `Update`, `PostUpdate`, `RenderExtract`, `Shutdown`.
  - `engine.add_system(stage, |cx| …)`.
  - FixedUpdate runs N times per frame from the time accumulator.
  - Replaces the unused `GameSystem` trait, `add_system` and the empty `GameRunner`.
- [x] 2.5 **[S] Typed events.** _Done: `events.rs` (`Events<T>`, `EventRegistry`); control messages are readable the same frame as `Events<Message>`._ Double-buffered `Events<T>`. Control messages from the flume queue turn into typed events at the start of each tick, so flume is only used for cross-thread and JS input.
- [x] 2.6 **[S] Headless mode.** _Done: `HeadlessWindow` (no separate null renderer; rendering is skipped without a surface), engine-owned message queue (`engine.sender()`), `Engine::run_frames`, `tests/headless.rs`._ A mock window and a null renderer behind traits, so `cargo test -p efeengine-core` can run 100 ticks without SDL or a GPU. Make the message queue engine-owned so tests don't share it.
- [x] 2.7 **[S] Thread pool hardening.** _Done, except that `CORES` stays an `AtomicUsize` (it is written more than once). The pool no longer panics on `size == 0`, shrink or a missing wasm JS path (the web pool then has zero workers and logs a warning, so its jobs never run); dedicated workers get `Kill` on drop; no `todo!()` left in `web.rs`; the module doc says wgpu, SDL and DOM objects stay off the pool._
  - Replace `static mut CORES` (done as an `AtomicUsize`).
  - Fix the `todo!()` in `thread_pool/web.rs` and the panic on pool shrink.
  - Send Kill to dedicated workers on drop.
  - Don't panic when `set_wasmjs_path` was never called.
  - Keep wgpu, SDL and DOM objects off the pool.
- [x] 2.8 **[S] Hybrid parallel scheduling.** _Done: `engine/parallel.rs` (`Executor`, `Access`, `ParCtx`), `Engine::add_par_system`, `Threads` / `Engine::set_threads` / `Message::SetThreads`, par `velocity_system` and `propagate_transforms`, script lanes with buffered writes, spawn pools and `ScriptStats`; resources, events and host closures are `Send + Sync`. A frame with `Threads::Single` and `Threads::Fixed(n)` gives a byte-identical world (`tests/parallel.rs`); benchmark in `tests/parallel_bench.rs`; coin_dash movement and collisions are par systems._
  - Structure goes through `Commands`, Rust data through declared `Access`, scripts through per-lane buffers merged in a fixed order.
  - Docs: `docs/THREADING.md` (user guide), `docs/PARALLEL_SPEC.md` (contract and deviations).

## Phase 3: World with hecs

Goal: entities and components replace `EngineWorld`'s `Vec<GameObject>`.

The world is designed so that scripts (Phase 5) can use it later without touching Rust types or pointers: script-visible data is plain bytes with a described layout, entities are numbers, and every structural change goes through `Commands`.

- [x] 3.1 **[S] Math and components.** Add `glam`, plus `Transform`, `Velocity`, `Name` and a `MeshHandle` placeholder. Components that scripts may see are `#[repr(C)]` and `bytemuck::Pod`, so they can be copied to and from VM memory as bytes. _Done: `glam` (with `bytemuck`), `Transform`, `Velocity`, `MeshHandle` (`#[repr(C)]`, `Pod`, `#[derive(ScriptType)]`) and the Rust-only `Name` in `engine/components.rs`. Tests: `components::tests::layouts_match_offset_of`._
- [x] 3.2 **[S] `hecs::World` in `EngineState`.** Re-export hecs instead of wrapping it. Remove `GameObject` and `add_object`, and port the example. Rust systems use typed hecs queries; don't build a byte-based custom ECS. _Done: `EngineState.world` is a `hecs::World`; `GameObject`/`EngineWorld`/`add_object` are gone; `test_example` spawns `(Transform, MeshHandle)`. The placeholder renderer draws one triangle per `(Transform, MeshHandle)`; that path and the native window are compile-checked only (no window was opened)._
- [x] 3.3 **[S] `Commands`.** Spawn, despawn, insert and remove through a command buffer applied between stages, so despawning inside a query is safe. Rust systems and (later) scripts use the same path. _Done: `Commands` (`engine/commands.rs`, `EngineCommands` is an alias): `cx.spawn`, `despawn`, `insert`, `remove`, byte-level `insert_raw`/`remove_raw`, applied in order after every stage; operations on dead entities are ignored. Tests: `tests/world.rs` (`despawn_inside_a_query_is_safe`, `hecs_reserved_entities`, …)._
- [x] 3.4 **[S] Type registry.** `engine.register_component::<T>()` records, per type: a stable name, a numeric id, size, alignment, the field layout (name, offset, primitive type) and copy-in/copy-out functions. _Done: `TypeRegistry` (`engine/types.rs`): name, id (`fnv1a32(name)`), size, alignment, `efevm::StructDesc` layout, byte read/write/insert/remove; `#[derive(ScriptType)]` in `efeengine-macros`; runtime layout-only types via `Engine::register_struct`; `entity_to_bits`/`entity_from_bits`. `Engine::register_component` registers in the type registry and in the scripting index in one call. Scenes (3.7) do not use it yet. Tests: `tests/world.rs`, `types::tests`, `tests/api_index.rs`._
  - A derive macro in `efeengine-macros` generates the field layout.
  - Types can also be registered at runtime (by a mod), not only at compile time.
  - Entities cross any boundary as `u64` (`Entity::to_bits`), so a stale handle fails cleanly.
  - The same registry later feeds scenes (3.7), the scripting host API (5.2) and the API manifest (5.3).
- [x] 3.5 **[S] Render extract (data only).** _Done, and replaced: instead of a `RenderQueue`, the `RenderExtract` system builds a `RenderFrame` resource (`engine/render/frame.rs`): the one active camera with ready view/projection matrices, sorted `SpriteInstance`s, `MeshInstance`s, texture-store changes (once each), frame number and time. Also new: components `Camera`, `Sprite`, `TextureHandle`, `Visibility`, `Parent`, `Children`, `GlobalTransform`, the `Textures` store, and transform propagation (`PostUpdate`). Tests: `tests/render.rs`. See `docs/RENDERING.md`._
- [x] 3.6 **[S] Movement system and second example.** Velocity moves the transform in FixedUpdate, giving constant speed at any frame rate (unit-tested). _Done: `transform::velocity_system` (fixed delta), test `velocity_integrates_with_the_fixed_delta`. Second example: `examples/custom_renderer` (a renderer template)._
- [x] 3.x System order numbers. _Done: every system has an `i32` order (`efeengine_core::prelude::order` constants, default `USER`); a stage runs sorted by `(order, registration index)`, then batched by access; `add_system(..).order(n).name(..)`; `system_names(stage)`. Tests: `tests/order.rs`, `tests/parallel.rs` (mixed orders)._
- [x] 3.x Plugin trait. _Done: `Plugin` (`name`, `dependencies`, `build`), `Engine::add_plugin`, `has_plugin`, `plugins`; systems are tagged with the plugin name._
- [x] 3.x API registration lock. _Done: `register_host_fn`, `register_component(_owned)`, `register_struct`, `register_event` and `add_plugin` return an error once `game_loop()` starts (or the first frame runs); `Engine::api_open()`, dev-only `reopen_api()`; mods are exempt. Tests: `tests/systems.rs`. See `docs/SYSTEMS.md`._
- [x] 3.x System enable, run conditions, late add and remove. _Done: `SystemEntry::enabled` / `run_if` (`RunCtx`), `Engine::set_system_enabled` / `is_system_enabled` / `remove_system` / `system_states`, deferred `ctx.schedule()` (and `ParCtx::commands().schedule()`) applied at the end of the stage; disabled systems do not split batches or advance their change tick. Tests: `tests/systems.rs`, `tests/parallel.rs`._
- [x] 3.x Per-mod `.efapi`. _Done: `efemod::api_fragment` (provides, events, structs, `[[meta.component]]` components) written by `efescript pack`, `cargo xtask mods` and `cargo xtask mod-api`; `cargo xtask check-scripts` checks `; needs-mod: NAME` scripts against the game index merged with that mod's fragment. The component parser moved to `efemod::components`._
- [x] 3.x Component derives and prelude layout. _Done: `#[script_component(name, tracked, readonly)]` (repr(C) + Pod + ScriptType + `ComponentInfo`, no `bytemuck` dependency in games), `#[derive(Component)]` for Rust-only types, `Engine::register::<T>()` (plugin-aware owner, honours the registration lock), `readonly` components (script write status 5, `readonly` in the `.efapi`; `GlobalTransform`, `Children`, `SpawnedBy` have private fields), a small everyday `prelude`, curated domain modules at the crate root (`render`, `input`, `scripting`, `mods`, `ecs`, `math`, `cache`, `log`, `thread`) and the full internals under `engine::`._
- [ ] 3.x System labels `.after("label")` (later, only if needed).
- Physics plugin crate: moved to [Later: physics with Rapier](#later-physics-with-rapier).
- [x] 3.x **Fork hecs.** _Done: hecs v0.11.2 vendored as `crates/efecs` (package `efecs`, library still `hecs`, re-exported as `efeengine_core::hecs`); no source changes yet. See `crates/efecs/FORK.md`, `THIRD_PARTY_NOTICES.md`._
- [x] 3.x **Change detection (in the hecs fork).** hecs has none. Add per-component change ticks inside `crates/efecs`: a global `Tick` that advances per system run, and an `added`/`changed` tick array next to each archetype column, stamped by a `Mut<T>` fetch on `DerefMut`. Queries `Changed<T>` / `Added<T>` compare against the system's last-run tick, the way Bevy does (`bevy_ecs::change_detection`; see Notes for attribution). Tracking is opt-in per component (`register_tracked::<T>()`) so untracked components cost nothing. Writes from parallel systems and buffered script writes stamp ticks when they are applied, so results stay the same for any thread count. Script side: `engine.world.changed(entity, type_id, since)`. Uses: physics sync (copy only moved bodies), render extract, network replication, the editor inspector. _Done: `Tick` (wrap-aware, Bevy-adapted) in `crates/efecs/src/tick.rs`; opt-in tracking per type (`world.track_changes::<T>()`, Transform/GlobalTransform tracked by the engine), tick arrays only on tracked columns; `&mut T` stamps eagerly, `Mut<T>` on `DerefMut`; `Changed<T>`/`Added<T>` filters with `with_ticks(last_run, this_run)`. The schedule gives each system its own tick in sorted order (par batches too), commands get a tick after the stage; `ctx.query`, `ctx.changed`, `ParCtx` carry the system's ticks; scripts get `engine.world.tick` and `engine.world.changed`. Ticks are identical for 1 and 4 threads (`tests/parallel.rs`, `tests/change_detection.rs`)._
- [x] 3.x **Mod-defined components.** Mods declare components at load time (in `[meta]` or an `.efa` `component` block): name, fields, layout. The engine registers them in the `TypeRegistry` with the mod as owner (`mod:<name>/<Component>`) and stores them as real archetype columns: the hecs fork gets a runtime `TypeInfo` (custom id, size, alignment, no drop for Pod bytes), so mod components filter archetypes and query as fast as Rust ones. `engine.world.get/set/insert/remove` already work on bytes, so scripts see no difference from Rust components. Rust code reads them through the registry (`DynComponent` view). On `unload_mods`/`reload_mod`: remove the mod's components from all entities (and despawn the mod's entities, fixing the "entities stay after unload" gap); a reload with a changed layout migrates matching fields or drops the data. Limits come from `ModPolicy` (number of types, max size). _Done: `[[meta.component]]` in `mod.toml` (fields of efevm prims, repr(C) layout), registered as `mod:<mod>/<Component>` (owner `mod:<mod>`) and stored as efecs dynamic columns (`ComponentId::Dynamic`, generation per registration). Scripts use `engine.world.*` unchanged; Rust reads them with `ctx.dyn_get` / `TypeRegistry::view`. `Grant` limits `max_component_types` (16) and `max_component_size` (256 B). Unload despawns the entities the mod spawned (`SpawnedBy`) and removes its components everywhere; `reload_mod` keeps identical layouts and migrates changed ones field by field (same name and type). An in-place hot reload that changes the declarations is refused (use `reload_mod`). No `.efa` `component` block. See docs/MOD_LOADING.md "Mod components"._
- [x] 3.7 **[S] Scenes (optional).** Load and save scenes with RON/serde, driven by the type registry from 3.4. Scenes also list the systems they activate. Detailed plan: [`docs/SCENES.md`](docs/SCENES.md) (phases S1–S5). _Done: S1–S3 (format, load and save, switching, snapshots). S4.1, S4.3 and prefabs (S5) are done in the in-game editor; S4.2 (seamless restart) is open._

## Phase 4: Rendering with wgpu (2D first, then 3D)

Goal: a 2D renderer first (4A), then 3D (4B). Each one renders, animates and resizes correctly natively, in Chrome (WebGPU) and in Firefox (WebGL2).

### Phase 4A: 2D renderer (first)

- [x] 4A.1 **[S] One `Renderer` owned by `Engine`.** _Done (engine side): the engine owns the GPU (`render::gpu::GpuContext`: instance, adapter, device, queue, surface, configure) and a `Box<dyn Renderer>` set with `Engine::set_renderer` (default `ClearRenderer`). The window no longer owns a surface; `RendererState` and the triangle renderer and shaders are deleted. The renderer consumes the `RenderFrame` (not a `RenderQueue`). Init failure is a logged error, not a panic. Also covers the surface part of 4A.4/4A.5 (resize reconfigure, Lost/Outdated/suboptimal reconfigure, Timeout skip, frames skipped at size 0)._
  - The game's drawing code is the user's `Renderer` (template: `examples/custom_renderer`). **The drawing tasks 4A.8 and later are for the user's renderer, not the engine crate.**
- [x] 4A.2 **[W] Backends.** Enable wgpu's `webgl` feature for wasm (it's off today, so browsers without WebGPU can't render) and use `BROWSER_WEBGPU | GL`. Create the surface *before* the adapter and pass `compatible_surface`. Pick device limits by backend (downlevel limits only on GL). _Done: `webgl` feature on wasm, `BROWSER_WEBGPU | GL`, `compatible_surface`, downlevel limits per target (`render/gpu.rs`)._
- [x] 4A.3 **[W] Initialise graphics on web.** Replace `pollster::block_on` with `wasm_bindgen_futures::spawn_local`: build the renderer, store it in the engine, then start rendering in the rAF loop. Use the canvas element from `WebWindow` (1.1), not `getElementById`. _Done: web init through `wasm_bindgen_futures::spawn_local` (`engine.rs`)._
- [x] 4A.4 **[S] Resize.** Connect the `Resized`/`ScaleFactorChanged` events from 1.2 to `renderer.resize()`. Skip frames while the size is 0. _Done: `GpuContext::resize` / `resize_window`, frames skipped at size 0, extra windows too (`gpu.rs`, `extra_surface.rs`)._
- [x] 4A.5 **[S] Surface errors.** _Done with 4A.1 (Lost/Outdated/Suboptimal reconfigure, Timeout skip; `engine.rs`, `gpu.rs`)._
  - `Lost`/`Outdated`: reconfigure and skip the frame.
  - `Timeout`: skip.
  - `OutOfMemory`: exit.
  - Also reconfigure when the frame is `suboptimal`.
  - Remove the `expect`/`unwrap` calls on adapter, device and surface.
- [x] 4A.6 **[S] Timing and present mode.** Use the `Time` resource from 2.2 instead of the renderer's `time += 0.005`, which runs once per object per frame. Prefer `Fifo` explicitly instead of `present_modes[0]`, and let vsync pace native frames. _Done: frames use `Time`; `pick_present_mode` (`render/gpu.rs`, also used by `extra_surface.rs`) prefers `Fifo`, with the `EFE_PRESENT_MODE` override natively._
- [x] 4A.7 **[W] Colour format.** Choose the surface format deliberately (sRGB view format or gamma in the shader), so colours match between native, WebGPU and WebGL. _Done: sRGB surface or view format chosen deliberately (`gpu.rs`, `extra_surface.rs::srgb_variant`), sRGB flag in `draw2d.wgsl`._
- [x] 4A.8 **[S] Vertex buffer.** Add a `Vertex { pos, color }` type, its buffer layout, and a shader that reads vertex attributes. That removes the vertex array hard-coded in WGSL. _Done: `Vertex2D` (`render/draw2d.rs`) and its WGSL layout._
- [x] 4A.9 **[S] Per-object drawing.** Today every object writes the *same* uniform buffer before submit, so all objects draw at the last one's position (`renderer/mod.rs` ~365). Use an instance buffer or dynamic offsets. Switch to `TriangleList`. _Done: the old renderer is gone; `SpriteRenderer` draws instanced `TriangleList` quads._
- [x] 4A.10 **[S] Orthographic 2D camera.** A globals/camera uniform with the aspect ratio (no stretching after resize), then an orthographic 2D camera. _Engine side done: the `Camera` component and `CameraView` carry ready column-major `view` / `projection` / `view_projection` matrices that follow the window size (1 world unit = `zoom` pixels, y up). Uploading them to a uniform is the renderer's part._ _Done: `SpriteRenderer`, debug draw and the SDL backend upload `view_projection` to a uniform._
- [x] 4A.11 **[S] Textured sprites and texture/asset handle.** _Engine side done: `TextureHandle`, `Sprite`, `Image` and the `Textures` store with exactly-once change delivery; no PNG decoder yet (no pure-Rust `png` crate was available offline), so `Image::new` takes decoded RGBA8._ A `Texture` handle type and sampled quads with a sprite shader. _Done when_ a PNG sprite draws at the right size natively and in both browsers. _Done by the built-in `SpriteRenderer` (opt-in) and a pure-Rust PNG decoder (`Image::from_png`, `Textures::add_png`); `examples/coin_dash` draws PNG sprites. Native verified; browsers not yet checked._
- [x] 4A.12 **[S] Sprite batching (instancing).** Draw many sprites with one instance buffer per texture, reusing the approach from 4A.9. _Done when_ 10,000 sprites with one texture draw in one call (checked in the debug stats). _Done in `SpriteRenderer`: one instanced draw per run of same-texture sprites (instance data in a vertex buffer). The "10,000 sprites in one call" check and debug stats are not done._
- [x] 4A.13 **[S] Draw order and alpha blending.** A z/layer sort before submit, and alpha blending with premultiplied alpha. _Done when_ transparent sprites layer correctly over opaque ones. _Done in `SpriteRenderer`: layer sort comes from the extract, straight-alpha blending (not premultiplied)._
- [x] 4A.14 **[S] Sprite sheets and animation.** Atlas rectangles (UVs) and frame timing from the `Time` resource (2.2). _Done when_ a sheet animates at its set frame rate, whatever the render rate. _Done in `coin_dash`: a 4-frame coin sheet animated by switching `uv_min`/`uv_max` from `Time` (8 fps); no engine-side animation component._
- [x] 4A.15 **[S] Tilemaps.** A grid of tiles drawn as batched sprites from one atlas. _Done when_ a 100×100 map pans with the camera in one draw call per layer. _Done as a demo in `coin_dash`: a 40x30 grid of tile sprites from one atlas on a low layer (one draw per texture run). No tilemap type or culling; the "100x100 map" check is not done._
- [x] 4A.16 **[S] 2D text.** Glyph rendering with `glyphon` or `fontdue` for in-world text. _Done when_ a string draws in the same place natively and in both browsers. _Built (`crates/text2d`, `engine.text2d`), compared natively, in Chromium (WebGPU, WebGL2) and Firefox (WebGL2) with the other new 2D features (`flat2d` in `examples/colour_check`); software rasterizers only._
- [x] 4A.17 **[S] 2D debug draw.** Lines and rects in world or screen space, drawn over the sprite pass. _Done when_ a bounding box can be drawn over a sprite.
- [x] 4A.18 **[S] Cross-platform check.** Native, Chrome and Firefox all show the identical scene. Window and canvas resize and browser zoom reconfigure without errors. Returning to a background tab doesn't cause a huge delta-time jump. _Done: `examples/colour_check/tests/web/xplat.mjs` and `tests/xplat.rs` compare one scene natively, in Chromium (WebGPU, WebGL2) and Firefox (WebGL2), at several sizes and device scale factors 1, 1.5 and 2, and test the return from a hidden tab. Software rasterizers only, not a real GPU._

### Phase 4B: 3D renderer (after 4A)

Design: [`docs/reports/2026-12-25-3d-renderer.md`](docs/reports/2026-12-25-3d-renderer.md) (nothing built yet).

Must keep working on WebGL2 (wasm). WebGL2 has downlevel limits: no storage buffers, no compute, small uniform buffers (16 KB minimum), and smaller texture sizes. Check each task against them.

- [x] 4B.1 **[S] Perspective camera.** A `Camera` component (view and projection, from `Transform`), with the aspect ratio kept on resize. _Done when_ a rotating cube keeps its shape after a window resize. _Done: `cargo test -p model_viewer --test pixels` (a turned cube keeps equal sides at 480x480, 800x400 and 400x800, Vulkan and GL); in Chromium (WebGPU, WebGL2) and Firefox the resized page matches the native capture at each size (`node run.mjs` in `examples/model_viewer/tests/web`)._
- [x] 4B.2 **[S] Depth buffer.** A `Depth32Float` target, recreated on resize, with depth test and write in the 3D pipelines. _Done when_ overlapping meshes sort correctly from every angle. _Done: `cargo test -p efeengine-render3d --test gpu crossing_triangles resizing` (two intersecting meshes, eight angles, both submission orders, resize; Vulkan and GL with WebGL2 limits); the browser frames match native ones (`examples/model_viewer/tests/web`)._
- [x] 4B.3 **[S] Mesh assets and glTF loading.** Mesh data in vertex and index buffers behind `MeshHandle`, loaded with the `gltf` crate. _Done when_ a sample `.glb` renders natively and in both browsers. _Done: the GLBs of `examples/model_viewer`, one embedded and one fetched through the asset store, render natively (`cargo test -p model_viewer`) and in Chromium and Firefox, mt and st (`examples/model_viewer/tests/web`); refusals: `cargo test -p efeengine-render3d --test import_hostile`._
- [x] 4B.4 **[S] Materials: unlit, then PBR metallic-roughness.** Unlit (base colour and texture) first, then metallic-roughness (base colour, metallic, roughness, normal map). _Done when_ the same glTF looks the same natively and in both browsers. _Done: `cargo test -p efeengine-render3d --test gpu` (unlit swatches, metallic-roughness grid, normal maps); the frozen model_viewer frame differs from the native one by a mean of at most 0.07 levels in the browsers (`examples/model_viewer/tests/web`). Software adapters only._
- [x] 4B.5 **[S] Lights (directional, point).** Lights in a uniform array with a fixed maximum count, since WebGL2 has no storage buffers. _Done when_ a lit sphere shades correctly with one of each. _Done: `cargo test -p efeengine-render3d --test gpu spheres_under_lights` against CPU values; the sun and lamp buttons darken the scene and the lit frame matches native in the browsers (`examples/model_viewer/tests/web`)._
- [x] 4B.6 **[S] Shadow maps for the directional light.** A depth-only pass from the light, sampled with a comparison sampler and PCF. Keep the shadow map within downlevel texture limits. _Done when_ a cast shadow lines up with its object natively and on WebGL2. _Done: `cargo test -p model_viewer --test pixels` (natively, Vulkan and GL: shadows only darken, and darken the ground where the sun's direction puts the shadows of the spheres, cube and panel) and `cargo test -p efeengine-render3d --test gpu` (shadows against rays cast on the CPU); in Chromium (WebGPU, WebGL2) and Firefox, mt and st, the shadow is where the native capture has it (`node run.mjs webgpu webgl` and `scripts/with_xvfb.sh node run.mjs firefox` in `examples/model_viewer/tests/web`). Software adapters in the browsers; one directional light, no cascades._
- [x] 4B.7 **[S] Frustum culling.** Test each mesh's bounding sphere against the camera frustum before drawing. _Done when_ off-screen meshes are not submitted (counted in the debug stats). _Done: `cargo test -p model_viewer --test pixels` (parts looked past are culled and not drawn); the browser test sees the count after zooming in (`examples/model_viewer/tests/web`)._
- [x] 4B.8 **[S] Render graph or pass list.** Ordered passes (shadow, 3D scene, 2D sprites, UI) so 2D sprites and UI draw on top of 3D. The UI slot is reserved for 6.2. _Done when_ a sprite draws over a 3D scene in the right order. _Superseded by Phase 4C (pass order: 3D cameras, 2D cameras, overlays)._ _Proven: mesh, translucent sprite, debug lines, world label and UI in one frame, `cargo test -p model_viewer --test pixels`._
- [x] 4B.9 **[S] Skybox and environment.** A cube-map skybox drawn after the opaque pass at maximum depth. Cube maps work on WebGL2. _Done when_ the sky stays behind geometry and fixed while the camera rotates. _Done: `cargo test -p model_viewer --test pixels` (at three camera angles each sky pixel has the cube map's colour in its world direction, and only the polished metals differ elsewhere) and `cargo test -p efeengine-render3d --test gpu` (sky); the same runs of `examples/model_viewer/tests/web` compare the sky with native, turn the camera and check that it stays behind the geometry. The metals take the sky's mean colour; there are no reflections._
- [x] 4B.10 **[S] Skinned meshes (later).** glTF skins with joint matrices. WebGL2 limits uniform size, so cap the joint count or move joints into a texture. _Done when_ a sample animated character plays natively and in both browsers. _Done: the figure of `examples/model_viewer` (11 joints, a walk and a wave with a blend, casting a shadow) goes through the GLB importer. Natively on Vulkan and GL it is in the expected pose at two times of each clip and its shadow moves (`cargo test -p model_viewer`); in Chromium (WebGPU, WebGL2) and Firefox, mt and st, the frozen poses match the native captures, it plays, pauses and switches clips (`node run.mjs webgpu webgl` and `scripts/with_xvfb.sh node run.mjs firefox` in `examples/model_viewer/tests/web`). Software adapters in the browsers; joint limit 128 per skin, in a uniform buffer._

### Phase 4C: Separate 2D/3D renderers, GPU modes, SDL fallback

Plan and design: [`docs/RENDERER_PLAN.md`](docs/RENDERER_PLAN.md). 2D and 3D become separate renderers
(`Renderer2D`, `Renderer3D`) fed by `Frame2D` / `Frame3D`; 2D gets a second backend on SDL3's
`SDL_Renderer` (a startup "SDL mode" for hardware below GL 3.3 and homebrew targets like the PS Vita);
3D stays wgpu only. Supersedes 4B.8's pass list (order: 3D cameras, 2D cameras, overlays).

- [x] 4C.1 Split the frame and traits (`Frame2D`/`Frame3D`, camera kinds, `CustomRenderer` for full wgpu renderers).
- [x] 4C.2 Native GL fallback for wgpu (`PRIMARY | GL`, GL last, config switch).
- [x] 4C.3 `Draw2D` (shared 2D drawing API) with the wgpu implementation; 2D debug draw (4A.17) on it.
- [x] 4C.4 SDL mode: `SDL_Renderer` 2D backend; coin_dash matches in both modes.
- [x] 4C.5 `auto` mode falls back to SDL mode when no wgpu adapter exists.
- [x] 4C.6 Fallback UI drawn through `Draw2D` (works in both modes): `crates/ui/src/fallback`, `Draw2DOverlay` hook, `UiPlugin::fallback()`, coin_dash menus in SDL mode (`docs/ui/FALLBACK_NATIVE.md`).
- [ ] 4C.7 PS Vita homebrew build of coin_dash (Vita3K, then hardware).

## Phase 5: Scripting with efescript (future)

Goal: game and mod logic written in efescript runs inside the engine, calls engine and mod functions through a typed host API that can grow at runtime, and has tooling that always knows that API.
Depends on Phase 3 (world, `Commands`, type registry). It does not depend on Phase 4, so it can start before rendering is finished.

Today's efescript API is unstable and static (fixed syscall numbers compiled into the VM). It will be redesigned, not patched. Design rules that keep JIT and AOT possible later:
- A **syscall is just a script call into the host**: one mechanism for engine functions, mod functions and built-ins.
- Host functions are **registered at runtime, by name, with a typed signature**. Scripts import them by name; ids are resolved when a module is loaded, never hard-coded.
- **One calling convention** (ABI) shared by the interpreter, the JIT and AOT-compiled code.
- The bytecode is a stable, verifiable format with an import table and type information. No self-modifying code, and no raw host pointers visible to scripts.

- [x] 5.1 **VM as an embeddable library.** _Done: the new VM is `crates/efevm` (efescript E1): no global state, `Result`s instead of panics, resumable `run(budget)`, no I/O. The legacy VM was deleted (efescript E3.6). `cargo check -p efevm --target wasm32-unknown-unknown` passes; there is no CI for it (efescript E1.8)._
  - A `Vm` / `Module` / `Instance` API with no global or static state.
  - Errors instead of panics on bad input; no `todo!()` opcodes; no raw pointers from threads into the runtime.
  - Resumable `run(budget)` with an instruction limit, so an endless loop costs one frame.
  - wasm-safe I/O (no direct `std::fs`/stdin in the VM core).
  - Fix the operand-decoding bugs listed in `crates/efescript/structure.md` as part of the rewrite.
- [x] 5.2 **Dynamic, structured host calls.** _Done: `efevm::HostRegistry` (efescript E3): runtime registration by name with typed, named, documented signatures, versioned namespaces, link errors by name. The registry lives in efevm, so the engine depends on efevm only._
  - `HostRegistry::register(name, signature, function)` usable at any time, including by a loaded mod that exposes functions to other mods.
  - Signatures use a small type system: integers, floats, bool, entity, string/slice (pointer + length in VM memory), and structs described by the type registry (3.4).
  - Namespaced names (`engine.world.spawn`, `mymod.inventory.add`), with a version per namespace.
  - Modules list their imports; loading fails with a clear error when an import is missing or its signature differs.
  - The efescript crate defines the host trait; it must not depend on the engine.
- [x] 5.3 **API index (the "PDB" for mod developers).** Details: `crates/efescript/ROADMAP.md`, "The API index" and E4. _Done: efescript E4: `<game>.efapi` (format in `crates/efevm/API_INDEX.md`) from `cargo xtask api-export`, `cargo xtask build`/`dist` and `Engine::export_api_index`; modules record the index hash (section 12); the assembler, language server and debugger read only the file; the index tests are `crates/efescript/tests/api_index.rs` and `crates/core/tests/api_index.rs`._
  - The registry *is* the index: registering a host function or a component type is the only way to make it visible to scripts, so every syscall an engine system or a mod adds is in the index automatically.
  - Exported to a versioned file, `<game>.efapi`: functions with parameter names, types and docs, struct and component layouts, namespaces, owners, and a content hash.
  - Written at build time (`cargo xtask api-export`, and next to the game by `cargo xtask build`/`dist`) and at runtime (`Engine::export_api_index`), so functions registered dynamically by mods are included.
  - Tools (assembler, language server, debugger) read only this file, for any game built with the engine.
  - A compiled module records the index hash it was built against, for compatibility checks.
  - A test fails when something callable is missing from the index or undocumented.
- [x] 5.4 **Engine bindings.** _Done: efescript E5.1/E5.2: engine host functions in six `engine.*` namespaces, the `Script` component and the script system in `Update`, one VM per world. Tested headless (`crates/core/tests/scripting.rs`, `examples/script_demo/tests/e2e.rs`)._
  - The engine registers its host functions: world access (`get`/`set` component bytes, queries), `Commands` (spawn, despawn, insert, remove), input, time, events and logging.
  - A `Script { module, entry, state }` component, and a `ScriptSystem` in the `Update` stage that calls each script's entry with the entity id and delta time.
  - One VM per world, not per entity. Script-private data lives in VM memory; hecs component types are not created dynamically.
- [x] 5.5 **Mods.** Load and unload modules at runtime, per-mod budgets and permissions (which namespaces a mod may call), and hot reload of scripts on native. _Done: efescript E5.3: `load_mod`/`unload_module`, per-mod budgets and namespace permissions, mod-exported functions in the index, hot reload on native (tested headless)._
- [x] 5.6 **Language frontend and language server.** _Done through Büke: the frontend is `crates/buke` (E6.1–E6.3 superseded, the code generates `efevm` modules), and the language server is `crates/efescript/src/lsp/buke/`. It takes the `.efapi` index that `efescript lsp --api` loads, and the shared server reloads it when the file changes (`crates/efescript/src/lsp/mod.rs`, `reload`). Tests: `crates/efescript/tests/buke_lsp.rs`, passed locally on 2026-12-25._
  - The high-level efescript language (only lexer and AST stubs exist today) compiles to the bytecode with typed imports.
  - The language server reads the index file from 5.3 and reloads it when the file changes, so completion, signatures and type errors follow the live API automatically.
- [ ] 5.7 **AOT compilation.** Compile modules ahead of time to native code (and to wasm for the web build), using the same ABI and import resolution as the interpreter. _Partly: native code on Linux x86-64 only (J4.3, merged in 1c47845; `aot` feature, `examples/aot_demo`). Other platforms and wasm output are not built._
- [x] 5.8 **JIT compilation.** Native only at first (for example with Cranelift). Browsers cannot run generated machine code, so the web build uses the interpreter or AOT-to-wasm modules. _Done: `crates/efevm-jit` (Cranelift), feature `jit` in `efeengine-core`, `ScriptBackend`/`JitConfig`, `Grant::jit` for mods, a backend switch in the debug menu's Scripts tab, `--jit` in `build.py` / `cargo xtask`. See efescript E7._
- [x] 5.9 **Modules and mod packages.** Details: `crates/efescript/ROADMAP.md`, E8.
  _Done: multi-file `.efa` with a linker, `.efmod` 7z packages (`crates/efemod`), `efescript pack`/`inspect`, `cargo xtask mods`, `Engine::load_package` with a deny-by-default `ModPolicy`, dependency order, declared provides with a copy ABI, unload/reload rules and typed script events in the index (efescript E8.1–E8.13)._
  - Mods are written as many files and linked into one module at build time (multi-file `.efa`, a linker, later the language's `use`).
  - A mod ships as one `.efmod` package (like a `.jar`): manifest with id, version, dependencies, requested permissions and the engine index it was built against, plus its module, its own `.efapi` and its assets.
  - `Engine::load_package(bytes)` and a `mods/` folder on native; load order from dependencies; the game grants permissions, the package only requests them.
  - A mod's exports are declared in its module, so they reach the index without running it; strings and structs passed between mods are copied between their separate memories.

## Phase 6: UI (iced for the game and the editor)

Goal: one UI toolkit, iced, for both the people playing games (menus, settings, inventory,
dialogs) and the people building them (editor, inspectors, REPL console, debug menus, profiler).
Both go through the engine's `efeengine-ui` API, so they run on the native and web backends.
The core stays toolkit-agnostic. Full proposal, principles and
risks: [`ui-roadmap.md`](ui-roadmap.md); this phase maps it onto the engine as it is.

Depends on Phase 4: both toolkits draw through wgpu, and today the renderer is a placeholder
that the window owns. Until 4A.1 (one `Renderer` owned by `Engine`) and 4A.4 (resize) land there
is nowhere to put a UI pass. Some editor work (6.4) also needs the type registry from 3.4,
which is done.

What the engine already decides for this phase (from the code, 2026-11-15):
- **Windowing is SDL3 natively and the DOM on the web, not winit.** iced's normal shell is `iced_winit`; embedding it in the engine means driving `iced_runtime`'s `UserInterface` with engine events and drawing with `iced_wgpu` (iced's own "integration" pattern). This is the main thing 6.1 must prove.
- **wgpu version lockstep.** The engine uses wgpu 30 (with `webgl` on wasm). `iced_wgpu` pins a wgpu version, so the engine and iced must agree on one wgpu release, or the UI crate cannot share the device. Upgrades then move together.
- **Web.** The web build uses wasm threads (atomics, shared memory) and the DOM backend; both toolkits must work there with the engine's canvas, not their own.
- **Scripts and mods.** iced's model (Rust types, messages, `view` functions) cannot be written from efescript. Game UI that mods may add needs a data-driven layer exposed through host functions, so it is in the API index like everything else (efescript roadmap E8).

- [x] 6.1 **Platform check (ui-roadmap Phase 0).** Pick an iced version whose wgpu matches the engine's; build a proof-of-concept on the engine's renderer (native SDL3 and web canvas), not on winit. Record a compatibility matrix (native, web WebGPU, web WebGL; Android and iOS only if they become targets) and minimum versions. _Done when_ it draws a widget inside an engine window natively and in the browser, or the matrix says why not. _Done (ui-roadmap Phase 0, verdict GO): iced on the engine's renderer natively; the web uses a DOM backend._
- [x] 6.2 **UI pass in the renderer.** A `RenderStage::Ui` after the scene pass: the renderer owns surface acquire and present; UI integrations record into an encoder they are given, with an explicit order (scene, game UI, editor overlay). Texture registration and lifetime, clipping and DPI (logical vs physical pixels from 1.2/1.11) are defined here once for both toolkits. _Done: UI layers draw after the scene per window (iced natively, `Draw2DOverlay` for the fallback, DOM on the web)._
- [x] 6.3 **Input ownership.** Before game systems run, UI layers see the frame's `InputEvent`s in order (editor overlay, then game UI) and mark what they consumed; `InputState` exposes "consumed by UI" so a click on a menu does not also fire the weapon. Text input, IME and clipboard go through the existing window API (`set_text_input`). _Done: backends return a `Captured` verdict per input event, so the game does not see clicks on UI._
- [ ] **WIP (editor).** 6.4 **Developer tools (ui-roadmap Phases 1 and 4), crate `efeengine-editor`, on iced.** First a stats panel (FPS, frame time, entity count), then: a REPL command pane (efescript or engine commands run against the live world, with output and history); debug menus (overlay toggles, pause, step, spawn); an entity and component inspector driven by the type registry (3.4) so every registered component is editable without per-type code; a log viewer on the engine logger; a script panel (loaded modules and mods, budgets, traps, the live API index); later a profiler (with the `tracing`/`puffin` item) and an asset browser. Not linked into game builds unless the game opts in. _Mostly done as the debug menu (F5: FPS, logs, settings, Scripts tab with JIT switch) and the in-game editor's inspector (`docs/IN_GAME_EDITOR.md`), not a separate crate. Open: REPL pane, profiler, asset browser._
- [x] 6.5 **iced game UI (ui-roadmap Phases 2 and 3), crate `efeengine-ui`.** A main menu and a settings screen with a custom theme, fonts and images; measure startup cost, binary size (native and wasm), memory and frame time. Then the public API: how a game creates, updates and draws its UI, how UI actions become engine events or `Commands`, threading and lifecycle rules. No iced types in `efeengine-core`. _Done: `efeengine-ui` (ui-roadmap Phases 1–3), coin_dash menus and settings._
- [x] 6.6 **Script-facing UI.** A small, data-driven UI description (panels, labels, buttons, lists, bound to script state) that scripts and mods build through host functions registered in the API index, rendered by the game UI crate. Mod permissions decide whether a mod may open UI. It sits on the same `efeengine-ui` API as 6.5, so there is one UI layer to learn. _Done: the `ui` host namespace and `ui.signal` event (`crates/ui/src/scripting.rs`, ui-roadmap Phase 4)._
- [x] 6.7 **Escape hatches and docs.** A game can use iced, another toolkit or its own UI without the editor; document how to bypass the built-in game UI; examples for each; platform smoke tests. _Done: `examples/own_ui` (no UI, own wgpu overlay, iced directly, own DOM UI) with offscreen native tests and browser tests (Chromium, Firefox); guide `docs/gamewiki/rust/ui/own-ui.md`._
- [x] 6.8 **[S] World-space text and containers (components, not a widget tree).** No input, focus, clipboard or IME: this is for display only. Components in a new crate `efeengine-world-ui`: _Done: `crates/world-ui`._
  - `Text2D { text, font, size, color, align, anchor, offset }`: text.
  - `Rect2D { size, color, radius, border }`: solid or rounded rectangle (backgrounds, outlines, dots; a full radius gives a circle).
  - `Bar2D { fraction (0..1), back, fill, direction }`: a bar. Smooth drain and hit flash are built in, so games don't write them.
  - `Sprite2D { texture, size, tint }`: an image from the `Textures` resource (icons, portraits).
  - `Container2D { layout: row or column, gap, padding, background }`: stacks children (any of the above, or other containers). A coloured box is a container with a `background`.
  Leaves are the first four; only `Container2D` stacks. Not in v1: buttons, inputs, sliders, lists, grids, rich text, gradients, shadows, blur. `anchor` is an entity or a world point; a system projects it through the camera each frame (the `view_projection` from 4A.10) and drops the element when it is behind the camera or off-screen. One render system builds a `DrawList` from the fallback backend's text and shape code (`text.rs`, `shapes.rs`) and draws it in the 2D overlay, on native and web. Layout is a plain stack (no taffy). Shaped text is cached per text, font and size. Helpers for damage numbers: a `Text2D` with a timed system that rises, fades and despawns. Scripts set the fields through the component schema (7.2). _Done when_ a health bar (`Bar2D` draining smoothly) and a damage number follow a moving entity on native and in the browser, a `Rect2D` circle and a `Sprite2D` icon render in the same place on both, and a `Container2D` lays out text and a bar in the same place on both. Later (with 4B.3 and the render-to-texture path): the same components drawn into a texture for 3D panels.
- [x] 6.9 **9-slice images (nine-patch).** A panel, button or bar drawn from one image cut into nine parts: the corners keep their size, the edges stretch or repeat in one direction, the centre fills the rest. Not supported anywhere yet. Settings: the four insets in image pixels, a scale for pixel art, stretch or repeat, with or without the centre. Needed in `efeengine-ui` (web: CSS `border-image`; iced and the fallback: textured quads), in `efeengine-world-ui` (`Container2D` and `Bar2D` backgrounds) and as a sprite in the 2D world; also for scripts and mods. _Done: `NineSlice2D` sprites, world UI fills, `ui.set_nine_slice` (CSS `border-image` on the web, tested in Chromium and Firefox)._
- [ ] 6.10 **World UI in 3D.** `efeengine-world-ui` knows only the 2D camera: `Anchor` is an entity with a 2D transform or a `Vec2`. A 3D game has to project the point itself (`examples/coin_dash_3d/src/effects.rs`), and the text does not follow it. In this order:
  - [x] a) (done: `Anchor3D`, `Target3D`) Anchors in 3D: an entity with `GlobalTransform3D` or a `Vec3`, projected through the 3D camera of each window every frame, hidden behind the camera; constant size on screen. All existing components work with it. Small; goes well with 6.9. Then use it for the "+1" of `coin_dash_3d`.
  - [x] b) (done: `Depth3D`, `OcclusionQuery3D`, which the game answers, for example with a physics ray; `DistanceScale`) Depth: hide or fade an element behind a wall, optionally smaller with distance.
  - [ ] c) Interactive panels on a surface in the world (terminals, shop signs): [`docs/ui/WORLD_PANELS.md`](docs/ui/WORLD_PANELS.md). Needs render-to-texture in the 3D renderer. Large.

Open questions carried from `ui-roadmap.md`: iced maturity on the web and on mobile; text shaping, fonts and localization (shared with 4A.16, 2D text, above); the editor's own window and lifecycle versus the game's (answered by Phase 7: the game runs in its own process).

## Phase 7: Editor and live iteration

**Changed 2026-11-21:** the separate editor app (a second process over a local socket, `crates/editor`, `crates/editor-link`, [`docs/EDITOR.md`](docs/EDITOR.md)) is **deprecated**. The editor is now a plugin inside the game: `EditorPlugin` (feature `editor` of `efeengine-ui`) adds an Editor tab to the debug menu. The game process stays the authority and renders the scene itself, so there is no protocol and no viewport embedding. Rust still has no stable ABI, so Rust code changes still need a rebuild (7.6, 7.7). Design and steps: [`docs/IN_GAME_EDITOR.md`](docs/IN_GAME_EDITOR.md); scene format: [`docs/SCENES.md`](docs/SCENES.md).

| Change | How it applies | Restart? |
|---|---|---|
| `.efa` scripts, wasm and efa mods | the VM reloads them (`ScriptCache`, `reload_mods`) | no |
| Scene data (entities, components) | edited live in the in-game editor, saved to the scene file | no |
| Rust system bodies | Subsecond hot-patches the running game (7.6) | no |
| Component layouts, new types | rebuild, then restore the snapshot (7.7) | yes, made to look seamless |

- [ ] 7.1 **[S] Project layout.** A game project is a normal cargo crate that depends on `efeengine-core` at a pinned version: `Cargo.toml`, `project.toml` (scenes, start scene, targets), `src/` (Rust systems), `scripts/`, `mods/`, `assets/`, `scenes/`. _Done when_ `efeengine new mygame` creates a project that `cargo run` starts.
- [x] 7.2 **[S] Component schema export.** _Done: `engine/schema.rs` writes `<index>.efschema.json` next to the API index._ (Less important now: the in-game editor reads the registry directly.)
- [x] 7.3 **[S] Scene format and snapshots.** _Done as SCENES.md S1–S3: versioned RON scenes, `snapshot()` / `restore()`, `restart_snapshot()` / `restore_lenient()`._
- [x] 7.4 ~~Editor protocol (socket)~~. _Dropped with the separate editor app._
- [x] 7.5 **[S] In-game editor** ([`docs/IN_GAME_EDITOR.md`](docs/IN_GAME_EDITOR.md)). _Done: all four steps below._
  - [x] Step 1: Edit / Play / Pause / Step / Stop (Play snapshots, Stop restores unless "keep changes"), hierarchy, read-only inspector, selection outline.
  - [x] Step 2: editable fields, add / remove components, new / duplicate / delete / rename, undo / redo, scene save / load / new.
  - [x] Step 3: editor camera (pan, zoom, frame), click picking, move / rotate / scale gizmos with grid snapping, reparenting, optional separate editor window.
  - [x] Step 4: prefabs (SCENES.md S5), the scene's system list (S4.3), polish.
- [ ] 7.6 **[N] Hot-patching systems with Subsecond (Dioxus).** Run the scheduler's system calls through `subsecond::HotFn`, so systems registered with `add_system` pick up new code on the next frame. Only function bodies of the game crate can be patched; struct layouts, statics and engine crates cannot. Native first. **Start with a small test:** hot-patch one script_demo system and measure the cost per call. _Done when_ editing a system body changes the running game in under a second.
- [x] 7.7 **[S] Seamless restart.** When a change cannot be patched (a component layout, a new type), snapshot the scene, rebuild, restart the game and restore it, mapping fields by name, with added fields set to their defaults. The core part exists (`restart_snapshot`, `restore_lenient`, `EFE_RESTORE_SNAPSHOT`). _Done when_ adding a field to a component keeps the scene and the editor camera position. _Done: the in-game editor's "Rebuild & Restart" (`crates/ui/src/editor/restart.rs`, `EditorPlugin::rebuild_package`)._

### Editor UI and remote development

- [ ] 7.8 **[N] Finish the in-game editor UI.** Start with one complete screen and test it in the engine before designing the remaining screens.
  - [ ] Audit existing `efeengine-ui` widgets and editor panels. Map each Figma component to its Rust counterpart and list missing controls and states.
  - [ ] Define shared theme tokens in Figma and Rust for typography, colors, spacing, borders, radii and icons. Try Inter and JetBrains Mono, 12–13 px text, 16 px icons, 24–28 px controls, a 4 px spacing grid and an orange accent on dark panels. Check readability at desktop display scales.
  - [ ] Build reusable Figma components for buttons, icon buttons, checkboxes, dropdowns, numeric and vector fields, color pickers, property rows, inspector sections, trees, tabs, dock panels, splitters, context menus, asset cards and tooltips. Include hover, pressed, selected, focused and disabled variants where applicable.
  - [ ] Prototype the main workspace with a toolbar and play controls, hierarchy on the left, Scene/Game viewport in the center, inspector on the right, asset browser and console below, and a status bar. Test resizing and the detached native window.
  - [ ] Link the Figma frame and component specs for agent handoff via Figma MCP or exports. Implement the screen with the shared theme and compare native screenshots to the reference at matching sizes.
  - [ ] Verify the full workflow on a small map. Place a prefab, edit a component, undo and redo, save, reopen, play and stop. Check keyboard focus and selection across panels. Refine the design before expanding to animation and task views.

- [ ] 7.9 **[N] Remote development after the editor.** Run the game locally and use a web dashboard for control. Keep the working tree, agents, compilers and tests on the server. Build on [remote builds](docs/REMOTE_BUILD.md), [mod reload](docs/MOD_LOADING.md) and 7.7.
  - [ ] First demo — change a Büke behavior on the server, test and deliver the compiled mod to a development-only client plugin. Verify the running native game updates without a local build, keeps player position and health, and survives a failed update.
  - [ ] Add authenticated live updates for scene and prefab edits, assets and mods. Preview, accept or revert a version. For incompatible Rust changes, fetch a compatible native build and restore the scene and camera through the launcher.
  - [ ] Place markers in the native viewport. Send the scene, coordinates, stable object ID when available, screenshot, nearby entities, revision and task description to the dashboard. Support jumping back to a marker.
  - [ ] Let an agent inspect the scene, apply validated prefab or component edits, run gameplay tests and submit a preview. Show task progress, logs and revision history in the dashboard.

## Later: multiple windows (done)

- [x] `Engine::create_window(WindowDesc)` and `Commands::create_window` (id reserved at once): extra SDL windows natively, a canvas mounted in any HTML element (`web_element`), an existing canvas (`web_canvas`) or a box in `<body>` on the web.
- [x] Per-window size, scale, focus and fullscreen (`Windows`, `Ctx::windows`), `WindowId` on every `InputEvent`, new `Created` / `Closed` / `FullscreenChanged` events; pointer state per window, keyboard to the focused window; closing a secondary window removes it, closing the main one quits.
- [x] Cameras target a window (`Camera::target`, `RenderFrame::windows`); one wgpu device with a surface per window (`ExtraSurface::from_surface` natively, `for_canvas` on the web, WebGL2 through the copy path); the renderers and overlays run per window.
- [x] UI layers per window (`Layer::window`, `UiTree::layer_in`), one backend instance per window (web: a DOM layer element next to each canvas, iced: one renderer per window).
- [x] Web fullscreen desync fixed (`WindowEvent::FullscreenChanged`, native and web).
- [x] `examples/multi_window`; headless tests in `crates/core/tests/windows.rs` and `crates/ui/tests/windows.rs`.
- [x] On the web: windows inside the page (WebGPU, WebGL2) and browser popups (WebGPU only); browser tests in `examples/multi_window/tests/web`.
- Not supported: SDL mode (`SDL_Renderer`) draws the main window only; a `CustomRenderer` draws the main window only; scripts cannot target a window yet. Design as built: [`docs/MULTI_WINDOW.md`](docs/MULTI_WINDOW.md).

## Later: missing parts

| Area | What | Priority |
|---|---|---|
| Assets | `AssetServer` with handles; `std::fs` natively, async `fetch` on web; start with `include_bytes!`. The data side can start before Phase 4. | after Phase 3 |
| Audio | `crates/audio`: own mixer, `AudioBackend` trait (SDL3 native, AudioWorklet web, headless). Ogg Opus and Ogg Vorbis only. Plan: [`docs/AUDIO_PLAN.md`](docs/AUDIO_PLAN.md). | next big block |
| Video | `crates/video`: in-game playback of WebM (AV1 + Opus/Vorbis) only. Own demuxer + rav1d/dav1d natively, `HTMLVideoElement` on the web. Needs audio. Plan: [`docs/VIDEO_PLAN.md`](docs/VIDEO_PLAN.md). | after audio |
| Scripting | Moved to Phase 5. | after Phase 3 |
| Logging | Use `log` levels (`env_logger` is used as the log-crate logger on native). On a 1-core web build, use a direct logger instead of the worker logger. | soon |
| Profiling | `tracing`/`puffin` spans around each stage | later |
| Hot reload | Native file watcher for assets and shaders | later |
| Tooling | ✅ Done: `cargo xtask` (`xtask/`) is a Rust port of `build.py`, adding `serve` and `--host`. Still to decide: keep both, or delete `build.py` and `scripts/*.py`. | decide |
| Web publishing | GitHub Pages deploy using the `coi-serviceworker` workaround (Pages can't send COOP/COEP headers), or Netlify/Cloudflare using `_headers` | when there's something to show |
| Docs | Keep `structure.md` files current, write a "making a game" guide, more examples | ongoing |

## Later: physics with Rapier

- [ ] **[S] Physics plugins on [Rapier](https://rapier.rs)**, each in its own crate; no dependency in `crates/core` (guardrails 1 and 4). 3D is done, see [the note](docs/gamewiki/rust/physics3d.md).
  - [x] 3D (`crates/physics3d`, #12): bodies, colliders, step in `FixedUpdate` at `order::PHYSICS`, collision and sensor events, ray and shape casts, a character controller, collider lines as data. Works headless; compiles for the web. `examples/physics3d`, tests, wiki note.
  - [x] Fix: the character controller sinks into flat ground (#18).
  - [x] A script API for game scripts and mods (Büke), behind a namespace permission (#13): `physics3d`, [the note](docs/gamewiki/buke/physics3d.md).
  - [x] 2D (`crates/physics2d`, #14): the same parts in pixel units, one-way platforms, a character controller, a Büke namespace `physics2d`, `examples/physics2d`, [the note](docs/gamewiki/rust/physics2d.md).
  - [x] Joint components with limits, motors and breaking (#15).
  - [x] Continuous forces, impulses at a point, explosions, impact and contact data (#16).
  - [x] Draw colliders in the 3D view; a visual example with a web build, checked in a browser (#17).
  - [x] Multiplayer: the server simulates, clients show its result and predict only their own 2D character (`crates/net-physics`).
  - [ ] Determinism on more platforms: `enhanced-determinism` is measured (docs/reports/2027-01-01-physics-determinism.md): with it 19 of 19 scenes are bit-identical on x86-64 Linux and wasm32; Windows, macOS and ARM are not measured yet.
  - _Done when_ stacked boxes come to rest, a character walks up a slope and a sensor event reaches a Büke script, natively and in the browser.

## Later: networking with renet

- [x] **[N] [renet](https://github.com/lucaspoffo/renet) as a transport of `crates/multiplayer`.** Replication, prediction, rooms and system sides stay; renet goes below them, behind the `Transport` trait. The main gain is `renet_netcode`: authenticated, encrypted connections, which our own UDP transport does not have.
  - [x] Design first: map `Channel::Control` / `State` / `Input` to renet channels without two layers of reliability or fragmentation, and decide who issues the connect tokens.
  - [x] (done: WebSocket stays, `TransportMux` serves both) Browsers cannot use UDP. Keep our WebSocket transport for them, or evaluate the fork [renet2](https://github.com/UkoeHB/renet2) (WebTransport, WebSocket). One server must serve native and browser clients together.
  - [x] ([report](docs/reports/2027-01-01-transport-benchmark.md)) Run the existing transport and bad-network tests (`tests/rough_network.rs`) on it, and compare bandwidth, latency and CPU with our UDP transport.
  - [ ] Still open: decide whether our UDP transport stays. Then update `docs/MULTIPLAYER.md` and `docs/gamewiki/rust/online/multiplayer.md`.
  - _Done when_ `examples/net_game` runs over renet with encryption on, and a client without a valid token is refused.

## Later: navigation meshes

- [x] **[S] 3D navmesh, opt-in crate** ([#19](https://github.com/efex50/efeengine/issues/19)): bake from static scene geometry or `efeengine-physics3d` colliders (agent radius, height, step, slope); nearest point, A* with area costs, funnel smoothing, off-mesh links, moving obstacles; bake at load time or as an asset; debug drawing; Rust and Büke; native, headless and wasm32.
- [x] **[S] 2D navmesh** ([#20](https://github.com/efex50/efeengine/issues/20)): top-down polygons with holes, and platformer surfaces with jump, drop and ladder links computed from the agent's jump; the same query API, debug drawing, Rust and Büke.
  - [x] Design for both together: [2026-12-31-navigation.md](docs/reports/2026-12-31-navigation.md). One plugin crate `efeengine-navigation`; first authored graphs and meshes with queries, then assets and top-down, 3D baking, platformer.
  - [x] Version 0.1, authored navigation (`crates/navigation`, [NAVIGATION.md](docs/NAVIGATION.md)): waypoint graphs, polygon and platformer maps written by hand, A* with area costs, funnel smoothing, links, fixed work per tick, `nav` for Büke, debug drawing, `examples/navigation`. Baking came after it, see the next line.
  - [x] Baking for 3D ground, top-down and platformer maps, `.efnav` files and `efe-nav-bake`, agents, moving obstacles, holes around resting obstacles: [acceptance report](docs/reports/2027-01-01-navigation-acceptance.md). Not built: local avoidance between agents, a wall jump action of its own.

## Later: mod support

- [x] **Multiplayer system sides in mods.** Let mod authors, including Büke authors, mark each system as `Server`, `Client` or `Hybrid` within the same mod. Follow the [Rust side model](docs/MULTIPLAYER.md#the-side-model). _Built: `@server_system` and so on in Büke, `[[system]]` in `mod.toml`, package format 2, scheduling by role. A reload that changes only metadata works too._
  - [x] Preserve the side through packaging and hot reload. Keep existing untagged mods working.
  - [x] Test one mod with all three kinds on server, client and single-player, before and after reload. Each multiplayer role runs its own systems plus hybrid systems. With no role, all three run. _The acceptance suite covers Büke, EFA, C, Rust/Wasm, raw modules and the browser: [report](docs/reports/2027-01-01-mod-sides-acceptance.md)._

Found while writing a shader mod for a 2D game (`examples/ruin_blade/mods/arcane_sparks`, 2026-12-26), most useful first.

- [x] `engine.math`: `sqrt`, `floor`, `clamp`, `lerp` and the like; 32 functions, most of them compiled to VM instructions.
- [x] Sprite shader quads between the sprite layers. Now they are always above all sprites, so a wall cannot cover a spark. _Done: `layer` of the quad; in one layer sprites come first._
- [x] A shorter `engine.shader.draw_sprite`: it takes 18 numbers, because a host call from Büke has no keyword arguments, structs or several results. _Done: `draw_sprite(name, layer, pos, size, color)`, `draw_sprite_ex` for the rest._
- [x] Bit operators in Büke: `& | ^ ~ << >>` and their assignments; a shift count outside 0..63 traps.
- [x] A particle system in the engine for thousands of particles; a script manages a few hundred (256 cost up to 44% of the mod's budget). _Done: `crates/particles`, `engine.particles2d`; at most 8,192 per emitter, 32,768 in total._
- [x] Textures in 2D sprite shaders. _Done: `engine.shader.set_texture`, permission `shader.textures`._
- [x] Permission presets for `ModPolicy`: `PresetPolicy::restricted()`, `visual()` (also vertex and fragment shaders) and `trusted()` (also world, input, events, audio, UI, physics, compute shaders and `shader.loops`), chosen in one line, with single permissions added or removed and overrides per mod. File access is in no preset: the engine has none for mods.
- [ ] Try `arcane_sparks` on Android and on a real phone's browser.

**Idea, to research (2026-12-31, not decided): the script API in JavaScript on the web.** The functions that Büke gets (`engine.world`, `engine.input`, `ui`, `audio`, ...) are also given to JavaScript, so that a web game can have plugins in JavaScript, and a mod's own `.wasm`, run by the browser's engine instead of EFVM, uses the same bridge (see the owner decisions in [the design](docs/reports/2026-12-31-net-physics-mods.md)).

- The API index (`.efapi`) already lists names and types of all host functions: the JavaScript objects and a TypeScript `.d.ts` can be generated from it, like the C and Rust headers of today.
- To research:
  - The call path. Host functions take `Caller<ScriptHost>`, so today only an EFVM instance can call them. JavaScript has no such instance; its strings and bytes must be copied, `i64` and entity ids are `BigInt`.
  - When it runs: in the frame, on the main thread, between the script lanes. A mod's `.wasm` has its own memory, separate from the engine's shared memory. Measure the cost of one call and of a batch.
  - Safety. JavaScript in the page can reach the whole page (cookies, storage, network), whatever permissions the mod has, and an endless loop hangs the tab: EFVM's budget does not apply. So: plugins of the game's own author in the page; foreign ones only in a Worker or a sandboxed iframe, where every call is asynchronous (commands and events, not direct reads). A bare `.wasm` reaches only what it imports, so it is the safer form, but it has no budget either.
  - Content rules (CSP, `wasm-unsafe-eval`), hot reload and unload, and the same mod natively: JavaScript has no counterpart there, a `.wasm` can fall back to EFVM.
- First step: a prototype with five functions (`log`, `input`, read and write one component, one event), one JavaScript plugin and one `.wasm` mod, with measured call cost against EFVM.

**Idea, to research (2026-12-31, not decided): the editor as mods in Büke.** The in-game editor (`crates/ui/src/editor`, about 7,400 lines of Rust) becomes a set of `.efmod` packages on a small Rust core.

- For it: panels change without a compile (hot reload), a game or a user adds or replaces a panel like any mod, and the editor becomes the hardest test of the mod API; what the editor needs, large mods need too.
- Missing in the script API today: a list of the entities, components and fields with names and types at run time (`engine.world` works with a component the script already knows), reading and writing any field by that list; undo groups; scene, prefab and asset files; pause and step; editor camera, picking and gizmo lines; UI: tree and list with scrolling, tabs, docking, drop-down, colour field, drag and drop.
- To research: speed with thousands of entities in the hierarchy (budget, only visible rows); an error in an editor mod must not lose unsaved work; an own permission (`editor.*`), because these functions can change everything and write files.
- Recommendation: a hybrid. Rust keeps the core (undo log, scene files, picking, gizmos, field access) and offers it as the `editor` namespace; the panels are Büke mods. All in Büke would move time-critical and data-critical code into scripts without a gain.
- First step, when editor work starts again: add the run-time type list and write one panel, the inspector, as a mod; compare lines, speed and reload time with the Rust one, then decide.

## Bugs to fix along the way

- [x] (fixed) net_game: scores of five digits run out of the right side of the score list (seen with bots after a day of play).
- [x] GLES on Android: the surface has no sRGB format, so colours were too dark. Fixed with one encode pass on such surfaces (`render/srgb_blit.rs`); tested with a forced non-sRGB target, not yet on a phone.
- [x] Mods: a `frame()` call, an entity script and a scalar call between mods no longer allocate (`crates/core/tests/script_allocs.rs`). Calls that copy strings, bytes or structs between mods still do.
- [x] core: `scripting/load.rs` and `scripting/mod.rs` no longer import each other.
- [ ] core: import cycles left in `scripting`: `host.rs` with `buke_rt.rs`, `buke_tasks.rs` and `provides.rs`, and `mod.rs` with the submodules that extend `Scripting` (guardrail 3).
- [x] Engine source files over 1,000 lines are split (guardrail 2). Still over it: 12 test files, two generated `api.rs` of example mods and `crates/editor/src/main.rs` (no longer developed).
- ~~efepages: a read or write that ends exactly on a page boundary across several pages drops the last page~~ fixed (regression tests in `crates/efepages/src/lib.rs`).
- ~~efescript: operand-decoding bugs and `todo!()` opcodes~~ gone with the legacy VM (efescript E3.6).
- ~~calc: integer division by zero panics~~ fixed (returns `DivisionByZero`; regression tests added).
- ~~Renderer bugs (shared uniform buffer, missing `webgl` feature, no surface-error handling)~~ fixed (4A.2–4A.9).

## Notes

- **Borrowing code from Bevy.** Bevy is dual-licensed MIT OR Apache-2.0, so we may copy or adapt its code (change detection, scheduling ideas, reflection) as long as we keep its notice:
  - Put a header on every file or block that is copied or closely adapted: `// Adapted from Bevy (https://github.com/bevyengine/bevy), <path> at <commit>, MIT OR Apache-2.0, Copyright (c) Bevy contributors.`
  - Keep a `THIRD_PARTY_NOTICES.md` at the repo root listing each source, plus Bevy's MIT license text.
  - Ideas without copied code need no notice, but a "see also" link in the doc comment helps readers.
  - efeengine is MIT (`LICENSE`); Bevy and hecs are used under their MIT option.

- **Rewriting the build script in Rust (`xtask`).** A native-only binary crate `xtask/` with the same commands as `build.py`, run as `cargo xtask` through a `[alias] xtask = "run --package xtask --"` entry in `.cargo/config.toml`. Manifests would be parsed with `cargo_metadata`/`toml`, and the COOP/COEP dev server is about 100 lines on `TcpListener` (or use `tiny_http`). That gives one language for the whole repo with no Python dependency. The costs: more code, a few seconds to compile it on first use, and it must be excluded from wasm checks.
  Suggested crates (they're built only when you run `cargo xtask`, so they don't affect the engine or wasm builds):
  - `clap` (derive) for subcommands and flags;
  - `tiny_http` for the COOP/COEP dev server, with no async runtime;
  - `dialoguer` for the arrow-key example and native/web menu;
  - `cargo_metadata` for examples and the target dir;
  - `anyhow` for errors;
  - optionally `notify` for a rebuild-on-change `watch` command.
