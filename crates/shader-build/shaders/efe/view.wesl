// Public shared view ABI (efe::view). Layouts match `render3d::contract::{LightGpu, ViewGpu}`.

public struct Light {
    position_kind: vec4<f32>,
    direction_range: vec4<f32>,
    color_intensity: vec4<f32>,
}

public struct View {
    view_projection: mat4x4<f32>,
    view: mat4x4<f32>,
    eye_exposure: vec4<f32>,
    ambient: vec4<f32>,
    counts: vec4<u32>,
    lights: array<Light, 16>,
    // what metals reflect of the sky; w: 0 without one
    sky: vec4<f32>,
}

public struct Params {
    slots: array<vec4<f32>, 16>,
}

@group(0) @binding(0) public var<uniform> view: View;
