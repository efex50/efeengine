//! The coin and the spark. Both are unlit, their light painted on, so that they are bright from
//! every side and at every turn.

use std::f32::consts::{PI, TAU};

use efeengine_core::glam::{Vec3, vec3};
use efeengine_render3d::contract::{MaterialAsset, ModelAsset};

use super::mesh::Mesh;
use super::palette::Col;
use super::static_model;

const SIDES: u32 = 16;

/// A light from the upper left of a face, painted on.
fn shine(p: Vec3, n: Vec3) -> f32 {
    let towards = vec3(-0.5, 0.75, 0.45).normalize();
    // the two faces are lit alike
    let n = vec3(n.x, n.y, n.z.abs());
    let sweep = (p.y - p.x) / 0.6;
    0.90 + 0.22 * n.dot(towards) + 0.20 * sweep
}

/// A ring around Z between two (radius, depth) points.
fn band(m: &mut Mesh, a: (f32, f32), b: (f32, f32), colour: Col) {
    for i in 0..SIDES {
        let at = |i: u32, (r, z): (f32, f32)| {
            let (sin, cos) = (i as f32 / SIDES as f32 * TAU).sin_cos();
            vec3(sin * r, cos * r, z)
        };
        let from = m.len();
        // behind the surface: the coin's middle plane, nearer the axis than the band
        let inside = (at(i, a) + at(i + 1, b)) * 0.5;
        let inside = vec3(inside.x * 0.6, inside.y * 0.6, 0.0);
        m.quad([at(i, a), at(i + 1, a), at(i + 1, b), at(i, b)], inside, colour, 1.0);
        m.shade(from, colour, shine);
    }
}

fn coin_mesh() -> Mesh {
    let mut m = Mesh::default();
    for z in [-1.0, 1.0] {
        band(&mut m, (0.001, 0.028 * z), (0.215, 0.028 * z), Col::Gold);
        band(&mut m, (0.215, 0.028 * z), (0.235, 0.060 * z), Col::GoldDeep);
        band(&mut m, (0.235, 0.060 * z), (0.285, 0.060 * z), Col::GoldBright);
        band(&mut m, (0.285, 0.060 * z), (0.305, 0.036 * z), Col::GoldShine);
        // a raised star
        let point = |i: u32, depth: f32| {
            let r = if i.is_multiple_of(2) { 0.168 } else { 0.078 };
            let (sin, cos) = (i as f32 * PI / 5.0).sin_cos();
            vec3(sin * r, cos * r, depth * z)
        };
        let top = vec3(0.0, 0.0, 0.085 * z);
        for i in 0..10 {
            let (a, b) = (point(i, 0.028), point(i + 1, 0.028));
            let colour = if i.is_multiple_of(2) { Col::GoldShine } else { Col::GoldBright };
            let from = m.len();
            m.triangle([a, b, top], Vec3::ZERO, colour, 1.0);
            m.shade(from, colour, |p, n| shine(p, n) + 0.05);
        }
    }
    band(&mut m, (0.305, 0.036), (0.305, -0.036), Col::GoldDeep);
    m
}

fn glow() -> MaterialAsset {
    MaterialAsset { unlit: true, metallic: 0.0, ..MaterialAsset::default() }
}

pub fn coin() -> ModelAsset {
    static_model(coin_mesh(), glow())
}

pub fn spark() -> ModelAsset {
    let mut m = Mesh::default();
    let tips = [Vec3::X * 0.038, Vec3::Z * 0.038, Vec3::X * -0.038, Vec3::Z * -0.038];
    for (up, colour) in [(0.065, Col::SparkCore), (-0.065, Col::GoldShine)] {
        for i in 0..4 {
            let shade = if i == 0 || i == 2 { 1.05 } else { 0.95 };
            m.triangle([tips[i], tips[(i + 1) % 4], Vec3::Y * up], Vec3::ZERO, colour, shade);
        }
    }
    static_model(m, glow())
}
