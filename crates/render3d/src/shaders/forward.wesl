// Forward pass root: vertex stage, material inputs, and conditionally enabled PBR, shadow
// receiving, and skinning entry points. Layouts: `contract.rs`, design section 5.
// Output is linear; the target is an sRGB view.

import efe::view::view;
import efe::material::{base_sampler, base_texture, material, VertexIn, VertexOut};
@if(pbr)
import efe::material::{mr_sampler, mr_texture, normal_sampler, normal_texture};
@if(pbr)
import package::lighting::{DIELECTRIC_F0, MIN_ROUGHNESS, NO_LIGHT, lighting, pbr_neutral, safe_normalize};
@if(!pbr && skinning)
import package::lighting::safe_normalize;
@if(pbr)
import package::ibl::{env, ibl_lighting};
@if(shadows)
import package::receive::{light_visibility, point_light_visibility, shadow};
@if(skinning)
import package::skin::{SkinIn, joint_blend};

// `MaterialGpu::FLAG_*` (unlit and double-sided are decided by the pipeline)
const FLAG_MASK: u32 = 2u;
@if(pbr)
const FLAG_NORMAL_TEXTURE: u32 = 16u;
const FLAG_BLEND: u32 = 64u;

@vertex
fn vs_main(v: VertexIn) -> VertexOut {
    return transform(v);
}

fn transform(v: VertexIn) -> VertexOut {
    let model = mat4x4<f32>(v.model0, v.model1, v.model2, v.model3);
    let world = model * vec4<f32>(v.position, 1.0);
    var out: VertexOut;
    out.position = view.view_projection * world;
    out.world = world.xyz;
    out.normal = mat3x3<f32>(v.normal0.xyz, v.normal1.xyz, v.normal2.xyz) * v.normal;
    let tangent = mat3x3<f32>(v.model0.xyz, v.model1.xyz, v.model2.xyz) * v.tangent.xyz;
    out.tangent = vec4<f32>(tangent, v.tangent.w * v.normal0.w);
    out.uv = v.uv;
    return out;
}

// Alpha-tested materials discard here; entry points sample before this, so implicit derivatives
// stay in uniform control flow.
fn masked_out(alpha: f32) -> bool {
    return (material.flags.x & FLAG_MASK) != 0u && alpha < material.factors.w;
}

@fragment
fn fs_unlit(in: VertexOut) -> @location(0) vec4<f32> {
    let base = textureSample(base_texture, base_sampler, in.uv) * material.base_color;
    if (masked_out(base.a)) {
        discard;
    }
    return vec4<f32>(base.rgb, select(1.0, base.a, (material.flags.x & FLAG_BLEND) != 0u));
}

// The shading normal in world space. `front` is false for the back of a double-sided surface,
// where the whole tangent basis is reversed.
@if(pbr)
fn surface_normal(in: VertexOut, sampled: vec3<f32>, front: bool) -> vec3<f32> {
    let n = safe_normalize(in.normal, vec3<f32>(0.0, 0.0, 1.0));
    var result = n;
    if ((material.flags.x & FLAG_NORMAL_TEXTURE) != 0u) {
        let t = in.tangent.xyz - n * dot(n, in.tangent.xyz);
        if (dot(t, t) > 1e-12) {
            let tangent = normalize(t);
            let bitangent = cross(n, tangent) * in.tangent.w;
            var m = sampled * 2.0 - 1.0;
            m = vec3<f32>(m.xy * material.factors.z, m.z);
            result = safe_normalize(tangent * m.x + bitangent * m.y + n * m.z, n);
        }
    }
    return select(-result, result, front);
}

@if(pbr)
struct Surface {
    base: vec3<f32>,
    alpha: f32,
    metallic: f32,
    roughness: f32,
    normal: vec3<f32>,
}

// Samples the material; masked texels are discarded.
@if(pbr)
fn sample_surface(in: VertexOut, front: bool) -> Surface {
    let base = textureSample(base_texture, base_sampler, in.uv) * material.base_color;
    let mr = textureSample(mr_texture, mr_sampler, in.uv);
    let sampled_normal = textureSample(normal_texture, normal_sampler, in.uv).xyz;
    if (masked_out(base.a)) {
        discard;
    }
    let metallic = clamp(material.factors.x * mr.b, 0.0, 1.0);
    let roughness = clamp(material.factors.y * mr.g, MIN_ROUGHNESS, 1.0);
    return Surface(base.rgb, base.a, metallic, roughness, surface_normal(in, sampled_normal, front));
}

@if(pbr)
fn surface_ibl(s: Surface, world: vec3<f32>) -> vec3<f32> {
    if (env.params.x <= 0.5) {
        return vec3<f32>(0.0);
    }
    let v = safe_normalize(view.eye_exposure.xyz - world, s.normal);
    let n_v = max(dot(s.normal, v), 1e-4);
    let f0 = mix(vec3<f32>(DIELECTRIC_F0), s.base, s.metallic);
    return ibl_lighting(s.base, s.metallic, s.roughness, s.normal, v, n_v, f0);
}

@if(pbr)
fn shaded(
    s: Surface,
    world: vec3<f32>,
    shadowed: u32,
    visibility: f32,
    point_slots: vec4<u32>,
    point_vis: vec4<f32>,
    use_ibl: bool,
    ibl: vec3<f32>,
) -> vec4<f32> {
    let lit = lighting(s.base, s.metallic, s.roughness, s.normal, world, shadowed, visibility, point_slots, point_vis, use_ibl, ibl);
    return vec4<f32>(pbr_neutral(lit * view.eye_exposure.w), select(1.0, s.alpha, (material.flags.x & FLAG_BLEND) != 0u));
}

@if(pbr)
@fragment
fn fs_pbr(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return shaded(sample_surface(in, front), in.world, NO_LIGHT, 1.0, vec4<u32>(NO_LIGHT), vec4<f32>(1.0), false, vec3<f32>(0.0));
}

@if(pbr && !shadows)
@fragment
fn fs_pbr_env(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let surface = sample_surface(in, front);
    let ibl = surface_ibl(surface, in.world);
    return shaded(surface, in.world, NO_LIGHT, 1.0, vec4<u32>(NO_LIGHT), vec4<f32>(1.0), env.params.x > 0.5, ibl);
}

@if(shadows)
@fragment
fn fs_pbr_shadowed(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let surface = sample_surface(in, front);
    let face = safe_normalize(in.normal, vec3<f32>(0.0, 0.0, 1.0));
    let n = select(-face, face, front);
    let visibility = light_visibility(in.world, n);
    var point_slots = vec4<u32>(NO_LIGHT);
    var point_vis = vec4<f32>(1.0);
    let p_count = min(shadow.counts.z, 4u);
    for (var p = 0u; p < p_count; p += 1u) {
        let slot = shadow.points[p].info.x;
        let vis = point_light_visibility(p, in.world, n);
        if (p == 0u) {
            point_slots.x = slot;
            point_vis.x = vis;
        } else if (p == 1u) {
            point_slots.y = slot;
            point_vis.y = vis;
        } else if (p == 2u) {
            point_slots.z = slot;
            point_vis.z = vis;
        } else {
            point_slots.w = slot;
            point_vis.w = vis;
        }
    }
    let ibl = surface_ibl(surface, in.world);
    return shaded(surface, in.world, shadow.counts.x, visibility, point_slots, point_vis, env.params.x > 0.5, ibl);
}

@if(skinning)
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
