# efeengine-core

The core library of the efeengine game engine. It provides `Engine` (windowing, logger, wgpu or native SDL_Renderer graphics, an `efecs` (`hecs`) `World` with built-in components, a `TypeRegistry` of script-visible layouts, deferred world/engine `Commands`, per-frame input state and filters, resources, typed events, scenes/prefabs/editor reflection, and a hybrid sequential/parallel system schedule), `EngineConfig` and one-shot `StartupConfig`, an engine-owned message queue plus a global queue for JS and workers, a platform-neutral input system (keyboard, mouse, touch, IME text editing, gamepads, window events), a fixed-timestep frame loop, a headless mode for tests and API/schema export, a cross-platform runtime-resizable thread pool (native threads or wasm Web Workers), the `efevm` scripting/mod runtime (with optional Cranelift JIT and `.efa`/`.wasm` loading), and the `prelude` that games import. A game crate depends on `efeengine-core` and uses `#[main]` from `efeengine-macros`. Rendering splits extraction from drawing: `Stage::RenderExtract` builds a plain-data `RenderFrame` (`Frame2D` / `Frame3D` per window), drawn by a `Renderer2D` (default `SpriteRenderer`) and an optional `Renderer3D`, or a `CustomRenderer`, followed by `RenderOverlay` and `Draw2DOverlay` passes.

## At a glance
| | |
|---|---|
| Path | `crates/core` |
| Kind | library, `crate-type = ["cdylib", "rlib"]` (`cdylib` is consumed by `wasm-bindgen`), edition 2024 |
| Depends on (workspace) | `efeengine-macros` (`crates/core/macros`), `efecs` (`crates/efecs`, forked `hecs`, imported and re-exported as `hecs`), `efevm` (`crates/efevm`, bytecode VM, `StructDesc`/`FieldDesc`/`Prim`, `HostRegistry`, `ApiIndex`), `efemod` (`crates/efemod`, reader only on the engine path; `[dev-dependencies]` enables `write` for tests), `efa` (`crates/efa`, optional, enabled by default via `efa` feature), `efevm-jit` (`crates/efevm-jit`, native optional via `jit`), `efe-wasm` (`crates/efe-wasm`, native optional via `wasm-mods`), `buke` (`crates/buke`, optional via `buke`, on by default: Büke compiler used by `ReplSession` and `load_buke`), `buke-rt` (`crates/buke-rt`, optional via `buke`, on by default: shared Büke heap, GC, formatting and `buke.*` host registrations) |
| Used by | Workspace crates: `crates/editor-link`, `crates/ui` (`efeengine-ui`), `crates/world-ui` (`efeengine-world-ui`). Examples: `coin_dash`, `coin_dash_mods`, `coin_dash_scripts`, `coin_dash_wasm`, `custom_renderer`, `editor_demo`, `input_test`, `multi_window`, `script_demo`, `test_example`, `ui_demo` (plus `xtask`) |
| Key external deps | Cross-platform: `wgpu` 30.0.2 (plus `webgl` on `wasm32`), `glam` 0.34.3 (`bytemuck`), `bytemuck` 1.25.2 (`derive`), `flume` 0.12.0 (`default-features = false`, `spin`), `thiserror` 2.0.21, `serde` 1.0.229 (`derive`), `serde_json` 1.0.145 (component schema export and tests), `ron` 0.12.3 (scenes and prefabs), `blake3` 1.8.7 (`std`), `miniz_oxide` 0.9.1 & `crc32fast` 1.5.5 (PNG decoding), `once_cell` 1.21.4, `raw-window-handle` 0.6.2, `log` 0.4.35. Native only: `sdl3` 0.22.1 (`raw-window-handle`), `sdl3-sys` 0.7.3, `pollster` 1.0.2, `env_logger` 0.11.11; Windows build-dep `vcpkg` 0.2.15. Wasm32 only: `wasm-bindgen` 0.2.130, `wasm-bindgen-futures` 0.4.80, `serde-wasm-bindgen` 0.6.5, `web-sys` 0.3.107, `js-sys` 0.3.107, `console_error_panic_hook` 0.1.7, `console_log` 1.1.0, `gloo-timers` 0.4.1, `ts-rs` 12.0.1 |
| Targets | native (SDL3 window + wgpu or `SDL_Renderer`) and `wasm32-unknown-unknown` (DOM canvas + WebGPU/WebGL2, Web Worker pool) |
| Features | `default = ["efa", "buke"]`; `efa` (enables `dep:efa` for runtime `.efa` and folder-mod compilation); `buke` (`dep:buke`, `dep:buke-rt`; Büke runtime support: `buke.*` host functions, `BukeHeap`, the yield-triggered precise GC and the REPL); `wasm-mods` (`efa`, `efa/wasm`, `dep:efe-wasm`; native dev-time `.wasm` mod translation); `jit` (`dep:efevm-jit`; native Cranelift script JIT); `aot` (`jit`; run modules the game compiled in its build script with `efevm-aot`, `docs/JIT.md`); `debug_log` (enables `debug_*` logging helpers); `static` (`sdl3/build-from-source`, `sdl3/static-link`) |
| Tests | Unit tests across `src/` (`lib.rs`, `engine.rs`, `config`, `events`, `resources`, `time`, `types`, `components`, `schedule`, `parallel`, `log`, `windows`, `thread_pool`, `input/{keys,state,gamepad}`, `window/{headless,sdl_impls}`, `render/{draw2d,draw2d_wgpu,debug_draw,extra_surface,gpu,layers,offscreen,png,quads,sdl_draw2d,sprite_renderer,surface_format}`, `scripting/{mod,cache,load}`), doctests (`engine.rs`, `types.rs`, `window/mod.rs`), and 36 integration test files in `tests/` (including `render2d_layers.rs` and `quads_alloc.rs`; see Layout) |

