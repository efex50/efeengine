# efeengine-render3d

The opt-in 3D renderer plugin (Phase 4B). Design: `docs/reports/2026-12-25-3d-renderer.md`;
sections 0 and 14 win over the rest.

**State:** importer, asset store, preparation, plugin and forward renderer are in place, with
directional shadows (4B.6), a skybox (4B.9) and skinned and animated models (4B.10).
`examples/model_viewer` uses all of them. The user guide is `docs/RENDER3D.md`.

## Modules and owners

The module graph is a DAG; an arrow means "imports".

| File | Content | Imports | Owner |
|---|---|---|---|
| `components.rs` | `MaterialHandle`, `DirectionalLight`, `PointLight`, `ShadowLight`, `ShadowConfig`, `ShadowCaster`, `AnimationPlayer`, `BoneSocket`, `Billboard`, `Decal`, `RenderLayer` | - | contract |
| `contract.rs` | CPU assets (`ModelAsset::node_names`, `BlendMode`, standalone material images), snapshot, GPU layouts, keys, prepared view, frame payload (`explicit_casters`, `viewmodels`), `FrameSettings::viewmodel`, limits, errors | components | contract |
| `contract/effects.rs` | `MAX_PARTICLES_PER_FRAME`, `BillboardMode`, `ParticleEmitter` (uses `efeengine_particles::spawn::SpawnClock` and range/RNG helpers), extracted/prepared/GPU types for particles, transparent draws, and decals (`ParticleInstanceGpu`, `DecalPassGpu`, `DecalInstanceGpu`), `ViewmodelDepth`, `ViewmodelSettings`, `PreparedViewmodel` | (part of contract) | contract |
| `contract/environment.rs` | `ShadowSettings`, `Sky`, `EnvironmentLight`, `CubemapHandle`, `Cubemap` (layouts, equirectangular conversion, mean colour), cascade/point shadow (`CasterGpu`, `CascadeGpu`, `PointShadowGpu`, `ShadowGpu`), environment (`EnvGpu`, `BRDF_LUT_SIZE`, `ENV_PREFILTER_SIZE`, `ENV_PREFILTER_MIPS`, `ENV_PREFILTER_BYTES`) and sky uniforms | (part of contract) | contract |
| `contract/animation.rs` | `Rig` (skins, clips), `BoneMask`, `AnimationLayer`, `AnimationLayers`, `SkinVertex`, `JointGpu`, `Poses`, `SkinData` (joint bounds) | (part of contract) | contract |
| `contract/limits.rs` | `ImportLimits` | (part of contract) | contract |
| `settings.rs` | `Render3DSettings`, `Render3DStatus`, `Diagnostics` | contract | contract |
| `lines.rs` | `DebugLines3D`, `DebugLineVertex`, `MAX_DEBUG_LINE_SEGMENTS` (immediate-mode 3D debug line segments, NaN filter, capped) | - | contract |
| `fixtures.rs`, `fixtures/**` | procedural cube and sphere, test image, `test_model`, `test_glb`, `character`, `chain`, `write_glb` (skins and animations included), `glb_container`, `png` | contract | contract |
| `lib.rs`, `Cargo.toml`, `structure.md`, `tests/contract.rs` | | | contract |
| `assets/**` | `Assets3D` (`add_glb`, `add_model`, `add_material_with_images`, `add_quad`, `request_glb`, `replace_glb`, `nodes`, `find_node`, `find_joint`, `subtree_mask`), `AssetState`, `loading_system` | components, contract, import | importer |
| `import/**` | `import_glb`, `validate_model`, `generate_tangents`, preflight (`import/limits.rs`), decoding | contract | importer |
| `tests/import*.rs`, `tests/assets*.rs`, `tests/common/`, `fuzz/` | | | importer |
| `plugin.rs` | `Render3DPlugin`, `query_joint_transform`, `query_joint_transform_by_name` | all of the above, gpu, extract | preparation and plugin |
| `extract.rs` | `scene_extract` | assets, components, contract, prepare, settings | preparation and plugin |
| `plugin/playback.rs` | the system that advances `AnimationPlayer` (with crossfade) and `AnimationLayers` | assets, components, contract, prepare | preparation and plugin |
| `plugin/sockets.rs` | `render3d_sockets` (`order::TRANSFORM - 10`, follows `PreviousTransform3D` + `Time::alpha`), `query_joint_transform`, `query_joint_transform_by_name` | assets, components, contract, prepare | preparation and plugin |
| `plugin/particles.rs` | `advance_particles` (`order::TRANSFORM + 10`, steps `ParticleEmitter` with `Time::delta` and authoritative world transform) | contract | preparation and plugin |
| `prepare/**` | `prepare_view`, `PrepareScratch`; `batches` (expand, sort, batch, transparent list, billboards), `effects` (particles, transparent interleaving, decal culling/batching), `cull` (`Frustum`), `lights` (selection), `shadow` (the light's box), `ibl` (CPU BRDF LUT, GGX cubemap prefiltering, L2 SH irradiance), `pose` (`PoseBuilder`, `add_layered`, `evaluate_node_globals`, `clip_time`) | components, contract | preparation and plugin |
| `tests/prepare*.rs`, `tests/plugin*.rs` | | | preparation and plugin |
| `gpu/**`, `shaders/**` | `ForwardRenderer`, caches, targets, debug line pass (`gpu/lines.rs`, `shaders/lines.wesl`), custom shader pipelines (`gpu/custom.rs`), post-processing targets (`gpu/post.rs`), WGSL | contract, lines, settings, prepare, shader | GPU |
| `tests/gpu*.rs` | | | GPU |
| `shader/**` | feature `shader-registry`: `ShaderRegistry`, `ShaderAccess` (stages + `loops`), ABI v1 validation (`ValidatedShader::uses_loops`), `ShaderFrame` snapshot | components, contract | shader registry |
| `shader_mods/**` | feature `shader-mods`: strict `[[meta.shader]]` parser, `shaders/` `AssetHandler` with bounded validation cache, `engine.shader` v1 script bridge | shader | shader mods |
| `tests/shader_*.rs` | | | shader registry / mods |

The "contract" files are shared: a change there is kept additive and reported. New submodules go inside the owner's directory and need no `lib.rs` change. A new
dependency is a change to `Cargo.toml`. The mod `AssetHandler` (`assets/mod_handler.rs`) is not
in the first milestone. Procedural models (`Assets3D::add_model`), tangent generation
(`import/tangents.rs`) and `interpolate_transform_3d` (in `efeengine_core`) are implemented.

## Importer (`import/`)

```text
mod.rs        import_glb; ImportJob (the same import in steps); material assignment, model_bytes
limits.rs     preflight: GLB container, JSON nesting, checked field readers
check.rs      preflight: every reference, bound and shape; cuts the JSON down to what is imported
rig.rs        skins and animations: preflight and decoding, joints and weights
model.rs     validate_model: checks, limits and preparation for code-built ModelAsset
tangents.rs   generate_tangents: per-triangle accumulation, Gram-Schmidt orthogonalisation, handedness
accessors.rs  one primitive -> Geometry
nodes.rs, materials.rs, images.rs
```

Order: container and JSON nesting, parse to `serde_json::Value`, check, strip what is not imported
(unknown vertex attributes, cameras, animations, skins, `extras`; the last two are read by
`rig.rs` from the checked accessors), then `gltf`'s
`Document::from_json`. `gltf` panics on much of what `check` rejects, so nothing may reach it
unchecked (design section 14). One step of `ImportJob` is the parse, one primitive, the node and
material pass, or
an image's chunks or 128 KiB of its rows (`efeengine_core::render::PngDecoder`).

- Refused: external and data URIs, sparse accessors, accessors without a buffer view, a second
  buffer, primitive modes other than triangles, morph targets, required extensions
  other than `KHR_materials_unlit`, a used JPEG. glTF `BLEND` is imported as `BlendMode::Alpha`.
- Warned and left out: cameras, extensions, emissive, occlusion, vertex colours, extra
  UV sets (and textures that use them), unknown attributes, unused JPEGs, unknown GLB chunks,
  zero-length normals. Factors are clamped to [0, 1].
- Only nodes of the default (else first) scene are imported (all nodes if there is no scene), and
  only images that a kept material slot uses, still in file order.
- Besides `ImportLimits`: 256 scenes, and 5 textures and samplers per allowed material. Positions
  and normals are limited to 1e9, node matrices (local and global) to 1e12.
- Singular node matrices (scale 0) are accepted: preparation must not assume an invertible one.

### Skins and animations

- Imported: skins (`JOINTS_0` as u8 or u16, `WEIGHTS_0` as float or normalized u8 / u16, inverse
  bind matrices or identity) and clips of translation, rotation (float or normalized integers) and
  scale channels with `STEP`, `LINEAR` or `CUBICSPLINE`. Clips move nodes with or without a skin.
- Weights are scaled to sum 1; a vertex with none is bound to its first joint (warning). A joint
  index with a weight must be a joint of every skin that draws the mesh; without weight it becomes
  0. A skinned node's mesh needs both attributes. Joint data of a mesh no skinned node draws is
  dropped, as are unused skins (warnings).
- Refused: more than `min(ImportLimits::joints, 128)` joints in a skin, a joint listed twice or
  outside the scene, key times that are negative or not strictly increasing, value counts that do
  not fit, two channels for one node and path in a clip, an animated node with a `matrix`.
- Left out with a warning: morph weight and other non-transform channels, channels without a node
  or for a node outside the scene, `JOINTS_1` and on (more than four influences), and clips with
  no channel left (which shifts the indices of the following clips).
- Limits: `skins`, `joints`, `clips`, `channels`, `keyframes` (summed over channels, so shared
  accessors cannot expand past it). Untrusted 64 / 128 / 256 / 4096 / 500,000; trusted 1024 / 128
  / 4096 / 65,536 / 4,000,000. Chains of joints also count against `node_depth` (64 untrusted).
- `skinned_vertices` (1,000,000 untrusted, 16,000,000 trusted) bounds the vertices of a skinned
  mesh times the skins that draw it: `SkinData::new` goes over each of those on the thread that
  publishes the model, so a large mesh under many skins would stall a frame.
- A file without skins and animations gives the same model as before, with `Rig` empty.

## Asset store (`assets/`)

`mod.rs`: handles, revisions, budget, snapshot. `loading.rs`: requests, advanced by
`Assets3D::update` (`loading_system` calls it). Per update: up to 4 MiB of each stream is read, and
without a worker one import is stepped for about 2 ms (at least one step). At most
`concurrent_imports` requests are open; the rest wait unopened, so a missing asset shows as
`AssetState::Failed` a little later, not as an error of `request_glb`. A removed request whose job
is on a worker keeps its slot until the job ends. `add_glb` and `replace_glb` import on the calling
thread. Also: `last_error`, `used_bytes`, `use_workers`, `pending_requests`.

Images decode a band of rows per step, so a large texture takes several frames without a worker
instead of stalling one.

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
- **Normal maps without explicit tangents** get generated tangents when the mesh has UVs and
  normals (`import/tangents.rs`); explicit tangents are never replaced. When UVs are missing or all
  degenerate, the normal map is removed (warning `MissingTangents`) so a material with
  `normal_image` always meets geometry with tangents and the material uniform does not depend on
  the geometry. A material shared with such geometry is duplicated without the map.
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

## The renderer

| File | Content |
|---|---|
| `gpu/mod.rs` | `ForwardRenderer`: `render` = `prepare_view` + the hidden `draw(gpu, target, clear_colour, scene, view)`; lazy effect passes, view uniform, status and stats |
| `gpu/upload.rs` | zero-allocation `touch_view_assets` (stamps resident assets of the current view before any `Cache::reserve`), batch asset upload, pipeline readiness, instance buffer growth and upload, effect material upload, viewmodel view uniform and no-shadow bind group sync |
| `gpu/pass_helpers.rs` | shared pass descriptors (`FramePasses`, `ReadyBatch`, `ViewmodelReceive`, `TransparentPass`), slice lookup helpers, and render-pass attachment builders (`clear`, `color_attachment`, `depth_attachment`) |
| `gpu/passes.rs` | Pass recording: directional cascade shadow atlas (only when `cascade_count > 0`), point-light shadow atlas (only when `point_count > 0`), opaque forward (including `BlendMode::Opaque` particles) + sky pass (re-binding group 0 and group 2 before inline transparents), lazy Pass 3 (projected box decals, depth unbound) + Pass 4 (transparents/particles, depth `Load`, binding group 2 when `pbr` is on), lazy viewmodel pass (skipped when zero drawable items), optional post-processing passes |
| `gpu/pipelines.rs` | bind group layouts (Group 2 bindings `0..=3` for shadows when `shadows` is enabled, `4..=7` for environment lighting when `pbr` is enabled), `BlendMode` colour/depth states, and the `PipelineKey` cache |
| `gpu/cache.rs` | geometry, textures (keyed by owner, standalone flag, revision, image, sRGB or not), materials (including standalone owned images and `FLAG_BLEND`), samplers, sky cubemaps, prefiltered IBL cubemaps (`64x64`, 5 mips, `130_944` B), fallbacks, budget (evicts strictly oldest unused entries across all caches; same-frame ties rank geometries, textures, sky cubemaps, then prefiltered cubemaps); `Residency` reports `cubemaps` and `prefiltered_cubemaps` separately |
| `gpu/targets.rs` | one `Depth32Float` attachment per window (`depth_with_usage` lazily enables sticky `TEXTURE_BINDING` and tracks `generation` when decals or effects read depth) plus lazy per-window viewmodel depth targets (`clear_viewmodel` drops all windows when no viewmodels exist) |
| `gpu/particles.rs` | lazy `ParticlePass`: static quad, white unlit fallback material, geometric instance buffer growth, blend pipeline cache (`fs_particle_opaque` forces alpha `1.0` for `BlendMode::Opaque`) |
| `gpu/decals.rs` | lazy `DecalPass`: static unit cube, `DecalPassGpu` uniform, non-filtering nearest depth sampler, cached depth bind group per `(window, is_post, depth_generation)`, `CullMode::Front` (flipped when mirrored) |
| `gpu/shadow.rs` | directional cascade atlas, point-light cube-face atlas (retained while enabled shadow lights exist even when one view sees no casters), dynamic `CasterGpu` buffer, lazy initialized 1x1 dummy depth view, comparison sampler, group 2 bindings `0..=3` resources |
| `gpu/env.rs` | `EnvGpu` uniform buffer (mode `1` step hemisphere, `2` cubemap, `3` linear gradient sky matching `sky.wesl`), shared linear/mipmap sampler, lazy split-sum `64x64` BRDF LUT, lazy 1x1 fallback textures, `FromSky` resolution, budget fallback to hemisphere average |
| `gpu/sky.rs` | sky pipelines and uniform (cube textures are in the cache) |
| `gpu/joints.rs` | the palette buffer and its bind group |
| `build.rs` | compiles `src/shaders/*.wesl` into `OUT_DIR/*.wgsl` via `efeengine-shader-build` for the active Cargo features (`particle` and `decal` are always compiled) |
| `shaders/forward.wesl`, `lighting.wesl`, `receive.wesl`, `ibl.wesl`, `skin.wesl` | WESL modules compiled to `forward.wgsl` with `@if` for `pbr`, `shadows`, `skinning` (`fs_pbr_shadowed` binds Group 2 `0..=7`; `fs_pbr_env` binds `4..=7` when `pbr && !shadows`; `fs_pbr` omits Group 2); `forward.wesl` outputs alpha when `FLAG_BLEND` is set |
| `shaders/particle.wesl`, `shaders/decal.wesl` | camera-facing instanced particle shader and projected box decal shader reading `Depth32Float` via `textureSampleLevel` |
| `shaders/caster.wesl`, `shaders/sky.wesl`, `shaders/fullscreen.wesl` | shadow caster (gated on `shadows`), sky (gated on `sky`), and fullscreen vertex shader |

- **Cargo features:** `default = ["pbr", "shadows", "skinning", "sky"]`; `shadows` enables `pbr`. `shader-registry = ["dep:naga"]` and `shader-mods = ["shader-registry"]` are reserved here for the registry and mod bridge. Disabling a feature strips its WGSL declarations and skips its layouts, pipelines, and uploads (missing `pbr` falls back to unlit; missing `shadows` and `sky` disable those passes; missing `skinning` skips skinned draws with a diagnostic).

- The target is initialised on every call with a non-zero size, errors included. A batch that does
  not fit a budget or a device limit is left out; the status is then `Failed` until that window
  draws cleanly. A batch whose assets are not in the snapshot counts as `missing_assets`.
- What leaves the snapshot is freed at the next draw. Under `max_gpu_bytes` pressure the least
  recently drawn geometry and textures of the snapshot are evicted too and uploaded again later.
- One queue submission per window, so windows share the view uniform and the instance buffer.
  The instance buffer doubles (at least 64 instances) and does not shrink.
- `uploaded_bytes` counts instance data, the view uniform and what the draw newly uploaded.
- No mipmaps, one sample. The device's `max_texture_dimension_2d` applies (WebGL2 may stop at
  2048, below the trusted import limit).

