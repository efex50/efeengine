# efeengine-render3d

The opt-in 3D renderer plugin (Phase 4B). Design: `docs/reports/2026-12-25-3d-renderer.md`;
sections 0 and 14 win over the rest.

**State: interfaces only.** Importing, the asset store, preparation, drawing and the plugin are
stubs that return `NotImplemented` or do nothing. Real code: the contract types (with
`PublishedModel::new`, `AssetSnapshot` lookups, `Sphere::of`), the components, settings,
`Diagnostics` and the test fixtures.

## Modules and owners

The module graph is a DAG; an arrow means "imports".

| File | Content | Imports | Owner |
|---|---|---|---|
| `components.rs` | `MaterialHandle`, `DirectionalLight`, `PointLight` | - | contract |
| `contract.rs` | CPU assets, snapshot, GPU layouts, keys, prepared view, frame payload, limits, errors | components | contract |
| `settings.rs` | `Render3DSettings`, `Render3DStatus`, `Diagnostics` | contract | contract |
| `fixtures.rs` | procedural cube and sphere, test image, `test_model`, `test_glb`, `write_glb`, `glb_container`, `png` | contract | contract |
| `lib.rs`, `Cargo.toml`, `structure.md`, `tests/contract.rs` | | | contract |
| `assets/**` | `Assets3D`, `AssetState`, `loading_system` | components, contract, import | importer |
| `import/**` | `import_glb`, preflight (`import/limits.rs`), decoding | contract | importer |
| `tests/import*.rs`, `tests/assets*.rs` | | | importer |
| `plugin.rs` | `Render3DPlugin` | all of the above, gpu, extract | preparation and plugin |
| `extract.rs` | `scene_extract` | assets, components, contract, settings | preparation and plugin |
| `prepare/**` | `prepare_view`, `PrepareScratch`; `batches` (expand, sort, batch), `cull` (`Frustum`), `lights` (selection) | contract | preparation and plugin |
| `tests/prepare*.rs`, `tests/plugin*.rs` | | | preparation and plugin |
| `gpu/**`, `shaders/**` | `ForwardRenderer`, caches, targets, WGSL | contract, settings, prepare | GPU |
| `tests/gpu*.rs` | | | GPU |

The "contract" files are frozen: an agent that needs a change there makes the smallest one and
reports it. New submodules go inside the owner's directory and need no `lib.rs` change. A new
dependency is a change to `Cargo.toml`. The mod `AssetHandler` (`assets/mod_handler.rs`),
tangent generation and `interpolate_transform_3d` are not in the first milestone.

## Conventions

Right-handed, +Y up; cameras and directional lights face local -Z; column-major matrices and
column vectors; clip depth [0, 1]; front faces counter-clockwise; texture (0, 0) is the top left;
tangent w gives `bitangent = cross(normal, tangent) * w`, pointing up in the image (glTF);
colours and intensities linear.

## Decisions where the design was open

- **`Batch.pipeline` is a `DrawKey`**, not a `PipelineKey`: preparation does not know the target
  format. The renderer calls `DrawKey::pipeline(color, depth, samples, pass)`. `PipelineKey` has
  the design's fields.
- **Textures carry their sampler** (`TextureRef { image, sampler }`): the design's image indices
  could not express the supported wrap and filter modes. Standalone materials have none.
- **Normal maps without tangents are removed by the importer** (warning `MissingTangents`), so a
  material with `normal_image` always meets geometry with tangents and the material uniform does
  not depend on the geometry. A material shared with such geometry is duplicated without the map.
- **A node's parent has a lower index** in `ModelAsset::nodes`; the importer reorders (keeping
  file order otherwise). `PublishedModel::new` computes node matrices in one pass.
- **Import order** (so that `import_glb(test_glb()) == test_model()`): nodes in file order
  (subject to the rule above); geometries in (mesh, primitive) order, a mesh instanced by several
  nodes giving one geometry per primitive; parts in node order, then primitive order; materials
  in file order, followed by the glTF default material only if a primitive names none; images in
  file order; bounds from `Sphere::of`; `normal_scale` 1 without a normal map.
- **`MaterialGpu.flags.x`** bits: `MaterialGpu::FLAG_*`. `factors` = metallic, roughness, normal
  scale, alpha cutoff.
- **`InstanceGpu.normal[0][3]`** is the determinant sign (design section 5).
- **Limits**: `ImportLimits::untrusted()` is section 9; `trusted()` is section 0 with every other
  number raised too (see the source). No `Default`; `Assets3D` starts with `trusted()`, because
  `add_glb` and `request_glb` load the game's content. The mod handler must use `untrusted()`.
- **Budgets**: frame and GPU budgets in `FrameSettings` (carried by the frame), the asset store's
  in `Render3DSettings::max_asset_bytes`, which the plugin passes to `Assets3D::set_budget`.
- **Added to the API**: `Assets3D::{limits, set_limits, set_budget, budget, warnings,
  remove_material, snapshot}`, `assets::loading_system`, `extract::scene_extract`,
  `Diagnostics` (the renderer's way back: status and per-window stats; the plugin copies the
  status into the `Render3DStatus` resource).
- **Light defaults**: white; directional intensity pi, point intensity 30 with range 10.
- **`ForwardRenderer::render` does nothing yet.** Once it is installed it must initialise the
  target on every call, errors included.

## Plugin, extraction and preparation

- `Render3DPlugin`: registers the three components; `render3d_loading` and `render3d_sync` (status
  to `Render3DStatus`, asset budget to the store) in `PreUpdate`; `render3d_extract` in
  `RenderExtract` at `order::USER + 100`. The renderer is installed from `on_graphics_ready`; in
  SDL mode the status is `Unavailable` and one warning is logged.
- `scene_extract` does nothing unless some window has a 3D camera. Its payload is reused from
  frame to frame once nothing else holds it. Lights without a 3D transform use the 2D one in the
  z = 0 plane; disabled, invisible, non-finite, zero-intensity and zero-range ones are left out.
- `prepare_view`: sorted by (draw key, material, geometry, entity id, part). A part whose
  transform is flattened or not finite is skipped (`Render3DStats::degenerate_parts`); a missing
  model or material override counts in `missing_assets`, and a missing override falls back to the
  model's material. Frustum culling (design 4B.7) uses the bounding sphere with an upper bound of
  the transform's stretch that is exact without shear. Lights: directionals by entity id, then
  point lights by contribution at the eye, then by the same without the range cutoff, then id.
- **Allocation:** call `PrepareScratch::recycle(view)` after uploading; a warm scratch then
  prepares without heap allocation (`tests/prepare_alloc.rs`). `uploaded_bytes` is the
  renderer's to fill.

## Tests

`cargo test -p efeengine-render3d`: GPU layout sizes and offsets, snapshot lookups, the fixtures'
winding and tangent basis, and that `test_glb` passes `gltf`'s validation and reads back as
`test_model`. `tests/prepare*.rs` and `tests/plugin.rs` cover preparation (batching, transforms,
lights, culling, allocation) and the plugin on a headless engine.
