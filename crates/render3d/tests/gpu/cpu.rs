//! The design's lighting (section 6, Khronos PBR Neutral) on the CPU, in f64.

use efeengine_core::glam::{DVec3, Vec3};
use efeengine_render3d::contract::ViewGpu;

pub struct Surface {
    pub base: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub normal: Vec3,
    pub world: Vec3,
}

/// The displayed (sRGB-encoded) bytes of a lit surface point.
pub fn shade(view: &ViewGpu, s: &Surface) -> [u8; 3] {
    shade_in_shadow(view, s, None)
}

/// [`shade`] with the light in slot `shadowed` blocked entirely.
pub fn shade_in_shadow(view: &ViewGpu, s: &Surface, shadowed: Option<usize>) -> [u8; 3] {
    shade_masked(view, s, shadowed.map_or(0, |slot| 1u32 << slot))
}

/// [`shade`] with every light whose bit is set in `shadow_mask` blocked entirely.
pub fn shade_masked(view: &ViewGpu, s: &Surface, shadow_mask: u32) -> [u8; 3] {
    let v3 = |a: [f32; 4]| DVec3::new(f64::from(a[0]), f64::from(a[1]), f64::from(a[2]));
    let (n, world) = (s.normal.as_dvec3().normalize(), s.world.as_dvec3());
    let base = Vec3::from_array(s.base).as_dvec3();
    let (metallic, roughness) = (f64::from(s.metallic), f64::from(s.roughness).max(0.045));
    let v = (v3(view.eye_exposure) - world).normalize();
    let n_v = n.dot(v).max(1e-4);
    let a2 = roughness.powi(4);
    let f0 = DVec3::splat(0.04).lerp(base, metallic);
    let diffuse = base * (1.0 - metallic);
    let surroundings = if view.sky[3] > 0.5 { v3(view.sky) } else { v3(view.ambient) };
    let mut color = v3(view.ambient) * diffuse + surroundings * f0 * metallic;
    for (slot, light) in view.lights[..view.counts[0] as usize].iter().enumerate() {
        let mut radiance = v3(light.color_intensity) * f64::from(light.color_intensity[3]);
        if (shadow_mask & (1u32 << slot)) != 0 {
            continue;
        }
        let l = if light.position_kind[3] > 0.5 {
            let delta = v3(light.position_kind) - world;
            let d2 = delta.length_squared().max(1e-4);
            let x = d2.sqrt() / f64::from(light.direction_range[3]);
            radiance *= (1.0 - x.powi(4)).max(0.0).powi(2) / d2;
            delta.normalize()
        } else {
            -v3(light.direction_range).normalize()
        };
        let n_l = n.dot(l);
        if n_l <= 0.0 {
            continue;
        }
        let h = (v + l).normalize();
        let (n_h, v_h) = (n.dot(h).clamp(0.0, 1.0), v.dot(h).clamp(0.0, 1.0));
        let d = a2 / (std::f64::consts::PI * (n_h * n_h * (a2 - 1.0) + 1.0).powi(2));
        let smith = n_l * (n_v * n_v * (1.0 - a2) + a2).sqrt() + n_v * (n_l * n_l * (1.0 - a2) + a2).sqrt();
        let fresnel = f0 + (DVec3::ONE - f0) * (1.0 - v_h).powi(5);
        let specular = fresnel * (d * 0.5 / smith);
        color += ((DVec3::ONE - fresnel) * diffuse / std::f64::consts::PI + specular) * radiance * n_l;
    }
    encode(neutral(color * f64::from(view.eye_exposure[3])))
}

fn neutral(input: DVec3) -> DVec3 {
    let (start, desaturation) = (0.76, 0.15);
    let x = input.min_element();
    let mut color = input - if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
    let peak = color.max_element();
    if peak < start {
        return color;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    color *= new_peak / peak;
    color.lerp(DVec3::splat(new_peak), 1.0 - 1.0 / (desaturation * (peak - new_peak) + 1.0))
}

/// Linear to the bytes an sRGB target stores.
pub fn encode(linear: DVec3) -> [u8; 3] {
    linear.to_array().map(|c| {
        let c = c.clamp(0.0, 1.0);
        let e = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        (e * 255.0).round() as u8
    })
}

/// The differences between rendered and computed pixels.
#[derive(Default)]
pub struct Difference {
    pub samples: u32,
    pub max: u8,
    total: u64,
}

impl Difference {
    pub fn add(&mut self, got: [u8; 3], want: [u8; 3]) {
        for (g, w) in got.iter().zip(want) {
            let d = g.abs_diff(w);
            self.max = self.max.max(d);
            self.total += u64::from(d);
        }
        self.samples += 1;
    }

    /// Print it and hold it to the design's lit thresholds (8 levels, mean 2).
    #[track_caller]
    pub fn check(&self, name: &str) {
        let mean = self.total as f64 / f64::from(3 * self.samples.max(1));
        println!("measured {name}: {} samples, max {} levels, mean {mean:.3}", self.samples, self.max);
        assert!(self.samples > 0 && self.max <= 8 && mean <= 2.0, "{name} differs from the CPU reference");
    }
}
