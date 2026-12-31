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

### Cross-platform 2D check (ROADMAP 4A.18)

`COLOUR_CHECK_SCENE=xplat` (native) / `?scene=xplat&time=1.25` (web) switches `examples/colour_check`
to a deterministic 2D scene covering sprite rotation, non-uniform scale, flip X/Y/XY, linear tint,
overlapping straight-alpha transparency, scrambled layer sorting, batch switching, camera zoom and
offset, and `Draw2D` nearest vs linear texture sampling, additive blending, and diagonal lines.

- Native: `LIBGL_ALWAYS_SOFTWARE=1 cargo test -p colour_check --test xplat -- --nocapture` compares
  offscreen Vulkan vs GL, checks fixed-time determinism and time sensitivity, verifies that a 2 px
  sprite shift (`mutant=shift`) and a tint change (`mutant=colour`) both fail the tolerance, compares
  linear vs nearest `SpriteRenderer`, runs a resize sequence including `0x0` and back plus scale
  factors `1`, `1.5`, and `2`, and tests pause/resume and delta-time clamping.
- Browser: `cd examples/colour_check/tests/web && node xplat.mjs [webgpu|webgl|firefox]` compares
  Chromium (WebGPU, WebGL2) and Firefox (WebGL2; run via `scripts/with_xvfb.sh node xplat.mjs firefox`)
  against native offscreen software captures (`COLOUR_REFERENCE=DIR` reuses pre-generated ones,
  `COLOUR_NO_BUILD=1` reuses `dist/colour_check`), runs resize (`480x480`, `800x400`, `400x600`,
  `513x377`, `0x0`, back to `640x480`) and DPR `1` / `1.5` / `2` checks, verifies mutant rejection,
  and tests background-tab hiding with both live `rAF`, stalled `rAF` (`Stop`+`Start` in one frame),
  and `data-pause-hidden="off"` (`MAX_DELTA` / `MAX_FIXED_STEPS` clamp).
- Tolerance (shared by `tests/xplat.rs` and `tests/web/xplat.mjs`): per-channel sRGB limit `4`,
  at most `0.02%` non-edge pixels above that limit (no matching 3x3 neighbour in the reference),
  at most `1.0%` raw pixels above that limit, and mean channel error at most `1.0`.

### Cross-platform 2D features check (`flat2d`, ROADMAP 4A.16)

`COLOUR_CHECK_SCENE=flat2d` (native) / `?scene=flat2d&telemetry=1` (web) switches
`examples/colour_check` to a fixed scene covering sprite layers, `NineSlice2D` (stretch and
repeat/hollow), sprite shader quads interleaved between layers, runtime sprite shader textures
(`ShaderRegistry::set_texture`, the backing call of `engine.shader.set_texture`, with
`Nearest/Clamp` and `Linear/Repeat` slots), CPU particles (`efeengine-particles`, fixed seed and
step count, alpha and additive), world-space text (`efeengine-text2d`, unrotated and
wrapped/rotated, plus layer-over-text occlusion), and 9-slice fills in world UI
(`efeengine-world-ui`).

- Native: `LIBGL_ALWAYS_SOFTWARE=1 cargo test -p colour_check --test flat2d -- --nocapture` checks
  Vulkan and GL offscreen renders at scale `1` (`640x480`) and scale `2` (`1280x960` with
  `COLOUR_CHECK_SCALE=2` / `ScaleFactorChanged`), verifies determinism, confirms both sprite
  shaders reach `Ready` with particles and `WorldText` rendered, checks all 8 feature mutants
  (`layers`, `nineslice`, `shader`, `shadertex`, `particles`, `text2d`, `textshift`, `worldui9`)
  fail the shared tolerance, and compares Vulkan vs GL pixels and 4A.16 text bounding boxes /
  centroids (`edge <= 1 px`, `centroid <= 1.5 px`).
- Browser: `cd examples/colour_check/tests/web && node flat2d.mjs [webgpu|webgl|firefox]` compares
  Chromium (WebGPU, WebGL2) and Firefox (WebGL2; run via `scripts/with_xvfb.sh node flat2d.mjs firefox`)
  against native offscreen software captures at DPR `1` (`640x480`) and DPR `2` (`1280x960`,
  `native-1280x960-s2`), waits for `[flat2d] status` to report both shaders `Ready`, particles and
  text rendered, verifies the same tolerance and text placement limits, and checks rejection of all
  8 feature mutants. Inside the text boxes the channel limit is `12` instead of `4`: Chromium's
  SwiftShader differs by up to `9` at glyph edges. Supports `COLOUR_NO_BUILD=1`, `COLOUR_SHOTS=DIR`, and `COLOUR_REFERENCE=DIR`.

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
