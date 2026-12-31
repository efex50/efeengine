// Public 2D sprite fragment shader ABI (efe::sprite).
// `SpriteIn` matches the trusted vertex stage outputs; `params` is 256 bytes, zero-filled past
// declared slots. Group 2 holds up to 4 optional `(texture_2d<f32>, filtering sampler)` pairs;
// unused bindings are stripped when packed. No `view` binding, storage resources, or extra entry
// points.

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

@group(2) @binding(0) public var tex0: texture_2d<f32>;
@group(2) @binding(1) public var samp0: sampler;
@group(2) @binding(2) public var tex1: texture_2d<f32>;
@group(2) @binding(3) public var samp1: sampler;
@group(2) @binding(4) public var tex2: texture_2d<f32>;
@group(2) @binding(5) public var samp2: sampler;
@group(2) @binding(6) public var tex3: texture_2d<f32>;
@group(2) @binding(7) public var samp3: sampler;
