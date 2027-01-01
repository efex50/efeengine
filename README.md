# efeengine

Monorepo for the efe game engine.

### Engine

| Path | Crate | What it is |
|---|---|---|
| `crates/core` | `efeengine-core` | Engine core: ECS world and schedule, SDL3 (native) / web window, wgpu renderer, scenes and prefabs, script and mod runtime |
| `crates/core/macros` | `efeengine-macros` | `#[main]` entry-point macro (native + wasm), component and script derives |
| `crates/efecs` | `efecs` | Fork of `hecs` with dynamic components and change detection (`macros/`: `hecs-macros`) |
| `crates/ui-core` | `efeui-core` | Engine-independent UI model: tree, styles, themes, bindings, diffing |
| `crates/ui` | `efeengine-ui` | UI for the engine: web DOM, native iced and Draw2D backends, debug menu, in-game editor |
| `crates/world-ui` | `efeengine-world-ui` | UI panels and billboards anchored in the world |
| `crates/text2d` | `efeengine-text2d` | World-space 2D text rendered as textured quads via `Quads2D` |
| `crates/particles` | `efeengine-particles` | Shared particle spawn clock and opt-in 2D CPU particle emitter plugin |
| `crates/render3d` | `efeengine-render3d` | Opt-in 3D renderer: GLB models, materials, lights (not in SDL mode) |
| `crates/shaders` | `efeengine-shaders` | Shader contracts, registry, WGSL validation and the mod bridge shared by the renderers |
| `crates/shader-build` | `efeengine-shader-build` | Build-time WESL to WGSL compiler |
| `crates/sprite-shaders` | `efeengine-sprite-shaders` | Custom shaders on 2D sprites, from the game or a mod |
| `crates/physics2d` | `efeengine-physics2d` | Opt-in 2D physics on Rapier: bodies, one-way platforms, character controller, queries |
| `crates/physics3d` | `efeengine-physics3d` | Opt-in 3D physics on Rapier: bodies, character controller, queries |
| `crates/navigation` | `efeengine-navigation` | Pathfinding for 3D ground, top-down and platformer maps: baking, agents, obstacles, carving |
| `crates/nav-bake` | `efe-nav-bake` | Command line tool that bakes and checks `.efnav` maps |
| `crates/audio` | `efeengine-audio` | Opus / Vorbis decoding, mixer, buses and effects; SDL3, web and headless output |
| `crates/video` | `efeengine-video` | In-game video (WebM with AV1 and Opus / Vorbis) as a texture |
| `crates/platform` | `efeengine-platform` | The engine's std-like library: files, network, time, threads, environment, processes; native or web |
| `crates/storage` | `efeengine-storage` | User storage for saved scenes, prefabs, save slots and imported mods |
| `crates/net-protocol` | `efe-net-protocol` | Multiplayer wire format (codecs and messages) |
| `crates/multiplayer` | `efeengine-multiplayer` | Multiplayer: replication, prediction, interpolation, rooms; TCP, UDP and WebSocket |
| `crates/net-physics` | `efeengine-net-physics` | Server-simulated physics for multiplayer, with a predicted character (2D and 3D) |

### Editor and projects

| Path | Crate | What it is |
|---|---|---|
| `crates/editor` | `efeengine-editor` | `efe-editor`, the standalone desktop editor (iced) |
| `crates/editor-link` | `efeengine-editor-link` | Localhost link between a running game and the editor |
| `crates/project` | `efeengine-project` | The `.efproj` project file: parse, write, check, scaffold |

### Scripting and mods

| Path | Crate | What it is |
|---|---|---|
| `crates/efevm` | `efevm` | Bytecode VM for scripts: verified `.efvm` modules, interpreter, fibers, budgets, host registry and API index (`.efapi`); no dependencies |
| `crates/efevm-jit` | `efevm-jit` | Optional Cranelift JIT backend for `efevm` (native only) |
| `crates/buke` | `buke` | Compiler of the Büke language ([spec](buke/buke_lang_en.md), [how to write it](docs/buke/SKILL.md)) |
| `crates/buke-rt` | `buke-rt` | Runtime of Büke: heap, garbage collection, operators, quotas |
| `crates/efevm-aot` | `efevm-aot` | Build-time AOT compiler for `efevm` modules (code for Linux x86-64 only) |
| `crates/efa` | `efa` | `.efa` assembler, linker and mod-folder builder |
| `crates/efemod` | `efemod` | `.efmod` mod packages: container, manifest, dependency resolution |
| `crates/efe-wasm` | `efe-wasm` | Translates `.wasm` modules to `efevm`, for mods in Rust or C |
| `crates/efe-guest` | `efe-guest` | Guest SDK for those mods (Rust, and a C header) |
| `crates/efe-native` | `efe-native` | SDK for native mods in Rust, C and C++ (`efe-native-abi`, `efe-native-macros`) |
| `crates/efe-native-host` | `efe-native-host` | Opt-in loader for native mods the player approved (not on the web) |
| `crates/efescript` | `efescript` | Scripting toolchain: the `efescript` CLI (run, build, dis, bundle, pack, api, lsp, debug) with the `std` host |

