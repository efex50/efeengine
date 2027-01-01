# efeengine structure

efeengine is a Rust game engine targeting both native desktop (SDL3 + wgpu / SDL_Renderer) and the web (`wasm32-unknown-unknown` + WebGPU / WebGL2 + Web Workers). It brings together an engine core, an `efecs` (`hecs` fork) ECS, a cross-platform UI stack (`efeui-core`, `efeengine-ui`, `efeengine-world-ui`), audio and video (`efeengine-audio`, `efeengine-video`), an external editor + IPC link + `.efproj` project format, and a sandboxed scripting/modding stack (`efevm`, optional Cranelift JIT `efevm-jit`, the Büke language compiler `buke`, `.efa` assembler/linker `efa`, `.wasm` translator `efe-wasm`, guest SDK `efe-guest`, `.efmod` packager `efemod`, and the `efescript` toolchain). This file maps the repository; every crate under `crates/` has its own `structure.md` with the details.

## Repository layout

```text
efeengine/
├── Cargo.toml                  workspace: lists every crate below, shared optimize profile
├── Cargo.lock
├── rust-toolchain              pins nightly (needed for wasm threads: -Z build-std)
├── .cargo/config.toml          wasm32 rustflags: atomics, shared memory, TLS/heap exports
├── build.py                    main Python entry point: pick an example, build/run native or web
├── xtask/                      Rust build/run/serve/mod/api/project automation (`cargo xtask`)
├── scripts/
│   ├── web.py                  wasm build → wasm-bindgen → assemble dist/<example>/
│   ├── web.sh                  thin wrapper around web.py
│   ├── serve.py                local HTTP server with COOP/COEP headers
│   ├── remote.py               remote build helper
│   ├── check_platform_boundary.sh  checks that runtime crates reach the host only through efeengine-platform
│   ├── pack_docs.py            makes the documentation package (AGENTS.md, docs, wiki)
│   ├── check_server_deps.sh    checks that the server build has no sdl3 or wgpu
│   ├── test_wasm_vm.sh         wasm32 check and tests of efevm
│   └── sync_efescript.py       efescript sync helper
├── templates/web/              page shell copied into every web build (index.html, main.js, sw.js, manifest.webmanifest, icons/, embed.html, _headers)
├── crates/
│   ├── core/                   efeengine-core: the engine
│   │   └── macros/             efeengine-macros: #[main], #[script_component], #[derive(Component, ScriptType)]
│   ├── efecs/                  efecs (lib `hecs`): forked hecs 0.11.2 with dynamic components & change-detection ticks
│   │   └── macros/             hecs-macros: #[derive(Bundle, DynamicBundleClone, Query)]
│   ├── ui-core/                efeui-core: engine-agnostic UI tree, styles, themes, bindings, diffing
│   ├── ui/                     efeengine-ui: engine UI adapter (web DOM, native iced, Draw2D fallback, debug/editor UI)
│   ├── audio/                  efeengine-audio: Ogg Opus/Vorbis decoding, mixer, buses, SDL3 / web AudioWorklet / headless output backends
│   ├── video/                  efeengine-video: WebM (AV1 + Opus/Vorbis) playback as a texture; web uses HTMLVideoElement
│   ├── world-ui/               efeengine-world-ui: world-space UI panels/billboards drawn via Draw2DOverlay
│   ├── text2d/                 efeengine-text2d: world-space 2D text pushed via Quads2D (rank 20), engine.text2d
│   ├── particles/              efeengine-particles: shared spawn clock and 2D CPU particle emitters pushed via Quads2D
│   ├── render3d/               efeengine-render3d: opt-in 3D renderer plugin (GLB models, materials, lights)
│   ├── shaders/                efeengine-shaders: shader contracts, registry, WGSL validation, mod bridge
│   ├── shader-build/           efeengine-shader-build: build-time WESL to WGSL compiler and the `efe::` shader contract
│   ├── sprite-shaders/         efeengine-sprite-shaders: custom 2D sprite shaders (`SpriteShaderPlugin`)
│   ├── physics2d/              efeengine-physics2d: opt-in 2D physics plugin (Rapier 0.36.1, headless, wasm32)
│   ├── physics3d/              efeengine-physics3d: opt-in 3D physics plugin (Rapier 0.36.1, headless, wasm32)
│   ├── navigation/             efeengine-navigation: headless quantized navigation graph, weighted A*, funnel smoothing, scheduler, top-down bake, collider and model adapters, `.efnav` assets, `nav` for Büke, debug lines
│   ├── nav-bake/               efe-nav-bake: offline native CLI (`bake`, `inspect`, `validate`, `check`) for `.efnav` navigation assets
│   ├── editor/                 efeengine-editor (`efe-editor`): standalone native iced editor application
│   ├── editor-link/            efeengine-editor-link: IPC/socket bridge between a running game and efe-editor
│   ├── project/                efeengine-project: `.efproj` XML project format, validation and scaffolding
│   ├── efevm/                  efevm: v1 core VM (verified `.efvm` modules, register interpreter, fibers, budget, host imports)
│   ├── efevm-jit/              efevm-jit: optional Cranelift JIT backend for efevm (native only)
│   ├── efevm-aot/              efevm-aot: build-time AOT compiler for efevm modules (Linux x86-64 native code, J4.3)
│   ├── efevm-aot-harness/      efevm-aot-harness: test support that loads efevm-aot objects at run time
│   ├── platform/               efeengine-platform: std-like library (files, network, time, threads, env, processes), native or web
│   ├── storage/                efeengine-storage: user storage for saved scenes, prefabs, save slots and web mods
│   ├── net-protocol/           efe-net-protocol: multiplayer wire format (codecs and messages)
│   ├── multiplayer/            efeengine-multiplayer: replication, prediction, system sides, rooms; TCP, UDP and WebSocket
│   ├── net-physics/            efeengine-net-physics: authoritative physics replication, predicted 2D/3D character
│   ├── gamewiki/               efeengine-gamewiki: tests that keep docs/gamewiki true (test code only)
│   ├── buke/                   buke: Büke language compiler (lexer, parser, gradual checker, efevm codegen, REPL compiler); wasm32-compatible
│   ├── buke-rt/                buke-rt: engine-independent Büke runtime (heap, quotas, operators, GC)
│   ├── efa/                    efa: `.efa` assembler, linker, and mod-folder builder (optional `.wasm` translation)
│   ├── efemod/                 efemod: `.efmod` mod package reader/writer, manifest, components, dependency resolution
│   ├── efe-wasm/               efe-wasm: WebAssembly (`.wasm`) → `.efvm` module translator for Rust/C mods
│   ├── efe-guest/              efe-guest: `no_std` Rust SDK + `include/efe_guest.h` C header for WASM guest mods
│   ├── efe-native-abi/         efe-native-abi: `#![no_std]` ABI v1 contract, wire codec, and declarative JSON symbol table
│   ├── efe-native-macros/      efe-native-macros: `#[derive(NativeStruct)]`, `#[export]`, and `module!` proc-macros
│   ├── efe-native/             efe-native: Rust author SDK and `include/efe_native.h` C/C++ header for native mods
│   ├── efe-native-host/        efe-native-host: opt-in in-process native mod loader (`NativeHostPlugin`, absent on wasm32)
│   ├── efescript/              efescript: scripting toolchain CLI (`run`, `build`, `dis`, `bundle`, `pack`, `api`, `api-export`, `lsp`, `debug`)
│   │   ├── proc_macros/        legacy proc-macros for removed `.efe` VM (unused)
│   │   └── strtohx/            legacy dev helper for removed `.efe` format (unused)
│   ├── calc/                   calc: expression lexer/parser/printer/evaluator/simplifier (+ optional CLI), used by `efa`
│   └── efepages/               efepages: standalone sparse paged byte memory
│       └── page_size_macro/    build-time PAGE_SIZE constant for efepages
├── examples/                   example games/demos: aot_demo, audio_demo, coin_dash*, colour_check, custom_renderer, editor_demo, input_test, model_viewer, multi_window, native_mod, navigation, net_game, own_ui, ruin_blade, script_demo, server_demo, test_example, ui_demo, video_demo
├── buke/                       Büke language spec (buke_lang_en.md / buke_lang_tr.md)
├── AGENTS.md                   start page for coding agents, also the first page of the documentation package
├── docs/                       README.md lists every document; design notes and specs (rendering, threading, scenes, editor, UI, JIT, mod loading, etc.)
│   ├── buke/                   linked notes on writing Büke, for AI agents and people (start: SKILL.md); examples tested by examples/coin_dash_buke/tests/wiki.rs
│   └── archive/                out-of-date documents, kept for their history
├── dist/                       generated web builds (gitignored)
└── .github/workflows/          CI: rust.yml and pwa.yml (they run for `main`)
```

## Crates

| Crate (package) | Path | Kind | What it does | Details |
|---|---|---|---|---|
| `efeengine-core` | `crates/core` | lib (rlib + cdylib) | The engine: windowing, wgpu / SDL_Renderer graphics, `efecs` (`hecs`) `World`, `TypeRegistry`, `Commands`, platform-neutral input (SDL3 native, DOM web, headless), fixed-timestep hybrid sequential/parallel schedule, scenes/prefabs/schema reflection, cross-platform thread pool, `RenderFrame` (`Renderer2D`/`Renderer3D`/`CustomRenderer` + overlays), and the `efevm` scripting/mod runtime (optional `efa`, `jit`, `wasm-mods`). | [crates/core/structure.md](crates/core/structure.md) |
| `efeengine-macros` | `crates/core/macros` | proc-macro | `#[main]` (native `fn main` / `run()` or wasm `__engine_start`), `#[script_component]`, `#[derive(Component)]`, and `#[derive(ScriptType)]`. | [crates/core/macros/structure.md](crates/core/macros/structure.md) |
| `efecs` (`hecs`) | `crates/efecs` | lib (`no_std` + `alloc`) | Forked `hecs` 0.11.2 ECS extended with runtime-registered dynamic components (`ComponentId`) and opt-in per-component change-detection ticks. Re-exported by `efeengine-core` as `hecs` / `ecs`. | [crates/efecs/structure.md](crates/efecs/structure.md) |
| `hecs-macros` | `crates/efecs/macros` | proc-macro | `#[derive(Bundle)]`, `#[derive(DynamicBundleClone)]`, and `#[derive(Query)]` for `efecs`. | [crates/efecs/macros/structure.md](crates/efecs/macros/structure.md) |
| `efeui-core` | `crates/ui-core` | lib | Engine-agnostic UI model: generational `WidgetId`, `UiTree`, `Style`, `Theme`, `UiSignal`, `UiBindings`, CSS/DOM planning, `HeadlessModel`, and declarative `El` view reconciliation. | [crates/ui-core/structure.md](crates/ui-core/structure.md) |
| `efeengine-ui` | `crates/ui` | lib | Engine adapter for `efeui-core`: `UiPlugin`, web DOM backend, native `iced` backend, Draw2D fallback backend, bundled fonts / `text_kit`, debug menu, and in-game editor UI widgets. | [crates/ui/structure.md](crates/ui/structure.md) |
| `efeengine-audio` | `crates/audio` | lib | `AudioPlugin`: Ogg Opus / Vorbis decoders, a pure-Rust mixer thread (voices, buses with effect slots, fades, resampling, 2D positional audio), lock-free ring, `AudioBackend` trait with SDL3, web (AudioWorklet + shared ring, mixer on a Web Worker, WebCodecs Opus), headless and null backends; `Audio` and `Clips` resources; the `audio` script/mod namespace (`AudioScripts`). | [crates/audio/structure.md](crates/audio/structure.md) |
| `efeengine-video` | `crates/video` | lib | `VideoPlugin` and the `Videos` resource: WebM with 8/10-bit AV1 and optional Opus/Vorbis audio, shown as a `TextureHandle`; native `rav1d` decoding (optional `asm` feature), `HTMLVideoElement` on the web; cutscene skip rules. | [crates/video/structure.md](crates/video/structure.md) |
| `efeengine-world-ui` | `crates/world-ui` | lib | World-space UI panels and billboards extracted in `PostUpdate` and rendered via `Draw2DOverlay`. | [crates/world-ui/structure.md](crates/world-ui/structure.md) |
| `efeengine-text2d` | `crates/text2d` | lib | World-space 2D text (`WorldText`, `Text2DPlugin`, `WorldTextCache`, `engine.text2d`) reusing `efeengine-ui`'s `text_kit` and pushed via `Quads2D` rank 20. | [crates/text2d/structure.md](crates/text2d/structure.md) |
| `efeengine-particles` | `crates/particles` | lib | Shared core-free `spawn` clock/RNG (reused by `efeengine-render3d`) and opt-in 2D CPU particle emitter plugin (`d2` default feature): `ParticleEmitter2D`, SoA `Particles2D`, `Quads2D` rank 10 extraction, `engine.particles2d` script namespace. | [crates/particles/structure.md](crates/particles/structure.md) |
| `efeengine-render3d` | `crates/render3d` | lib | Opt-in 3D renderer plugin: GLB import (validated, steppable, on workers where there are any), materials, directional and point lights, frustum culling, a forward `Renderer3D` on wgpu. No 3D in SDL mode. | [crates/render3d/structure.md](crates/render3d/structure.md) |
| `efeengine-physics2d` | `crates/physics2d` | lib | Opt-in 2D physics plugin on Rapier `0.36.1` in world units (`length_unit`, 32 per metre): bodies, colliders, one-way platforms, `CharacterController2D`, queries, events, the Büke namespace `physics2d`; optional `debug-draw` and `enhanced-determinism`; works on `wasm32`. | [docs/gamewiki/rust/physics2d.md](docs/gamewiki/rust/physics2d.md) |
| `efeengine-physics3d` | `crates/physics3d` | lib | Opt-in 3D physics plugin on Rapier `0.36.1`: rigid bodies, colliders (incl. compound children), `CharacterController3D` (move-and-slide, stairs, crouch headroom), ray/shape/point queries, collision/sensor events, optional `enhanced-determinism` and headless `debug-draw`; works without `client` and on `wasm32`. | [crates/physics3d/structure.md](crates/physics3d/structure.md) |
| `efeengine-navigation` | `crates/navigation` | lib | Shared headless navigation library: quantized integer geometry, authored graphs/meshes, flat BVH, incremental weighted A*, funnel smoothing, top-down 2D generation, bake jobs, optional collider and model adapters, `.efnav` v1.0 assets/streaming, optional `nav` scripting and debug lines; works on `wasm32`. | [crates/navigation/structure.md](crates/navigation/structure.md) |
| `efe-nav-bake` | `crates/nav-bake` | lib + bin | Offline native CLI tool (`bake`, `inspect`, `validate`, `check`) for `.navsrc` RON manifests and `.efnav` v1.0 assets; no renderer or server deps. | [crates/nav-bake/structure.md](crates/nav-bake/structure.md) |
| `efeengine-editor` | `crates/editor` | lib + bin (`efe-editor`) | Standalone native `iced` editor application: project/scene management, build runner, and live connection to a running game over `efeengine-editor-link`. | [crates/editor/structure.md](crates/editor/structure.md) |
| `efeengine-editor-link` | `crates/editor-link` | lib | IPC/socket protocol bridge embedded in a game to expose scene inspection, editing, and gizmos to `efe-editor` (no-op on `wasm32`). | [crates/editor-link/structure.md](crates/editor-link/structure.md) |
| `efeengine-project` | `crates/project` | lib | `.efproj` XML project manifest reader/writer, validator, and new-project scaffolder. | [crates/project/structure.md](crates/project/structure.md) |
| `efevm` | `crates/efevm` | lib | Core bytecode VM: verified `.efvm` modules, register interpreter, fibers, fuel budget, host imports, `ApiIndex`, and pluggable execution backend trait; wasm32-compatible. | [crates/efevm/structure.md](crates/efevm/structure.md) |
| `efevm-jit` | `crates/efevm-jit` | lib | Optional Cranelift JIT backend (`JitBackend`) for `efevm` on native targets (delegates to interpreter when unsupported/debugged). | [crates/efevm-jit/structure.md](crates/efevm-jit/structure.md) |
| `buke` | `crates/buke` | lib | Büke language compiler: indentation-aware lexer, error-recovering parser, gradual type checker with fixed-point task effect analysis, compiler-owned semantic export (`analysis`), efevm codegen with GC root maps and `$task` dispatcher, append-only REPL compiler; wasm32-compatible. | [crates/buke/structure.md](crates/buke/structure.md) |
| `buke-rt` | `crates/buke-rt` | lib | Shared engine-independent Büke runtime: generational `BukeHeap`, quotas, operators, formatting, precise yield-triggered GC (`drive_gc`), cooperative task state/permission stack (`resume_buke`), and `buke.*` host registrations generic over `BukeHost`; wasm32-compatible. | [crates/buke-rt/structure.md](crates/buke-rt/structure.md) |
| `efa` | `crates/efa` | lib | `.efa` compiler run by the engine and toolchain: assembler (`asm`), linker (`link`), and mod-folder builder (`mod_folder`), with optional `.wasm` translation via `efe-wasm` (`wasm` feature). | [crates/efa/structure.md](crates/efa/structure.md) |
| `efemod` | `crates/efemod` | lib (`write` feature for packer) | `.efmod` mod package container (7z reader + canonical writer), `Manifest` (`[meta]`, versions, dependencies), and mod-declared `components.toml` parsing. | [crates/efemod/structure.md](crates/efemod/structure.md) |
| `efe-wasm` | `crates/efe-wasm` | lib | Translates WebAssembly (`.wasm`) guest modules into verified `.efvm` modules so mods can be written in Rust or C and run sandboxed on `efevm`. | [crates/efe-wasm/structure.md](crates/efe-wasm/structure.md) |
| `efe-guest` | `crates/efe-guest` | lib (`no_std` on `wasm32`) | Guest SDK for writing WASM mods in Rust (allocator, `provide!` / `provide_event!` / `scratch!` macros, `Entity`, `GuestStruct`) plus `include/efe_guest.h` for C/C++ mods. | [crates/efe-guest/structure.md](crates/efe-guest/structure.md) |
| `efe-native-abi` | `crates/efe-native-abi` | lib (`no_std` + `alloc`, no `unsafe`) | Stable ABI v1 constants, `#[repr(C)]` descriptor structs, canonical wire codec, FNV-1a hashes, and declarative `*.efnative.json` parser/validator. | [crates/efe-native-abi/structure.md](crates/efe-native-abi/structure.md) |
| `efe-native-macros` | `crates/efe-native-macros` | proc-macro | `#[derive(NativeStruct)]`, `#[export]`, and `module!` macros for Rust native mods. | [crates/efe-native-macros/structure.md](crates/efe-native-macros/structure.md) |
| `efe-native` | `crates/efe-native` | lib + C/C++ header | Author SDK for ABI v1 native mods in Rust and C/C++ (`include/efe_native.h`). | [crates/efe-native/structure.md](crates/efe-native/structure.md) |
| `efe-native-host` | `crates/efe-native-host` | lib (empty on `wasm32`) | Opt-in in-process loader (`NativeHostPlugin`, `NativeHost`) for approved format 3 native mods; verifies target, header, BLAKE3 hash, private staging, runtime descriptor, and pins images until exit. | [crates/efe-native-host/structure.md](crates/efe-native-host/structure.md) |
| `efescript` | `crates/efescript` | lib + bin | Scripting toolchain CLI (`run`, `build`, `dis`, `bundle`, `pack`, `api`, `api-export` including Rust/C guest bindgen, `lsp`, `debug`) and `std` host namespaces on `efevm`. | [crates/efescript/structure.md](crates/efescript/structure.md) |
| `proc_macros` | `crates/efescript/proc_macros` | proc-macro | Legacy proc-macros (`MAX_ADDR_SIZE`, `STACK_PAGE_COUNT`) from the removed `.efe` VM; unused in the workspace. | [crates/efescript/proc_macros/structure.md](crates/efescript/proc_macros/structure.md) |
| `strtohx` | `crates/efescript/strtohx` | bin | Legacy dev helper that converts text into `.efe` `push*` instructions; unused since `.efa` `db` string literals replaced `.efe`. | [crates/efescript/strtohx/structure.md](crates/efescript/strtohx/structure.md) |
| `calc` | `crates/calc` | lib + optional bin `cli` | Expression front end (lexer, Pratt parser, infix printer, checked `i128`/`f64`/`bool` evaluator, constant folder). Used by `efa` for `.efa` constant expressions. | [crates/calc/structure.md](crates/calc/structure.md) |
| `efepages` | `crates/efepages` | lib | Standalone sparse paged byte memory (unwritten memory reads as zeros); no longer depended on by `efescript`. | [crates/efepages/structure.md](crates/efepages/structure.md) |
| `page_size_macro` | `crates/efepages/page_size_macro` | proc-macro | Emits compile-time `PAGE_SIZE` from `efepage_size` env var (default `4096`) for `efepages`. | [crates/efepages/page_size_macro/structure.md](crates/efepages/page_size_macro/structure.md) |
| `efeengine-platform` | `crates/platform` | lib | The engine's std-like library: files (`AssetStore`, `UserStorage`), network, time, threads, environment and processes, native or web. Runtime crates reach the host only through it. | [crates/platform/structure.md](crates/platform/structure.md) |
| `efeengine-storage` | `crates/storage` | lib | Connects the platform's user storage to the engine: saved scenes, prefabs, save slots, mods imported on the web. | [crates/storage/structure.md](crates/storage/structure.md) |
| `efe-net-protocol` | `crates/net-protocol` | lib | Wire format of multiplayer: pure codecs and message types (no I/O). | [crates/net-protocol/structure.md](crates/net-protocol/structure.md) |
| `efeengine-multiplayer` | `crates/multiplayer` | lib | Server-authoritative replication, input ticks, prediction and reconciliation, interpolation, system sides (`#[server_system]` etc.), rooms; TCP, UDP and WebSocket transports. | [crates/multiplayer/structure.md](crates/multiplayer/structure.md) |
| `efeengine-gamewiki` | `crates/gamewiki` | tests | Compiles the code blocks of `docs/gamewiki`, checks its links, generates its Büke reference. | [crates/gamewiki/structure.md](crates/gamewiki/structure.md) |
| `efevm-aot` | `crates/efevm-aot` | lib | Build-time AOT compiler for `efevm` modules, used from a game's build script (feature `aot`; code only on Linux x86-64). | [crates/efevm-aot/structure.md](crates/efevm-aot/structure.md) |
| `efevm-aot-harness` | `crates/efevm-aot-harness` | lib | Test support: loads `efevm-aot` objects at run time so tests can run modules built on the fly. | [crates/efevm-aot-harness/structure.md](crates/efevm-aot-harness/structure.md) |
| `xtask` | `xtask` | bin | Workspace automation CLI (`cargo xtask`) for native/web builds, serving, API export, mod packing, script checking, and project commands. | — |

