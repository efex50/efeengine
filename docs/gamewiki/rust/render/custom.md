# Your own renderer

Implement a trait to draw with wgpu yourself. `CustomRenderer` replaces 2D and 3D drawing;
`Renderer2D` / `Renderer3D` replace one half. Working skeleton: `examples/custom_renderer`.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_core::render::{CustomRenderer, Gpu, RenderFrame};
use efeengine_core::wgpu;

struct ClearOnly;

impl CustomRenderer for ClearOnly {
    fn render(&mut self, gpu: &Gpu, target: &wgpu::TextureView, frame: &RenderFrame) {
        let [r, g, b, a] = frame.d2.camera.as_ref().map_or([0.0, 0.0, 0.0, 1.0], |c| c.clear_color);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: r as f64, g: g as f64, b: b as f64, a: a as f64 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        gpu.queue.submit([encoder.finish()]);
    }
}

fn main() {
    let mut engine = Engine::new("custom renderer").expect("engine");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    engine.set_renderer(ClearOnly);
    engine.game_loop();
}
```

Use `efeengine_core::wgpu`, so the version matches the engine's.

## The traits

| Trait | `render` gets | Install |
|---|---|---|
| `CustomRenderer` | `&Gpu`, `&TextureView`, `&RenderFrame` | `set_renderer` |
| `Renderer2D` | `&Gpu`, `&Target`, `&Frame2D`, `&TextureChanges` | `set_renderer_2d` |
| `Renderer3D` | `&Gpu`, `&Target`, `&Frame3D`, `&TextureChanges` | `set_renderer_3d` |

Optional methods: `init` (GPU ready), `resize`, `attach_gpu_texture`.

`Gpu` has `device`, `queue`, `adapter`, `instance`, `backend`, `surface_format`, `size` (physical
px), `scale_factor`, `window`. The engine creates the surface and presents; you record and submit.

## The frame

- `frame.d2.camera` / `frame.d3.camera`: `Option<CameraView>` with `view`, `projection`,
  `view_projection` as column-major `[[f32; 4]; 4]` (upload as WGSL `mat4x4<f32>`). Clip z is 0..1.
- `frame.d2.sprites`: visible sprites, already sorted back to front. Do not reorder by texture.
- `frame.d2.draw`: the debug draw as a `DrawList` in pixels. Draw it with `WgpuDraw2D`, or it is
  lost.
- `frame.d3.meshes`: entities with a `MeshHandle` (the id means what your renderer says) and their
  world matrix.
- `frame.textures`: added, updated, patched, removed textures. Delivered once: process it in every
  `render` call, also when you draw nothing. `GpuTextures::sync` does this for you.

## Rules

- A `Renderer2D` is called every frame, also without a camera. A `Renderer3D` only when a
  perspective camera is active.
- With `Target`, use `target.load_op(clear_color)`: clearing when `target.clear` is false wipes the
  3D picture.
- Secondary windows: `Renderer2D`/`3D` are called per window (`gpu.window`; keep size-dependent
  resources per window). A `CustomRenderer` draws the main window only; others are just cleared.
- `resize` is called for the main window only, and not for the initial size.
- Installing `set_renderer_2d` or `set_renderer_3d` removes a custom renderer.
- Plugins that install a renderer when graphics come up (`Render3DPlugin`, `SpriteShaderPlugin`)
  overwrite one you set in setup.
- Keep to the WebGL2 limits if you target the web: no storage buffers, no compute.
- SDL mode does not run these traits; it draws with the built-in renderer.
- To run your own game data through, put it in a resource and give the renderer a shared handle,
  or for 3D attach it to `Frame3D::data` in `Stage::RenderExtract` after `order::USER`.

Full signatures: [render](../../reference/rust/core/render.md). Also: [draw2d.md](draw2d.md),
[shaders.md](shaders.md), [RENDERING.md](../../../RENDERING.md).
