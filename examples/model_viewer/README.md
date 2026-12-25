# model_viewer

The 3D example of `efeengine-render3d`: a turntable of objects (a textured crate, a normal-mapped
panel, spheres from matte to polished metal) under a fixed sun and a moving lamp, with a sprite
and a world label in front of it and a UI panel on top.

```sh
cargo xtask run model_viewer native
cargo xtask build model_viewer web --release      # both wasm variants
cargo xtask capture model_viewer --software --size 640x480 --fps 60 --seconds 2 --shots 0.5,1.0,1.5
```

## Tests

```sh
cargo test -p model_viewer                     # native, Vulkan and GL: samples, layer order, culling, shapes
cd examples/model_viewer/tests/web && npm install
node run.mjs webgpu webgl                      # Chromium, mt and st
../../../../scripts/with_xvfb.sh node run.mjs firefox
```

`freeze=<seconds>` (scene time), `fetch=<asset key>` and `ui=fallback|none` are switches for tests and
captures: query parameters in a browser, `MODEL_VIEWER_FREEZE` and so on natively.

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
  them, so the models go through the GLB importer like any file would, during setup.
- The crystal on the crate is `assets/gem.glb` (`content::gem` written out, checked by a test),
  loaded with `Assets3D::request_glb` from the game's asset store: `remote.rs`. On the web that
  needs the platform's stores, which `main.js` sets up for a module that exports
  `efeNeedsPlatform`.
- The rotation and the lamp follow `Time::elapsed`, so captures are the same from run to run.
- `orbit.rs` is the camera, `panel.rs` the UI, `lib.rs` the scene.
