//! What casts shadows and never moves: the obstacles, the fence and the trees around.

use std::f32::consts::{FRAC_PI_4, TAU};

use efeengine_core::glam::{Mat4, Quat, Vec2, Vec3, vec2, vec3};

use super::ground::{self, PATH_HALF};
use super::mesh::{Mesh, hash};
use super::palette::Col;
use crate::level::{HALF, Kind, OBSTACLES, Obstacle};

/// Half a crate's side, per unit of its radius: the corners just stay inside the circle.
const CRATE_SIDE: f32 = 0.72;

fn crate_box(m: &mut Mesh, at: Vec2, radius: f32, yaw: f32) {
    let h = radius * CRATE_SIDE;
    let place = Mat4::from_rotation_translation(Quat::from_rotation_y(yaw), vec3(at.x, h, at.y));
    let beam = 0.055;
    m.block(place, Vec3::splat(h - 0.028), 0.01, Col::Wood, 1.0);
    for axis in 0..3 {
        let (j, k) = ((axis + 1) % 3, (axis + 2) % 3);
        for (sj, sk) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let mut offset = Vec3::ZERO;
            (offset[j], offset[k]) = (sj * (h - beam), sk * (h - beam));
            let mut half = Vec3::splat(beam);
            half[axis] = h;
            m.block(place * Mat4::from_translation(offset), half, 0.016, Col::WoodDark, 1.0);
        }
    }
    // a brace across each side, planks on the lid
    for side in 0..4 {
        let turn = Quat::from_rotation_y(side as f32 * 2.0 * FRAC_PI_4);
        let brace = place * Mat4::from_quat(turn) * Mat4::from_translation(vec3(0.0, 0.0, h - 0.035));
        let lean = if side % 2 == 0 { FRAC_PI_4 } else { -FRAC_PI_4 };
        m.block(brace * Mat4::from_rotation_z(lean), vec3((h - beam) * 1.3, 0.042, 0.02), 0.008, Col::WoodDark, 1.12);
    }
    for i in -1..=1 {
        let plank = place * Mat4::from_translation(vec3(i as f32 * h * 0.52, h - 0.02, 0.0));
        let shade = 1.08 + 0.08 * i as f32;
        m.block(plank, vec3(h * 0.23, 0.012, h - 2.0 * beam), 0.008, Col::Wood, shade);
    }
}

fn rock(m: &mut Mesh, at: Vec2, radius: f32, seed: i32) {
    let centre = vec3(at.x, radius * 0.22, at.y);
    let radii = vec3(radius * 0.99, radius * 0.82, radius * 0.99);
    m.lump(centre, radii, 1, 0.2, seed, Col::Rock);
    // a shoulder and a tuft of moss
    let angle = hash(seed, 1, 2) * TAU;
    let off = vec3(angle.sin(), 0.0, angle.cos()) * radius * 0.45;
    m.lump(vec3(at.x, radius * 0.18, at.y) + off, Vec3::splat(radius * 0.52), 1, 0.22, seed + 40, Col::Rock);
    let top = centre + vec3(-off.x * 0.3, radii.y * 0.68, -off.z * 0.3);
    m.lump(top, vec3(radius * 0.5, radius * 0.17, radius * 0.46), 1, 0.3, seed + 80, Col::Moss);
}

/// A round-crowned tree: `scale` 1 is about 2.35 high.
/// `fine`: how often the side crowns are split, more for the trees that are played around.
fn oak(m: &mut Mesh, base: Vec3, scale: f32, seed: i32, leaf: Col, fine: u32) {
    let at = |x: f32, y: f32, z: f32| base + vec3(x, y, z) * scale;
    m.frustum(at(0.0, -0.05, 0.0), at(0.0, 0.22, 0.0), 0.36 * scale, 0.2 * scale, Col::Trunk, 8);
    m.frustum(at(0.0, 0.2, 0.0), at(0.0, 1.35, 0.0), 0.2 * scale, 0.13 * scale, Col::Trunk, 8);
    m.lump(at(0.0, 1.66, 0.0), vec3(0.66, 0.54, 0.66) * scale, 1, 0.16, seed, leaf);
    m.lump(at(0.30, 1.40, 0.18), Vec3::splat(0.34 * scale), fine, 0.16, seed + 1, leaf);
    m.lump(at(-0.33, 1.48, -0.1), Vec3::splat(0.36 * scale), fine, 0.16, seed + 2, leaf);
    m.lump(at(0.06, 2.04, -0.04), vec3(0.4, 0.33, 0.4) * scale, fine, 0.16, seed + 3, Col::LeafWarm);
}

fn pine(m: &mut Mesh, base: Vec3, scale: f32) {
    let at = |y: f32| base + Vec3::Y * y * scale;
    m.frustum(at(-0.05), at(0.6), 0.2 * scale, 0.15 * scale, Col::Trunk, 7);
    for (bottom, top, radius) in [(0.5, 1.35, 0.72), (1.0, 1.85, 0.57), (1.5, 2.35, 0.42)] {
        m.frustum(at(bottom), at(top), radius * scale, 0.0, Col::LeafDark, 8);
    }
}

fn obstacle(m: &mut Mesh, index: i32, obstacle: Obstacle) {
    let Obstacle { kind, at, radius } = obstacle;
    match kind {
        Kind::Crate => crate_box(m, at, radius, 0.35 + index as f32 * 1.9),
        Kind::Rock => rock(m, at, radius, 100 + index),
        Kind::Tree => {
            // the trunk and its roots fill the circle that stops a walker
            let base = vec3(at.x, 0.0, at.y);
            m.frustum(base - Vec3::Y * 0.05, base + Vec3::Y * 0.2, radius * 0.98, radius * 0.45, Col::Trunk, 9);
            oak(m, base, 1.0, 200 + index, Col::Leaf, 1);
        }
    }
}

