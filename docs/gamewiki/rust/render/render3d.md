# 3D

`efeengine-render3d` draws GLB models with metallic-roughness materials, lights, cascaded
directional and opt-in point-light shadows, and a sky. Add `Render3DPlugin`, put a model in `Assets3D`, spawn its `MeshHandle` with a `Transform3D`
and a perspective camera. Right-handed, +Y up; cameras and directional lights face their local -Z.

```rust,no_run
use efeengine_core::math::{Mat4, Quat};
use efeengine_core::prelude::*;
use efeengine_render3d::contract::{MaterialAsset, ModelAsset, ModelNode, ModelPart};
use efeengine_render3d::{Assets3D, DirectionalLight, Render3DPlugin, fixtures};

/// A red cube built in code.
fn cube_model() -> ModelAsset {
    let red = MaterialAsset {
        base_color: [0.8, 0.1, 0.1, 1.0],
        metallic: 0.0,
        roughness: 0.6,
        ..MaterialAsset::default()
    };
    ModelAsset {
        geometries: vec![fixtures::cube()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![red],
        ..ModelAsset::default()
    }
}

fn main() {
    let mut engine = Engine::new("cube").expect("engine");
    engine.add_plugin(Render3DPlugin::default()).expect("render3d");

    let assets = engine.resources_mut().get_mut::<Assets3D>().expect("added by the plugin");
    let cube = assets.add_model(cube_model()).expect("valid model");

    let world = engine.world_mut();
    world.spawn((cube, Transform3D::default()));
    let mut eye = Transform3D::from_position(vec3(0.0, 2.0, 4.0));
    eye.set_rotation(Quat::from_rotation_x(-0.46));
    world.spawn((Camera::perspective_3d(), eye));
    let mut sun = Transform3D::default();
    sun.set_rotation(Quat::from_rotation_y(-0.6) * Quat::from_rotation_x(-0.9));
    world.spawn((DirectionalLight::default(), sun));

    engine.game_loop();
}
```

## Models

| `Assets3D` call | Does |
|---|---|
| `add_glb(bytes)` | import now (use `include_bytes!`); returns `MeshHandle` |
| `add_model(ModelAsset)` | validate and add a model built in code (same checks and limits as `add_glb`); returns `MeshHandle` |
| `request_glb(store, key)` | stream from an `AssetStore` over later frames |
| `replace_glb(handle, bytes)` | new revision; keeps the old one on error |
| `remove(handle)` | drop the model |
| `state(handle)` | `Loading`, `Ready`, `Failed`; `last_error`, `warnings` |
| `add_material(MaterialAsset)` | standalone material without images, returns `MaterialHandle` |
| `add_material_with_images(MaterialAsset, Vec<Image>)` | standalone material with owned images (for decals, particles, quads); returns `MaterialHandle` |
| `add_quad(MaterialAsset, Vec<Image>)` | unit quad mesh (`[-0.5, 0.5]` in XY, facing `+Z`) with its own material and images; returns `MeshHandle` |
| `add_cubemap(Cubemap)` | for `Sky::Cube` and `EnvironmentLight::Cubemap`; `Cubemap::from_faces` / `from_image` / `from_equirectangular` |
| `clips(handle)`, `find_clip(handle, name)` | animation clips |
| `nodes(handle)`, `find_node(handle, name)`, `find_joint(handle, name)`, `subtree_mask(handle, root)` | node names, joint indices and bone masks |
| `set_limits(ImportLimits::untrusted())` | call before loading files from players or mods |

From code: fill a `ModelAsset` (geometries of `Vertex { position, normal, uv, tangent }`,
counter-clockwise indices, nodes with parents first, parts, materials, images) and pass it to
`Assets3D::add_model`. It runs the same checks and limits as `add_glb` and computes `bounds`
automatically. `fixtures::cube()` and `fixtures::sphere(segments, rings)` are ready geometry
(`fixtures` is hidden from rustdoc). Big example: `examples/coin_dash_3d/src/look`.

The importer accepts glTF `BLEND` materials as `BlendMode::Alpha` (drawn sorted back-to-front
after opaques, never casting shadows) and ignores emissive maps and second UV sets. When a
normal-mapped mesh has UVs and normals but no explicit tangents, tangents are generated
automatically (explicit tangents are never replaced); you can also call
`efeengine_render3d::generate_tangents` directly. A normal map on a mesh without usable UVs or
with all-degenerate UVs is stripped with a warning.

## Entities

- `MeshHandle` + `Transform3D` (`position`, `rotation` quaternion xyzw, `scale`; `set_rotation`).
  `Parent` works. Read world poses from `GlobalTransform3D`. Add `PreviousTransform3D` for smooth
  `FixedUpdate` interpolation (uses `interpolate_transform_3d` and `Time::alpha`).
- `Visibility` hides meshes and lights. `ShadowCaster { enabled: 0 }` stops a mesh casting.
- `MaterialHandle` overrides all materials of that entity.
- `Billboard` (`Billboard::spherical()` or `Billboard::cylindrical_y()`) rotates a mesh to face
  each window's camera while keeping its translation and scale lengths.
