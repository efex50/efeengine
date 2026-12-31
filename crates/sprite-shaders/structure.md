# efeengine-sprite-shaders

The 2D sprite shader renderer wrapper and scheduling plugin. Design:
`docs/reports/2026-12-26-sprite-shader-mods.md` (Part 1 wins over Part 2).

## Modules

The module graph is a DAG; an arrow means "imports".

| File | Content | Imports |
|---|---|---|
| `limits.rs` | Pipeline/area/buffer limits, `WindowSpriteStats`, `DiagnosticsSnapshot`, `SpriteShaderDiagnostics`, `lock_unblocked` | - |
| `frame.rs` | `PublishedSpriteFrame` (`Arc<Mutex<Arc<SpriteShaderFrame>>>` with browser-safe `try_lock`) | `limits` |
| `sprite.wgsl` | Trusted ABI v1 vertex stage (camera uniform, 72-byte instance inputs, 6-vertex quad) | - |
| `pipelines.rs` | `InstanceGpu`, blend states, `sampler_index`, `SharedResources` (2-group layout, fixed 3-group textured layout, 4 samplers), `SpritePipelines` cache with error scopes, round-robin job scheduler, variant cap and failure latches | `limits`, `sprite.wgsl` |
| `gpu/textures.rs` | `TextureBindCache`: per-shader group-2 bind group cache keyed by `(resolved_id, GpuTextures::generation, sampler)` with white fallback for empty/missing slots | `pipelines` |
| `gpu/mod.rs` | `SpriteGpu` (`SpriteLayerHook`): projected area culling/limits, param/instance buffer budgets charged in submission order before zero-alloc stable merge sort by layer, single instance upload, per-layer runs | `limits`, `pipelines`, `gpu/textures` |
| `gpu/tests.rs` | Unit tests for layered run packing, truncation order and projected area clipping | `gpu/mod` |
| `renderer.rs` | `ShaderSpriteRenderer` wrapping `SpriteRenderer`, calling `render_with` with `SpriteGpu` as the hook, implementing `Renderer2D` with device-epoch recreation | `frame`, `gpu`, `limits` |
| `plugin.rs` | `SpriteShaderPlugin`, idempotent registry/bridge setup, `PreUpdate`/`Update`/`RenderExtract` schedule, SDL fallback | `frame`, `limits`, `renderer` |
| `lib.rs` | Lints, module declarations and public re-exports | all of the above |

## Frame order

- `PreUpdate`, `order::INPUT + 30` (after `script_reload`): reset submission queue and clear `PublishedSpriteFrame`.
- `Update`, `order::SCRIPTS - 1`: open submission queue.
- `Update`, `order::SCRIPTS`: core runs scripts.
- `Update`, `order::SCRIPTS + 1`: close submission queue.
- `PostUpdate`: `efeengine-shaders` drains denial reports.
- `RenderExtract`, `order::USER + 110`: finish queue and publish `Arc<SpriteShaderFrame>`.
- Render: `ShaderSpriteRenderer` calls `SpriteRenderer::render_with` with `SpriteGpu` as `SpriteLayerHook`. Each layer draws sprites and 9-slices, quad batches (particles/text), then sprite-shader quads of that layer using the same immutable snapshot across every window. `Frame2D::draw` stays above all layers.

## Notes

- Device recreation increments `device_epoch` and discards old GPU objects, pending jobs, pipelines and failure latches. Transitioning live shaders back to `Pending` is omitted because `ShaderReporter::report_status` in `efeengine-shaders` intentionally accepts only `Ready`, `Pipeline` and `Unsupported`.
- `engine.shader` is registered at version 2 with `draw_sprite` and `draw_sprite_ex` taking `layer: i32` and canonical `BukeVec2`/`BukeVec4` wire vectors (registered through `efeengine_core::scripting::ensure_wire_vec`), plus `set_texture(name, slot, texture)`.