## Layout
```text
crates/core
├── Cargo.toml            package metadata, features, per-target deps, Windows vcpkg metadata
├── benches/mods.rs       `harness = false` bench: mod dispatch, host calls, cross-mod calls, `.efmod` loading, frame and resource lookups; `--check` limits run by `.github/workflows/bench.yml` (`cargo bench -p efeengine-core --no-default-features --features efa,buke --bench mods -- --check`)
├── build.rs              Windows only: locates SDL3 via vcpkg (`VCPKGRS_DYNAMIC=1`); no-op elsewhere
├── LICENSE
├── structure.md          this file
├── macros/               `efeengine-macros` proc-macro crate (see `macros/structure.md`)
├── shaders/
│   └── video.wgsl        textured quad sampler (unused placeholder)
├── src
│   ├── lib.rs            `extern crate self as efeengine_core`, domain facades (`math`, `render`, `input`, `scripting`, `mods`, `cache`, `ecs`, `window`, `clipboard`, `thread`, `log`), crate re-exports, wasm `zort` export, `Message` JSON shape test
│   ├── prelude.rs        everyday imports (`Engine`, `EngineConfig`, `Stage`, `Ctx`, `ParCtx`, `Plugin`, built-in components, `#[main]`, `#[script_component]`, `#[derive(Component)]`, `#[derive(ScriptType)]`, `hecs`, `glam`, input/log helpers, `wasm_bindgen` on wasm)
│   ├── engine.rs         `Engine`, `EngineState`, `Lifecycle`, `WASM_PATH`; the `impl Engine` blocks live in the files below
│       ├── init.rs        `new` / `with_config`, built-in components and systems, `EFE_API_EXPORT` argument
│       ├── systems.rs     systems, plugins, parallelism
│       ├── registration.rs component / host function / event registration, API index export
│       ├── mod_api.rs     script and mod load / reload / unload
│       ├── access.rs      world, resources, textures, time, input, input filters
│       ├── control.rs     lifecycle requests, messages, command application
│       ├── frame.rs       `run_stage`, `frame`, `run_frames`, `tick`
│       ├── loops.rs       `game_loop`: native loop, web rAF loop, capture entry
│       ├── window_ops.rs  secondary windows and window events
│       ├── render_api.rs  renderers, overlays, GPU hooks (`client`)
│       ├── graphics.rs    `init_graphics` (`client`)
│       ├── surface.rs     window surfaces and per-frame rendering (`client`)
│   └── engine
│       ├── config.rs     `EngineConfig`, `StartupConfig`, `Threads`, `GpuMode`, `GraphicsMode`, `GraphicsBackend`, `ScriptBackend`, `JitConfig`, `set_startup_config`, `startup_config`, Android `__start_from_android`
│       ├── capture/      offscreen capture (native): `run`, `screenshot`, `CaptureConfig` (`EFE_CAPTURE*`), input `Script` (incl. relative `look`), video / WAV sinks, `AudioTap` (`docs/CAPTURE.md`)
│       ├── error.rs      `EngineError` (`Window`, `Graphics`, `Config`, `ThreadPool`), `EngineResult`
│       ├── time.rs       `Time`: clamped delta (`MAX_DELTA` = 0.25 s), `clear_delta`, elapsed, frame counter, fixed-step accumulator & alpha
│       ├── resources.rs  `Resources` type map with per-resource change ticks (`Res`, `ResMut` stamps on `DerefMut`)
│       ├── events.rs     double-buffered `Events<T>` (`send`, `extend_readable`, `update`) and type-erased `EventRegistry`
│       ├── parallel.rs   `Executor` (pool-backed parallel batch runner), `Access`, `ParCtx` (checked queries, change ticks, `par_for_each`, `res_changed`, `game_input`), `ParCommands` (unit tests in `parallel/tests.rs` and `parallel/payload_tests.rs`)
│       ├── schedule.rs   `Schedule` (lazy sort by `(order, idx)` + parallel batching), `SystemEntry` (`.order()`, `.name()`, `.enabled()`, `.run_if()`), re-exports `schedule/ctx.rs`
│       ├── schedule/     `ctx.rs` (`Stage`, `Ctx`, `RunCtx`, `RunIf`, `System`, `ParSystem`, `ScheduleCommands`, `PendingSystem`, `ScheduleError`), `tests.rs`
│       ├── order.rs      stage order constants (`INPUT` -1000, `EARLY`, `SCRIPTS`, `USER` 0, `PHYSICS` 500, `TRANSFORM` 900, `LATE`)
│       ├── plugin.rs     `Plugin` trait (`name`, `dependencies`, `build`), `PluginError`
│       ├── commands.rs   `Commands` (`EngineCommands` alias), `EngineCommand`, `EngineTask`, queued `WorldOp`s and `ScheduleOp`s, `apply`, `append`
│       ├── components.rs built-in components: `Transform`, `Velocity`, `MeshHandle`, `TextureHandle`, `Camera`, `Sprite`, `NineSlice2D` (`components/nine_slice.rs`), `Visibility`, `EditorId`, `Parent`, `GlobalTransform`, `Transform3D`, `GlobalTransform3D` (the last two in `components/spatial.rs`) (all `#[script_component]`), plus Rust-only `EditorOnly`, `Children`, `Name`
│       ├── types.rs      `ScriptType`, `ComponentInfo`, `ScriptField`, `ScriptBool`, `TypeRegistry`, `TypeEntry`, `DynComponent`/`DynView`/`DynComponentMut`/`DynViewMut`, `CompError`, `TypeError`, `entity_to_bits`/`entity_from_bits`
│       ├── wire_vec.rs   canonical `BukeVec2..4` (`f64`) wire vector registration, layout validation and guest memory read/write helpers (re-exported from `efeengine_core::scripting`)
│       ├── inspect.rs    tool/editor reflection: `EntityRow`, `EntityData`, `InspectedComponent`, `editable_entities`, `inspect_entity`, `set_component_field`, `addable_components`, entity tree capture/spawn/duplicate/delete
│       ├── scene.rs      facade of the scene modules: global systems, scene capture/load/switch/restore
│       ├── scene/        `capture` (world to file), `load` (file to world, switching, system list), `snapshot`, `restart` (`RestartSnapshot`, `RestoreSnapshotPlugin`), `state`
│       ├── scene_format.rs, scene_format/  data shared by scenes and prefabs: `Scene`, `SceneEntity`, `SceneValue`, `SceneError`, the component codec, `Prefab`, `PrefabInstance`
│       ├── scene_files.rs  `SceneFiles` byte source of scene and prefab files, `SceneFileSource` resource
│       ├── prefab.rs     versioned RON `Prefab` (`PREFAB_FORMAT = 1`), `PrefabInstance`, `PrefabApplyReport`, prefab directory/registry, placement with overrides, capture/link/unpack/propagation
│       ├── schema.rs     JSON component schema export (`"format": "efe-schema"`, `Engine::schema`, `export_schema`, `schema_path`)
│       ├── flags.rs      `enum Flags { Flag(String) }` unused placeholder
│       ├── messages.rs   global `MESSAGE_SYSTEM` flume channel, `Message` enum, `send_message`, `message_sender`, `recv_messages`, wasm `send_message` export
│       ├── log.rs        `Logger` trait, `LogMsg`, dedicated-worker global logger (`global_*`, `debug_*`, `set_global_logger`), SDL / console / `LogCrateLogger` (also Android logcat) backends
│       ├── transform.rs  `capture_previous_transforms_3d` (`FixedUpdate`), `velocity_system` (`FixedUpdate`), `propagate_transforms` (`PostUpdate`, 2D and 3D with optional `PreviousTransform3D` interpolation); `transform/hierarchy.rs`: the shared `Parent` walk and `Children`
│       ├── windows.rs    `Windows` and `WindowState` (per-window size, scale_factor, focused, fullscreen, hidden, `safe_insets`; `WindowActivity` Focused/Unfocused/Hidden via `WindowState::activity()` / `Windows::activity()`, fed by `WindowEvent::Hidden`)
│       ├── input.rs      declares and re-exports `input/*`
│       ├── input
│       │   ├── capture.rs  `InputCapture` (`pointer`/`keyboard` UI capture flags), `GameInput` (filtered view respecting capture and per-press ownership)
│       │   ├── events.rs   `InputEvent` (with `captured`), `InputEventKind` (incl. `TextEditing`, `Window`), `WindowEvent` (incl. `PointerLockChanged`), `WindowId`, `WheelUnit`, `TouchPhase`
│       │   ├── filter.rs   `InputFilter` trait and `Filter` (`Pass` / `Captured`)
│       │   ├── gamepad.rs  `GamepadState`, `Gamepad`, `GamepadId`, `GamepadButton`, `GamepadAxis` (per-frame snapshot)
│       │   ├── keys.rs     `KeyCode`, `Key`, `NamedKey`, `Modifiers`, `ElementState`, `MouseButton`
│       │   └── state.rs    `InputState`: pressed/just_pressed/just_released, per-window pointer, focus & pointer lock (`is_cursor_grabbed`, `is_cursor_grabbed_in`), wheel, touches, text, modifiers, `game_input()`
│       ├── render
│       │   ├── mod.rs              `Gpu`, `Target`, `Renderer2D`, `Renderer3D`, `CustomRenderer`, `RenderOverlay`, `Draw2DOverlay`, `Overlay2D`, `OverlayTextures`, `OVERLAY_TEXTURE_BASE`, `ClearRenderer`
│       │   ├── renderers.rs        `Renderers` slot container and pass order (custom, or 3D then 2D; secondary window clear fallback)
│       │   ├── android_surface.rs  (android) `AndroidSurface`: owns an `ANativeWindow` ref alongside `wgpu::Surface`
│       │   ├── gpu.rs              `GpuContext` (wgpu `Instance`, `Adapter`, `Device`, `Queue`, main + secondary surfaces; Android surface drop/recreate; `base_limits_for`; activates `SrgbBlit` when surface offers no sRGB format or view)
│       │   ├── extra_surface.rs    `ExtraSurface` / `SurfaceFrame` (secondary window surfaces; Direct `wgpu::Surface` with optional `SrgbBlit`, or WebGL2 CPU-readback Copy path)
│       │   ├── srgb_blit.rs        `SrgbBlit` offscreen `Rgba8UnormSrgb` target + single fullscreen linear->sRGB encode pass for non-sRGB surfaces (e.g. Android GLES)
│       │   ├── surface_format.rs   which surface format is configured, which view is rendered through, and `needs_srgb_bridge`
│       │   ├── frame.rs            `RenderFrame`, `WindowFrame`, `Frame2D` (includes `quads: Arc<QuadList>`), `Frame3D`, `CameraView`, `SpriteInstance`, `MeshInstance`, `Frame3DData`, `RenderWarnings`
│       │   ├── quads.rs            `Quad2D` (56-byte `Pod`), `QuadStyle`, `QuadBatch`, `QuadList`, `Quads2D` resource, `MAX_QUADS_PER_FRAME`
│       │   ├── layers.rs           `LayerStep`, `layer_steps` merge, `SpriteLayerHook` trait, `quads_extract` system (`order::LATE`)
│       │   ├── camera3d.rs         `camera_matrices_3d`, `CameraError` (3D-posed perspective cameras)
│       │   ├── extract.rs          `render_extract` system, `camera_matrices`, per-window camera selection (`EditorOnly` cameras preferred), `extract_sprites` (expanding `NineSlice2D` panels)
│       │   ├── nine.rs             shared `nine_slice` geometry (`NineSlice`, `NineEdges`, `NinePart`, `MAX_NINE_PARTS`)
│       │   ├── draw2d.rs           `Draw2D` trait, `DrawList`, `DrawCommand`, `DrawState`, `Vertex2D`, `Rect`, `RectI`, `Blend`, `Filter`
│       │   ├── draw2d_wgpu.rs      `GpuTextures` shared texture table (`view`, `generation`), `WgpuDraw2D`
│       │   ├── draw2d.wgsl         WGSL shader for `WgpuDraw2D`
│       │   ├── debug_draw.rs       `DebugDraw2D` resource (world and screen lines/rects/circles; 1-frame lifetime)
│       │   ├── overlay2d.rs        `Overlays2D` runner (shared between wgpu and SDL modes, manages `OVERLAY_TEXTURE_BASE` uploads)
│       │   ├── sprite_renderer.rs  `SpriteRenderer` (default `Renderer2D`, `render_with` + `SpriteLayerHook`, layer-merged instanced sprites, lazy `Quad2D` pipelines per blend + `WgpuDraw2D` pass)
│       │   ├── sprite.wgsl         WGSL shader for `SpriteRenderer`
│       │   ├── quad.wgsl           WGSL shader for world-space `Quad2D` batches
│       │   ├── sdl_draw2d.rs       native `SdlDraw2D` (also uploads `TextureChanges::yuv` into `IYUV` streaming textures with `SDL_UpdateYUVTexture`, colour space from the frame's matrix/range), `SdlSpriteRenderer`, `SdlMode` (2D fallback on `SDL_Renderer`)
│       │   ├── offscreen.rs        native `OffscreenGpu`, `encode_png`, `write_png`
│       │   ├── png.rs              pure-Rust PNG decoder (`Image::from_png`, `PngError`)
│       │   └── textures.rs         `Image`, `YuvImage` (8-bit I420 frame), `Textures` (CPU images; ids + sizes only for GPU handles; `replace_yuv` queues planar YUV frames for SDL mode), `GpuAttachments` (main-thread staging of GPU textures from `GpuPrepare`, an `Engine` field; the engine forwards them via `attach_gpu_texture` to renderers and 2D overlays), `TextureChanges` (`added`/`updated`/`yuv`/`patches`/`removed`; `yuv` is SDL-only, `patches` are `TexturePatch` sub-rectangles from overlays), `TextureError`
│       ├── scripting
│       │   ├── mod.rs              `Scripting`, `Send`/`Sync` compile-time assertions, cached topology/event-size tables and reusable `Arc<FrameView>` / lane hosts, public re-exports
│       │   ├── types.rs            leaf shared types (`ModuleId`, `LogLevel`, `LogLine`, `Script`, `SpawnedBy`, `ScriptEvent`, `ScriptEventError`, `ScriptError`, `ModuleInfo`, `ScriptReloadPolicy`, `ScriptStats`, `CodeStats`, `Grant`, `PackageInfo`, `ModError`, `REPL_MODULE`, defaults, `monotonic_now`, `is_buke_ns`, `is_canonical_wire_vec`, `same_layout`) with no sibling imports
│       │   ├── native.rs           JIT / AOT backend attachment, `register_aot`, `runs_on_aot`
│       │   ├── host.rs             `ScriptHost`, dense lane slots via `module_owner`, world/event/log host APIs (submodules in `host/`: `slot.rs` for `CallResults`/`Watch`/`ModuleSlot`/`RunError`/`FrameView`/`format_trap`, `run.rs` for `CopyIn`/`ProvideCall`/take-run-restore re-entrancy guard/`drive`)
│       │   ├── api_engine.rs       `engine.{world, script, random, input, time, events, log, mods, native}` host functions
│       │   ├── external_provider.rs safe D3 seam (`ExternalProvider`, `ExternalProviderFactory`, `ApprovedLibrarySource`, `ApprovedProviderRequest`, `ProviderError`, `ProviderStats`, `compare_descriptors`, `check_dependent_provide_compat`, `prepare_provider`)
│       │   ├── external_provider/call.rs ABI v1 call marshalling, full input/output validation, accounting/stats, `engine.native.{load, unload, loaded, call}` glue
│       │   ├── external_provider_tests.rs D3 unit tests with mock provider (embedded/external locations, atomic prepare, copy/validation/accounting/stats)
│       │   ├── external_provider_tests/glue_and_holes.rs Büke typed calls, `engine.native` glue, reload/rollback, folder consent & `.wasm` hash tests
│       │   ├── api_engine_math.rs  `engine.math` scalar `f32` host functions (trigonometry, rounding, interpolation, roots, exponents, logs, angles, constants)
│       │   ├── mods.rs             `ModOptions`, `load_module`, `load_mod`, `unload`, `unload_cascade`, `reload_module` (clears per-module warning dedup keys on reload)
│       │   ├── mods/watch.rs       `check_reload`, `watch`, `watch_inner`, `watch_source`, `check_watches` (refuses package slots in raw watch paths; cascades `watch_package` reloads to folder dependents)
│       │   ├── components.rs       mod-defined `[[meta.component]]` parsing/layout (`ModComponent`), dynamic registration, swap stash & migration
│       │   ├── packages.rs         `.efmod` package loading (`ModPolicy` with `drain_warnings`, `exact_namespaces`, and `approval`, `DefaultPolicy`, `LoadReport`, `Reloaded`, `UnloadReport`, `direct_dependents`, `rebuilt`, `read_built_at`, `prepare_or_refuse_external`, `reload_package_parsed`/`reload_package_inner`, final-gate `refuse_format3`; exact `engine.shader` exemption via `efemod::is_shader_ns`)
│       │   ├── packages/assets.rs  `route_assets` (reserved names, `AssetHandler::check_package`, per-asset `check`), `commit_assets` (`commit_granted`), `release_assets`, `release_module`, `add_asset_handler`
│       │   ├── packages/capabilities.rs engine-written capability catalog (`NATIVE_PERMISSION`, `RiskLevel`, `CapabilityInfo`, `capability_catalog`, `capability_info`)
│       │   ├── packages/consent.rs content-bound consent (`NativeMode::{Off, WasmOnly, InProcess}`, `ApprovedDependency`, `ConsentDecision`, `BoundConsent`, `ConsentError`, `ApprovalPolicy`, `approve_mod`, free fn `load_approved_mod`, `preflight_consent_and_native`, `check_native_folder_consent`)
│       │   ├── packages/consent_codec.rs strict format-v1 JSON persistence codec for `BoundConsent` (`MAX_CONSENT_BYTES`, no paths/personal data, uses `efe_native_abi::json::parse`)
│       │   ├── packages/native_select.rs single-point D5 selection (`NativeBackend`, `NativeSelection`, `NativeSelectionReason`, `select_native_backend`, `select_for_negotiate`, `may_bypass_folder_precheck`, `refuse_format3`) with matrix tests covering browser, `WasmOnly`, `Off`, missing target, `required`, and `InProcess`
│       │   ├── packages/consent_tests.rs D0 acceptance tests: catalog, `approve_mod`, persistence fuzz/limits, hash/library/dep binding, preset isolation, distinct errors, and all 9 load paths
│       │   ├── packages/fingerprint.rs `BehavioralFingerprint` over module bytes, ordered `systems`, `module.roots`, `id`/`version`/`api_version`/`game`, dependencies, canonical `[meta]`, permissions and `user_provided`
│       │   ├── packages/folder.rs  `folder_index`, `peek_folder`, `folder_hash` (always keeps native descriptor/libraries even for `.wasm` builds), `build_folder` (resolves `[native]`, augments `.wasm` fallbacks, validates exact fallback match or full consent on the built package)
│       │   ├── packages/preset.rs  `PresetPolicy`, `Preset` (`Restricted`, `Visual`, `Trusted`; exhaustive `allows_shader`), `ModOverride`: one-line preset policies with `.game`/`.with`/`.without`/`.for_mod`, unknown-name checks, limit overrides, and refusal reporting
│       │   ├── packages/sources.rs `Origin`, `check_sources`, transitive fixed-point `rebuild_dependents` (skips unchanged behavioral fingerprint + grant), `watch_package`, `reload_package`, `log_package_reload`
│       │   ├── packages/native_refuse_tests.rs unit tests verifying no preset grants `native`, unapproved format 3 packages/folders fail as `"not approved"`, and approved ones hit `"this build has no native loader"`
│       │   ├── packages/systems_pack_tests.rs  unit tests verifying `build_folder` system-side parity across EFA/Wasm/Büke, stale cache behavior, and A4 refusal
│       │   ├── provides.rs         section 13 provide trampolines, precomputed `ProvideMeta` (with optional `external_fn` and readable `unavailable_msg` for unavailable optional native stubs), zero-alloc scalar fast path, pooled `ProvideScratch` (with lazily allocated 1 MiB `ext_output`) and left-to-right 8-aligned copy ABI
│       │   ├── system.rs           `script_system` (first in `Update`, `init`/`frame`/per-entity `entry`, cached parallel lanes, inline single-thread dispatch, `entry_targets` cache)
│       │   ├── stamp.rs            what the native hot-reload watchers compare (mtime, length, digest of recent files)
│       │   ├── load.rs             `Engine::load`, `load_input`, `LoadInput`, `Loaded`, `LoadError`, `ModSource`, `ModItem`, `ModBody`, native `DirSource`, `AssetHandler` (`check_package`, `commit_granted` defaults)
│       │   ├── reload.rs           `reload_mods`, `reload_mod`, `unload_mods`, transitive dependent swap, rollback, surviving `Script` rebinding
│       │   ├── cache.rs            `ScriptCache`, `CacheConfig`, `CacheDir`, `CacheStats`, `CACHE_FORMAT` (memory + persistent `.efvm`/`.deps` caches: `cache/disk.rs` verification, `cache/disk/files.rs` native files, `cache/store.rs` a prewarmed `UserStorage`; unit tests in `cache/tests.rs`)
│       │   ├── buke_meta.rs     # `module.roots` (BKRM v1/v2) decoding, validation, `load_module_with_meta`, `reload_module_with_meta` (refuses package slots) and hot reload checking metadata first
│       │   ├── buke_rt.rs          thin adapter over `buke-rt`: re-exports, `buke_quota`, `BukeHost` (heap, roots, meta, tasks, logical time) for `ScriptHost`, `Script.state` roots, `drive_host_gc`, log flushing, `Scripting` accessors
│       │   ├── buke_tasks.rs       thin adapter for cooperative tasks (§8.3-§8.7): `SlotTasks`, `module_uses_tasks` (call-site check), `run_module_tasks` (cancel invalid owners, rooted ready batch, shared budget), `run_script_entry` (staged spawns), zero-alloc `DriveOutcomeBuf` + `drive_host_buke`
│       │   ├── buke_api.rs         thin adapter calling `buke_rt::register_with_owner(r, OWNER)` (`buke` namespace v1, owner `engine`)
│       │   └── repl.rs             `ReplSession` (session-owned heap moved into `$repl` while an eval runs, pinned session `Dict`), `eval(cx, src)` / `eval_engine(engine, src)`
│       ├── window
│       │   ├── mod.rs              `InnerWindow` trait, `CursorIcon`, `WindowDesc`, `WebTarget`, `GameWindowManager` (drop-order safe, event injection)
│       │   ├── clipboard.rs        `clipboard_text` / `set_clipboard_text` (SDL on native, fallback store when SDL video is down, unsupported on web)
│       │   ├── headless.rs         `HeadlessWindow` (all targets)
│       │   ├── sdl_backend.rs      native `SdlWindowManager` (multi-window, event pump, text input, cursors)
│       │   ├── sdl_impls.rs        SDL scancode/keycode/modifier/button conversions
│       │   ├── web_backend.rs      wasm `WebWindow` (in-page canvas windows, DOM listeners, DPR & size sync, `canvas_of`, pointer lock, delegates popups and gamepads)
│       │   ├── web_gamepad.rs      wasm `navigator.getGamepads()` standard-mapping polling
│       │   ├── web_impls.rs        DOM `KeyboardEvent` helpers, `preventDefault` policy, `is_editable_target` (skips inputs and `[data-efui-layer]`), `embedded`, `call_tolerated`
│       │   ├── web_input.rs        shared wasm input queue (`Shared`), `Listener` guard, plain-data pointer/wheel/key/composition handlers
│       │   ├── web_popup.rs        wasm `PopupManager` (`WebTarget::Popup` over `OffscreenCanvas` `postMessage`, activation retry, lifecycle polling, origin/source checks)
│       │   └── web_popup_proto.rs  pure popup protocol, `canvas_resize_event`, input-data conversions, origin validation, and activation state machine (unit-tested natively)
│       └── thread_pool.rs          sizing and event-worker adapter over `efeengine_platform::thread`
└── tests
    ├── api_index.rs                registered host fns/types/events/mods appear in `ApiIndex`
    ├── buke_e2e.rs                 Büke end to end: `.buke` programs compiled, loaded and run on efevm
    ├── buke_fstring.rs             f-strings end to end (file modules, `@script`, REPL, format specs, quotas, budget, GC stress)
    ├── buke_fuzz.rs                Büke frontend and codegen fuzzing
    ├── buke_gc.rs                  `BukeHeap` quotas and the yield-triggered precise GC
    ├── buke_rt_parity.rs           `runtime_engine_parity`: standalone `buke-rt` vs `Engine` (interpreter and JIT)
    ├── buke_tasks.rs               P11 cooperative task and lifecycle tests (GC roots, ready batch, frame ordering, shared budget, script cancellation, reloads, permissions, paused time, caps, missing waiter maps, interpreter/JIT)
    ├── buke_repl.rs                `ReplSession` evaluations across inputs
    ├── change_detection.rs         `Changed`/`Added` via `Ctx::query` & `ParCtx::query`, command ticks, `engine.world.changed`/`tick`
    ├── components_derive.rs        `#[script_component]` and `#[derive(Component)]`
    ├── engine_api_extras.rs        `engine.random`, `engine.math`, `Engine::watch_source`, `Commands::unload_mods`
    ├── events.rs                   typed `ScriptEvent`s, mod-provided events, `Events::send_now`
    ├── headless.rs                 headless frame loop, fixed-step counts, `Startup`/`Shutdown`, `quit`, injected input, messages
    ├── input_filter.rs             `InputFilter`, captured events, `TextEditing`, `SetTextInputArea`, `RenderOverlay` bookkeeping
    ├── inspect.rs                  editor reflection (`editable_entities`, `inspect_entity`, `set_component_field`, entity tree ops)
    ├── aot.rs                      AOT registration, refusals, trust (user-provided mods), hot reload (`aot` feature, Linux x86-64)
    ├── jit.rs                      Cranelift JIT execution, `Grant::jit`, `ScriptBackend`, hot-reload re-enable (`jit` feature, native)
    ├── load.rs                     `LoadInput`, `Engine::load`, `ScriptCache` (memory/disk), folder mods, `AssetHandler`, `[meta]`
    ├── mod_components.rs           `[[meta.component]]` registration, script/Rust access, unload cleanup, swap migration, grant limits
    ├── order.rs                    system `order` numbers and `Plugin` dependencies/ownership
    ├── packages.rs                 `.efmod` policies, grants, id clashes, dependency resolution, assets, memory limits, `watch_package`
    ├── mod_sides/                  A6 acceptance suite (`common.rs`, `main.rs`, `additional.rs`, `security.rs`, `fixtures/`): 4-counter matrix across Büke, EFA, checked-in C and Rust/Wasm (`wasm-mods`), raw EFVM, entity scripts, cold/warm caches, in-place reload, unload+load, serial/parallel multi-lane, leak/budget/invalid-metadata checks, and security edge cases
    ├── system_sides_reload/        A5 integration tests (`common.rs`, `main.rs`, `tasks.rs`): behavioral-fingerprint rebuilds/skips, metadata-only reloads, `Script` rebinding, rollback, sleeping tasks, raw-path refusals
    ├── preset_policy.rs            `PresetPolicy`, `Preset`, `ModOverride` (all presets vs full request, `.with`/`.without`, prefix descendants, overrides, limits, reload, unknown names)
    ├── parallel.rs                 determinism (`Threads::Single` vs `Threads::Fixed(4)`) across par/exclusive/script systems
    ├── parallel_bench.rs           `#[ignore]` 10k-entity parallel schedule benchmark
    ├── prefab.rs                   RON `Prefab` files, placement with overrides, propagation, save-back, instance API
    ├── provides.rs                 mod `provide`s, copy ABI, dependents, unload cascade, hot-reload compatibility rules
    ├── readonly.rs                 `#[script_component(readonly)]` read/write enforcement (status 5)
    ├── reload.rs                   content-hash skip, `reload_mod`, cascading swaps, failure rollback, surviving `Script` rebinding, `reload_mods`, `unload_mods`
    ├── transform3d.rs              `Transform3D` propagation beside 2D, scene/prefab round trips, 3D extraction and `Frame3D.data`
    ├── render.rs                   headless camera selection, matrices, sprite gathering, `Transform`/`GlobalTransform`, textures
    ├── resource_ticks.rs           resource change ticks (`Ctx`/`ParCtx`/`Engine::res_changed`) and `GameInput` capture
    ├── restart_restore.rs          `RestartSnapshot` and lenient `restore_lenient` (`RestoreReport`)
    ├── scene.rs                    RON `Scene` load, save, round-trip, validation (`SceneError`)
    ├── scene_switch.rs             `load_scene`, `unload_scene`, `SceneOwned`, global systems, `SceneLoaded`/`SceneUnloaded`
    ├── script_allocs.rs            counting-allocator regression test for zero steady-state allocations in `frame()`, entity scripts, and scalar cross-mod calls
    ├── script_lanes.rs             parallel script lanes, buffered `set`, lane merge order, spawn pools
    ├── scripting.rs                `engine.*` host calls, budgets, traps, re-entrancy, `Script` component
    ├── snapshot.rs                 `Snapshot` capture/restore and entity reference remapping
    ├── systems.rs                  API registration lock (`api_open`/`reopen_api`), enable/`run_if`/remove, deferred `ScheduleCommands`, `.efapi` fragments
    ├── windows.rs                  multi-window ids, per-window state/events, camera targeting, runtime create/close
    └── world.rs                    `Commands` ops, dead/stale entities, `TypeRegistry` layouts and byte round-trips
```

## Main concepts

### Features: `client` and `server`
`default = ["client", "efa", "buke"]`. `client` owns SDL3, wgpu, `raw-window-handle`, `pollster`, the SDL and web window backends, `render`, `capture`, the renderer methods of `Engine`, and the graphical components `Sprite`, `Camera`, `TextureHandle`, `MeshHandle`, `Visibility` (with their prelude exports). `static` implies `client`. `server` is a marker that adds nothing.

Without `client`: the engine is always headless (`headless` forced on, `offscreen` off, no capture), logical input, window state, secondary (virtual) windows, ECS, time, schedule, transforms, scenes and scripting work as usual, the clipboard is an in-process store, and `game_loop` runs one frame per `fixed_dt` when `max_fps` is `None`. The API index and type registry do not contain the graphical components, so scripts and scene files that name them fail to load on a server: keep them out of shared simulation content.

`examples/server_demo` is the reference server; `scripts/check_server_deps.sh` fails if its dependency tree has SDL or GPU crates. Parent-cycle warnings are latched in the `ecs::HierarchyWarnings` resource.

### Engine and frame loop (`src/engine.rs`, `src/engine/`)
`Engine` owns `windows: GameWindowManager`, `lifecycle: Lifecycle` (`Created`, `Running`, `Paused`, `ShuttingDown`, `Terminated`), `logger: Box<dyn Logger>`, `renderer: Renderers`, `overlays: Vec<Box<dyn RenderOverlay>>`, `overlays_2d: Overlays2D`, `world_overlays_2d: Overlays2D`, `graphics_hooks`, `input_filters`, `gpu: Option<GpuContext>`, native `sdl: Option<SdlMode>` (both declared before `windows` so surfaces/renderers drop before the window), `state: EngineState`, `event_buf`, `config`, `events: EventRegistry`, `schedule: Schedule`, `plugins`, `exec: Executor`, `commands: Commands`, `scene_state: SceneState`, `max_fps`, private message channel (`msg_tx`/`msg_rx`), `clock`, and native `api_export`.

`EngineState` holds `world: hecs::World`, `types: TypeRegistry`, `windows: Windows`, `input: InputState`, `gamepads: GamepadState`, `time: Time`, `resources: Resources`, and `scripting: Scripting`.

`Engine::new(title)` calls `Engine::with_config(EngineConfig::new(title))`. `with_config`:
1. Merges `EngineConfig` with `startup_config()`, validates (`fixed_dt > 0`, non-zero window size unless headless, `threads != 0`), and checks `EFE_API_EXPORT` / `--efe-api-export` (if enabled by `cfg.api_export`, forces headless mode).
2. Unless `headless`: initializes the `log` crate backend (`env_logger` on native, `console_log` on wasm), initializes the global thread pool (`init_global_pool` or `init_global_pool_auto`), and installs `console_error_panic_hook` on wasm.
3. Creates `GameWindowManager`, `Logger` (`LogCrateLogger` when headless, else `NewDefaultLogger()`), `Scripting` (forwarding `cfg.script_cache`, `cfg.script_backend`, `cfg.script_jit`, and `cfg.title`), `EngineState` (inserting `Textures`, `DebugDraw2D`, `RenderFrame`, `RenderWarnings` with `client`; `HierarchyWarnings`), `Executor`, and `Schedule` (pre-registering `script_system` in `Update`, `capture_previous_transforms_3d` and `velocity` in `FixedUpdate`, `propagate_transforms` in `PostUpdate`, and `render_extract` in `RenderExtract`).
4. Registers the 12 built-in script components via `Engine::register::<T>()`: `Transform`, `Velocity`, `MeshHandle`, `TextureHandle`, `Camera`, `Sprite`, `Visibility`, `Parent`, `GlobalTransform`, `Transform3D`, `GlobalTransform3D`, `EditorId`. (`EditorOnly`, `Children`, and `Name` are Rust-only.)

`Engine::frame(now_secs)` runs one tick:
1. `time.advance(now_secs)` computes clamped delta (`<= 0.25 s`) and up to 8 fixed steps (larger backlogs are dropped).
2. `events.update_all()` swaps pending event buffers into readable buffers.
3. `input.begin_frame()`, `windows.poll_events(&mut buf)` (injected events first, then backend events), plus `gamepads` polling. Each event passes through `input_filters` (`Filter::Captured` sets `InputEvent::captured`), then updates `state.windows` / `GpuContext` surfaces / window close handling, and `input.apply(ev)`.
4. `drain_messages()` drains the engine's queue (and `MESSAGE_SYSTEM` when not headless), handles control messages (`Say`, `Log`, `ChangeTitle`, `Start`, `Stop`, `Kill`, `SetThreads`, `SetFrameRate`, wasm `SetCanvasId`), and forwards all messages into readable `Events<Message>`.
5. If `Lifecycle::Created` -> `Running`, runs `Stage::Startup` once. While `Paused`, stages and rendering are skipped.
6. Runs `PreUpdate`, `FixedUpdate` (n times with `delta == fixed_delta`), `Update`, `PostUpdate`, and `RenderExtract`, applying `Commands` (world ops, control `EngineCommand`s, and `ScheduleOp`s) after every stage. Calls `maybe_check_change_ticks`.
7. If graphics are initialized (`GpuContext` on wgpu, or `SdlMode` on native SDL fallback), renders every active window (main + secondary canvases/windows in wgpu mode; main window in SDL mode): 3D pass (if a 3D camera exists), 2D pass, `world_overlays_2d`, `overlays` (`RenderOverlay`), `overlays_2d` (`Draw2DOverlay`), then presents. Handles `Outdated`/`Lost`/suboptimal surfaces; restores unconsumed `TextureChanges` if rendering was skipped (e.g. 0x0 minimized).
8. If shutdown was requested, runs `Stage::Shutdown` once and enters `Lifecycle::Terminated`.

`game_loop(self)` closes API registration (`close_api()`), exports `.efapi` and `.efschema.json` if `api_export` is set (and returns without running frames), and runs either `sdl_loop()` (native, blocks on `init_graphics()` via `pollster` unless headless, sleeps to `max_fps`) or `wasm_loop_start()` (wasm, spawns async `init_graphics()` then drives `requestAnimationFrame`).

### Configuration (`src/engine/config.rs`)
- `StartupConfig`: one-shot global configuration (`set_startup_config` / `startup_config`), deserialized from JS camelCase in `__engine_start({ ... })`: `wasmJsPath`, `threads`, `canvasId`, `uiLayerId`, `externalApi`, `graphicsBackend` (`Auto | Webgpu | Webgl`), `gpuMode` (`Auto | Wgpu | WgpuGl | Sdl`; native also reads `EFE_GPU_MODE` when `Auto`).
- `EngineConfig`: `title`, `size` (800x600 logical), `vsync`, `fixed_dt` (1/60), `max_fps` (`Some(60.0)`), `threads` (`Threads::Auto | Fixed(n) | Single`), `canvas_id`, `headless`, `script_cache: CacheConfig`, `script_backend: ScriptBackend` (`Interpreter | Jit | Auto`), `script_jit: JitConfig`, `api_export` (`bool`, default `true`).

### Schedule, parallel execution, commands, and plugins (`schedule.rs`, `schedule/`, `parallel.rs`, `order.rs`, `commands.rs`, `plugin.rs`, `resources.rs`, `events.rs`, `time.rs`)
- `Stage`: `Startup`, `PreUpdate`, `FixedUpdate`, `Update`, `PostUpdate`, `RenderExtract`, `Shutdown`.
- `Schedule`: systems are registered with `add_system` (`FnMut(&mut Ctx)`) or `add_par_system` (`Access`, `FnMut(&ParCtx) + Send`) returning `SystemEntry` (`.order(i32)`, `.name(&str)`, `.enabled(bool)`, `.run_if(fn(&RunCtx) -> bool)`). Sorted by `(order, registration_index)`; consecutive non-conflicting parallel systems run concurrently in batches through `Executor` (`ParCtx` provides checked queries with per-system change ticks, `par_for_each`, `res`, `res_mut`, `res_changed`, `game_input`, `ParCommands`).
- `Commands` (`EngineCommands`): queues structural world edits (`spawn`, `spawn_empty`, `despawn`, `insert`, `insert_bundle`, `remove`, `insert_raw`, `remove_raw`), control requests (`EngineCommand`: `Task(EngineTask)`, `Quit`, `SetTitle`, `SetFrameRate`, `SetCursorVisible`, `SetCursorGrab`, `SetFullscreen`, `SetCursorIcon`, `SetTextInput`, `SetTextInputArea`, `ReloadMods`, `UnloadMods`, `LoadScene`, `UnloadScene`, `CreateWindow`, `CloseWindow`, `SetWindowTitle`, `SetWindowFullscreen`), and deferred `ScheduleCommands` (`add`, `set_enabled`, `remove`).
- `Plugin`: `name`, `dependencies`, `build(&mut Engine)`. Systems and components added inside `Plugin::build` are tagged with the plugin's name. `add_plugin` is rejected with `PluginError::Closed` once the game loop starts.
- `Resources`: `TypeId`-keyed map with per-resource `Tick` tracking (`ResMut` stamps on `DerefMut`; `Ctx::res_changed`, `ParCtx::res_changed`, `Engine::res_changed`).
- `Events<T>`: double-buffered typed queue; `send` queues for frame N+1, `send_now` / `send_batch_now` (`extend_readable`) makes events readable immediately in the same frame. For script events, `Ctx::send_script_event_to` (next frame) and `Ctx::send_script_event_to_now` (same frame) target one module and pin its reload generation (`Scripting::module_generation`).

### Input and windows (`input/`, `window/`, `windows.rs`)
- `InputState` folds `InputEvent`s (`Key`, `Text`, `TextEditing`, `MouseMotion`, `MouseButton`, `MouseWheel`, `Touch`, `Window(WindowEvent)`) into `pressed` / `just_pressed` / `just_released`, per-window pointer position and focus, summed `wheel` / `mouse_delta`, `touches`, `text`, and `modifiers`.
- `InputFilter` (`Engine::add_input_filter`) inspects every raw event before `InputState::apply` and can return `Filter::Captured`. `InputState::game_input()` returns a `GameInput` view respecting `InputCapture` (`pointer`/`keyboard`) and per-press ownership (a captured press never becomes a game press, while a game press always delivers its release).
- `GamepadState` snapshots connected gamepads once per frame (SDL gamepad subsystem natively; `navigator.getGamepads()` standard mapping on web).
- `Windows` maintains `WindowState` per `WindowId` (`WindowId::MAIN == 0`, secondary windows created via `Engine::create_window(WindowDesc)` or `Commands::create_window`).
- `GameWindowManager` wraps `InnerWindow`: `HeadlessWindow` (all targets), `SdlWindowManager` (native), `WebWindow` (wasm: `WebTarget::{Body, Element, Canvas}` on WebGPU and WebGL2 copy path; `WebTarget::Popup` on WebGPU via `OffscreenCanvas`, returning `"Not Supported"` on WebGL2). `clipboard` provides `clipboard_text` / `set_clipboard_text`.

### Rendering (`render/`, `transform.rs`)
- `transform.rs`: `capture_previous_transforms_3d` (`FixedUpdate`, `order::INPUT`) snapshots `Transform3D` and effective 3D parent for entities carrying `PreviousTransform3D`; `velocity_system` (`FixedUpdate`, registered as `VELOCITY_SYSTEM` = `"velocity"`) integrates `Transform` from `Velocity`; `propagate_transforms` (`PostUpdate`, `order::TRANSFORM`, registered as `PROPAGATE_SYSTEM`) computes `GlobalTransform` from `Transform` and `GlobalTransform3D` from `Transform3D` (blending through `interpolate_transform_3d` with `Time::alpha` when `PreviousTransform3D` is valid, the effective parent matches, and any `snap_distance` is respected) along the same `Parent` chains, removes a derived component whose local one is gone, and rebuilds `Children` from the union of both dimensions' edges. The two dimensions are independent: a parent without the dimension's transform makes the child a root there, and an entity may carry both. Stale parents and cycles are handled (cycle and bad quaternion are each warned once, `HierarchyWarnings`). The 3D steps run only when the archetype list has a 3D component.
- `extract.rs`: `render_extract` builds `RenderFrame` (`d2`/`d3` for the main window plus `windows: Vec<WindowFrame>` for secondary windows). Per window, picks the active camera of each kind (`ORTHOGRAPHIC`/`PERSPECTIVE`) preferring `EditorOnly` cameras, then lowest entity id; `extract_sprites` gathers visible `Sprite`s (expanding entities with `NineSlice2D` into sub-quads via `nine.rs`, keeping all parts grouped under the entity's `(layer, entity id)`) and `MeshHandle`s, plus `DebugDraw2D` commands and drained `TextureChanges`.
- `nine.rs`: shared `nine_slice` geometry function used by sprite extraction, world-space UI and UI fallback (`Stretch`/`Repeat`, corner shrinking, clamping, hollow panels, `MAX_NINE_PARTS = 1024` fallback).
- 3D poses: a perspective camera or a mesh uses `GlobalTransform3D`, else `Transform3D`, else the 2D transform lifted to 4x4 (the previous behaviour). A 3D-posed camera goes through `camera_matrices_3d` (near/far/FOV are validated, not clamped; on error it draws nothing and warns once); singular or non-finite 3D mesh poses are skipped. `Frame3D.data` is the installed 3D renderer's payload (`Frame3D::data::<T>()`), cleared by every extraction; `efeengine-render3d` fills it in `RenderExtract` after `order::USER`.
- `GpuContext` (`gpu.rs`) + `ExtraSurface` (`extra_surface.rs`), with the format choice in `surface_format.rs` and the non-sRGB fallback in `srgb_blit.rs` (`Gpu::surface_format` is the view format rendered through: an sRGB surface format, else the sRGB view of the surface's format as on a WebGPU canvas, else `Rgba8UnormSrgb` via `SrgbBlit` which encodes linear -> sRGB once on present with zero extra pass when the surface is already sRGB or has an sRGB view): manages wgpu `Instance`, `Adapter`, `Device`, `Queue`, main surface (on Android wrapped in `AndroidSurface` so it can be dropped on `Hidden(true)` and recreated on resume/`Lost`), and secondary window surfaces (Direct `wgpu::Surface` or WebGL2 CPU-readback `ImageData` copy path). GL adapters without `COMPUTE_SHADERS` (GLES 3.0) and WebGL2 use `Limits::downlevel_webgl2_defaults()`. On native `GpuMode::Auto` falls back to `SdlMode` (`sdl_draw2d.rs`) if no wgpu adapter exists (or when `GpuMode::Sdl` is selected); `Engine::on_graphics_ready` notifies plugins of `GraphicsMode::{Wgpu, Sdl}`. `capture::screenshot` swaps B/R for `Bgra8*` offscreen targets, and native offscreen tests can force a non-sRGB surface via `EFE_TEST_NON_SRGB_SURFACE=1|rgba8|bgra8`.
- Built-in renderers & overlays: `SpriteRenderer` (`Renderer2D`, `render_with` + `SpriteLayerHook`, layer-merged instanced sprites and `Frame2D::quads` via lazy `quad.wgsl` pipelines + `WgpuDraw2D` for `Frame2D::draw`), `Quads2D` + `quads_extract` (collects world-space quads in `RenderExtract` between `order::USER + 1` and `order::LATE - 1`, sorts stably by `(layer, rank, entity)`, shares one `Arc<QuadList>` across all windows, and reuses previous allocations when unshared), `SdlSpriteRenderer` (runs the same `layer_steps` merge through `Draw2D::triangles`), `ClearRenderer`, `Overlays2D` (`Draw2DOverlay` working on both wgpu and SDL modes with `OVERLAY_TEXTURE_BASE` texture uploads), `RenderOverlay` (raw wgpu overlay), `DebugDraw2D` resource, `Textures` + `Image::from_png` (`png.rs`), and native `OffscreenGpu` + `encode_png`/`write_png` (`offscreen.rs`; every `OffscreenGpu` shares one never-destroyed device, because the Vulkan loader can segfault when devices are created or destroyed beside one in use).

### Types, scripting, mods, and cache (`types.rs`, `scripting/`)

The host-only consent API is in `scripting/packages/{consent_display,consent_request,consent_store}.rs`.
It builds clean, serializable requests from pure inspection, validates current bytes before
answering, and supplies the normal loader with a fail-closed approval policy. It also handles
store persistence and runtime revocation. `scripting/provider_stats.rs` collects opt-in provider
diagnostics, with dispatch hooks in `provides.rs` and `external_provider/call.rs`.

- `TypeRegistry`: stores `ScriptType` components (`Storage::Static`, id = `fnv1a32(name)`) and runtime mod components (`Storage::Dynamic`). Provides checked byte read/write/insert/remove and `DynView`/`DynViewMut` (`DynComponent`/`DynComponentMut`) accessors. `Engine::register::<T: ComponentInfo>()` is the unified registration call (`#[script_component]` or `#[derive(Component)]`); registration closes when `game_loop` starts (`Engine::api_open`, `reopen_api`).
- `Scripting`: one `efevm::HostRegistry<ScriptHost>` and one `efevm::Instance<ScriptHost>` per loaded module.
  - `api_engine.rs` registers `engine.world` (`changed` is inclusive and wrap-aware so storing `tick()` reports that frame's own writes and later writes), `engine.script`, `engine.random`, `engine.input`, `engine.time`, `engine.events` (v2 typed events), `engine.log`, `engine.mods` (v2 package asset/meta access), and `engine.native` (v1 opt-in glue for a mod's own already-approved native part: `load`, `unload`, `loaded`, `call`); `api_engine_math.rs` registers `engine.math` (32 scalar `f32` functions with panic-free NaN and reversed-bound handling).
  - Büke (feature `buke`, on by default): `buke_rt.rs` is a thin adapter over the shared `buke-rt` crate (re-exporting `BukeHeap`, `BukeQuota`, `BukeStats`, `RootMaps` and `buke::abi::*`, implementing `BukeHost` for `ScriptHost`, supplying `Script.state` roots, delegating `drive()` to `buke_rt::drive_gc`, flushing output into the log and providing `Scripting` accessors). `buke_api.rs` registers the `buke` namespace (v1, owner `engine`) via `buke_rt::register_with_owner`, exempt from the grant intersection in `link()` and `negotiate()`. `repl.rs` holds `ReplSession`: the session owns a heap that is moved into the `$repl` slot while an eval runs, and a pinned session `Dict`; `eval(cx, src)` and `eval_engine(engine, src)` run one input. `load_buke(name, src)`, `set_buke_roots`, `buke_stats` and `buke_heap(_mut)` are the new `Scripting`/`Engine` methods; `ModuleSlot` gains the fields `buke`, `buke_roots`, `repl_call` and `repl_result`. Traps now print `file:line:col` from the lines section of the module.
  - `system_plan.rs`: leaf module holding `CallTarget`, `resolve_target`, `FrameSystem`, `EntitySystem`, and `SystemPlan` (compiled once per validated instance or reload; keeps `decls` so raw watched `.efvm` reloads retain and re-validate `ModOptions::systems`).
  - `script_system` (`Update`, `order::SCRIPTS`) reads `Option<efemod::Role>` once per phase into `FrameView::role`, resets `Script.state` for entity entries leaving or re-entering eligibility on role transitions, runs role-neutral `init` on load, then per module in each lane cancels invalid/old-generation/disabled-side Buke tasks and resumes eligible ones, runs untagged `frame(dt)` (unless `"frame"` is explicitly declared), runs explicit frame systems in declaration order, and runs eligible `Script` entries — all sharing one module frame budget and never entering the VM for disabled systems. Reuses cached lanes, dense lane hosts, `Arc<FrameView>`, `InputState::copy_from`, precomputed `SystemPlan` targets, `CallResults`, and skipping spawn-pool reservation for modules whose imports cannot call `ScriptHost::spawn` (`module_may_spawn`); writes are buffered with read-your-own-writes and deterministic lane merge.
  - `mods.rs`, `mods/watch.rs` & `provides.rs`: `ModOptions::with_systems` declares explicit frame/entity systems for raw EFVM mods. Modules with section 13 interfaces define `<name>` namespaces, validate copied structs, register typed `ScriptEvent`s and provide trampolines (precomputed `ProvideMeta`, zero-alloc scalar fast path, pooled `ProvideScratch` and 8-aligned scratch copy ABI), track dependents, and support `unload` / `unload_cascade`. `mods/watch.rs` handles native file/source polling (`watch`, `watch_source`), refuses package slots so raw reload paths never discard package metadata, and triggers `rebuild_dependents` when a watched package reloads.
  - `components.rs`: parses `[[meta.component]]` from `mod.toml`, registers `mod:<mod>/<Name>` dynamic components in `TypeRegistry` and `hecs::World`, tracks script-spawned entities with `SpawnedBy(ModuleId)`, despawns/unregisters on unload, and migrates compatible/changed layouts on swap.
  - `packages.rs`, `packages/assets.rs`, `packages/capabilities.rs`, `packages/consent.rs`, `packages/consent_codec.rs`, `packages/fingerprint.rs`, `packages/folder.rs`, `packages/preset.rs`, `packages/sources.rs`, `load.rs`, `reload.rs`: `Engine::load` / `load_input` handle `Efa`, `Efvm`, `Package` (`.efmod`), and `Folder` (`mod.toml` + `.efa` or native `wasm-mods` `.wasm`). Packages and folder mods enforce game matching, id-clash checks, dependency resolution (`efemod::resolve`), `ModPolicy` (`PresetPolicy` / `DefaultPolicy` / `ApprovalPolicy` / closures; `Grant` limits on namespaces, shader stages, budget, memory pages, JIT, component types/sizes; optional `BoundConsent` approval), exact `engine.shader` exemption via `efemod::is_shader_ns` (alongside `buke`), and `AssetHandler` `check_package`/`check`/`commit_granted`/`unload` hooks. Format 3 native packages always require explicit host `BoundConsent` bound to both `package_hash` and `native_library_hash` (plus `request_hash`, `game_id`, and dependency hashes) on every load/reload/watch/rebuild/rollback/reinstall path; without an `ExternalProviderFactory` (`Scripting::set_external_provider_factory`), `refuse_format3` runs as the final gate returning a distinct `"this build has no native loader"` error for approved packages. With a factory, loading runs `prepare -> compare the full typed interface -> commit provider and registry together (or nothing)`. `folder.rs` always hashes native descriptors and libraries even for `.wasm` builds and validates full consent on the built package after resolving `[native]`. `ModSource` / `DirSource` provide `package_dir` for external native libraries (plain-byte loads fail clearly) and support batch `load_mods`, `reload_mods` (with transitive dependent rebuild/swap, saved-consent rollback, and surviving `Script` rebinding on both commit and restore), and `unload_mods`. `packages/sources.rs` rebuilds folder dependents transitively to a fixed point and skips reload when both `BehavioralFingerprint` and negotiated grant/allow-list match.
  - `cache.rs`: `ScriptCache` provides a 64 MiB blake3-keyed memory cache for decoded modules/packages and a disk cache (`<cache>/efa/v{CACHE_FORMAT}/<xx>/<hash>.{efvm,deps}`) for `.efa`/folder compiles and `.wasm` translations. Keys include a hash of the compiler crates' sources (`EFE_COMPILER_ID`, from `build.rs`), so a compiler change invalidates entries without a version bump. `ScriptCache::use_store(store, prewarmed)` replaces the files with a `UserStorage` whose `CACHE_STORE_PREFIX` entries were read ahead (the web, where lookups cannot wait; writes are queued and not awaited); each value carries its write time for eviction. Host access goes through `efeengine-platform`; any cache failure is a miss.
  - `aot` feature (`scripting/native.rs`): `Scripting::register_aot` takes a table linked into the game; a module with a matching digest runs it instead of being JIT compiled, under the same `Grant::jit` rule; `runs_on_aot`. A mismatch logs one warning and falls back.
  - `jit` feature (native only): `Scripting::attach_backend` (`scripting/native.rs`) enables `efevm_jit` per slot according to `EngineConfig::script_backend` (`Auto | Jit | Interpreter`) and `Grant::jit` (default `false` for mods).

### Scenes, prefabs, editor reflection, and schema (`scene/`, `scene_format/`, `prefab.rs`, `inspect.rs`, `schema.rs`)
- `scene`: RON `Scene` (`format: 1`, `name`, `requires`, `systems`, `entities`) serialized via `TypeRegistry` + `SceneValue` (`Bool`, `Int`, `UInt`, `Float`, `List`) with entity-bit remapping on load. Supports `load_scene` / `unload_scene` (`SceneOwned`, `SceneLoaded`/`SceneUnloaded` events, global systems), `Snapshot` (full world + registered snapshot resources), and `RestartSnapshot` (`restore_lenient` returning `RestoreReport` for hot-reload/restart workflows).
- Files: `load_scene_file`, `save_scene`, `save_world_scene` and the prefab directory go through `SceneFiles` (`scene_files.rs`). Default is `StdSceneFiles` (`platform::fs::native`: bounded reads, atomic writes); a plugin replaces it by inserting a `SceneFileSource` resource. `scene` and `prefab` do not import each other: what both need is in `scene_format`, and the old paths (`engine::scene::*`, `engine::prefab::*`) re-export it.
- `prefab.rs`: RON `Prefab` (`format: 1`, `name`, `entities`), `PrefabInstance` tracking, `place_prefab` with root/`#<local>:<component>` overrides, `capture_prefab`, `link_prefab`, `unpack_prefab`, and `apply_prefab_to_world` (`PrefabApplyReport`).
- `inspect.rs`: editor-facing entity tree (`editable_entities` -> `EntityRow` skipping `EditorOnly` and read-only-only entities), `inspect_entity` (`InspectedComponent`), `set_component_field`, `addable_components`, `add_component_default`, `remove_component`, `EntityData` capture/spawn/duplicate/delete.
- `schema.rs`: JSON component/struct schema (`"format": "efe-schema"`, `version: 1`) exported by `Engine::schema` / `export_schema` / `write_schema`, and written automatically as `<api>.efschema.json` alongside `.efapi` on `EFE_API_EXPORT` / `--efe-api-export`.

### Host access
The engine loop, configuration, mod loading, API/schema export, capture and renderer setup reach clocks, environment, processes and files through `efeengine_platform` (`docs/PLATFORM.md`). Exceptions: the DOM event clock (`window/web_impls.rs::now_ns`, same origin as `Event.timeStamp`), DOM and `requestAnimationFrame` work, and the pipe handle types of the capture's `ffmpeg` child (`capture/sink.rs`). `write_api_index`, `write_schema` and `write_png` replace their target atomically.

### Thread pool & messages (`thread_pool.rs`, `messages.rs`, `log.rs`)
- `thread_pool`: a thin adapter over the global pool of `efeengine_platform::thread` (workers, resizing and worker scripts live there): the sizing policy (`init_global_pool_auto`, `EFE_THREADS`), `spawn_global`, and on wasm `__init_thread_pool`, `spawn_event_worker(f)` (runs `f` once in a worker that then returns to its JS event loop; the audio mixer worker) and `close_current_worker()`. The `Executor` runs inline when no pool exists (a page without cross-origin isolation). The logger (`log.rs`) runs on a dedicated worker, and on the logging thread while none can start.
- `messages.rs`: `MESSAGE_SYSTEM` global `flume` queue plus per-`Engine` `sender()` queue; wasm exports `send_message(JsValue)`.

### Lints and `unsafe`
The policy is `[workspace.lints]` in the root `Cargo.toml` (`[lints] workspace = true`): `unsafe` blocks need a `SAFETY` comment, `unsafe_op_in_unsafe_fn` is denied, `clippy::pedantic` warns with a commented allow list; `lib.rs` denies `unwrap_used` and the platform boundary lints outside tests. Code that holds a window's raw handles (wgpu surfaces, the SDL renderer) keeps the window alive with `GameWindowManager::keepalive`, because `Engine::windows` is public. `SDL_Log` gets text only as a `%s` argument, and the system clipboard is used from the main thread only.

## Public API
- `efeengine_core::prelude::*`: everyday game/plugin API (`Engine`, `EngineConfig`, `Threads`, `order`, `Plugin`, `Stage`, `Ctx`, `ParCtx`, `Access`, `SystemEntry`, `RunCtx`, `Commands`, built-in components, `ScriptType`, `ScriptBool`, `ComponentInfo`, `Res`, `ResMut`, `Events`, `Time`, input types, `DebugDraw2D`, `SpriteRenderer`, `Textures`, `global_*`/`debug_*`, `#[main]`, `#[script_component]`, `#[derive(Component)]`, `#[derive(ScriptType)]`, `hecs`/`glam` essentials, `wasm_bindgen` on wasm32).
- Crate-root domain facades (`src/lib.rs`): `math`, `render`, `input`, `scripting`, `mods`, `cache`, `ecs`, `window`, `clipboard`, `thread`, `log`.
- Crate-root re-exports: `hecs`, `glam`, `wgpu`, `bytemuck`, `efevm`, `efemod`, `efa` (feature `efa`), `efevm_jit` (native `jit`), `efe_wasm` (native `wasm-mods`), `wasm_bindgen` (wasm32).
- Full internals under `efeengine_core::engine::*`.
- Wasm exports (`wasm_bindgen`): `send_message`, deprecated `set_wasmjs_path`, `__init_thread_pool`, `zort`.

## Platform notes
- Workspace `.cargo/config.toml` enables `+atomics`, `+bulk-memory`, `--shared-memory`, `--import-memory`, and `--max-memory=2147483648` on `wasm32-unknown-unknown` (requires nightly `-Z build-std`). Browser pages must be cross-origin isolated (COOP/COEP) for `SharedArrayBuffer` workers; without `wasmJsPath` in `StartupConfig`, the wasm pool starts with 0 workers.
- Native builds require SDL3 (system SDL3, Windows vcpkg via `build.rs`, or the `static` feature).
- Graphics backend selection: native tries Vulkan/Metal/DX12, then GL, then `SdlMode` (under `GpuMode::Auto`); wasm picks WebGPU or WebGL2 per `GraphicsBackend` (`Auto` uses WebGL2 on desktop Linux).

## Status and known gaps
- Native window and browser DOM input/backend paths (SDL events, DOM listeners, pointer lock, DPR changes, gamepads, WebGL2 `ExtraSurface` copy path) are verified mainly by compilation and manual examples; automated tests run headless (plus an `#[ignore]` GPU offscreen test in `render/offscreen.rs`).
- `EngineConfig::vsync` is stored and only used by `SdlDraw2D::for_window`; the wgpu swapchain/native loop still relies on first present mode and `max_fps` sleep pacing.
- `StartupConfig::external_api` is stored but unused; `SetCanvasId` after graphics init does not recreate an existing surface; `WebTarget::Popup` is not implemented.
- Built-in rendering covers 2D sprites (`SpriteRenderer`), `Draw2D` primitives, and `DebugDraw2D` (`Renderer3D` is a trait slot with no built-in 3D implementation yet; `shaders/video.wgsl` is unused). PNG decoding rejects interlaced and 16-bit images.
- `Flags` (`engine/flags.rs`) is an unused placeholder.
- `lib.rs` still contains a leftover wasm `zort()` test export.
