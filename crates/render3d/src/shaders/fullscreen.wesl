// Fullscreen triangle vertex shader for post-processing effects (top-left UV origin).

import efe::effect::EffectIn;

@vertex
fn vs_fullscreen(@builtin(vertex_index) i: u32) -> EffectIn {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var out: EffectIn;
    out.position = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}
