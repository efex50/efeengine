# Missing API: models built in code, screen and world positions

Found 2026-12-28 while writing `docs/gamewiki`. Gaps rather than bugs: games work around both.

## Models built in code

`Assets3D` has no way to add a `ModelAsset`. `examples/coin_dash_3d` and `examples/model_viewer` encode it with
`efeengine_render3d::fixtures::write_glb`, which is `#[doc(hidden)]` and panics on what it cannot express, and import the bytes again
with `add_glb`.

- [ ] `Assets3D::add_model(ModelAsset) -> Result<MeshHandle, AssetError>`, with the checks and limits of the importer
- [ ] Both examples use it; `docs/gamewiki/rust/render/render3d.md` describes it

## Screen and world positions

There is no public function to convert between the two. Every game with a mouse needs it and now has to invert the camera matrix
(`docs/gamewiki/rust/render/sprites.md` shows how). `crates/world-ui/src/draw.rs` has a private `to_screen`.

- [ ] Methods on `CameraView`: world to screen and screen to world for 2D; for 3D world to screen and a ray from a screen position
- [ ] Tests with zoom, a rotated camera and a resized window
- [ ] The wiki note uses them. Scripts (`engine.input`, `engine.world`) could offer the 2D form later
