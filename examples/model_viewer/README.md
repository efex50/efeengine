# model_viewer

The 3D example of `efeengine-render3d`: a turntable of objects (a textured crate, a normal-mapped
panel, spheres from matte to polished metal) under a fixed sun and a moving lamp, with a sprite
and a world label in front of it and a UI panel on top.

```sh
cargo xtask run model_viewer native
cargo xtask build model_viewer web --release      # both wasm variants
cargo xtask capture model_viewer --software --size 640x480 --fps 60 --seconds 2 --shots 0.5,1.0,1.5
```

## Controls

| Action | Mouse | Touch |
|---|---|---|
| Turn the camera | drag | one finger |
| Zoom | wheel | pinch |

The panel shows the model's name and state and what was drawn and culled, and has buttons to
pause the rotation and to switch the sun and the lamp. It is HTML on the web, iced natively and
the fallback UI in SDL mode, where 3D itself is not available.

## How it is built

- `content.rs` makes the meshes, materials and textures in code and `fixtures::write_glb` encodes
  them, so the models go through the GLB importer like any file would, during setup. No binary
  assets.
- The rotation and the lamp follow `Time::elapsed`, so captures are the same from run to run.
- `orbit.rs` is the camera, `panel.rs` the UI, `lib.rs` the scene.