## Shadows

- **Which lights:** the `DirectionalLight` with `ShadowLight` (lowest entity id if several), plus opt-in `PointLight` entities with `ShadowLight` when `ShadowSettings::max_point_lights > 0` (up to 4, ranked by eye contribution among the selected view lights). `ShadowConfig` optionally overrides `distance`, `cascades`, biases, and `pcf_radius` per light (non-positive `distance`, `0` `cascades`, or negative biases/`pcf_radius` inherit from `ShadowSettings`). `ShadowCaster { enabled: 0 }` opts a mesh out.
- **Settings:** `Render3DSettings::frame.shadows` (`distance` 40, `map_size` 1024 per cascade tile, three biases in texels, `cascades` 1..=4, `cascade_lambda` 0.65, `pcf_radius` 1.0, `max_point_lights` 0..=4, `point_map_size` 256 per face). Defaults match the legacy single-cascade 3x3 1-texel shadow.
- **Atlases** (`gpu/shadow.rs`, `prepare/shadow.rs`): 2D `Depth32Float` atlases for WebGL2 compatibility (`1x1`, `2x1`, or `2x2` tiles for directional cascades; `6 x point_count` tiles for point-light faces `+X, -X, +Y, -Y, +Z, -Z`). Tiles are clamped to the device's `max_texture_dimension_2d`. A lazy 1x1 initialized dummy fills whichever slot is unused when only directional or only point shadows are active.
- **Fit** (`prepare/shadow.rs`): Practical Split Scheme divides `[near, distance]` into `1..=4` cascades; each cascade fits a texel-snapped orthographic box around its frustum slice sphere and deepens `near` for overlapping casters. When viewmodels receive shadows with a nearer `near` or wider `fov_y` override, cascade 0 expands its bounding sphere around the union of the main slice and the viewmodel frustum slice `[vm_near, splits[1].min(vm_far)]` while keeping `splits[1..]` unchanged. Point faces use 90-degree frustum culling and analytic perspective depth in `shaders/receive.wesl`.
- **Casters** are collected per cascade and per point face, without camera culling, and batched by geometry (masked ones also by material) into `PreparedShadow::batches`. Their pass matrices share one dynamic uniform buffer (`CasterGpu`, 256 B stride, 28 slots). Culling follows the material, as in the forward pass.
- **Receivers** are the PBR materials (unlit ones are never darkened). `pcf_radius == 0` takes one `textureSampleCompareLevel` tap; `pcf_radius > 0` takes 3x3 taps spaced by `pcf_radius` texels, clamped inside each atlas tile so neighbors never bleed. Bias: along the normal (times sine), towards the light (constant plus tangent, capped at 8).
- One pair of atlases serves all windows; their bytes are not counted in `max_gpu_bytes`.

