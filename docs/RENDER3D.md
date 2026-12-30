# 3D rendering

`efeengine-render3d` is an opt-in plugin: glTF binary (`.glb`) models, unlit and PBR
metallic-roughness materials, directional and point lights, cascaded directional shadows, opt-in
point-light shadows, a sky, and skinned and animated models. It runs on wgpu natively (Vulkan, Metal, DX12, GL) and in browsers
(WebGPU and WebGL2). [`examples/model_viewer`](../examples/model_viewer) uses all of it, and
[`examples/coin_dash_3d`](../examples/coin_dash_3d) is a small game on it; the design
and the module map are in
[`crates/render3d/structure.md`](../crates/render3d/structure.md).

The Rust blocks below are compiled by `cargo test --doc -p efeengine-render3d`.

## Add the plugin

```toml
[dependencies]
efeengine-core = { path = "../../crates/core" }
efeengine-render3d = { path = "../../crates/render3d" }
```

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_render3d::Render3DPlugin;

let mut engine = Engine::new("My game").expect("engine");
engine.add_plugin(Render3DPlugin::default()).expect("3D");
// ... load models, spawn the scene, add systems ...
engine.game_loop();
```

## A model and a camera

A model is a resource in `Assets3D`; an entity shows it with its `MeshHandle` and a `Transform3D`.
The camera is a `Camera::perspective_3d()` with a `Transform3D`, looking down its local -Z. The
world is right-handed with +Y up, and colours and intensities are linear.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_render3d::Assets3D;

fn scene(engine: &mut Engine, glb: &[u8]) {
    let assets = engine.resources_mut().get_mut::<Assets3D>().expect("Render3DPlugin");
    let model = match assets.add_glb(glb) {
        Ok(model) => model,
        Err(error) => return global_error(&format!("model: {error}")),
    };
    let world = engine.world_mut();
    world.spawn((Camera::perspective_3d(), Transform3D::from_position(vec3(0.0, 1.0, 4.0))));
    world.spawn((model, Transform3D::default()));
}
```

`add_glb` imports on the calling thread, which suits embedded models (`include_bytes!`). Larger
ones come from the game's asset store with `request_glb`: the file streams in over several frames
(decoded on a worker where there is one), the entity draws nothing until it is there, and
`Assets3D::state` says how it went.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_platform::fs::{self, Key};
use efeengine_render3d::{AssetState, Assets3D};

fn load(assets: &mut Assets3D, game_dir: &std::path::Path) -> Option<MeshHandle> {
    let store = fs::mount("my_game", Some(game_dir)).ok()?.assets;
    assets.request_glb(store, Key::parse("assets/ship.glb").ok()?).ok()
}

fn report(assets: &Assets3D, model: MeshHandle) {
    if let Some(AssetState::Failed(error)) = assets.state(model) {
        global_error(&format!("model: {error}"));
    }
}
```

In a browser there is no directory (pass `None`), and the page sets the platform's stores up for a
module that exports `efeNeedsPlatform`; see `examples/model_viewer/src/remote.rs`.

A `MaterialHandle` from `Assets3D::add_material` next to the `MeshHandle` replaces all of the
model's materials on that entity.

## Lights

Without a light, lit materials show only the ambient term. Lights are entities: a
`DirectionalLight` shines along its `Transform3D`'s -Z, a `PointLight` from its position up to
`range`. One frame uses at most 16 lights: directional ones first, then the point lights that
matter most at the camera.

```rust,no_run
use efeengine_core::glam::Quat;
use efeengine_core::prelude::*;
use efeengine_render3d::{DirectionalLight, PointLight, Render3DSettings};

