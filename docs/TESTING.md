# Testing

## Tests

```sh
cargo test --workspace                     # everything, doc tests included
cargo nextest run --workspace              # the same tests, one process each
cargo test --workspace --doc               # nextest does not run doc tests
cargo test -p efeengine-ui -- --ignored    # tests that need a real GPU
```

`.config/nextest.toml` runs the tests that set up a GPU device or SDL video one at a time
(groups `gpu` and `sdl`); `cargo nextest show-config test-groups` lists what is in them. CI uses
`--profile ci`.

## Colour check

`examples/colour_check` draws a fixed scene (sprites, Draw2D, the fallback UI) with known greys
and checks the colours that reach the screen.

- Native: `cargo test -p colour_check` checks Vulkan and GL, each in a child process. A backend
  without an adapter is skipped and the test says so. CI runs
  `LIBGL_ALWAYS_SOFTWARE=1 cargo test -p colour_check -- --nocapture` on Mesa's software drivers
  and fails if the output says "skipped".
- Browser: `cd examples/colour_check/tests/web && npm install && node run.mjs [webgpu|webgl|firefox]`
  builds the example for the web and checks the same cells in Chromium (WebGPU, WebGL2) or Firefox
  (WebGL2). Firefox needs a display: start `Xvfb -displayfd N` yourself and set `DISPLAY` to the
  number it reports; `xvfb-run -a` may attach to a foreign X server.

## Fuzzing

The deterministic fuzz tests inside the test suites run everywhere. The `cargo-fuzz` targets go
further and need nightly and `cargo install --locked cargo-fuzz`.

| Crate | Target | Input |
|---|---|---|
| `efa` | `build_mod` | a mod folder: build and assemble |
| `efevm` | `load_efvm` | `.efvm`: decode, verify, run with small limits |
| `efevm` | `read_efapi` | `.efapi` text |
| `efemod` | `read_efmod` | `.efmod` archive, manifest and module, dependency resolution |
| `net-protocol` | `packet` | whole packets |
| `net-protocol` | `payload` | message payloads (handshake, snapshot, delta) and component data |
| `net-protocol` | `reassemble` | a stream of fragments |

```sh
cd crates/efevm
cargo fuzz run load_efvm fuzz/corpus/load_efvm fuzz/seeds/load_efvm -- -max_total_time=300
```

New inputs are written to `fuzz/corpus/` (ignored by git); `fuzz/seeds/` is committed. A crash
leaves its input in `fuzz/artifacts/<target>/`: replay it with
`cargo fuzz run <target> <file>`, then add a regression test to the crate.

Seeds:

- `.efvm`, `.efmod` and mod `.efapi` seeds are the files `cargo xtask mods <example>` writes to
  `target/mods/<example>/` (`script_demo`, `coin_dash_mods`, `coin_dash_buke`). `module.efvm` and
  `manifest.json` come out of a package with `7z e`. A `read_efmod` seed starts with a mode byte
  (see the target); `\0` for a package.
- `net-protocol`: `EFE_FUZZ_SEEDS=$PWD/crates/net-protocol/fuzz/seeds cargo test -p efe-net-protocol -- --ignored write_fuzz_seeds`.

## cargo-deny

```sh
cargo install --locked cargo-deny
cargo deny check      # advisories, licences, bans (duplicate versions), sources
```

The policy and the reason for each exception are in `deny.toml`.

## Miri

```sh
rustup component add miri rust-src
cargo miri test -p efevm -p efe-net-protocol
MIRIFLAGS=-Zmiri-ignore-leaks cargo miri test -p efeengine-core --no-default-features --features server --lib -- engine::parallel::
# efemod on x86_64: lzma-rust2 decodes with inline assembly, so interpret another target
cargo miri test -p efemod --target riscv64gc-unknown-linux-gnu
```

`-Zmiri-ignore-leaks` is for the global thread pool, whose workers outlive the tests.

The fuzz and exhaustive loops run far fewer rounds under Miri (`cfg!(miri)`), and tests that
start programs, touch the repository or take hours interpreted are ignored there. Even so, `efevm`
takes about an hour and a half and `efemod` about 70 minutes (measured on a developer machine).

In CI (`.github/workflows/quality.yml`), the wire-format and parallel-executor Miri jobs run on
every push and pull request. The `efevm` and `efemod` jobs are slow, so they run only on the
nightly schedule (03:17 UTC) and on manual `workflow_dispatch`.

`unsafe` in `core` and `platform` that Miri cannot run:

| Where | Why |
|---|---|
| `core` `render/sdl_draw2d.rs`, `graphics.rs`, `window/{clipboard,sdl_backend,sdl_impls}.rs`, the native logger in `log.rs` | calls into SDL (foreign functions) |
| `core` `render/gpu.rs` | wgpu surfaces and display handles (GPU driver) |
| `core` `window/web_backend.rs`, the web logger in `log.rs`, `lib.rs`; `platform` `thread/web.rs` | wasm only, calls into JavaScript |
