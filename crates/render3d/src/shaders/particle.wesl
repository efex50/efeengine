// GPU-instanced camera-facing billboard particles.
// Group 0: View (binding 0). Group 1: Material + base_texture/base_sampler (bindings 0..=2).

import efe::view::view;
import efe::material::{base_sampler, base_texture, material};

const FLAG_MASK: u32 = 2u;

struct ParticleIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) pos_size: vec4<f32>,
    @location(3) color: vec4<f32>,
    @location(4) rot_mode: vec4<f32>,
}

struct ParticleOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
}

@vertex
fn vs_particle(v: ParticleIn) -> ParticleOut {
    let cam_right = vec3<f32>(view.view[0].x, view.view[1].x, view.view[2].x);
    let cam_up = vec3<f32>(view.view[0].y, view.view[1].y, view.view[2].y);
    let cam_back = vec3<f32>(view.view[0].z, view.view[1].z, view.view[2].z);

    var right = cam_right;
    var up = cam_up;
    if (v.rot_mode.y >= 0.5) {
        up = vec3<f32>(0.0, 1.0, 0.0);
        let to_eye = vec3<f32>(view.eye_exposure.x - v.pos_size.x, 0.0, view.eye_exposure.z - v.pos_size.z);
        let back_xz = vec3<f32>(cam_back.x, 0.0, cam_back.z);
        var back = vec3<f32>(0.0, 0.0, 1.0);
        if (dot(to_eye, to_eye) > 1e-12) {
            back = normalize(to_eye);
        } else if (dot(back_xz, back_xz) > 1e-12) {
            back = normalize(back_xz);
        }
        right = cross(up, back);
    }

    let c = cos(v.rot_mode.x);
    let s = sin(v.rot_mode.x);
    let rx = right * c + up * s;
    let ry = -right * s + up * c;
    let world = v.pos_size.xyz + (rx * v.pos.x + ry * v.pos.y) * v.pos_size.w;

    var out: ParticleOut;
    out.position = view.view_projection * vec4<f32>(world, 1.0);
    out.uv = v.uv;
    out.color = v.color;
    return out;
}

fn sample_particle(in: ParticleOut) -> vec4<f32> {
    let base = textureSample(base_texture, base_sampler, in.uv) * material.base_color * in.color;
    if ((material.flags.x & FLAG_MASK) != 0u && base.a < material.factors.w) {
        discard;
    }
    return base;
}

@fragment
fn fs_particle(in: ParticleOut) -> @location(0) vec4<f32> {
    return sample_particle(in);
}

@fragment
fn fs_particle_opaque(in: ParticleOut) -> @location(0) vec4<f32> {
    return vec4<f32>(sample_particle(in).rgb, 1.0);
}
