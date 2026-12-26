# model_viewer

The 3D example of `efeengine-render3d`: a turntable of objects (a textured crate, a normal-mapped
panel, spheres from matte to polished metal) under a fixed sun that casts shadows and a moving lamp,
inside a sky, with an animated figure walking against the turn of the table, a sprite and a world
label in front of it and a UI panel on top. The guide to the renderer is
[docs/RENDER3D.md](../../docs/RENDER3D.md).

```sh
cargo xtask run model_viewer native
cargo xtask build model_viewer web --release      # both wasm variants
cargo xtask capture model_viewer --software --size 640x480 --fps 60 --seconds 2 --shots 0.5,1.0,1.5
```

## Tests

```sh
cargo test -p model_viewer                     # native, Vulkan and GL: samples, layer order, culling, shapes,
                                               # where the shadows fall, the sky, the figure's poses
cd examples/model_viewer/tests/web && npm install
node run.mjs webgpu webgl                      # Chromium, mt and st
../../../../scripts/with_xvfb.sh node run.mjs firefox
```

`freeze=<seconds>` (scene time), `fetch=<asset key>`, `ui=fallback|none`, `shadows=off`, `sky=off` and
`yaw=<radians>` (where the camera starts), `clip=wave` (the figure's clip) and `anim=<seconds>` (the
clip time the figure stands at; `freeze` sets it too) are switches for tests and captures: query
parameters in a browser, `MODEL_VIEWER_FREEZE` and so on natively.

## Controls

| Action | Mouse | Touch |
|---|---|---|
| Turn the camera | drag | one finger |
| Zoom | wheel | pinch |

The panel shows the model's name and state and what was drawn and culled, and has buttons to
pause the rotation and the figure, to switch the sun, the lamp, the shadows and the sky, and to
change the figure's clip (walk or wave, with a short blend). It is HTML on the web, iced natively and
the fallback UI in SDL mode, where 3D itself is not available.

## How it is built

- `content.rs` makes the meshes, materials and textures in code and `fixtures::write_glb` encodes
  them, so the models go through the GLB importer like any file would, during setup.
- The crystal on the crate is `assets/gem.glb` (`content::gem` written out, checked by a test),
  loaded with `Assets3D::request_glb` from the game's asset store: `remote.rs`. On the web that
  needs the platform's stores, which `main.js` sets up for a module that exports
  `efeNeedsPlatform`.
- Shadows: the sun's entity carries a `ShadowLight`, the lamp's marker a `ShadowCaster` that says
  no. `orbit.rs` keeps `Render3DSettings::frame.shadows.distance` just past the table, so the one
  shadow map stays sharp at any zoom.
- The figure (`character.rs`) is capsules weighted to eleven joints, with two clips of one second,
  and goes through the importer as well. Its entity has an `AnimationPlayer`; the engine does not
  ramp a blend, so `steer_figure` does. It stands outside what turns, so only its own motion moves
  its shadow.
- The sky is a cube map that `sky.rs` paints at start and `Assets3D::add_cubemap` takes; its mean
  colour is what the metals reflect. The sun's direction is defined there too.
- The sprite and the debug lines are sized in physical pixels, as everything a 2D camera draws is:
  a game that wants them to grow with the display sets `Camera::zoom` to the window's
  `scale_factor`. The UI and the world label are in logical pixels.
- The rotation and the lamp follow `Time::elapsed`, so captures are the same from run to run.
- `orbit.rs` is the camera, `panel.rs` the UI, `lib.rs` the scene.
