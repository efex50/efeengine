// quad.wgsl: world-space textured quads (particles, text, custom quad batches).
//
// group(0): the camera (world -> clip), shared with sprite.wgsl.
// group(1): one texture + sampler, switched between batches.
// Vertex buffer 0 (per INSTANCE, see `Quad2D` in quads.rs): the quad.
// There is no per-vertex buffer: the six corners of the quad come from `vertex_index`.

struct Camera {
    view_projection : mat4x4<f32>,
}
@group(0) @binding(0) var<uniform> camera : Camera;
@group(1) @binding(0) var quad_texture : texture_2d<f32>;
@group(1) @binding(1) var quad_sampler : sampler;

struct Instance {
    @location(0) center : vec2<f32>,
    @location(1) axis_x : vec2<f32>,   // full width vector (rotation and size included)
    @location(2) axis_y : vec2<f32>,   // full height vector, pointing up
    @location(3) uv_min : vec2<f32>,   // top-left corner (-axis_x/2 + axis_y/2)
    @location(4) uv_max : vec2<f32>,   // bottom-right corner (+axis_x/2 - axis_y/2)
    @location(5) color  : vec4<f32>,   // linear, straight alpha
}

struct VsOut {
    @builtin(position) position : vec4<f32>,
    @location(0) uv    : vec2<f32>,
    @location(1) color : vec4<f32>,
}

// Two triangles covering the unit square; (0,0) is the top-left corner, y grows downwards
// like image rows do.
var<private> CORNERS : array<vec2<f32>, 6> = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
    vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
);

@vertex
fn vs_main(@builtin(vertex_index) vertex : u32, inst : Instance) -> VsOut {
    let corner = CORNERS[vertex];
    // (-axis_x/2 + axis_y/2) maps to corner (0, 0) = uv_min; (+axis_x/2 - axis_y/2) to (1, 1) = uv_max.
    let world = inst.center + (corner.x - 0.5) * inst.axis_x + (0.5 - corner.y) * inst.axis_y;

    var out : VsOut;
    out.position = camera.view_projection * vec4<f32>(world, 0.0, 1.0);
    out.uv = mix(inst.uv_min, inst.uv_max, corner);
    out.color = inst.color;
    return out;
}

@fragment
fn fs_main(in : VsOut) -> @location(0) vec4<f32> {
    return textureSample(quad_texture, quad_sampler, in.uv) * in.color;
}