fn lights(engine: &mut Engine) {
    let mut sun = Transform3D::default();
    sun.set_rotation(Quat::from_rotation_x(-0.8));
    let world = engine.world_mut();
    world.spawn((DirectionalLight { intensity: 2.5, ..DirectionalLight::default() }, sun));
    let lamp = PointLight { color: [1.0, 0.7, 0.4], intensity: 3.0, range: 8.0, enabled: 1 };
    world.spawn((lamp, Transform3D::from_position(vec3(2.0, 1.5, 0.0))));

    let settings = engine.resources_mut().get_mut::<Render3DSettings>().expect("Render3DPlugin");
    settings.frame.ambient = [0.05, 0.06, 0.08];
    settings.frame.exposure = 1.0;
}
```

## Shadows

One directional light casts: the one whose entity also has a `ShadowLight` (lowest entity id if
several). Point lights with `ShadowLight` also cast when `shadows.max_point_lights > 0` (up to 4,
picked by eye contribution). Every mesh casts unless it has `ShadowCaster { enabled: 0 }`, and PBR
surfaces receive. Use `cascades` (1 to 4) with `cascade_lambda` for sharper near shadows,
`pcf_radius` (`0.0` for hard 1-tap edges, `1.0` default 3x3 filter), and add `ShadowConfig` to any
casting light to override `distance`, `cascades`, biases, or `pcf_radius` (non-positive `distance`,
`0` `cascades`, or negative biases/`pcf_radius` inherit from `ShadowSettings`). With `cascades == 1`,
there is no hard cutoff at `distance` (the single cascade's fitted bounding sphere can shadow
geometry beyond `distance`, potentially well past it at wide fields of view); with `cascades >= 2`,
receivers beyond `distance` are cut off cleanly.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_render3d::{DirectionalLight, Render3DSettings, ShadowCaster, ShadowConfig, ShadowLight};

fn shadows(engine: &mut Engine, sun: Transform3D, marker: MeshHandle) {
    let world = engine.world_mut();
    world.spawn((
        DirectionalLight::default(),
        ShadowLight::default(),
        ShadowConfig { pcf_radius: 1.5, ..ShadowConfig::default() },
        sun,
    ));
    world.spawn((marker, Transform3D::default(), ShadowCaster { enabled: 0 }));

    let settings = engine.resources_mut().get_mut::<Render3DSettings>().expect("Render3DPlugin");
    settings.frame.shadows.distance = 20.0; // world units from the camera
    settings.frame.shadows.map_size = 1024; // texels per cascade tile (clamped to fit the device limit)
    settings.frame.shadows.cascades = 4;
    settings.frame.shadows.max_point_lights = 2; // opt-in point-light shadows (0..=4)
}
```

## Sky and environment lighting

`Sky::None` (the default) leaves the camera's clear colour; `Sky::Gradient` and `Sky::Cube` draw
behind everything, fixed in the world. A cube map is six square images, an equirectangular image
(`Cubemap::from_equirectangular`), or one image holding them as a 4:3 cross or a strip
(`Cubemap::from_image`). Without `EnvironmentLight`, metals take the sky's mean colour.

Set `settings.frame.environment` to opt into PBR image-based lighting (`EnvironmentLight::Off`
by default, `Hemisphere { sky, ground, intensity }`, `Cubemap { cubemap, intensity, rotation_y }`,
or `FromSky { intensity }`). Any active environment (other than `Off`, or `FromSky` over
`Sky::None`) replaces both the flat `ambient` term and the flat sky-average metallic reflection.
`Hemisphere` models a step hemisphere (`0.5 + 0.5 * n.y` diffuse, horizon-blurred specular), while
`FromSky` over `Sky::Gradient` models a linear vertical gradient matching the sky pass
(`mix(bottom, top, 0.5 + 0.5 * d.y)` specular, `0.5 + n.y / 3.0` diffuse). `Cubemap` prefilters on
the CPU using a box-filtered mip chain and filtered importance sampling plus L2 spherical harmonics
diffuse irradiance and a shared split-sum BRDF LUT.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_core::render::Image;
use efeengine_render3d::{Assets3D, Cubemap, Render3DSettings, Sky};

fn gradient(settings: &mut Render3DSettings) {
    settings.frame.sky = Sky::Gradient { top: [0.1, 0.25, 0.6], bottom: [0.3, 0.3, 0.3] };
}

