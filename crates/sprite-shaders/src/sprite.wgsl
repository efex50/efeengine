// Trusted 2D sprite shader vertex stage (ABI v1).
// group(0) binding(0): camera view-projection matrix (world -> clip, column-major).
// Vertex buffer 0 (per-instance, stride 72 bytes): quad geometry and free per-instance data.
// UV origin is top-left (0, 0), increasing downward; world Y increases upward; rotation is CCW.

struct Camera {
    view_projection: mat4x4<f32>,
}
@group(0) @binding(0) var<uniform> camera: Camera;

struct Instance {
    @location(0) rect: vec4<f32>,
    @location(1) rotation: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) data0: vec4<f32>,
    @location(4) data1: vec4<f32>,
}

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) data0: vec4<f32>,
    @location(4) data1: vec4<f32>,
}

var<private> corners: array<vec2<f32>, 6> = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
    vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
);

@vertex
fn vs_main(@builtin(vertex_index) i: u32, q: Instance) -> Out {
    let uv = corners[i];
    let p = vec2<f32>(uv.x - 0.5, 0.5 - uv.y) * q.rect.zw;
    let c = q.rotation.x;
    let s = q.rotation.y;
    let world = q.rect.xy + vec2<f32>(c * p.x - s * p.y, s * p.x + c * p.y);
    var o: Out;
    o.position = camera.view_projection * vec4<f32>(world, 0.0, 1.0);
    o.uv = uv;
    o.world = world;
    o.color = q.color;
    o.data0 = q.data0;
    o.data1 = q.data1;
    return o;
}
