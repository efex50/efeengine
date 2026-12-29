# Build, run, package

The repository's build tool is `cargo xtask` (run it from the repository root). It works on the games in `examples/`; a game elsewhere is an ordinary cargo package.

## Commands

```sh
cargo xtask                              # asks which example, native or web
cargo xtask list                         # the examples
cargo xtask doctor                       # missing tools and how to install them
cargo xtask run coin_dash native         # build and run
cargo xtask run coin_dash web            # build, serve on 127.0.0.1:8080
cargo xtask build coin_dash native --release
cargo xtask dist coin_dash               # publish-ready web folder in dist/coin_dash/
cargo xtask serve coin_dash              # serve dist/ without rebuilding
cargo xtask capture coin_dash            # screenshots without a window
cargo xtask editor coin_dash             # game plus the standalone editor
cargo xtask api-export coin_dash         # the script API index (.efapi)
cargo xtask mods coin_dash_mods          # pack mods/*/ into .efmod
cargo xtask mod-api examples/coin_dash_mods/mods/NAME   # API fragment of one mod
cargo xtask check-scripts coin_dash_scripts             # check scripts/*.efa
cargo xtask check                        # cargo check: native and wasm32
cargo xtask clean coin_dash
```

| Flag | On | Meaning |
|---|---|---|
| `--release` | build, run, editor, capture | optimised |
| `--static` | native | build SDL3 from source and link it statically |
| `--jit` | native | script JIT |
| `--port`, `--host` | run web, serve | server address; `--host 0.0.0.0` for other devices |
| `--single-threaded`, `--threads-only` | web | which web variant to build |
| `--remote[=HOST]` | native | compile on another machine over SSH |
| `--dry-run` | all | print the commands only |

In a script or CI give the example and the target: without a terminal nothing is asked and the command fails.

## Web

- A release web build has two variants: with threads (needs a cross-origin isolated page) and without.
- There are no files, no clipboard and no secondary windows in the browser. Embed assets with `include_bytes!`; save with [storage](online/storage.md).
- The game crate must be `cdylib` and use `#[main]`, see [start](start.md).

More: [embedding](../../WEB_EMBEDDING.md), [variants](../../WEB_VARIANTS.md).

## Android

`./build.py build <example> android` makes an APK (`cargo xtask` has no Android target). See [Android](../../ANDROID.md).

## `.efproj`

An XML file in the game's folder that names the game for the editor and brands web and Android builds (`<Pwa>`: name, colours, icon; `<Android>`: application id, version). `Name`, `Package`, `StartScene` and `EngineVersion` are required; unknown elements are errors. Format and example: [project file](../../PROJECT_FILE.md).

## Environment variables a game reads

| Variable | Effect |
|---|---|
| `EFE_THREADS` | thread pool size |
| `EFE_GPU_MODE` | `auto`, `wgpu`, `wgpu-gl`, `sdl` |
| `EFE_CAPTURE=<dir>` | capture instead of opening a window (see [capture](capture.md)) |
| `EFE_API_EXPORT=<path>` | write the API index and exit |
| `RUST_LOG` | filter of `log` messages (default `warn`) |

Full signatures: [config](../reference/rust/core/config.md), [project crate](../reference/rust/project/index.md). Neighbours: [testing](testing.md), [scripting](scripting/index.md), [remote builds](../../REMOTE_BUILD.md).