fn cube(engine: &mut Engine, faces: [Image; 6]) {
    let assets = engine.resources_mut().get_mut::<Assets3D>().expect("Render3DPlugin");
    let Ok(cubemap) = Cubemap::from_faces(faces) else { return };
    let Ok(cubemap) = assets.add_cubemap(cubemap) else { return };
    let settings = engine.resources_mut().get_mut::<Render3DSettings>().expect("Render3DPlugin");
    settings.frame.sky = Sky::Cube { cubemap, intensity: 1.0 };
}
```

## Animation

A model with animation clips stands in its rest pose until its entity has an `AnimationPlayer`.
Clips are numbered in file order; `Assets3D::clips` lists their names and lengths, and
`Assets3D::find_clip` finds one by name once the model is loaded. The plugin advances the player by
the frame time after `Update`.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_render3d::{AnimationPlayer, Assets3D, Clip};

fn spawn(engine: &mut Engine, hero: MeshHandle) {
    let assets = engine.resources().get::<Assets3D>().expect("Render3DPlugin");
    let lengths: Vec<f32> = assets.clips(hero).iter().map(|c: &Clip| c.duration).collect();
    global_info(&format!("clip lengths: {lengths:?}"));
    let clip = assets.find_clip(hero, "walk").unwrap_or(0);
    drop(assets);
    engine.world_mut().spawn((hero, Transform3D::default(), AnimationPlayer { clip, ..AnimationPlayer::default() }));
}

/// Start an automatic cross-fade to clip 1 over 0.3 s (re-calling while fading is a no-op).
fn cross_fade(cx: &mut Ctx<'_>) {
    for player in &mut cx.world.query::<&mut AnimationPlayer>() {
        player.crossfade_to(1, 0.3, true);
    }
}
```

`speed` scales or reverses the clip, `looping: 0` stops on the last pose and sets `playing` to 0,
and `playing: 0` with a `time` holds a pose. Manual blending still works whenever `blend_duration`
is `0.0`. For upper/lower body layering, add `AnimationLayers` (up to `MAX_ANIM_LAYERS = 4`
`AnimationLayer` entries masked with `BoneMask`). To attach an entity to a joint with zero frame
lag, add `BoneSocket::new(target, node)` (or query the authoritative world matrix directly with
`query_joint_transform` / `query_joint_transform_by_name`); node names and masks are queried with
`Assets3D::nodes`, `find_node`, `find_joint`, and `subtree_mask`.

## Custom shaders (`shader-registry`)

Enable the `shader-registry` feature (or `shader-mods` for mod packages) to register custom
materials and full-screen post-processing effects via `ShaderRegistry`.

- **Effects** run after the forward and sky passes and before 2D/UI, sorted by
  `(order, stable_owner_name, local_name)`. With one ready effect the scene renders into an
  `Rgba8UnormSrgb` colour target `A` plus a sampled `Depth32Float` buffer and the effect writes
  directly to the window target; additional effects lazily allocate `B` and ping-pong while every
  effect reads the original scene depth. Targets are charged to `frame.max_gpu_bytes`; if they
  cannot fit or exceed device dimensions, the renderer draws directly and logs once.
- **Materials** replace the forward pipeline for draws whose standalone `MaterialHandle` id is in
  `ShaderFrame::materials`, using group 0 (`View`), group 1 (`Material` and textures) and group 2
  (`Params`). When no vertex entry is given, the engine's `vs_main` is used. Shadows are still cast
  by the engine caster. Skinned meshes, pending shaders and failed pipelines fall back to the
  built-in material.
- **Compilation and parameters:** pipelines are created through safe `create_shader_module` inside
  `Internal`, `OutOfMemory` and `Validation` wgpu error scopes, popped immediately and polled
  without blocking (native and wasm). At most one untrusted compilation starts per frame. Failed
  revisions are reported as `ShaderStatus::Pipeline` and not retried until re-registered or given a
  new revision. Parameter updates write only that shader's distinct uniform region and never create
  pipelines. `ForwardRenderer::residency()` exposes `custom_pipelines` and `post_targets`.
- **Loops (`shader.loops`):** plugin shaders are trusted and may use loops freely. Mod shaders
  containing any `for`, `while` or `loop` (in any function or entry point, reachable or not)
  validate and register, and return `Denied` (4) unless the mod has the `loops` permission.
  A long or endless loop can freeze the GPU for the whole machine and nothing stops it once it
  runs. Safe `create_shader_module` in wgpu 30 passes `ShaderRuntimeChecks::checked()`
  (`force_loop_bounding: true`), which only inserts a `2^64`-iteration UB-prevention counter on
  Vulkan/Metal/DX12, inserts none in Naga 30's GLSL backend (GL/WebGL2), and passes raw WGSL on
  WebGPU. Grant `loops` only to trusted mods.
