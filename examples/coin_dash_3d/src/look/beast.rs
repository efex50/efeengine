//! The enemy: a squat red beast with horns, a ridge of spikes, fangs and angry yellow eyes.

use std::f32::consts::TAU;

use efeengine_core::glam::{Quat, Vec3, vec3};
use efeengine_render3d::contract::ModelAsset;

use super::mesh::Mesh;
use super::palette::Col;
use super::rig::{self, Frame, Gait, Joint, Motion, bend, rigid};
use super::{ENEMY_WALK_SPEED, skin_material};

const HIPS: u16 = 0;
const BODY: u16 = 1;
const ARM: [u16; 2] = [2, 3];
const TAIL: u16 = 4;
const THIGH: [u16; 2] = [5, 8];
const KNEE: [u16; 2] = [6, 9];
const FOOT: [u16; 2] = [7, 10];
const SIDE: [f32; 2] = [1.0, -1.0];

const HIP_Y: f32 = 0.28;
const KNEE_Y: f32 = 0.17;
const ANKLE_Y: f32 = 0.055;
const HIP_X: f32 = 0.15;

const fn joint(parent: Option<u16>, x: f32, y: f32, z: f32) -> Joint {
    (parent, Vec3::new(x, y, z))
}

const JOINTS: [Joint; 11] = [
    joint(None, 0.0, HIP_Y, 0.0),
    joint(Some(HIPS), 0.0, 0.34, 0.0),
    joint(Some(BODY), 0.30, 0.46, 0.04),
    joint(Some(BODY), -0.30, 0.46, 0.04),
    joint(Some(BODY), 0.0, 0.34, -0.26),
    joint(Some(HIPS), HIP_X, HIP_Y, 0.0),
    joint(Some(5), HIP_X, KNEE_Y, 0.0),
    joint(Some(6), HIP_X, ANKLE_Y, 0.0),
    joint(Some(HIPS), -HIP_X, HIP_Y, 0.0),
    joint(Some(8), -HIP_X, KNEE_Y, 0.0),
    joint(Some(9), -HIP_X, ANKLE_Y, 0.0),
];

const CENTRE: Vec3 = Vec3::new(0.0, 0.50, 0.0);
const RADII: Vec3 = Vec3::new(0.33, 0.29, 0.30);

/// On the body in the direction `d`, and the normal there.
fn skin(d: Vec3) -> (Vec3, Vec3) {
    let d = d.normalize();
    (CENTRE + d * RADII, (d / RADII).normalize())
}

