# Shaders

Three kinds of game shader, all registered in one `ShaderRegistry` resource:

| `ShaderKind` | Draws | Needs |
|---|---|---|
| `Sprite { blend }` | extra quads in 2D, drawn by your fragment shader | `SpriteShaderPlugin` (`efeengine-sprite-shaders`) |
| `Material` | 3D meshes that carry its `MaterialHandle` | `Render3DPlugin`, feature `shader-registry` |
| `Effect { order }` | fullscreen pass over the 3D picture | same |

`Compute` is reserved and draws nothing. Shaders are plain WGSL at run time, wgpu mode only.

## Sprite shader

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_shaders::{ShaderDesc, ShaderKind, ShaderRegistry, SpriteBlend, SpriteQuad};
use efeengine_sprite_shaders::SpriteShaderPlugin;

const GLOW: &str = "
struct Params { slots: array<vec4<f32>, 16> }
@group(1) @binding(0) var<uniform> params: Params;

@fragment
fn fs_main(@location(0) uv: vec2<f32>, @location(2) color: vec4<f32>) -> @location(0) vec4<f32> {
    let d = distance(uv, vec2<f32>(0.5)) * 2.0;
    return vec4<f32>(color.rgb * params.slots[0].rgb, color.a * clamp(1.0 - d, 0.0, 1.0));
}
";

fn main() {
    let mut engine = Engine::new("glow").expect("engine");
    engine.add_plugin(SpriteShaderPlugin::default()).expect("sprite shaders");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));

    let shaders = engine.resources().get::<ShaderRegistry>().expect("added by the plugin").clone();
    let id = shaders
        .register("my-game", ShaderDesc {
            name: "glow".into(),
            kind: ShaderKind::Sprite { blend: SpriteBlend::Additive },
            wgsl: GLOW.into(),
            vertex: None,
            fragment: Some("fs_main".into()),
            compute: None,
            params: vec![[1.0, 0.6, 0.2, 1.0]],
            textures: Vec::new(),
        })
        .expect("valid WGSL");
    shaders.enable(id);

    let quads = shaders.sprite_submissions();
    engine
        .add_system(Stage::Update, move |_| {
            quads.submit(id, SpriteQuad {
                center: [0.0, 0.0],
                size: [128.0, 128.0],
                radians: 0.0,
                layer: 0,
                color: [1.0; 4],
                data0: [0.0; 4],
                data1: [0.0; 4],
            });
        })
        .order(order::SCRIPTS);
    engine.game_loop();
}
```

Fragment inputs: `@location(0) uv`, `(1) world`, `(2) color`, `(3) data0`, `(4) data1`. Bindings:
`params` at group 1 binding 0, and up to 4 optional `(texture_2d<f32>, filtering sampler)` pairs at
group 2 bindings `0..=7` (even = texture, odd = sampler, fragment only; declared in
`ShaderDesc::textures` as `SpriteTextureDesc { path, filter, wrap }`, changed at run time with
`ShaderRegistry::set_texture(id, slot, handle)` where `TextureHandle::NONE` shows white). Shaders
without textures keep the 2-group layout; textured shaders share a fixed 3-group layout with empty
slots bound to white. Sampling uses `GpuTextures`'s `Rgba8UnormSrgb` view so pixels match
`SpriteRenderer`. No `view` binding and no time uniform (pass time in a param).

- A quad lasts one frame. Submit again every frame.
- Submissions are accepted only between `order::SCRIPTS - 1` and `order::SCRIPTS + 1` of
  `Stage::Update`. A system at the default order gets `ShaderStatus::BadArgument` and nothing is
  drawn, silently. Use `.order(order::SCRIPTS)`.
- Sprite shader quads interleave into `SpriteRenderer`'s pass via `SpriteLayerHook` by
  `SpriteQuad::layer` (ascending `i32`). Inside one layer: sprites and 9-slices, then quad batches
  (particles, text), then sprite-shader quads. Area and buffer budgets are charged in submission
  order before the stable sort by layer.
- Limits per frame: 512 quads per owner, 4096 in total; 4 enabled sprite shaders per owner.

## Registry calls

| Call | Does |
|---|---|
| `register(plugin_name, desc)` | validate and store; `Err(ShaderError)` with the message |
| `enable(id)`, `disable(id)` | returns `ShaderStatus`; registration does not enable |
| `set_param(id, slot, [f32; 4])` | change one of the declared params (max 16) |
| `set_material_blend(id, blend)` | set a `Material` shader's `BlendMode` (`Opaque`, `Alpha`, `Additive`) |
| `status(id)` | `Ready`, `Pending`, `Disabled`, `Unsupported`, `Pipeline` (failed to compile on GPU), ... |
| `material(id)` | `MaterialHandle` of an enabled material shader, a few frames later |
| `remove(id)` | unregister |

Only params listed in `ShaderDesc::params` can be set. SDL mode gives `Unsupported`, so keep a
plain-sprite fallback.

## Materials and effects (3D)

Bindings are fixed; anything else is refused at `register`.

| Kind | Bindings |
|---|---|
| Material | (0,0) view; (1,0) material; (1,1..6) base, metallic-roughness, normal texture and sampler pairs; (2,0) params |
| Effect | (0,0) view; (1,0) `scene_color`; (1,1) `scene_depth`; (1,2) sampler; (1,3) params |

A material gives `vertex` and/or `fragment` (default `BlendMode::Opaque`; call
`set_material_blend(id, BlendMode::Alpha)` or `Additive` to sort and blend it after opaques); an
effect runs as a fullscreen pass, lower `order` first. Copy the struct layouts from
`crates/shader-build/shaders/efe/*.wesl`. To use a material: enable it, poll `material(id)`, insert
the returned `MaterialHandle` on the mesh entity. At most 4 effects are enabled at once. Example:
`examples/coin_dash_3d/tests/black_hole.rs` (a mod).

## WESL at build time

The registry takes WGSL only. To write WESL (with `import efe::sprite::SpriteIn;` and the modules
`efe::view`, `efe::effect`, `efe::material`, `efe::sprite`), add `efeengine-shader-build` as a build
dependency, call `compile_sources(main_module, &[(module_path, source)], features, mangle)` in
`build.rs` (it returns validated WGSL), write it to `OUT_DIR` and `include_str!` it. Module paths
look like `package::glow`.

## Shader mods

With `SpriteShaderPlugin`, or `Render3DPlugin` with feature `shader-mods`, a `.efmod`
can declare `[[meta.shader]]` entries (`abi = 1`, `name`, `kind`, `path`, entry points, `params`,
and optional `blend = "opaque" | "alpha" | "additive"` for `kind = "material"`)
and drive them from script with `engine.shader` (version 2): `enable`, `disable`, `set4`, `status`,
`material_id`, `draw_sprite`, `draw_sprite_ex`.

- The game must grant shader permissions in its mod policy (`Grant::shader`: vertex, fragment,
  compute, loops; all off by default), else `enable` returns `Denied` and logs one line. See
  [mods](../scripting/mods.md).
- Mod WGSL is checked strictly: size, function, expression and memory quotas; no storage
  resources.
- The plugin must be added before the first frame, while API registration is open.
- Writing the mod side in Büke: [buke shader](../../buke/shader.md).

Full signatures: [shaders](../../reference/rust/shaders/shader.md),
[sprite plugin](../../reference/rust/sprite-shaders/plugin.md). Also: [render3d.md](render3d.md).