### Examples (`examples/`)

Most examples build as a `lib` (for wasm) plus a `native` binary. `net_game` has a server and a client binary instead (`net_game_server`, `net_game_client`).
- `aot_demo` — a script compiled ahead of time by the build script (`aot` feature, Linux x86-64); it times the same module on the interpreter, the JIT and the AOT code.
- `net_game` — multiplayer arena: server-authoritative, with a native and a browser client over TCP, UDP or WebSocket; it is a PWA.
- `server_demo` — a dedicated server with no window or GPU: balls bounce in a box on the fixed step, and the state is printed each second.
- `test_example` — minimal sample game running the engine loop.
- `audio_demo` — `efeengine-audio` demo: looping music, panned effects, bus mute and master volume keys, a positional emitter (WASD) around the listener, F low-pass / R reverb bus effects; `AUDIO_DEMO_SECS=<n>` for automated runs (native); on the web `?efe_audio=post` forces the single-thread fallback.
- `input_test` — manual input test logging keyboard, mouse, wheel, text, touch, focus, and resize changes.
- `custom_renderer` — template for a custom game `Renderer` with a stub WGSL shader.
- `own_ui` — four ways to build UI without `efeengine-ui` or the editor (`OWN_UI_MODE=none|overlay|iced` natively, `?mode=dom` on the web); headless smoke tests and `tests/web/run.mjs`.
- `model_viewer` — `efeengine-render3d` demo: a lit turntable with a sprite, a world label and a panel, one model fetched from the game's assets, orbit with mouse or touch; `tests/web` checks it in browsers.
- `physics2d` — 2D platformer room: crates, ramp, one-way platform, coin sensor and a Büke-scripted ball, with tests.
- `physics3d` — headless `efeengine-physics3d` demo: stacked boxes, a stair-climbing `CharacterController3D`, and a sensor trigger, with a smoke test.
- `physics_playground` — interactive 3D physics sandbox (native and web): FPS movement, raycast shooter, stacked boxes, balls, ramp/stairs, dominoes, seesaw joint, trigger zone, Büke `physics3d` fountain and patrol bot, and `DebugLines3D` collider wireframes (`F1`).
- `navigation` — `efeengine-navigation` demo (`navigation_demo`): five authored maps in all three modes, start and goal by click or keys, layers, work per tick; a building baked from 3D triangles (`src/building3d.rs`); headless tests.
- `multi_window` — multi-window rendering and UI demonstration.
- `ui_demo` — `efeengine-ui` showcase and integration tests.
- `editor_demo` — scene/editor integration demo.
- `video_demo` — `efeengine-video` playing an embedded AV1 + Opus WebM with pause, loop, seek and mute keys.
- `ruin_blade` — mini 2D Metroidvania (core, UI, world UI, audio): five zones, melee and magic attacks, a merchant shop.
- `script_demo` — scripting & modding demo (`.efa` scripts, mod folders, WASM mod end-to-end tests, `efeengine-editor-link`).
- `coin_dash` — full sample game using `efeengine-core`, `efeengine-ui`, and `efeengine-world-ui`.
- `coin_dash_scripts` — `coin_dash` variant driven by `.efa` scripts.
- `coin_dash_buke` — `coin_dash` written in Büke: a game script and two mods sharing a component, an event and provided functions.
- `coin_dash_mods` — `coin_dash` variant loading `.efmod` mod packages (natively from `target/mods/`, on the web from the bundled `.efmod` files); the `dash_sfx` mod plays a coin sound through the `audio` namespace (`?autoplay=1` on the web lets the bot play).
- `coin_dash_wasm` — `coin_dash` variant loading Rust/WASM mods via `efe-wasm` and `efe-guest`.