- `ParticleEmitter` simulates particles on the CPU (deterministic `seed`, exact
  constant-acceleration kinematics, capped at `MAX_PARTICLES_PER_FRAME = 16_384`, zero allocation
  once warm) and draws them as GPU-instanced billboards (`BillboardMode::Spherical` or
  `CylindricalY`, `BlendMode::Opaque`, `Alpha`, or `Additive`). Construct with
  `ParticleEmitter::default()`, set fields, and call `burst(count)` / `clear()`. Steps in
  `PostUpdate` at `order::TRANSFORM + 10` (with the same 3D-then-2D transform fallback as
  extraction).
- `Decal` projects a standalone material (`material` id from `add_material` or
  `add_material_with_images`) onto opaque geometry inside the entity's unit box (`[-0.5, 0.5]^3`)
  along local `-Y` (`uv = local.xz + 0.5`). Fields: `material`, `layer`, `normal_fade`, `opacity`,
  `enabled`. Skips sky, transparent surfaces, and faces turned away; renders even when the camera
  is inside the box.
- `MeshHandle { id: 0 }` draws nothing.
- `RenderLayer` (`RenderLayer::world()` = `0`, `RenderLayer::viewmodel()` = `1`) assigns a mesh or
  particle emitter to the first-person viewmodel / overlay layer, drawn on top of world geometry,
  decals, and world transparent objects. Other layer values draw in the world layer. Skinned models,
  `BoneSocket` attachments (including `PreviousTransform3D` on the target), billboards, blend modes,
  particles, and custom materials all work inside the viewmodel layer. Viewmodel entities do not cast
  shadows unless they also carry `ShadowCaster { enabled: 1 }`.

## Transparency and blending

`MaterialAsset::blend` takes `BlendMode` (`Opaque`, `Alpha`, `Additive`; default `Opaque`).
Opaque objects (including `BlendMode::Opaque` particles) draw in the main opaque pass before sky
and decals, write depth, and output alpha `1.0`. `Alpha` meshes and particles are sorted
back-to-front by view depth with deterministic tie-breaking (`Alpha` particles globally across all
emitters of a view), write no depth, and never cast shadows. `Additive` meshes are also sorted
back-to-front, while `Additive` particles skip per-particle depth sorting. Custom material shaders
default to `Opaque`; change them with `ShaderRegistry::set_material_blend` (see
[shaders](shaders.md)). Scenes without transparents, particles or decals allocate no extra depth
bindings, buffers or pipelines.

## Camera and lights

`Camera::perspective_3d()`: `fov_y` in radians (default 60 degrees), `near` 0.1, `far` 1000, placed
by `Transform3D`. Its `clear_color` is the background when there is no sky.

| Component | Fields |
|---|---|
| `DirectionalLight` | `color`, `intensity` (default pi), `enabled` |
| `PointLight` | `color`, `intensity` (at distance 1), `range`, `enabled` |
| `ShadowLight` | add next to a `DirectionalLight` (lowest id casts) or `PointLight` (opt-in via `max_point_lights`) to make it cast |
| `ShadowConfig` | optional per-light override for `distance`, `cascades`, biases, and `pcf_radius` (defaults inherit from `ShadowSettings`) |

At most 16 lights per view (extra ones are dropped with a warning), one shadow-casting directional
light, and up to 4 opt-in shadow-casting point lights.
Without lights only the faint ambient term (0.03) is visible. `MaterialAsset::default()` is fully
metallic (the glTF default) and looks near black without a sky: set `metallic: 0.0`.

## Settings, sky, environment, shadows

`Render3DSettings` resource, `frame` field: `ambient`, `exposure`, `sky`
(`Sky::None`, `Sky::Gradient { top, bottom }`, `Sky::Cube { cubemap, intensity }`), `environment`
(`EnvironmentLight::Off` default, `Hemisphere { sky, ground, intensity }`,
`Cubemap { cubemap, intensity, rotation_y }`, `FromSky { intensity }`), `shadows`
(`distance` 40, `map_size` 1024 per cascade tile, biases, `cascades` 1..=4, `cascade_lambda` 0.65,
`pcf_radius` 1.0, `max_point_lights` 0..=4, `point_map_size` 256 per face), `viewmodel`
(`ViewmodelSettings`: optional `fov_y`, `near`, `far`, `depth`: `ViewmodelDepth::Clear` default or
`ViewmodelDepth::Compressed { max_depth }`, `receive_shadows` default `true`,
`apply_post_effects` default `true`).

With `ViewmodelDepth::Clear` and post-processing enabled, the viewmodel renders against its own
cleared depth attachment so world depth stays intact for depth-reading post effects; setting
`apply_post_effects: false` draws it after post effects directly onto the swapchain (using its own
cleared depth target and full `[0.0, 1.0]` viewport depth). Without any `RenderLayer::viewmodel()`
entity, nothing extra is allocated or drawn.

