//! The flat and small things that cast no shadow: flagstones, flowers and grass tufts.

use std::f32::consts::TAU;

use efeengine_core::glam::{Vec2, Vec3, vec2, vec3};

use super::ground::{self, PATH_HALF};
use super::mesh::{Mesh, hash};
use super::palette::Col;
use crate::level::{HALF, OBSTACLES};

fn free(p: Vec2, margin: f32) -> bool {
    OBSTACLES.iter().all(|o| p.distance(o.at) > o.radius + margin)
}

fn flagstone(m: &mut Mesh, p: Vec2, radius: f32, seed: i32) {
    const CORNERS: i32 = 6;
    let top = 0.035 + 0.008 * hash(seed, 0, 1);
    let shade = 0.9 + 0.2 * hash(seed, 0, 2);
    let corner = |i: i32, r: f32, y: f32| {
        let i = i.rem_euclid(CORNERS);
        let angle = (i as f32 + 0.5 * hash(seed, i, 3)) / CORNERS as f32 * TAU;
        let r = r * (0.85 + 0.25 * hash(seed, i, 4));
        vec3(p.x + angle.sin() * r, y, p.y + angle.cos() * r)
    };
    let inside = vec3(p.x, -0.3, p.y);
    for i in 0..CORNERS {
        let (a, b) = (corner(i, radius * 0.86, top), corner(i + 1, radius * 0.86, top));
        let (low_a, low_b) = (corner(i, radius, 0.0), corner(i + 1, radius, 0.0));
        m.triangle([vec3(p.x, top, p.y), a, b], inside, Col::Stone, shade);
        m.quad([low_a, low_b, b, a], inside, Col::Stone, shade * 0.86);
    }
}

fn path(m: &mut Mesh) {
    const STEP: f32 = 0.66;
    for (along, across, half) in [(Vec2::X, Vec2::Y, HALF.x + 0.9), (Vec2::Y, Vec2::X, HALF.y + 0.9)] {
        let rows = (half / STEP) as i32;
        for row in -rows..=rows {
            for lane in [-1, 1] {
                let seed = row * 7 + lane + if along == Vec2::X { 1000 } else { 5000 };
                let r = |salt| hash(seed, row, salt) - 0.5;
                let shift = if lane > 0 { 0.5 } else { 0.0 };
                let t = (row as f32 + shift * 0.6) * STEP + r(1) * 0.14;
                let p = along * t + across * (lane as f32 * PATH_HALF * 0.4 + r(2) * 0.14);
                // the crossing belongs to the arm along x
                if (along == Vec2::Y && t.abs() < PATH_HALF) || !free(p, 0.3) {
                    continue;
                }
                flagstone(m, p, 0.29 + r(3) * 0.1, seed);
            }
        }
    }
}

fn flower(m: &mut Mesh, p: Vec3, size: f32, turn: f32, colour: Col) {
    let at = |i: i32, r: f32, y: f32| {
        let angle = turn + i as f32 / 10.0 * TAU;
        p + vec3(angle.sin() * r, y, angle.cos() * r)
    };
    let below = p - Vec3::Y;
    for petal in 0..5 {
        let i = petal * 2;
        m.triangle([p + Vec3::Y * 0.06, at(i - 1, size, 0.075), at(i + 1, size, 0.075)], below, colour, 1.05);
    }
    for i in 0..3 {
        let c = |k: i32| at(k * 10 / 3, size * 0.4, 0.08);
        m.triangle([p + Vec3::Y * 0.11, c(i), c(i + 1)], below, Col::Yellow, 1.0);
    }
}

fn tuft(m: &mut Mesh, p: Vec3, size: f32, seed: i32) {
    for blade in 0..3 {
        let r = |salt| hash(seed, blade, salt);
        let angle = blade as f32 / 3.0 * TAU + r(1);
        let out = vec3(angle.sin(), 0.0, angle.cos());
        let side = vec3(out.z, 0.0, -out.x) * 0.045;
        let tip = p + out * size * 0.55 + Vec3::Y * size * (0.7 + 0.4 * r(2));
        let base = p + out * 0.04;
        let back = base - out * 0.05;
        let inside = base + Vec3::Y * 0.02;
        let shade = 0.92 + 0.2 * r(3);
        m.triangle([base - side, base + side, tip], back, Col::Grass, shade);
        m.triangle([base + side, back, tip], inside, Col::Grass, shade * 0.9);
    }
}

fn plants(m: &mut Mesh) {
    let spot = |i: i32, salt: i32, half: Vec2| vec2(hash(i, salt, 1) - 0.5, hash(i, salt, 2) - 0.5) * 2.0 * half;
    let open = |p: Vec2| p.x.abs().min(p.y.abs()) > PATH_HALF + 0.3 && free(p, 0.15);
    let lift = |p: Vec2| vec3(p.x, ground::height(p), p.y);
    // flowers in little bunches
    for bunch in 0..80 {
        let centre = spot(bunch, 20, HALF + Vec2::splat(7.0));
        let colour = [Col::Petal, Col::Pink, Col::Petal, Col::Violet][bunch as usize % 4];
        for i in 0..4 {
            let p = centre + spot(bunch * 8 + i, 30, Vec2::splat(0.55));
            if open(p) {
                flower(m, lift(p), 0.075 + 0.035 * hash(bunch, i, 4), hash(bunch, i, 5) * TAU, colour);
            }
        }
    }
    for i in 0..400 {
        let p = spot(i, 40, HALF + Vec2::splat(6.0));
        if open(p) {
            tuft(m, lift(p), 0.12 + 0.06 * hash(i, 0, 41), i);
        }
    }
}

pub fn mesh() -> Mesh {
    let mut m = Mesh::default();
    path(&mut m);
    plants(&mut m);
    m
}