## How the crates depend on each other

```text
examples/* ──┬─► efeengine-core ──► efeengine-macros
             │        │
             │        ├──► efecs (`hecs`) ──► hecs-macros
             │        ├──► efevm
             │        ├──► buke (feature `buke`) ──► efevm
             │        ├──► efemod ──► efevm
             │        ├──► efa (default feature `efa`) ──► efevm, efemod, calc, efe-wasm (feature `wasm`), buke (feature `buke`)
             │        ├──► efevm-jit (native feature `jit`) ──► efevm
             │        └──► efe-wasm (native feature `wasm-mods`) ──► efevm
             │
             ├─► efeengine-ui ──► efeui-core, efeengine-core, efeengine-project (feature `editor`)
             ├─► efeengine-world-ui ──► efeengine-core, efeengine-ui
             ├─► efeengine-render3d ──► efeengine-core, efeengine-platform, gltf
             ├─► efeengine-physics2d ──► efeengine-core (no default features), rapier2d
             ├─► efeengine-physics3d ──► efeengine-core (no default features), rapier3d
             ├─► efeengine-navigation ──► efeengine-core (no default features), thiserror
             ├─► efeengine-audio ──► efeengine-core (no default features), sdl3 (feature `sdl`), wasm-bindgen / web-sys (feature `web`, wasm)
             ├─► efeengine-video ──► efeengine-core (no default features), efeengine-audio
             └─► efeengine-editor-link ──► efeengine-core

efeengine-editor ──► efeengine-editor-link, efeengine-project

efeengine-multiplayer ──► efeengine-core, efe-net-protocol, efeengine-platform
efeengine-net-physics ──► efeengine-core (no default features), efeengine-multiplayer (no default features), efeengine-physics2d (feature `dim2`), efeengine-physics3d (feature `dim3`)
efeengine-storage ──► efeengine-platform, efeengine-core

xtask ──► efescript ──► efa (with `wasm`, `buke`), efevm, efemod (with `write`), efe-wasm

efe-native-host ──► efeengine-core (no default features), efemod, efe-native-abi   (native only; empty on wasm32)
efe-native ──► efe-native-abi, efe-native-macros   (standalone native mod SDK)
efe-guest                (standalone guest SDK, depended on by external WASM mod crates)
buke ──► efevm                  (Büke compiler; efeengine-core uses it with feature `buke`)
efepages ──► page_size_macro   (standalone)
proc_macros, strtohx           (standalone legacy)
```

