// Public fullscreen effect ABI (efe::effect).

public import efe::view::Params;

public struct EffectIn {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@group(1) @binding(0) public var scene_color: texture_2d<f32>;
@group(1) @binding(1) public var scene_depth: texture_depth_2d;
@group(1) @binding(2) public var scene_sampler: sampler;
@group(1) @binding(3) public var<uniform> params: Params;
