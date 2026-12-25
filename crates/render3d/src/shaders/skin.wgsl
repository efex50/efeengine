// The joint palette (group 3) of skinned meshes, appended to the forward and to the caster
// module. One joint is the first three rows of `joint global * inverse bind`, held as the
// columns of a mat3x4, so that a point transforms as `vec4(p, 1) * joint`.

@group(3) @binding(0) var<uniform> joints: array<mat3x4<f32>, 128>;

struct SkinIn {
    @location(11) joints: vec4<u32>,
    @location(12) weights: vec4<f32>,
}

fn joint_blend(s: SkinIn) -> mat3x4<f32> {
    return joints[s.joints.x] * s.weights.x + joints[s.joints.y] * s.weights.y + joints[s.joints.z] * s.weights.z
        + joints[s.joints.w] * s.weights.w;
}