fn mesh() -> Mesh {
    let mut m = Mesh::default();
    let from = m.len();
    m.ellipsoid(CENTRE, RADII, Col::Red, 18, 12);
    m.shade(from, Col::Red, |p, _| if p.y < 0.4 { 0.82 } else { 1.0 });
    m.ellipsoid(vec3(0.0, 0.40, 0.09), vec3(0.23, 0.17, 0.23), Col::Salmon, 12, 6);

    for x in SIDE {
        // eyes: a yellow ball, a slit and a heavy brow slanting down to the middle
        let (at, n) = skin(vec3(0.40 * x, 0.40, 0.90));
        m.ellipsoid(at - n * 0.015, vec3(0.085, 0.072, 0.055), Col::Glow, 12, 6);
        m.ellipsoid(at + n * 0.038 + vec3(-0.012 * x, -0.008, 0.0), vec3(0.020, 0.046, 0.016), Col::Black, 8, 6);
        let inner = at + n * 0.05 + vec3(-0.085 * x, 0.038, 0.01);
        let outer = at + n * 0.02 + vec3(0.095 * x, 0.11, -0.01);
        m.capsule(inner, outer, 0.035, 0.028, Col::Black, 8);
        // horns: out, then curving up
        let (root, _) = skin(vec3(0.66 * x, 0.72, 0.05));
        let mid = root + vec3(0.14 * x, 0.08, 0.02);
        let end = mid + vec3(0.04 * x, 0.14, 0.05);
        m.capsule(root, mid, 0.07, 0.048, Col::Ivory, 10);
        m.capsule(mid, end, 0.048, 0.008, Col::Ivory, 10);
        m.frustum(root - vec3(0.03 * x, 0.02, 0.0), root + vec3(0.035 * x, 0.022, 0.0), 0.09, 0.08, Col::Purple, 10);
    }
    // a wide mouth with two fangs
    let mouth = |x: f32| skin(vec3(x, -0.16 - 0.1 * x * x, 1.0)).0;
    for i in 0..4 {
        let at = |i: i32| -0.5 + i as f32 / 4.0;
        m.capsule(mouth(at(i)) * 1.0, mouth(at(i + 1)), 0.028, 0.028, Col::Black, 5);
    }
    for x in [-0.3, -0.1, 0.1, 0.3] {
        let root = mouth(x) + vec3(0.0, -0.005, 0.024);
        let length = if x.abs() > 0.2 { 0.1 } else { 0.055 };
        m.frustum(root, root + vec3(0.0, -length, 0.008), 0.032, 0.0, Col::White, 6);
    }
    // spikes over the back
    for (up, back, length) in [(1.0, -0.05, 0.17), (0.85, -0.5, 0.19), (0.5, -0.85, 0.17), (0.08, -1.0, 0.13)] {
        let (at, n) = skin(vec3(0.0, up, back));
        m.frustum(at - n * 0.02, at + n * length, 0.07, 0.0, Col::Purple, 7);
    }
    for x in SIDE {
        for (up, back) in [(0.62, -0.5), (0.2, -0.8)] {
            let (at, n) = skin(vec3(0.7 * x, up, back));
            m.frustum(at - n * 0.02, at + n * 0.12, 0.055, 0.0, Col::Purple, 6);
        }
    }
    m.bind(from, rigid(BODY));

    for (i, x) in SIDE.into_iter().enumerate() {
        let from = m.len();
        let shoulder = JOINTS[usize::from(ARM[i])].1;
        let hand = vec3(0.41 * x, 0.30, 0.09);
        m.capsule(shoulder, hand, 0.075, 0.06, Col::Red, 10);
        m.ellipsoid(hand, Vec3::splat(0.075), Col::Crimson, 10, 8);
        for claw in [-1.0, 0.0, 1.0] {
            let root = hand + vec3(0.032 * claw, -0.045, 0.045);
            m.frustum(root, root + vec3(0.01 * claw, -0.05, 0.055), 0.02, 0.0, Col::Ivory, 5);
        }
        m.bind(from, rigid(ARM[i]));

        let hip = vec3(HIP_X * x, HIP_Y + 0.02, 0.0);
        let from = m.len();
        m.capsule(hip, vec3(HIP_X * x, ANKLE_Y + 0.01, 0.0), 0.09, 0.045, Col::Crimson, 10);
        m.bind(from, bend(THIGH[i], KNEE[i], KNEE_Y, 0.05));
        let from = m.len();
        m.ellipsoid(vec3(HIP_X * x, 0.048, 0.04), vec3(0.092, 0.048, 0.12), Col::Crimson, 12, 6);
        for claw in [-1.0, 0.0, 1.0] {
            let root = vec3(HIP_X * x + 0.045 * claw, 0.03, 0.14);
            m.frustum(root, root + vec3(0.008 * claw, -0.02, 0.055), 0.022, 0.0, Col::Ivory, 5);
        }
        m.bind(from, rigid(FOOT[i]));
    }

    let from = m.len();
    let root = vec3(0.0, 0.38, -0.25);
    let mid = vec3(0.0, 0.31, -0.42);
    let tip = vec3(0.0, 0.42, -0.53);
    m.capsule(root, mid, 0.065, 0.035, Col::Red, 8);
    m.capsule(mid, tip, 0.035, 0.022, Col::Red, 8);
    m.frustum(tip - vec3(0.0, 0.02, -0.014), tip + vec3(0.0, 0.11, -0.07), 0.065, 0.0, Col::Purple, 4);
    m.bind(from, rigid(TAIL));
    m
}

const GAIT: Gait = Gait { reach: 0.105, duty: 0.28, lift: 0.09 };
const WALK_SECONDS: f32 = 2.0 * GAIT.reach / (GAIT.duty * ENEMY_WALK_SPEED);

fn walk(phase: f32) -> Frame {
    let mut f = Frame::default();
    let hop = (TAU * (phase - GAIT.duty * 0.5)).sin().abs();
    let hip_y = 0.235 + 0.015 * hop;
    f.moves.push((HIPS, vec3(0.0, hip_y - HIP_Y, 0.0)));
    let swing = (TAU * phase).cos();
    for i in 0..2 {
        let (forward, up) = GAIT.foot(phase + 0.5 * i as f32);
        let turns = rig::leg(HIP_Y - KNEE_Y, KNEE_Y - ANKLE_Y, hip_y - ANKLE_Y - up, forward, up * 3.0);
        f.turns.extend([(THIGH[i], turns[0]), (KNEE[i], turns[1]), (FOOT[i], turns[2])]);
        let x = SIDE[i];
        f.turns.push((ARM[i], Quat::from_rotation_x(0.7 * swing * x) * Quat::from_rotation_z(0.12 * x * hop)));
    }
    // the waddle: rolls over the standing foot
    let roll = (TAU * (phase - GAIT.duty * 0.5)).cos();
    f.turns
        .push((BODY, Quat::from_rotation_z(-0.09 * roll) * Quat::from_rotation_x(0.08 + 0.05 * hop) * Quat::from_rotation_y(0.1 * swing)));
    f.turns.push((TAIL, Quat::from_rotation_y(0.45 * (TAU * phase).sin()) * Quat::from_rotation_x(-0.15 * hop)));
    f
}

pub fn model() -> ModelAsset {
    let (material, image) = skin_material();
    let motions = [Motion { name: "walk", duration: WALK_SECONDS, keys: 32, frame: &walk }];
    rig::model(mesh().geometry(), material, image, &JOINTS, &motions)
}
