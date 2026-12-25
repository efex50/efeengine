// The skinned vertex stage of the forward pass: move the vertex with its joints into model space,
// then treat it like any other.

@vertex
fn vs_skinned(v: VertexIn, s: SkinIn) -> VertexOut {
    let m = joint_blend(s);
    // the columns of the linear part
    let x = vec3<f32>(m[0].x, m[1].x, m[2].x);
    let y = vec3<f32>(m[0].y, m[1].y, m[2].y);
    let z = vec3<f32>(m[0].z, m[1].z, m[2].z);
    // cofactors over the determinant's sign: the inverse transpose but for a positive factor,
    // right under any scale
    let cofactors = mat3x3<f32>(cross(y, z), cross(z, x), cross(x, y));
    let side = select(1.0, -1.0, dot(x, cofactors[0]) < 0.0);
    var moved = v;
    moved.position = vec4<f32>(v.position, 1.0) * m;
    moved.normal = safe_normalize(cofactors * v.normal * side, v.normal);
    moved.tangent = vec4<f32>(mat3x3<f32>(x, y, z) * v.tangent.xyz, v.tangent.w * side);
    return transform(moved);
}
