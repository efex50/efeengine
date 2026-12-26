// Public 2D sprite fragment shader ABI (efe::sprite).
// `SpriteIn` matches the trusted vertex stage outputs; `params` is 256 bytes, zero-filled past
// declared slots. No `view` binding, textures, storage resources, or extra entry points.

public import efe::view::Params;

public struct SpriteIn {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) data0: vec4<f32>,
    @location(4) data1: vec4<f32>,
}

@group(1) @binding(0) public var<uniform> params: Params;