### Other

| Path | Crate | What it is |
|---|---|---|
| `crates/calc` | `calc` | Expression parser / printer / simplifier, used by `efa` |
| `crates/efepages` | `efepages` | Paged memory (`page_size_macro` inside); no longer used since the old `.efe` VM was removed |
| `crates/gamewiki` | `efeengine-gamewiki` | Tests that keep [docs/gamewiki](docs/gamewiki/SKILL.md) true |
| `xtask` | `xtask` | Build, run, serve and project commands (`cargo xtask`) |

## Examples

Each directory under `examples/` is a game or demo. Most have a native binary and a wasm library.

| Example | Shows |
|---|---|
| `test_example` | Minimal game running the engine loop |
| `input_test` | Keyboard, mouse, touch, focus and resize events |
| `custom_renderer` | Template for a game's own renderer |
| `multi_window` | Several windows with rendering and UI |
| `model_viewer` | 3D: models, lights, shadows, sky, an animated figure, orbit camera, a fetched `.glb` |
| `navigation` | Pathfinding: 3D room, top-down and platformer maps, live search view |
| `ui_demo` | `efeengine-ui` widgets |
| `audio_demo` | Music, effects, buses, positional audio |
| `video_demo` | `efeengine-video` playback |
| `editor_demo` | Scenes, prefabs and the editor |
| `script_demo` | `.efa` scripts, mod folders and WASM mods |
| `coin_dash` | Small complete game |
| `coin_dash_3d` | The same game in 3D, for desktop and phone browsers |
| `own_ui` | Four ways to build UI without `efeengine-ui` |
| `colour_check` | Checks colours and 2D rendering across platforms |
| `native_mod` | A native mod with a portable fallback from the same Rust source |
| `map-game` | Country strategy map (work in progress) |
| `adana1.6` | 3D tactical shooter with bots, offline and over WebSocket |
| `physics2d` | 2D platformer room on `physics2d`: crates to push, a ramp, a one-way platform, a coin sensor and a ball driven by a Büke script |
| `physics_playground` | Interactive 3D physics sandbox (native and web): stacked boxes, ramp/stairs, dominoes, seesaw, trigger zone, raycast shooter, Büke `physics3d` fountain & patrol bot, `DebugLines3D` wireframes (`F1`) |
| `coin_dash_scripts` | The same game with its rules in `.efa` |
| `coin_dash_buke` | The same game in Büke, with mods |
| `coin_dash_mods` | The same game loading `.efmod` packages |
| `coin_dash_wasm` | The same game with Rust and C mods through wasm |
| `ruin_blade` | 2D Metroidvania: combat, shop, audio, world UI |
| `aot_demo` | A script compiled ahead of time (`aot` feature, Linux x86-64), timed against the interpreter and the JIT |
| `net_game` | Multiplayer arena: server and clients, TCP, UDP or WebSocket, browser client (see Multiplayer below) |
| `physics_net` | 3D multiplayer physics: server-simulated dynamic boxes, stairs and ramp, predicted local character, interpolated others, teleport pad, TCP/UDP/WebSocket and browser build |
| `server_demo` | Dedicated server without a window: prints the world state each second |

The core crate is named `efeengine-core` rather than `core` because a crate called
`core` would clash with Rust's built-in `core` library.

## What works now

- Native (SDL3) and web builds of the examples. The web build is a PWA with a service worker, a manifest and offline reload.
- Scripts run in the `efevm` interpreter (`.efa` and Büke). A JIT (`--jit`) is available on native builds, and AOT only on Linux x86-64.
- Multiplayer: `net_game` runs over TCP, UDP and WebSocket. Its tests pass locally with `cargo test -p efeengine-multiplayer --features websocket` (the WebSocket tests need the feature).
- Not checked: Safari, Android, iOS, and AOT on Windows and macOS. Native mods, navigation and network physics were run on Linux and (where they exist there) in Chromium and Firefox only. The in-game editor is work in progress. CI runs on GitHub for `main`.

Version 0.9.0. What is in it: [CHANGELOG.md](CHANGELOG.md). The roadmap with the state of each item is in [ROADMAP.md](ROADMAP.md).

## Branches

- `main`: the merged `main` branches of all projects.
- `world`: `main` plus realgameengine's `world` branch (hecs ECS, thread pool, window
  events). It uses nightly Rust (`rust-toolchain`) and wasm threads
  (`.cargo/config.toml`: atomics, shared memory, `-Z build-std`), and links the
  system SDL3 instead of building it from source.

## Building and running

Everything goes through `./build.py` (Python 3.9+, standard library only; on Windows use
`python build.py`). Run it without arguments to be asked which example to use, whether to
run it native or on the web, and whether to run or just build:

