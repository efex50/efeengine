//! The land: a flat field with a path cross, rolling meadow around it so that no camera of the
//! game sees an edge. One texture over all of it, with most of its texels on the field.

use efeengine_core::glam::{Vec2, Vec3, vec2, vec3};
use efeengine_core::render::Image;
use efeengine_render3d::contract::{MaterialAsset, ModelAsset, ModelNode, ModelPart, Sampler, TextureRef, Wrap};

use super::mesh::{Mesh, hash};
use crate::level::{HALF, Kind, OBSTACLES};

/// The level part reaches this far; hills start here.
const FLAT: Vec2 = Vec2::new(HALF.x + 1.2, HALF.y + 1.2);
/// The land ends here.
pub const EDGE: Vec2 = Vec2::new(48.0, 36.0);
/// Share of the texture that is the flat part.
const FINE: f32 = 0.78;
const WIDTH: u32 = 512;
const HEIGHT: u32 = 384;
pub const PATH_HALF: f32 = 0.82;

fn smooth(from: f32, to: f32, v: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Value noise in 0..1.
pub fn noise(p: Vec2, seed: i32) -> f32 {
    let cell = p.floor();
    let f = p - cell;
    let f = f * f * (Vec2::splat(3.0) - 2.0 * f);
    let at = |dx: i32, dy: i32| hash(cell.x as i32 + dx, cell.y as i32 + dy, seed);
    let row = |dy| at(0, dy) + (at(1, dy) - at(0, dy)) * f.x;
    row(0) + (row(1) - row(0)) * f.y
}

/// How far (x, z) is outside the flat part.
fn outside(p: Vec2) -> f32 {
    (p.abs() - FLAT).max(Vec2::ZERO).length()
}

/// The land's height at (x, z).
pub fn height(p: Vec2) -> f32 {
    let rise = smooth(0.3, 7.0, outside(p));
    rise * (0.15 + 3.0 * noise(p / 8.0, 11) * noise(p / 13.0, 12) + 0.5 * noise(p / 4.0, 13))
}

/// Texture coordinate of a world coordinate on one axis, and back.
fn to_uv(x: f32, flat: f32, edge: f32) -> f32 {
    let a = x.abs();
    let t = if a <= flat { a / flat * FINE } else { FINE + (a - flat) / (edge - flat) * (1.0 - FINE) };
    0.5 + 0.5 * t * x.signum()
}

fn from_uv(u: f32, flat: f32, edge: f32) -> f32 {
    let t = u * 2.0 - 1.0;
    let a = t.abs();
    let x = if a <= FINE { a / FINE * flat } else { flat + (a - FINE) / (1.0 - FINE) * (edge - flat) };
    x * t.signum()
}

/// sRGB, 0..255.
fn colour(p: Vec2) -> Vec3 {
    let patch = noise(p / 4.5, 1) * 0.65 + noise(p / 1.7, 2) * 0.35;
    let mut c = vec3(104.0, 163.0, 56.0).lerp(vec3(143.0, 192.0, 66.0), smooth(0.28, 0.72, patch));
    c = c.lerp(vec3(166.0, 190.0, 72.0), smooth(0.62, 0.88, noise(p / 3.1, 3)) * 0.6);
    // soft speckle, no smaller than a few texels
    c *= 0.965 + 0.07 * noise(p * 3.2, 4);

    let out = outside(p);
    c = c.lerp(c * vec3(0.80, 0.88, 0.95), smooth(0.0, 3.0, out));
    c = c.lerp(vec3(128.0, 172.0, 70.0), smooth(1.2, 3.0, height(p)) * 0.5);

    // the path cross, its edges ragged
    let ragged = (noise(p * 1.9, 5) - 0.5) * 0.5 + (noise(p * 5.0, 6) - 0.5) * 0.16;
    let along_x = if p.x.abs() < HALF.x { p.y.abs() } else { p.y.abs() + (p.x.abs() - HALF.x) };
    let along_z = if p.y.abs() < HALF.y { p.x.abs() } else { p.x.abs() + (p.y.abs() - HALF.y) };
    let from_path = along_x.min(along_z) + ragged;
    let dirt = vec3(196.0, 164.0, 106.0).lerp(vec3(214.0, 185.0, 128.0), noise(p * 1.3, 7));
    c = c.lerp(c * 0.86, smooth(PATH_HALF + 0.35, PATH_HALF + 0.05, from_path));
    c = c.lerp(dirt * (0.97 + 0.06 * noise(p * 4.0, 8)), smooth(PATH_HALF + 0.1, PATH_HALF - 0.12, from_path));

    // grounding: darker where things stand
    for obstacle in OBSTACLES {
        let reach = if obstacle.kind == Kind::Tree { 1.0 } else { obstacle.radius * 1.55 };
        let shade = smooth(reach, obstacle.radius * 0.6, p.distance(obstacle.at));
        c = c.lerp(c * vec3(0.62, 0.66, 0.72), shade);
    }
    // and along the fence
    let fence = (p.abs() - (HALF + Vec2::splat(0.45))).max_element();
    c.lerp(c * 0.84, smooth(0.45, 0.0, fence.abs()))
}

fn texture() -> Image {
    let mut rgba = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for j in 0..HEIGHT {
        let z = from_uv((j as f32 + 0.5) / HEIGHT as f32, FLAT.y, EDGE.y);
        for i in 0..WIDTH {
            let x = from_uv((i as f32 + 0.5) / WIDTH as f32, FLAT.x, EDGE.x);
            let c = colour(vec2(x, z)).clamp(Vec3::ZERO, Vec3::splat(255.0));
            rgba.extend([c.x as u8, c.y as u8, c.z as u8, 255]);
        }
    }
    Image::new(WIDTH, HEIGHT, rgba).expect("width * height * 4 bytes")
}

/// Grid lines on one axis: cells of about `cell` out to the edge, with lines at `±flat`.
fn lines(flat: f32, edge: f32, cell: f32) -> Vec<f32> {
    let split = |from: f32, to: f32| {
        let n = ((to - from) / cell).ceil().max(1.0) as u32;
        (0..n).map(move |i| from + (to - from) * i as f32 / n as f32)
    };
    split(-edge, -flat).chain(split(-flat, flat)).chain(split(flat, edge)).chain([edge]).collect()
}

pub fn model() -> ModelAsset {
    let (xs, zs) = (lines(FLAT.x, EDGE.x, 2.4), lines(FLAT.y, EDGE.y, 2.4));
    let mut mesh = Mesh::default();
    for &z in &zs {
        for &x in &xs {
            let p = vec2(x, z);
            let e = 0.4;
            let slope_x = height(p + vec2(e, 0.0)) - height(p - vec2(e, 0.0));
            let slope_z = height(p + vec2(0.0, e)) - height(p - vec2(0.0, e));
            let normal = vec3(-slope_x, 2.0 * e, -slope_z).normalize();
            let uv = [to_uv(x, FLAT.x, EDGE.x), to_uv(z, FLAT.y, EDGE.y)];
            mesh.raw_vertex(vec3(x, height(p), z), normal, uv);
        }
    }
    let cols = xs.len() as u32;
    for row in 0..zs.len() as u32 - 1 {
        for col in 0..cols - 1 {
            let i = row * cols + col;
            mesh.raw_triangle(i, i + cols, i + cols + 1);
            mesh.raw_triangle(i, i + cols + 1, i + 1);
        }
    }
    let clamp = Sampler { wrap_u: Wrap::Clamp, wrap_v: Wrap::Clamp, ..Sampler::default() };
    let material = MaterialAsset {
        metallic: 0.0,
        roughness: 1.0,
        base_image: Some(TextureRef { image: 0, sampler: clamp }),
        ..MaterialAsset::default()
    };
    ModelAsset {
        geometries: vec![mesh.geometry()],
        nodes: vec![ModelNode { parent: None, local: efeengine_core::glam::Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![material],
        images: vec![std::sync::Arc::new(texture())],
        ..ModelAsset::default()
    }
}
