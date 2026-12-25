// The skinned vertex stage of the shadow pass.

@vertex
fn vs_caster_skinned(v: VertexIn, s: SkinIn) -> VertexOut {
    var moved = v;
    moved.position = vec4<f32>(v.position, 1.0) * joint_blend(s);
    return cast_vertex(moved);
}