## Sky

- `Render3DSettings::frame.sky`: `Sky::None` (the camera's clear colour), `Sky::Gradient { top,
  bottom }` or `Sky::Cube { cubemap, intensity }`. Both windows share it.
- Cube maps: `Assets3D::add_cubemap(Cubemap::from_faces(..) | Cubemap::from_image(..))`,
  `remove_cubemap`. Faces are given in world directions +X, -X, +Y, -Y, +Z, -Z as seen from
  inside; images may be a 4:3 cross or a 6:1 / 1:6 strip. Face size is limited by
  `ImportLimits::image_dimension` and the bytes count against the asset and GPU budgets. No
  mipmaps. A cube map not (yet) in the snapshot leaves the clear colour and counts in
  `missing_assets`.
- **Colour:** like the clear colour and unlit materials, the sky is shown as written: no exposure,
  no tone curve (PBR Neutral's toe would darken an already graded image). `intensity` above 1
  clips.
- Drawn after the opaque surfaces at depth 1 (`LessEqual`, no depth writes), rotation only.
- **Metals** have no diffuse term; they now add `F0 * metallic * surroundings`, where the
  surroundings are the sky's mean colour (times `intensity`), or `ambient` without a sky. Not a
  reflection: no directions, no roughness. Surfaces with `metallic` 0 are unchanged.

## Animation

- `components::AnimationPlayer { clip, time, speed, looping, playing, blend_clip, blend_time,
  blend, blend_duration, blend_looping }`. Clips by index; `Assets3D::clips(handle)` gives names
  and durations, `find_clip(handle, name)` the index. Node names live in `ModelAsset::node_names`
  (truncated to 128 chars; empty when unnamed) and keep `ModelNode` `Copy`; query with
  `Assets3D::nodes`, `find_node`, `find_joint`, and `subtree_mask`.
- `plugin/playback.rs` advances `time` (and `blend_time`) by `Time::delta * speed` in `PostUpdate`,
  so what a game sets in `Update` is what moves, and captures with a fixed step are deterministic.
  A clip the model does not have (or a model still loading) leaves the time alone and shows the rest
  pose. With `blend_duration == 0.0`, `blend` mixes two clips manually as before. Calling
  `crossfade_to(next_clip, duration, looping)` ramps `blend` by real `delta / blend_duration`,
  advances `blend_time` with `blend_looping`, promotes `(blend_clip, blend_time, blend_looping)` when
  `blend >= 1.0`, and is idempotent while already fading into (or playing) the target clip.
- `contract::BoneMask` (256-bit copyable node mask), `AnimationLayer`, and `AnimationLayers`
  (up to `MAX_ANIM_LAYERS = 4` override layers) apply masked clips after the base player via
  `PoseBuilder::add_layered`, using a separate `shared_layered` map so unlayered entities pay zero
  overhead and warm layered entities allocate nothing.
- `components::BoneSocket` attaches an entity's `Transform3D` to a target node with an optional
  offset. `plugin/sockets.rs` runs in `PostUpdate` at `order::TRANSFORM - 10` (before core
  `propagate_transforms`), matching `PreviousTransform3D` interpolation via `Time::alpha` (including
  `parent()` and `snap_distance`) for unparented and cross-parented sockets with zero frame lag.
  `query_joint_transform` and `query_joint_transform_by_name` evaluate the exact world-space matrix
  at any point in the frame using the authoritative `Transform3D` hierarchy.
- Poses are evaluated on the CPU during extraction (`prepare::PoseBuilder`), only for the meshes
  the core listed as visible and only for models with skins or clips. Entities in exactly the same
  pose share it, and only they share a batch. A skinned part without a pose (a hand-built scene)
  is not drawn and counts in `missing_assets`.
- A skinned mesh is placed by its joints and the entity transform; its own node transform is
  ignored (glTF). Node animation without a skin moves the part's instance matrix.
- **Palette:** 48 bytes per joint (three rows of `joint global * inverse bind`), all palettes of
  a frame in one uniform buffer, each draw at a dynamic offset (group 3, one 6 KiB binding;
  palettes start every 768 bytes). One buffer and one bind group whatever the number of
  characters, within WebGL2's 16 KiB uniform block and 4 bind groups. The buffer counts against
  `max_instance_bytes` on its own, and is written once per window.
- **Normals:** the vertex shader takes the cofactor matrix of the blended linear part, so uneven
  joint scales are right. A joint with a negative scale determinant mirrors its triangles, but the
  winding is chosen per draw from the entity transform: such triangles are culled from the wrong
  side unless the material is double-sided.
- **Culling:** publishing keeps, per skinned geometry and joint, a sphere around the vertices the
  joint weighs; a pose's bound encloses those spheres as the joints move them, so it holds every
  skinned vertex. The shadow pass uses the same bound.
- Static geometry keeps its 48-byte vertex; joints and weights are a second stream (24 bytes,
  locations 11 and 12).
- **Custom shaders (`shader-registry`):** `ShaderFrame` carries a weak `ShaderReporter` back to
  `ShaderRegistry` so the renderer reports `Ready` / `Pipeline` and purges removed ids without
  owning a strong cycle or altering `plugin.rs`. Intermediate targets (colour A, sampled depth,
  lazy colour B) live in `gpu/post.rs`, keyed per window, size and format and charged alongside
  shader parameter uniform regions against `max_gpu_bytes`. Without `shader-registry`, or with no
  ready effect, the render path and allocations are unchanged. Custom pipelines compile via safe
  `create_shader_module` inside `Internal`/`OutOfMemory`/`Validation` error scopes popped at once,
  polled non-blocking via `Waker::noop()` (no `Send` bound, works on native and wasm). At most one
  new untrusted compilation starts per frame; failed `(id, revision)` pairs are never retried.
  `Residency` reports `custom_pipelines` and `post_targets`. Skinned meshes with a custom material
  override fall back to the built-in material with a one-shot warning.
  `scene_depth` is bound as an unfilterable float texture, because naga cannot load from
  `texture_depth_2d` on GL and WebGL2.

## Transparency, billboards, particles, and decals

- **Blending and sorting:** `BlendMode` (`Opaque`, `Alpha`, `Additive`, re-exported from
  `efeengine-shaders`) controls colour blending and depth writes. `Alpha` and `Additive` meshes
  never cast shadows, do not break opaque `seen` instancing, and sort back-to-front by view depth
  with a stable tie-break (`(draw, material, geometry, order, part, record)`). Under
  `shader-registry`, `ShaderDraw::blend` (set via `ShaderRegistry::set_material_blend`) overrides
  `MaterialAsset::blend` for custom materials. When no particles exist, identical adjacent
  transparent meshes merge into one instanced batch; with particles, batches split whenever view
  depth differs by more than `1e-4` so particle runs interleave cleanly.
- **Billboards:** `components::Billboard` (`SPHERICAL = 0`, `CYLINDRICAL_Y = 1`) replaces each
  entity's world rotation per view camera while preserving translation and `(sx, sy, sz)` scale
  lengths (overhead fallback for `CYLINDRICAL_Y`).
- **Particles:** `contract::ParticleEmitter` simulates on the CPU in `plugin/particles.rs`
  (`PostUpdate` at `order::TRANSFORM + 10`) using SplitMix64, an `f64` spawn accumulator with
  sub-step aging, exact constant-acceleration kinematics, and hostile-value sanitization. Extraction
  caps live particles globally at `MAX_PARTICLES_PER_FRAME = 16_384` and reuses pooled vectors.
  Alpha particles sort back-to-front and interleave with transparent meshes (meshes before
  particles on ties); additive particles skip per-particle sorting.
- **Projected box decals:** `components::Decal` projects standalone materials (`Assets3D::add_material`
  or `add_material_with_images`) into `[-0.5, 0.5]^3` along local `-Y` (`uv = local.xz + 0.5`),
  sorted by `(layer, entity_id)` and batched when adjacent with matching material/blend/mirrored
  winding. Pass 3 unbinds depth (`depth_stencil_attachment: None`) and reads `Depth32Float` via
  `textureSampleLevel` with a non-filtering `Nearest` sampler (no `R32Float` copy needed, safe on
  WebGL2); Pass 4 re-attaches depth with `LoadOp::Load` for transparents and particles. Decals use
  `CullMode::Front` so cameras inside the box still draw, derive surface normals with
  `cross(dpdy(world), dpdx(world))`, and discard sky, out-of-box, masked, turned-away, and edge-on
  pixels. When a view has no decals, Pass 3 and Pass 4 are skipped and no depth `TEXTURE_BINDING`
  is requested.
- **Viewmodel / overlay layer:** `components::RenderLayer` (`WORLD = 0`, `VIEWMODEL = 1`; other values
  draw in world) assigns meshes and particle emitters to a separate layer drawn after world opaques,
  sky, decals, and world transparents. `FrameSettings::viewmodel` (`ViewmodelSettings`) controls
  optional `fov_y`/`near`/`far` overrides (invalid values fall back to the camera projection with a
  one-shot warning), `ViewmodelDepth` (`Clear` default, or `Compressed { max_depth }` via
  `set_viewport` clamped to `[1e-4, 1.0]`, NaN -> `1.0`), `receive_shadows`, and
  `apply_post_effects`. Viewmodel meshes do not cast shadows unless marked with an enabled
  `ShadowCaster`. When `receive_shadows == false` while environment IBL and world shadows are both
  active, `gpu/shadow.rs` and `gpu/upload.rs` bind a lazy no-shadow group 2 (`receive_no_shadow`).
  `gpu/targets.rs` allocates a lazy per-window `viewmodel_depth` (`Depth32Float`) only when
  post-processing is active and the viewmodel needs its own cleared depth target (Pass 5a with
  `Clear` preserves `post.depth` for depth-reading post effects; Pass 5b draws after post effects
  onto the swapchain when `apply_post_effects == false`). `gpu/upload.rs` also holds the lazy
  viewmodel `ViewGpu` uniform buffer and `collect_material_requests` (custom material variants for
  both world and viewmodel colour formats). Without viewmodel entities, `PreparedView::viewmodel` is
  `None` and nothing extra is allocated, uploaded, or drawn.

## Plugin, extraction and preparation

- `Render3DPlugin`: registers the eleven components (including `ShadowConfig`, `BoneSocket`, `Billboard`, `Decal`, `RenderLayer`);
  `render3d_loading` and `render3d_sync` (status to `Render3DStatus`, asset budget to the store) in
  `PreUpdate`; `render3d_animation` (`order::USER`), `render3d_sockets` (`order::TRANSFORM - 10`),
  and `render3d_particles` (`order::TRANSFORM + 10`) in `PostUpdate`; `render3d_extract` in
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
- **Allocation:** call `PrepareScratch::recycle(view)` after uploading (`ForwardRenderer::render`
  does); a warm scratch then prepares without heap allocation (`tests/prepare_alloc.rs`). `uploaded_bytes` is the
  renderer's to fill.

## Tests

`cargo test -p efeengine-render3d`: GPU layout sizes and offsets, snapshot lookups, the fixtures'
winding and tangent basis, and that `test_glb` passes `gltf`'s validation and reads back as
`test_model`. `gpu_abi.rs` reflects the WGSL with naga. `gpu.rs` (modules in `tests/gpu/`) draws
fabricated prepared views on Vulkan and on GL with WebGL2 limits, one child process per test, and
compares with a CPU version of the lighting; a backend without an adapter is skipped.
`EFE_RENDER3D_OUT=<dir>` keeps images. Software GL and Vulkan:
`LIBGL_ALWAYS_SOFTWARE=1 VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json`. Frame time
of 10,000 cubes: `cargo test --release -p efeengine-render3d --test gpu ten_thousand -- --ignored
--nocapture`. `gpu/shadows.rs`, `gpu/shadows_retain.rs`, `gpu/sky.rs`, `gpu/ibl.rs`, `gpu/effects.rs`, `gpu/lines.rs`, `gpu/matrix.rs`, `gpu/viewmodel.rs` and `gpu/viewmodel_fixes.rs` go through `prepare_view` (`gpu/rig.rs`) and
compare with independent CPU calculations; `ten_thousand_particles` (ignored) measures 10,000
alpha particles at 1280x720. `tests/sky.rs` covers cube map layouts,
equirectangular conversion, BRDF LUT, SH irradiance, prefiltering and their store.
`animation.rs` (poses against skinning by hand in `common/skin.rs`, batching, bounds, playback),
`import_rig.rs` (skins and clips: accepted, refused, truncated, mutated) and `gpu/skin.rs`
(silhouettes, lit normals, shadows). `external_file` draws a file from elsewhere:
`EFE_RENDER3D_GLB=<file.glb> EFE_RENDER3D_OUT=<dir> cargo test -p efeengine-render3d --test gpu
external_file -- --ignored --nocapture`. `hundred_characters` (also `--ignored`) measures 100
characters of 60 joints.
`tests/lines.rs`, `tests/prepare*.rs` and `tests/plugin.rs` cover debug lines, preparation (batching, transforms,
lights, culling, allocation) and the plugin on a headless engine.
`import.rs` (accepted files), `import_hostile.rs` (every refusal and limit,
truncation at every byte, seeded mutations) and `assets.rs`.

On wasm32, with `wasm-bindgen-test-runner` on `PATH` (as `scripts/test_wasm_vm.sh`):

```sh
RUSTFLAGS= CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
  CARGO_TARGET_DIR=target/wasm-tests \
  cargo test --target wasm32-unknown-unknown -p efeengine-render3d --test import_hostile --test import_rig