- **Reading depth:** `textureLoad(scene_depth, pixel, 0).x`, 1 is the far plane. It is a
  `texture_2d<f32>` that cannot be filtered: sampling it with `scene_sampler` fails the pipeline.
  On GL and WebGL2, when `R32Float` supports `RENDER_ATTACHMENT`, the renderer copies `Depth32Float`
  into an `R32Float` target with a nearest non-filtering sampler first so `textureLoad` returns the
  depth instead of 0.

## What a file may hold

Triangle meshes, metallic-roughness materials and `KHR_materials_unlit`, PNG textures embedded in
the `.glb` (base colour, metallic-roughness, normal), alpha mode `OPAQUE`, `MASK`, or `BLEND`
(imported as `BlendMode::Alpha`), skins with up to four influences per vertex, and clips that move,
turn and scale nodes. The importer warns about what it leaves out (`Assets3D::warnings`): emissive
and occlusion maps, vertex colours, extra UV sets, cameras, other extensions, morph weight
animation. It refuses what would be drawn wrong: morph targets, sparse accessors, JPEG textures,
external files and data URIs, other required extensions.

## Limits

`Assets3D` starts with `ImportLimits::trusted()`, for the game's own files. **Set
`ImportLimits::untrusted()` with `Assets3D::set_limits` before loading files that did not ship with
the game** (mods, files a player opens).

| | untrusted | trusted |
|---|---|---|
| file | 16 MiB | 256 MiB |
| vertices / indices | 500,000 / 1,500,000 | 8,000,000 / 24,000,000 |
| image side | 2048 | 8192 |
| joints per skin | 128 | 128 |
| skinned vertices (a mesh's vertices times the skins that draw it) | 1,000,000 | 16,000,000 |
| key times over all clips | 500,000 | 4,000,000 |

The full list is `ImportLimits`. `Render3DSettings::max_asset_bytes` (512 MiB) caps what the store
keeps, `frame.max_gpu_bytes` what stays on the GPU. WebGL2 devices may allow textures of 2048 only.

## Debug lines

`Render3DPlugin` adds the immediate-mode `DebugLines3D` resource for drawing world-space 1 px line
segments in linear RGBA (for physics wireframes, ray tracers, bounds, and gizmos). Segments are
drawn after opaque and transparent world geometry (and decals), before post-processing, in each
window's main 3D view—never in shadow passes or the viewmodel layer—and cleared automatically after
extraction. Set `on_top = true` to ignore scene depth (`false` by default). Non-finite segments are
dropped, segments past `MAX_DEBUG_LINE_SEGMENTS` (131,072) are dropped with one warning, and no GPU
resources are allocated until the first line is drawn.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_render3d::DebugLines3D;

fn draw_axes(cx: &mut Ctx<'_>) {
    let Some(lines) = cx.resources.get_mut::<DebugLines3D>() else { return };
    lines.on_top = false;
    lines.line(Vec3::ZERO, Vec3::X, [1.0, 0.0, 0.0, 1.0]);
    lines.line(Vec3::ZERO, Vec3::Y, [0.0, 1.0, 0.0, 1.0]);
    lines.line(Vec3::ZERO, Vec3::Z, [0.0, 0.0, 1.0, 1.0]);
}
```

## Not supported

- Dynamic/real-time reflection probes and screen-space reflections (static cubemap, equirectangular, gradient-sky, and hemisphere IBL are supported).
- Morph targets (blend shapes).
- SDL mode (the 2D-only fallback for hardware without wgpu): `Render3DStatus` says `Unavailable`
  and the game keeps running without its meshes.
- Mipmaps on regular 2D material textures and multisampling.
- Shadows from a second directional light (and more than 4 shadow-casting point lights).

## Shader mods

Enable the `shader-mods` feature on `efeengine-render3d` to let mods declare fullscreen effects and
materials in `[[meta.shader]]` (see [MOD_LOADING.md](MOD_LOADING.md#shaders)).
[`examples/coin_dash_3d/mods/black_hole`](../examples/coin_dash_3d/mods/black_hole) is the reference
effect mod (with Vulkan/GL pixel tests in `examples/coin_dash_3d/tests/pixels.rs` and WebGL2/WebGPU
browser tests in `examples/coin_dash_3d/tests/web/run.mjs`).
