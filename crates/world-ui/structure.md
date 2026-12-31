# efeengine-world-ui

Display-only world-space UI for efeengine: text, rectangles, bars, sprites, and stacked containers anchored to 2D or 3D entities or fixed world points and drawn over the scene. Elements are sized and offset in logical pixels (keeping screen size constant as a 2D camera zooms or a 3D target moves away, unless opt-in `Depth3D` enables distance scaling), take no input, and render through `Draw2D` using `efeengine-ui`'s `text_kit` (`cosmic-text` text shaping with bundled Inter faces and feathered shape meshes), so the same code runs in wgpu, SDL, and web builds without pulling in the 3D renderer or physics.

## At a glance
| | |
|---|---|
| Path | `crates/world-ui` (package `efeengine-world-ui`) |
| Kind | library (rlib) |
| Depends on (workspace) | `efeengine-core` (ECS, `Plugin`, `Transform` / `GlobalTransform`, `Transform3D` / `GlobalTransform3D`, `Camera`, `CameraView`, `RenderFrame`, `Draw2D`, `Draw2DOverlay`, `Overlay2D`, `TextureHandle`, `OVERLAY_TEXTURE_BASE`), `efeengine-ui` (`default-features = false, features = ["text"]` for `text_kit` and `style::TextAlign`) |
| External deps | none directly (pulls `cosmic-text` via `efeengine-ui`'s `text` feature) |
| Used by | `examples/coin_dash`, `examples/coin_dash_3d`, `examples/coin_dash_wasm`, `examples/map-game`, `examples/model_viewer`, `examples/net_game`, `examples/ruin_blade` |
| Features | none |
| Targets | native (wgpu and SDL modes) and `wasm32-unknown-unknown` |
| Tests | unit tests in `src/components.rs` (`DistanceScale`), `src/project.rs` (2D, perspective, orthographic, behind-camera, DPI projection), `src/draw.rs` (`approach`, text measurement, container stacking); integration tests in `src/frame_tests.rs` (2D/3D same-frame tracking, `Order2D`, two windows + resize + DPI, behind-camera hiding + all components with `Anchor3D`, opt-in occlusion hide/fade per window, distance scaling) |

## Layout
```text
crates/world-ui
├── Cargo.toml
├── structure.md
└── src
    ├── lib.rs         WorldUiPlugin, module list, and public re-exports
    ├── components.rs  Anchor, Anchor2D, Target3D, Anchor3D, DistanceScale, Depth3D, Order2D, Color, Text2D, Rect2D, Bar2D, Sprite2D, Container2D, Floating2D
    ├── occlusion.rs   OcclusionCheck, OcclusionQuery3D pluggable resource
    ├── project.rs     CamView, CamView3D, Projected3D, to_screen, is_in_front, project_3d
    ├── extract.rs     PostUpdate: animates Bar2D/Floating2D, despawns expired floats; RenderExtract: builds Snapshot (2D & 3D cameras, roots, optional occlusion)
    ├── frame_tests.rs headless tests for 2D/3D same-frame tracking, multi-window, resize/DPI, occlusion, distance scaling
    └── draw.rs        WorldUiOverlay (Draw2DOverlay): projects 2D/3D anchors, applies distance scale & occlusion alpha, paints via Draw2D
```

## Public API & Architecture

- **Plugin (`lib.rs`)**: `WorldUiPlugin` (`"efeengine-world-ui"`) shares an `Rc<RefCell<extract::Snapshot>>` between a `Stage::RenderExtract` extraction system (`extract::run`, `order::LATE`; `extract::animate` runs in `PostUpdate`) and a world overlay (`draw::WorldUiOverlay`, registered with `engine.add_world_overlay`).
- **Components (`components.rs`)**:
  - `Anchor` (`Entity(Entity)` | `Point(Vec2)`) and `Anchor2D { target, offset }` (2D root marker; `offset` in logical pixels, +y down).
  - `Target3D` (`Entity(Entity)` | `Point(Vec3)`) and `Anchor3D { target, world_offset, offset }` (3D root marker; `world_offset` in world units before projection, `offset` in logical px after projection, +y down; hidden on or behind the camera or closer than its near plane).
  - `DistanceScale { reference_distance, min_scale, max_scale }` (`reference_distance / distance` clamped to `[min_scale, max_scale]`).
  - `Depth3D { occlude, occluded_alpha, fade_speed, distance_scale }` (opt-in wall occlusion and/or distance scaling for `Anchor3D` roots; `hide()`, `fade(alpha, speed)`, `scaled(ref_dist, min, max)`).
  - `Order2D(i32)` (drawing order across 2D and 3D roots; higher draws on top).
  - `Text2D { text, size, color, bold }`, `Rect2D { size, color, radius, border, border_color }`, `Bar2D { size, fraction, speed, back, fill, ghost_color, vertical, shown, ghost }`, `Sprite2D { texture, size, tint }`, `Container2D { children, vertical, gap, padding, background }`, `Floating2D { rise, life, age }` (all work with both `Anchor2D` and `Anchor3D`).
- **Occlusion (`occlusion.rs`)**:
  - `OcclusionQuery3D` is an optional `Resource` wrapping `Arc<dyn Fn(&World, &Resources, &OcclusionCheck) -> f32 + Send + Sync>`. `OcclusionCheck` gives `window`, `eye`, `target`, `direction`, `distance`, `target_entity` (so a physics raycast can exclude the anchored entity), and `ui_entity`.
  - Chosen over hardware depth testing so elements fade smoothly as a whole (not clipped mid-glyph), without exposing `render3d`'s depth buffer to `Draw2D` or needing WebGL2 depth copies / GPU readback. Zero cost when no element sets `Depth3D::occlude` or no `OcclusionQuery3D` resource is installed.
- **Projection (`project.rs`)**:
  - `to_screen` handles 2D cameras. `project_3d` handles perspective and orthographic clip-space `[0, 1]` matrices, returning `None` when `clip.w <= 1e-6` or `ndc.z < 0.0` and mapping NDC directly to each window's logical viewport (`cx.size / cx.scale_factor`).
- **Extraction (`extract.rs`)**:
  - `run` runs in `Stage::RenderExtract` at `order::LATE` (after transform propagation, post-propagation adjustments, and core `render_extract`), so `GlobalTransform` / `GlobalTransform3D` and per-window `CameraView`s match the drawn frame with zero 1-frame lag.
  - Copies active 2D and 3D cameras per window, sorts 2D and 3D roots together by `Order2D` (skipping `Container2D` children and preferring `Anchor2D` if an entity accidentally carries both), and updates smoothed per-`(window, entity)` occlusion visibility only when opted in.
- **Rendering (`draw.rs`)**:
  - `WorldUiOverlay::render` looks up both the 2D and 3D cameras for `cx.window`, projects each root to logical pixels, applies `distance_scale` (quantising scaled glyph rasterisation to `1/32` steps to avoid atlas churn) and occlusion opacity, skips elements with alpha or scale `<= 0.001` or outside the viewport, and paints via `Draw2D`.
  - Uploads the per-window glyph atlas texture (`OVERLAY_TEXTURE_BASE + 0x100 + cx.window`, above the fallback UI's atlas ids) whenever `TextSystem::atlas.take_image()` returns `Some`.

## Planned

- World-space interactive panels (taffy layout, in-world input, diegetic 3D): see [`../../docs/ui/WORLD_PANELS.md`](../../docs/ui/WORLD_PANELS.md). Not implemented yet.
