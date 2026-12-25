# efeengine-render3d

The opt-in 3D renderer plugin (Phase 4B). Design: `docs/reports/2026-12-25-3d-renderer.md`;
sections 0 and 14 win over the rest.

**State:** the importer and the asset store are implemented. Preparation, drawing and the plugin
are stubs that return `NotImplemented` or do nothing.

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
| `tests/import*.rs`, `tests/assets*.rs`, `tests/common/`, `fuzz/` | | | importer |
| `plugin.rs` | `Render3DPlugin` | all of the above, gpu, extract | preparation and plugin |
| `extract.rs` | `scene_extract` | assets, components, contract, settings | preparation and plugin |
| `prepare/**` | `prepare_view`, `PrepareScratch` | contract | preparation and plugin |
| `tests/prepare*.rs`, `tests/plugin*.rs` | | | preparation and plugin |
| `gpu/**`, `shaders/**` | `ForwardRenderer`, caches, targets, WGSL | contract, settings, prepare | GPU |
| `tests/gpu*.rs` | | | GPU |

The "contract" files are frozen: an agent that needs a change there makes the smallest one and
reports it. New submodules go inside the owner's directory and need no `lib.rs` change. A new
dependency is a change to `Cargo.toml`. The mod `AssetHandler` (`assets/mod_handler.rs`),
tangent generation and `interpolate_transform_3d` are not in the first milestone.

## Importer (`import/`)

```text
mod.rs        import_glb; ImportJob (the same import in steps); material assignment, model_bytes
limits.rs     preflight: GLB container, JSON nesting, checked field readers
check.rs      preflight: every reference, bound and shape; cuts the JSON down to what is imported
accessors.rs  one primitive -> Geometry
nodes.rs, materials.rs, images.rs
```

Order: container and JSON nesting, parse to `serde_json::Value`, check, strip what is not imported
(unknown vertex attributes, cameras, animations, skins, `extras`), then `gltf`'s
`Document::from_json`. `gltf` panics on much of what `check` rejects, so nothing may reach it
unchecked (design section 14). One step of `ImportJob` is the parse, one primitive, the node and
material pass, or one image.

- Refused: external and data URIs, sparse accessors, accessors without a buffer view, a second
  buffer, primitive modes other than triangles, morph targets, skins, `BLEND`, required extensions
  other than `KHR_materials_unlit`, a used JPEG.
- Warned and left out: cameras, animations, extensions, emissive, occlusion, vertex colours, extra
  UV sets (and textures that use them), unknown attributes, unused JPEGs, unknown GLB chunks,
  zero-length normals. Factors are clamped to [0, 1].
- Only nodes of the default (else first) scene are imported (all nodes if there is no scene), and
  only images that a kept material slot uses, still in file order.
- Besides `ImportLimits`: 256 scenes, and 5 textures and samplers per allowed material. Positions
  and normals are limited to 1e9, node matrices (local and global) to 1e12.
- Singular node matrices (scale 0) are accepted: preparation must not assume an invertible one.

## Asset store (`assets/`)

`mod.rs`: handles, revisions, budget, snapshot. `loading.rs`: requests, advanced by
`Assets3D::update` (`loading_system` calls it). Per update: up to 4 MiB of each stream is read, and
without a worker one import is stepped for about 2 ms (at least one step). At most
`concurrent_imports` requests are open; the rest wait unopened, so a missing asset shows as
`AssetState::Failed` a little later, not as an error of `request_glb`. A removed request whose job
is on a worker keeps its slot until the job ends. `add_glb` and `replace_glb` import on the calling
thread. Also: `last_error`, `used_bytes`, `use_workers`, `pending_requests`.

A single step cannot be split: a 2048x2048 PNG takes about 120 ms in core's decoder (release,
x86-64), which is a visible stall in a single-threaded web build.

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

## Tests

`cargo test -p efeengine-render3d`: GPU layout sizes and offsets, snapshot lookups, the fixtures'
winding and tangent basis, and that `test_glb` passes `gltf`'s validation and reads back as
`test_model`. `import.rs` (accepted files), `import_hostile.rs` (every refusal and limit,
truncation at every byte, seeded mutations) and `assets.rs`.

On wasm32, with `wasm-bindgen-test-runner` on `PATH` (as `scripts/test_wasm_vm.sh`):

```sh
RUSTFLAGS= CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
  CARGO_TARGET_DIR=target/wasm-tests \
  cargo test --target wasm32-unknown-unknown -p efeengine-render3d --test import_hostile
```

Fuzzing (`fuzz/`, its own workspace), with untrusted limits: `import_glb` over raw bytes,
`import_json` over JSON and BIN in a well-formed container.

```sh
cd crates/render3d/fuzz
cargo +nightly fuzz run import_glb corpus/import_glb seeds -- -max_len=65536 -dict=gltf.dict
cargo +nightly fuzz run import_json corpus/import_json -- -max_len=65536 -dict=gltf.dict
```
