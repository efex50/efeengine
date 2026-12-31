# colour_check

Cross-platform colour and 2D rendering verification example for `efeengine`.

## Scenes

Selected with `COLOUR_CHECK_SCENE` (native) or `?scene=` (browser):

- Default (`colours`): 4x3 grey-cell grid drawn by sprites, `Draw2D`, and the fallback UI (`tests/pixels.rs`, `tests/web/run.mjs`).
- `xplat` (ROADMAP 4A.18): deterministic sprites, blend modes, nearest/linear textures, camera zoom/offset, resize and DPR checks, and background-tab clamping (`tests/xplat.rs`, `tests/web/xplat.mjs`).
- `flat2d` (new 2D features, ROADMAP 4A.16): deterministic showcase of sprite layers, `NineSlice2D` (stretch and repeat/hollow), sprite shader quads interleaved between layers, runtime sprite shader textures (`ShaderRegistry::set_texture`, backing `engine.shader.set_texture`), CPU particles (`efeengine-particles`, fixed seed and step count), world-space text (`efeengine-text2d`), and 9-slice fills in world UI (`efeengine-world-ui`), tested by `tests/flat2d.rs` and `tests/web/flat2d.mjs`.

## Controls

| Env var | Query param | Values |
|---|---|---|
| `COLOUR_CHECK_SCENE` | `scene` | `colours` (default), `xplat`, `flat2d` |
| `COLOUR_CHECK_TIME` | `time` | seconds (default `1.25`) or `live` (`xplat`) |
| `COLOUR_CHECK_MUTANT` | `mutant` | `xplat`: `shift`, `colour`; `flat2d`: `layers`, `nineslice`, `shader`, `shadertex`, `particles`, `text2d`, `textshift`, `worldui9` |
| `COLOUR_CHECK_TELEMETRY` | `telemetry` | `1` / `true` / `on` to log frame timing, shader readiness, and resize lines |
| `COLOUR_CHECK_SCALE` | `scale` | positive scale factor for native offscreen captures (default `1.0`) |

## Commands

```sh
# Default grey-cell colour check
LIBGL_ALWAYS_SOFTWARE=1 cargo test -p colour_check --test pixels -- --nocapture
cd examples/colour_check/tests/web && node run.mjs [webgpu|webgl|firefox]

# 4A.18 cross-platform 2D check
LIBGL_ALWAYS_SOFTWARE=1 cargo test -p colour_check --test xplat -- --nocapture
cd examples/colour_check/tests/web && node xplat.mjs [webgpu|webgl|firefox]

# flat2d new 2D features check (includes 4A.16 text placement)
LIBGL_ALWAYS_SOFTWARE=1 cargo test -p colour_check --test flat2d -- --nocapture
cd examples/colour_check/tests/web && node flat2d.mjs [webgpu|webgl|firefox]
```

Firefox needs a private X server when no display is running:
`scripts/with_xvfb.sh node flat2d.mjs firefox`.
Set `COLOUR_NO_BUILD=1` to reuse `dist/colour_check`, `COLOUR_SHOTS=DIR` to choose screenshot output,
and `COLOUR_REFERENCE=DIR` to reuse pre-generated native captures (`native-WxH[-sSCALE][-mutant]/end.png`).
