# efeengine-text2d

World-space 2D text rendered as textured quads through `Quads2D` (native wgpu/SDL, headless, and `wasm32`).

| Field | Value |
|---|---|
| Path | `crates/text2d` (package `efeengine-text2d`) |
| Depends on (workspace) | `efeengine-core`, `efeengine-ui` (`default-features = false, features = ["text"]`) |
| External deps | none directly (pulls `cosmic-text` via `efeengine-ui`'s `text` feature; no iced, no taffy) |
| Used by | `examples/coin_dash`, `efeengine-gamewiki` |
| Features | none |
| Targets | native (wgpu and SDL modes) and `wasm32-unknown-unknown` |

## Layout

```text
crates/text2d/
├── Cargo.toml
├── structure.md
├── src/
│   ├── lib.rs       # Crate header, platform-boundary & unwrap_used lints, re-exports
│   ├── component.rs # WorldText, limits (1,024 chars, 6..=128 px, rank 20), sanitisation helpers
│   ├── layout.rs    # CullBounds, RasterSize hysteresis, text_bounds, compute_world_quads
│   ├── cache.rs     # WorldTextCache, WorldTextStats, atlas clear/overflow recovery, Quads2D push
│   ├── scripting.rs # engine.text2d namespace: set, remove, caps, reload guards, BukeVec4
│   └── plugin.rs    # Text2DPlugin and system name constants
└── tests/
    ├── text2d.rs    # Golden quads (also compiled for wasm32), zoom hysteresis, overflow, batching, SDL/wgpu pixels
    ├── scripting.rs # Real Büke scripts, mod permissions, call caps, queue order, hot reload, hostile inputs
    └── alloc.rs     # Zero-allocation steady-frame test matching quads_alloc.rs style
```

## Module graph (acyclic DAG)

`component` -> `layout` -> `cache` -> `plugin`; `component` -> `scripting` -> `plugin`.

## Schedule order

- `PreUpdate`: `text2d_script_pump` (`order::PHYSICS - 1`) — drops unloaded/reloaded mod ops, sorts remaining ops by `(module_id, seq)`, applies `set` and `remove`.
- `Stage::RenderExtract`: `text2d_extract` (`order::USER + 60`) — culls against all active 2D cameras in `RenderFrame`, shapes/rasterises changed texts into the shared straight-alpha RGBA8 sRGB glyph atlas, uploads once if dirty (merged into `frame.textures` so there is no 1-frame lag), and pushes one `Quads2D` batch per visible label at rank `20` with `Blend::Alpha` and `Filter::Linear`.

## Key design notes

- `WorldText` contains a `String`, so it cannot be a `#[script_component]` or saved in core's scene codec (`SceneValue` supports only bool, integers, floats, and lists). Scripts and mods use `engine.text2d.set` / `remove`.
- Glyph positions are computed in raster pixels with origin `(0, 0)` and divided by `raster_scale` (`current_px / size`), then the whole block is transformed by `GlobalTransform` (`Affine2`) with no screen-pixel snapping.
- Raster size is `size * max_zoom * max_axis_scale`, clamped to `6..=128` physical px. Re-rasterisation happens only when wanted size changes by more than 25% or stays unchanged for 8 frames.
- If the atlas fills during a frame, stale glyphs are cleared and rebuilt before drawing in the same frame. If all visible texts still overflow after clearing, `overflow_scale` shrinks by `0.75` per step (down to `0.05` / `6 px` floor) and stays steady to avoid flickering; it returns to `1.0` when the visible texts want at least 25% less glyph area (labels gone, out of view or zoomed out).
- `engine.text2d` requires the `"engine.text2d"` (or `"engine"`) namespace permission for mods and caps untrusted mods at `256` calls per frame.
- Atlas colour space: `Textures` creates `Rgba8UnormSrgb` in wgpu and `SDL_PIXELFORMAT_RGBA32` in SDL. Coverage glyphs are stored as `[255, 255, 255, a]` (white linear `1.0`, linear alpha coverage) and colour glyphs keep sRGB bytes, so linear straight-alpha `WorldText::color` produces exact white `[255, 255, 255, 255]` and exact emoji colours in both backends.
