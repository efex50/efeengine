//! The sky, painted into a cube map at start: blue above a ridge of far hills, a sea of clouds
//! below (the table floats over it) and a glow around the sun. Nothing here depends on the run, so
//! captures are the same every time.

use efeengine_core::glam::{Quat, Vec2, Vec3, vec2, vec3};
use efeengine_core::render::Image;
use efeengine_render3d::Cubemap;

/// Texels along a face: the clouds are soft, more would not be seen.
const FACE: u32 = 256;
/// The sun stands to the camera's right, so that shadows fall across the table.
const SUN_YAW: f32 = 1.75;
const SUN_PITCH: f32 = 0.66;

/// Of the sun light's entity: a directional light shines along its -Z.
pub fn sun_rotation() -> Quat {
    Quat::from_rotation_y(SUN_YAW) * Quat::from_rotation_x(-SUN_PITCH)
}

/// Value noise in [0, 1].
fn noise(p: Vec3) -> f32 {
    let cell = p.floor();
    let f = p - cell;
    let f = f * f * (Vec3::splat(3.0) - 2.0 * f);
    let at = |dx: i32, dy: i32, dz: i32| {
        let (x, y, z) = (cell.x as i32 + dx, cell.y as i32 + dy, cell.z as i32 + dz);
        let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ (z as u32).wrapping_mul(0xcb1a_b31f);
        h = (h ^ (h >> 13)).wrapping_mul(0x5bd1_e995);
        ((h ^ (h >> 15)) >> 8) as f32 / 0x00ff_ffff as f32
    };
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let plane = |dz| lerp(lerp(at(0, 0, dz), at(1, 0, dz), f.x), lerp(at(0, 1, dz), at(1, 1, dz), f.x), f.y);
    lerp(plane(0), plane(1), f.z)
}

/// Four octaves of [`noise`], in [0, 1].
fn clouds(p: Vec3) -> f32 {
    (0..4).map(|i| noise(p * (1 << i) as f32) * 0.5_f32.powi(i)).sum::<f32>() / 1.875
}

fn smooth(from: f32, to: f32, v: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Linear colour seen looking along the unit vector `d`.
pub fn colour(d: Vec3) -> Vec3 {
    let haze = vec3(0.30, 0.40, 0.57);
    let mut c = if d.y >= 0.0 {
        let c = haze.lerp(vec3(0.06, 0.15, 0.42), d.y.sqrt());
        let wisp = smooth(0.52, 0.8, clouds(vec3(d.x, d.y * 3.0, d.z) * 3.0));
        c.lerp(vec3(0.75, 0.77, 0.82), wisp * smooth(0.04, 0.3, d.y) * 0.7)
    } else {
        // the cloud tops as a plane far below
        let on_plane: Vec2 = vec2(d.x, d.z) / (0.22 - d.y);
        let puff = smooth(0.38, 0.72, clouds(vec3(on_plane.x * 2.2, 0.5, on_plane.y * 2.2)));
        let below = vec3(0.025, 0.05, 0.11).lerp(vec3(0.15, 0.19, 0.28), puff);
        below.lerp(haze, (d.y * 9.0).exp())
    };
    let around = vec2(d.x, d.z).normalize_or_zero();
    let ridge = 0.015 + 0.11 * (clouds(vec3(around.x * 3.0, 7.0, around.y * 3.0)) - 0.25).max(0.0);
    let hill = smooth(ridge + 0.006, ridge - 0.006, d.y) * smooth(-0.05, 0.0, d.y);
    c = c.lerp(vec3(0.10, 0.16, 0.29), hill);
    let towards = d.dot(sun_rotation() * Vec3::Z).max(0.0);
    c + vec3(0.35, 0.24, 0.12) * towards.powi(24) + vec3(1.0, 0.85, 0.6) * towards.powi(900)
}

fn srgb(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let encoded = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (encoded * 255.0).round() as u8
}

/// Forward, right and up of each face as seen from inside, in the order of [`Cubemap`].
const FACES: [[[f32; 3]; 3]; 6] = [
    [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
    [[-1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]],
    [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
    [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]],
    [[0.0, 0.0, 1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    [[0.0, 0.0, -1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
];

pub fn cubemap() -> Cubemap {
    let faces = FACES.map(|face| {
        let [forward, right, up] = face.map(Vec3::from);
        let at = |i: u32| (i as f32 + 0.5) / FACE as f32 * 2.0 - 1.0;
        let rgba = (0..FACE * FACE)
            .flat_map(|i| {
                let c = colour((forward + right * at(i % FACE) - up * at(i / FACE)).normalize());
                [srgb(c.x), srgb(c.y), srgb(c.z), 255]
            })
            .collect();
        Image::new(FACE, FACE, rgba).expect("width * height * 4 bytes")
    });
    Cubemap::from_faces(faces).expect("six square faces of one size")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Neighbouring faces show the same sky along their shared edge: no face is turned or mirrored.
    #[test]
    fn the_faces_meet_without_seams() {
        let map = cubemap();
        let edge = |i: u32| (i as f32 + 0.5) / FACE as f32 * 2.0 - 1.0;
        // every texel on a border, by the direction of the cube point beside it
        let mut border: Vec<(Vec3, [u8; 4])> = Vec::new();
        for (face, image) in FACES.iter().zip(map.faces()) {
            let [forward, right, up] = face.map(Vec3::from);
            for i in (0..FACE).step_by(5) {
                for (x, y) in [(0, i), (FACE - 1, i), (i, 0), (i, FACE - 1)] {
                    let p = (y * FACE + x) as usize * 4;
                    let texel = image.rgba8()[p..p + 4].try_into().unwrap();
                    border.push((forward + right * edge(x) - up * edge(y), texel));
                }
            }
        }
        for &(at, texel) in &border {
            let (_, other) = border
                .iter()
                .filter(|(o, _)| o.distance(at) > 1e-4)
                .map(|&(o, t)| (o.distance(at), t))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap();
            let step = (0..3).map(|c| texel[c].abs_diff(other[c])).max().unwrap();
            assert!(step <= 24, "a seam at {at}: {texel:?} beside {other:?}");
        }
    }
}