```sh
./build.py                                   # interactive
./build.py run   test_example native [--release] [--static]
./build.py run   test_example web    [--release] [--port 8080]
./build.py build test_example native|web [--release]
./build.py dist  test_example                # web publish folder
./build.py build test_example android [--release] [--abi ABI] [--podman]  # signed APK (docs/ANDROID.md)
./build.py list | check | test | doctor
./build.py dev linux|web|windows|<triple>    # rust-analyzer target (.vscode/settings.json)
./build.py clean [test_example]
```

Add `--dry-run` to print the commands instead of running them. Native builds link the
system SDL3 (`sudo dnf install SDL3-devel`); `--static` builds SDL3 from source instead and
needs a C compiler and CMake (`sudo dnf install gcc gcc-c++ cmake`). `./build.py doctor`
reports what is missing.

### Rust alternative: `cargo xtask`

The same commands are also available as a Rust tool (`xtask/`, using clap, dialoguer and
tiny_http), so nothing but cargo is needed. `build.py` keeps working as before.

```sh
cargo xtask                                  # interactive (arrow keys)
cargo xtask run test_example native [--release] [--static]
cargo xtask run test_example web [--port 8080] [--host 0.0.0.0]
cargo xtask serve test_example               # serve dist/ again without rebuilding
cargo xtask build | dist | list | check | test | doctor | dev | clean
cargo xtask mods <example>                   # pack examples/<example>/mods/* into .efmod packages; build/dist copy them
cargo xtask --help                           # every command and flag
```

## Web

Examples can be built to wasm and served in the browser (nightly Rust with `rust-src`
and the `wasm32-unknown-unknown` target, plus `wasm-bindgen-cli` matching `Cargo.lock`):

```sh
./build.py run test_example web [--release] [--port 8080]
./build.py dist test_example           # release build, publish-ready
```

`scripts/web.py` (also `scripts/web.sh`) still works directly:
`scripts/web.sh build|serve|dist <example> [--release] [--port N]`.

Output goes to `dist/<example>/` (gitignored). The page needs the
`Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp`
headers for wasm threads: `scripts/serve.py` sends them locally, and `_headers` covers
Netlify / Cloudflare Pages. The build is also a PWA: its service worker caches the game for
offline play and adds those headers on hosts that cannot set them (GitHub Pages). See
[docs/PWA_PLAN.md](docs/PWA_PLAN.md) and
[templates/web/README.md](templates/web/README.md).

## Making a game

AI agents start at [AGENTS.md](AGENTS.md). [docs/README.md](docs/README.md) lists every document and says which are only plans.

[docs/gamewiki](docs/gamewiki/SKILL.md) documents the API for people and AI agents: notes with compiled
examples for Rust and Büke, and a generated reference of every public item.

## 3D

[docs/RENDER3D.md](docs/RENDER3D.md) is the guide to `efeengine-render3d`: adding the plugin,
loading models, lights, shadows, sky, animation, limits and what is not supported.
[examples/model_viewer](examples/model_viewer/README.md) shows all of it.

## Multiplayer

```sh
cargo run -p net_game --no-default-features --features server --bin net_game_server
cargo run -p net_game --bin net_game_client -- --connect 127.0.0.1:7777 --name alice
cargo run -p server_demo                              # headless server, no window
cargo test -p efeengine-multiplayer
```

The server takes `--transport tcp,udp,ws`; the browser client and the options are in
[examples/net_game/README.md](examples/net_game/README.md). Design and open items: [docs/MULTIPLAYER.md](docs/MULTIPLAYER.md).

## Scripting and the API index

Scripts are written in `.efa` (below) or in [Büke](buke/buke_lang_en.md). The `.efa` assembler turns scripts into `efevm` modules (`.efvm`), and the
engine runs them in its script system (`crates/core`, `engine::scripting`). Host functions are
registered in one `HostRegistry`, and that registry is the only way to make a function callable.
The registry is also written out as the API index, a JSON `.efapi` file. The index is the
contract between the game, the assembler (`efescript build --api`) and the editor (`efescript lsp --api`).
Without `--api`, the Büke language server checks ordinary Büke, the prelude (`map`, `filter`, `sorted`)
and standalone `std.*` namespaces while suppressing cascading unresolved-engine diagnostics.

```sh
cargo xtask api-export script_demo                    # writes target/efapi/script_demo.efapi
cargo run -p efescript -- api target/efapi/script_demo.efapi
cargo test -p script_demo                             # end to end: index, assemble, run, mods
```

- [crates/efescript/README.md](crates/efescript/README.md): the toolchain and CLI.
- [docs/MOD_LOADING.md](docs/MOD_LOADING.md): loading scripts and mods, sources, policy, reload, the script cache.
- [crates/efevm/API_INDEX.md](crates/efevm/API_INDEX.md): the `.efapi` format.
- [examples/script_demo](examples/script_demo): the example game (`cargo xtask run script_demo native` builds and runs its scripts).

## History

The original repositories (realgameengine, efescript, calc) were merged with their
full `main` history. Each "Import ..." commit is a merge whose second parent is the
old repository's `main`, so `git log --oneline <import-commit>^2` lists its history.
Files in those old commits sit at their original paths (e.g. `src/lib.rs`, not
`crates/core/src/lib.rs`).