The engine runs scripts on `efevm` directly (`engine::scripting` in `efeengine-core`), compiles `.efa` via `efa`, optionally translates `.wasm` mods via `efe-wasm` (`wasm-mods`), and optionally JIT-compiles via `efevm-jit` (`jit`). It does not depend on `efescript`, which is the developer toolchain (CLI, bindgen, LSP, debugger).

## Build and run

`./build.py` (Python, standard library only; `python build.py` on Windows) and `cargo xtask` provide the main build and run commands:

| Command | Effect |
|---|---|
| `./build.py` | Interactive: choose example, native or web, build or run |
| `./build.py run <example> native` | Build and start the native (SDL3) binary (e.g. `coin_dash`, `input_test`) |
| `./build.py run <example> web [--port N]` | Build to wasm, assemble `dist/<example>/`, serve it on `http://localhost:8080/` with COOP/COEP headers |
| `./build.py dist <example>` | Release web build ready to upload to a static host |
| `cargo xtask api-export <example>` | Build natively and write the script API index to `target/efapi/<example>.efapi` |
| `cargo xtask mods <example>` | Pack `examples/<example>/mods/*` into `target/mods/<example>/` as `.efmod` packages |
| `cargo xtask check-scripts <example>` | Export the API index, then assemble every `.efa` script of the example against it |
| `./build.py check` / `test` / `doctor` / `clean` | Type-check, run tests, report missing tools, clean |
| `./build.py dev <linux\|web\|windows>` | Point rust-analyzer at a target (`.vscode/settings.json`) |

