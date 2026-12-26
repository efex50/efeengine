// Additive arcane spark fragment shader (sprite ABI v1, loop-free).
//
// Shared params:
//   slots[0].x = global intensity gain (default 1.0)
//
// Per-instance data0 (supplied by src/main.buke):
//   x = normalized age in [0, 1]
//   y = per-particle phase seed (radians)
//   z = burst flag (0.0 for trail spark, 1.0 for impact burst)
//   w = per-particle brightness multiplier
//
// Additive straight-alpha output: RGB is premultiplied by gain only; the pipeline
// applies SrcAlpha / One blending so overlapping sparks bloom naturally while each
// quad fades smoothly to zero at r = 1.

import efe::sprite::{SpriteIn, params};

@fragment
fn fs_main(i: SpriteIn) -> @location(0) vec4<f32> {
    let p = i.uv * 2.0 - vec2f(1.0);
    let r2 = dot(p, p);

    let age = clamp(i.data0.x, 0.0, 1.0);
    let one_minus_age = 1.0 - age;
    let fade = one_minus_age * one_minus_age;

    // Tight bright core inside a soft halo that hits exactly 0 at the quad edge.
    let core = 1.0 - smoothstep(0.0, 0.08, r2);
    let raw_halo = 1.0 - smoothstep(0.0, 1.0, r2);
    let halo = raw_halo * raw_halo * (0.65 + 0.35 * raw_halo);

    // Subtle shimmer keeps clustered sparks lively without strobing.
    let pulse = 0.88 + 0.12 * sin(i.data0.y + age * 12.0);
    let is_burst = clamp(i.data0.z, 0.0, 1.0);
    let core_hot = mix(0.42, 0.56, is_burst) * one_minus_age;

    let gain = params.slots[0].x * i.data0.w;
    let rgb = mix(i.color.rgb, vec3f(1.0), core * core_hot);
    let alpha = (0.42 * halo + 0.58 * core) * pulse * fade;
    return vec4f(rgb * gain, i.color.a * alpha);
}