```

Fuzzing (`fuzz/`, its own workspace), with untrusted limits: `import_glb` over raw bytes,
`import_json` over JSON and BIN in a well-formed container.

```sh
cd crates/render3d/fuzz
cargo +nightly fuzz run import_glb corpus/import_glb seeds -- -max_len=65536 -dict=gltf.dict
cargo +nightly fuzz run import_json corpus/import_json -- -max_len=65536 -dict=gltf.dict
```

## Measurements of skinning

Release build, RADV and radeonsi on a desktop shared with other work (so take differences under a
tenth as noise), 1280x720, `hundred_characters`: a character of 60 joints, 2,057 vertices and 3,840
triangles (165 KiB as `.glb`) imports and publishes in 0.7 ms. 100 of them, each in its own pose:
0.42 ms to evaluate the poses, 0.01 ms to prepare, 100 draws, 322 KiB uploaded, a frame of 1.0 to
1.15 ms (1.3 to 1.4 ms with shadows). All in one pose: 1 draw, 0.5 ms a frame.

A buffer and bind group per palette instead of dynamic offsets, same scene: 1.3 to 3.7 ms a frame
(4.0 to 4.9 ms with shadows), hence the offsets.

Static scenes against the build before skinning: drawing 10,000 cubes unchanged; `prepare_view`
for 10,000 cubes 3% to 5% slower (523 to 550 us in `ten_thousand_cubes_shadows`, 3% more
instructions), from the wider sort key that keeps equal poses together and the per-model check for
a rig.