Requirements:
- **Nightly Rust** with `rust-src` and the `wasm32-unknown-unknown` target (`rust-toolchain` selects nightly automatically).
- **Native:** system SDL3 development files (`SDL3-devel` / `libsdl3-dev`), or `--static` to build SDL3 from source (needs cmake, a C compiler, and X11/Wayland, GL, ALSA headers).
- **Web:** `wasm-bindgen-cli` matching `wasm-bindgen` in `Cargo.lock` (`./build.py doctor` prints the install command). Served with COOP/COEP headers for wasm threads (`scripts/serve.py` locally; `templates/web/_headers` on static hosts).

## Where things stand

Each crate's `structure.md` lists current details and known gaps. High-level summary:
- **Platform, storage & multiplayer:** `efeengine-platform` and `efeengine-storage` are used by the engine and the examples on native and web; `efeengine-multiplayer` runs over TCP, UDP and WebSocket, with optional authoritative physics and 2D character prediction in `efeengine-net-physics` (see `docs/MULTIPLAYER.md`).
- **Engine & ECS:** `efeengine-core` runs on forked `efecs` (`hecs`) with dynamic components and change-detection ticks, fixed-timestep hybrid sequential/parallel schedules, scenes/prefabs/schema reflection, multi-window `RenderFrame` (`Renderer2D`/`Renderer3D`/`CustomRenderer` + overlays), and native SDL3 / web DOM / headless backends.
- **UI:** `efeui-core` + `efeengine-ui` have working web DOM, native `iced`, and Draw2D fallback backends, plus `efeengine-world-ui` for world-space panels.
- **Editor & Projects:** `efeengine-project` (`.efproj`), `efeengine-editor-link` (IPC), and `efeengine-editor` (`efe-editor`) are in the workspace for standalone editing alongside in-game editor panels.
- **Scripting & Mods:** `efevm` (with optional `efevm-jit` Cranelift backend), `efa`, `efemod`, `efe-wasm`, `efe-guest`, and `efescript` support `.efa` assembly and Rust/C `.wasm` guest mods. `efescript`'s high-level `compiler/` front end is still a stub.
- **Standalone / legacy:** `efepages`, `efescript/proc_macros`, and `efescript/strtohx` remain standalone/legacy crates.
