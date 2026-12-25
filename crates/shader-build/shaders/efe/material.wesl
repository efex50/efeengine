// Public material ABI (efe::material). Layouts match `render3d::contract::{MaterialGpu, Vertex, InstanceGpu}`.

public import efe::view::Params;

public struct Material {
    base_color: vec4<f32>,
    // metallic, roughness, normal scale, alpha cutoff
    factors: vec4<f32>,
    flags: vec4<u32>,
}

public struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) model0: vec4<f32>,
    @location(5) model1: vec4<f32>,
    @location(6) model2: vec4<f32>,
    @location(7) model3: vec4<f32>,
    // w: the sign of the model determinant
    @location(8) normal0: vec4<f32>,
    @location(9) normal1: vec4<f32>,
    @location(10) normal2: vec4<f32>,
}

public struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    // w: handedness of the bitangent in world space
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
}

@group(1) @binding(0) public var<uniform> material: Material;
@group(1) @binding(1) public var base_texture: texture_2d<f32>;
@group(1) @binding(2) public var base_sampler: sampler;
@group(1) @binding(3) public var mr_texture: texture_2d<f32>;
@group(1) @binding(4) public var mr_sampler: sampler;
@group(1) @binding(5) public var normal_texture: texture_2d<f32>;
@group(1) @binding(6) public var normal_sampler: sampler;
@group(2) @binding(0) public var<uniform> params: Params;