With `EnvironmentLight::Off` (the default), PBR uses the flat ambient term and sky mean colour
with zero IBL allocation. Any active environment (other than `Off`, or `FromSky` with `Sky::None`)
replaces both the flat `ambient` term and the flat sky-average metallic reflection. `Hemisphere`
models a step hemisphere (`0.5 + 0.5 * n.y` diffuse, horizon-blurred specular); `Cubemap`
prefilters on the CPU via a box-filtered mip chain and filtered importance sampling into a `64x64`,
5-mip `Rgba8UnormSrgb` cubemap with L2 spherical harmonics diffuse irradiance and a shared `64x64`
split-sum BRDF LUT (no GPU compute required; works on WebGL2). `FromSky` follows `frame.sky`
(`Sky::None` -> `Off`, `Sky::Gradient` -> linear vertical gradient matching the sky pass with
`0.5 + n.y / 3.0` diffuse and smooth gradient specular, `Sky::Cube` -> `Cubemap` with both
intensities multiplied).

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_render3d::{Render3DPlugin, Render3DSettings, Sky};

fn main() {
    let mut engine = Engine::new("sky").expect("engine");
    engine.add_plugin(Render3DPlugin::default()).expect("render3d");
    let settings = engine.resources_mut().get_mut::<Render3DSettings>().expect("settings");
    settings.frame.sky = Sky::Gradient { top: [0.2, 0.4, 0.8], bottom: [0.7, 0.8, 0.9] };
    settings.frame.ambient = [0.3, 0.3, 0.4];
    settings.frame.shadows.distance = 25.0;
    engine.game_loop();
}
```

## Animation

Add `AnimationPlayer` to the entity: `clip`, `time`, `speed`, `looping`, `playing`, `blend_clip`,
`blend_time`, `blend`, `blend_duration`, `blend_looping`. Defaults play clip 0 looping. Without the
component a model keeps its rest pose. Call `player.crossfade_to(next_clip, duration, looping)` for
an automatic cross-fade (or leave `blend_duration: 0.0` to ramp `blend` manually). Times advance in
`PostUpdate`.

For rigged attachments and layered animation:
- `Assets3D::nodes`, `find_node`, `find_joint`, and `subtree_mask` query node names and hierarchies
  (stored in `ModelAsset::node_names`, empty when unnamed).
- `AnimationLayers` (up to `MAX_ANIM_LAYERS = 4` entries of `AnimationLayer` with a 256-bit
  `BoneMask`) overrides only masked nodes after the base `AnimationPlayer`.
- `BoneSocket` attaches an entity's `Transform3D` to a target entity's node right before core
  transform propagation (`order::TRANSFORM - 10`), following `PreviousTransform3D` on the target
  with zero frame lag. Put `PreviousTransform3D` on the target, not on the socket entity.
- `query_joint_transform` and `query_joint_transform_by_name` return a node's authoritative
  world-space `Mat4` at any time.

## Debug lines

`Render3DPlugin` inserts the immediate-mode `DebugLines3D` resource for world-space 1 px lines in
linear RGBA. Push segments during update systems with `line(a, b, color)` or `extend(iter)`;
extraction copies them into the frame payload and clears the buffer automatically (even on frames
with no 3D camera).

- Set `lines.on_top = true` to draw over world geometry (ignoring depth). The default is `false`
  (depth-tested with `LessEqual`, no depth write).
- Lines draw after opaque and transparent world geometry (and decals), before post-processing, in
  every window's main 3D view. They are never drawn in shadow maps or in the viewmodel layer.
- Non-finite segments (NaN or infinity in endpoints or color) are dropped silently. Extra segments
  past `MAX_DEBUG_LINE_SEGMENTS` (131,072) are dropped with a single warning.
- When no line has been pushed, no GPU buffer, pipeline, or pass is allocated. Once allocated, a
  single dynamic vertex buffer grows geometrically and is reused without per-frame allocation when
  the size is steady.

See `examples/physics_playground` and [See the colliders](../physics3d.md#see-the-colliders) to
bridge `Physics3D::debug_lines`.

## Traps

- Status: resource `Render3DStatus` is `Pending`, `Ready`, `Unavailable` (SDL mode) or `Failed`.
  Headless stays `Pending` and draws nothing.
- Features of the crate: `pbr`, `shadows`, `skinning`, `sky` are default; `shader-registry` and
  `shader-mods` enable [custom shaders](shaders.md).
- 2D sprites and world UI over 3D need their own `Camera::new_2d()`.

Full signatures: [assets](../../reference/rust/render3d/assets.md),
[components](../../reference/rust/render3d/components.md),
[contract](../../reference/rust/render3d/contract.md). Guide: [RENDER3D.md](../../../RENDER3D.md).

For pathfinding, see [navigation](../navigation.md). For navigation geometry from static model instances, see [From colliders and models](../../../NAVIGATION.md#from-colliders-and-models).