fn fence(m: &mut Mesh) {
    let ring = HALF + Vec2::splat(0.45);
    let corners = [vec2(-ring.x, -ring.y), vec2(ring.x, -ring.y), vec2(ring.x, ring.y), vec2(-ring.x, ring.y)];
    for side in 0..4 {
        let (from, to) = (corners[side], corners[(side + 1) % 4]);
        let length = from.distance(to);
        let along = (to - from) / length;
        let posts = (length / 1.45).round() as u32;
        let yaw = Quat::from_rotation_y((-along.y).atan2(along.x));
        // where the path leaves the field the fence stays open
        let gate = |p: Vec2| p.x.abs().min(p.y.abs()) < PATH_HALF + 0.25;
        let post = |i: u32| from + along * (length * i as f32 / posts as f32);
        for i in 0..posts {
            let p = post(i);
            let lean = Quat::from_rotation_z((hash(side as i32, i as i32, 3) - 0.5) * 0.08);
            if !gate(p) {
                let place = Mat4::from_rotation_translation(yaw * lean, vec3(p.x, 0.3, p.y));
                m.block(place, vec3(0.085, 0.31, 0.085), 0.03, Col::Wood, 0.95);
            }
            let (a, b) = (post(i), post(i + 1));
            let middle = (a + b) * 0.5;
            if !gate(a) && !gate(b) && !gate(middle) {
                for y in [0.22, 0.45] {
                    let place = Mat4::from_rotation_translation(yaw, vec3(middle.x, y, middle.y));
                    m.block(place, vec3(a.distance(b) * 0.5, 0.042, 0.032), 0.0, Col::Wood, 1.12);
                }
            }
        }
        // taller posts with a ball at the corners
        let top = vec3(from.x, 0.0, from.y);
        m.block(Mat4::from_translation(top + Vec3::Y * 0.36), vec3(0.13, 0.37, 0.13), 0.04, Col::WoodDark, 1.0);
        m.lump(top + Vec3::Y * 0.83, Vec3::splat(0.13), 0, 0.0, side as i32, Col::Wood);
    }
    // gate posts where the path leaves
    for sign in [-1.0, 1.0] {
        for off in [-1.0, 1.0] {
            let gate = PATH_HALF + 0.35;
            for p in [vec2(off * gate, sign * ring.y), vec2(sign * ring.x, off * gate)] {
                let at = vec3(p.x, 0.33, p.y);
                m.block(Mat4::from_translation(at), vec3(0.12, 0.34, 0.12), 0.04, Col::WoodDark, 1.0);
                m.lump(at + Vec3::Y * 0.44, Vec3::splat(0.12), 0, 0.0, 9, Col::Yellow);
            }
        }
    }
}

/// Trees, bushes and stones on the meadow around the field.
fn surroundings(m: &mut Mesh) {
    const STEP: f32 = 3.4;
    let (nx, nz) = ((ground::EDGE.x / STEP) as i32, (ground::EDGE.y / STEP) as i32);
    for i in -nx..nx {
        for j in -nz..nz {
            let r = |salt| hash(i, j, salt);
            let p = vec2((i as f32 + 0.15 + 0.7 * r(1)) * STEP, (j as f32 + 0.15 + 0.7 * r(2)) * STEP);
            let out = (p.abs() - HALF).max_element();
            // nothing on the path's way out, and far away only a thinning wood
            if out < 1.3 || p.x.abs().min(p.y.abs()) < 2.0 || r(3) > 0.82 || p.abs().x > 32.0 || p.y < -24.0 || p.y > 21.0 {
                continue;
            }
            let base = vec3(p.x, ground::height(p) - 0.05, p.y);
            // between the camera and the field everything stays low
            let near_side = p.y > 0.0 && p.y < HALF.y + 4.0 && p.x.abs() < HALF.x + 2.0;
            let seed = i * 97 + j;
            match r(4) {
                k if k < 0.38 && !near_side => pine(m, base, 0.9 + 0.6 * r(5)),
                k if k < 0.66 && !near_side => {
                    let leaf = if r(6) < 0.5 { Col::Leaf } else { Col::LeafDark };
                    oak(m, base, 0.85 + 0.5 * r(5), seed, leaf, 0);
                }
                k if k < 0.9 => {
                    let size = 0.3 + 0.3 * r(5);
                    let leaf = if r(6) < 0.5 { Col::Leaf } else { Col::LeafWarm };
                    m.lump(base + Vec3::Y * size * 0.4, vec3(size, size * 0.8, size), 1, 0.22, seed, leaf);
                    m.lump(base + vec3(size * 0.8, size * 0.25, size * 0.2), Vec3::splat(size * 0.6), 0, 0.2, seed + 1, leaf);
                }
                _ => {
                    let size = 0.25 + 0.35 * r(5);
                    m.lump(base + Vec3::Y * size * 0.2, vec3(size, size * 0.7, size), 0, 0.3, seed, Col::Stone);
                }
            }
        }
    }
}

pub fn mesh() -> Mesh {
    let mut m = Mesh::default();
    for (i, o) in OBSTACLES.into_iter().enumerate() {
        obstacle(&mut m, i as i32, o);
    }
    fence(&mut m);
    surroundings(&mut m);
    m
}
