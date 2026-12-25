//! The player: a big-headed kid with a yellow cap (its brim tells which way it faces), a blue
//! jacket and a backpack.

use std::f32::consts::{PI, TAU};

use efeengine_core::glam::{Mat4, Quat, Vec3, vec3};
use efeengine_render3d::contract::ModelAsset;

use super::mesh::Mesh;
use super::palette::Col;
use super::rig::{self, Frame, Gait, Joint, Motion, bend, rigid};
use super::{PLAYER_RUN_SPEED, skin_material};

const HIPS: u16 = 0;
const CHEST: u16 = 1;
const HEAD: u16 = 2;
// left (+X), then right
const SHOULDER: [u16; 2] = [3, 5];
const ELBOW: [u16; 2] = [4, 6];
const THIGH: [u16; 2] = [7, 10];
const KNEE: [u16; 2] = [8, 11];
const FOOT: [u16; 2] = [9, 12];
const SIDE: [f32; 2] = [1.0, -1.0];

const HIP_Y: f32 = 0.45;
const KNEE_Y: f32 = 0.265;
const ANKLE_Y: f32 = 0.08;
const HIP_X: f32 = 0.095;

const fn joint(parent: Option<u16>, x: f32, y: f32) -> Joint {
    (parent, Vec3::new(x, y, 0.0))
}

const JOINTS: [Joint; 13] = [
    joint(None, 0.0, HIP_Y),
    joint(Some(HIPS), 0.0, 0.50),
    joint(Some(CHEST), 0.0, 0.66),
    joint(Some(CHEST), 0.17, 0.61),
    joint(Some(3), 0.225, 0.49),
    joint(Some(CHEST), -0.17, 0.61),
    joint(Some(5), -0.225, 0.49),
    joint(Some(HIPS), HIP_X, HIP_Y),
    joint(Some(7), HIP_X, KNEE_Y),
    joint(Some(8), HIP_X, ANKLE_Y),
    joint(Some(HIPS), -HIP_X, HIP_Y),
    joint(Some(10), -HIP_X, KNEE_Y),
    joint(Some(11), -HIP_X, ANKLE_Y),
];

fn mesh() -> Mesh {
    let mut m = Mesh::default();

    // jacket, belt and pelvis
    let from = m.len();
    m.capsule(vec3(0.0, 0.48, 0.0), vec3(0.0, 0.59, 0.0), 0.14, 0.155, Col::Blue, 14);
    m.bind(from, bend(CHEST, HIPS, 0.50, 0.08));
    let from = m.len();
    m.ellipsoid(vec3(0.0, 0.455, 0.0), vec3(0.148, 0.07, 0.125), Col::Navy, 14, 6);
    m.bind(from, rigid(HIPS));
    // zip and collar
    let from = m.len();
    m.capsule(vec3(0.0, 0.50, 0.15), vec3(0.0, 0.62, 0.148), 0.014, 0.014, Col::Yellow, 6);
    m.ellipsoid(vec3(0.0, 0.655, 0.0), vec3(0.12, 0.04, 0.11), Col::White, 12, 4);
    // backpack
    let at = Mat4::from_translation(vec3(0.0, 0.565, -0.17));
    m.block(at, vec3(0.12, 0.12, 0.07), 0.035, Col::Orange, 1.0);
    m.block(Mat4::from_translation(vec3(0.0, 0.525, -0.245)), vec3(0.075, 0.045, 0.015), 0.012, Col::Yellow, 1.0);
    m.bind(from, rigid(CHEST));

    // head
    let from = m.len();
    let head = vec3(0.0, 0.86, 0.0);
    m.ellipsoid(head, vec3(0.245, 0.225, 0.225), Col::Skin, 18, 11);
    for x in SIDE {
        m.ellipsoid(head + vec3(0.235 * x, -0.02, 0.0), vec3(0.035, 0.06, 0.05), Col::Skin, 8, 6);
        // eyes, high and proud so that they show from above
        m.ellipsoid(head + vec3(0.085 * x, 0.0, 0.200), vec3(0.056, 0.074, 0.04), Col::White, 10, 7);
        m.ellipsoid(head + vec3(0.080 * x, -0.005, 0.237), vec3(0.032, 0.046, 0.018), Col::Black, 10, 6);
        m.ellipsoid(head + vec3(0.092 * x, 0.015, 0.253), Vec3::splat(0.011), Col::White, 6, 4);
        m.ellipsoid(head + vec3(0.145 * x, -0.085, 0.172), vec3(0.04, 0.025, 0.02), Col::Salmon, 8, 4);
    }
    // smile
    m.capsule(head + vec3(-0.045, -0.105, 0.195), head + vec3(0.0, -0.122, 0.202), 0.011, 0.012, Col::Crimson, 6);
    m.capsule(head + vec3(0.0, -0.122, 0.202), head + vec3(0.045, -0.105, 0.195), 0.012, 0.011, Col::Crimson, 6);
    // hair at the back and a tuft under the brim
    m.ellipsoid(head + vec3(0.0, 0.015, -0.045), vec3(0.252, 0.19, 0.21), Col::Brown, 14, 8);
    m.capsule(head + vec3(-0.11, 0.115, 0.185), head + vec3(0.05, 0.125, 0.205), 0.035, 0.02, Col::Brown, 8);
    // cap
    let crown = head + vec3(0.0, 0.098, -0.014);
    m.dome(crown, vec3(0.262, 0.19, 0.248), 0.0, Col::Yellow, 18, 6);
    m.dome(crown, vec3(0.262, -0.035, 0.248), 0.0, Col::Orange, 18, 1);
    let brim = head + vec3(0.0, 0.128, 0.215);
    m.ellipsoid(brim, vec3(0.16, 0.022, 0.14), Col::Orange, 14, 5);
    m.ellipsoid(crown + vec3(0.0, 0.19, 0.0), vec3(0.04, 0.026, 0.04), Col::Orange, 8, 4);
    m.ellipsoid(crown + vec3(0.0, 0.07, 0.225), vec3(0.055, 0.055, 0.025), Col::White, 12, 6);
    m.bind(from, rigid(HEAD));

    for (i, x) in SIDE.into_iter().enumerate() {
        let (shoulder, elbow) = (JOINTS[usize::from(SHOULDER[i])].1, JOINTS[usize::from(ELBOW[i])].1);
        let wrist = vec3(0.255 * x, 0.39, 0.0);
        let from = m.len();
        m.capsule(shoulder, elbow, 0.068, 0.052, Col::Blue, 10);
        m.capsule(elbow, wrist, 0.052, 0.046, Col::Blue, 10);
        m.bind(from, bend(SHOULDER[i], ELBOW[i], elbow.y, 0.06));
        let from = m.len();
        m.ellipsoid(vec3(0.263 * x, 0.355, 0.0), Vec3::splat(0.058), Col::Skin, 10, 8);
        m.bind(from, rigid(ELBOW[i]));

        let hip = vec3(HIP_X * x, HIP_Y, 0.0);
        let ankle = vec3(HIP_X * x, ANKLE_Y, 0.0);
        let from = m.len();
        m.capsule(hip, ankle, 0.072, 0.056, Col::Navy, 10);
        m.bind(from, bend(THIGH[i], KNEE[i], KNEE_Y, 0.07));
        let from = m.len();
        m.ellipsoid(vec3(HIP_X * x, 0.064, 0.035), vec3(0.082, 0.064, 0.125), Col::Red, 14, 8);
        m.ellipsoid(vec3(HIP_X * x, 0.022, 0.038), vec3(0.085, 0.022, 0.128), Col::White, 14, 4);
        m.bind(from, rigid(FOOT[i]));
    }
    m
}

/// Ankle height of the run's stance above its rest height: the knees stay soft.
const GAIT: Gait = Gait { reach: 0.17, duty: 0.22, lift: 0.17 };
const RUN_SECONDS: f32 = 2.0 * GAIT.reach / (GAIT.duty * PLAYER_RUN_SPEED);

fn legs(frame: &mut Frame, i: usize, hip_y: f32, forward: f32, up: f32, toe: f32) {
    let turns = rig::leg(HIP_Y - KNEE_Y, KNEE_Y - ANKLE_Y, hip_y - ANKLE_Y - up, forward, toe);
    frame.turns.extend([(THIGH[i], turns[0]), (KNEE[i], turns[1]), (FOOT[i], turns[2])]);
}

fn run(phase: f32) -> Frame {
    let mut f = Frame::default();
    // lowest in the middle of a foot's stance, highest in the flight after it
    let hop = (TAU * (phase - GAIT.duty * 0.5)).sin().abs();
    let hip_y = 0.385 + 0.035 * hop;
    f.moves.push((HIPS, vec3(0.0, hip_y - HIP_Y, 0.0)));
    let swing = (TAU * phase).cos();
    for i in 0..2 {
        let (forward, up) = GAIT.foot(phase + 0.5 * i as f32);
        legs(&mut f, i, hip_y, forward, up, up * 3.0);
        let x = SIDE[i];
        // an arm goes with the other side's leg
        let arm = Quat::from_rotation_x(1.0 * swing * x) * Quat::from_rotation_z(0.18 * x);
        f.turns.push((SHOULDER[i], arm));
        f.turns.push((ELBOW[i], Quat::from_rotation_x(-1.15 + 0.3 * swing * x)));
    }
    let twist = 0.16 * swing;
    f.turns.push((CHEST, Quat::from_rotation_x(0.17 + 0.04 * hop) * Quat::from_rotation_y(twist)));
    f.turns.push((HEAD, Quat::from_rotation_x(-0.10 - 0.04 * hop) * Quat::from_rotation_y(-twist)));
    f
}

fn idle(phase: f32) -> Frame {
    let mut f = Frame::default();
    let breath = 0.5 - 0.5 * (TAU * phase).cos();
    let hip_y = HIP_Y - 0.008 - 0.008 * breath;
    f.moves.push((HIPS, vec3(0.0, hip_y - HIP_Y, 0.0)));
    f.moves.push((CHEST, vec3(0.0, 0.014 * breath, 0.0)));
    for i in 0..2 {
        legs(&mut f, i, hip_y, 0.0, 0.0, 0.0);
        let x = SIDE[i];
        f.turns.push((SHOULDER[i], Quat::from_rotation_z(x * (0.06 + 0.1 * breath))));
        f.turns.push((ELBOW[i], Quat::from_rotation_x(-0.25)));
    }
    f.turns.push((CHEST, Quat::from_rotation_x(-0.02 * breath)));
    f.turns.push((HEAD, Quat::from_rotation_z(0.05 * (TAU * phase).sin()) * Quat::from_rotation_x(0.03 * (PI * breath).sin())));
    f
}

pub fn model() -> ModelAsset {
    let (material, image) = skin_material();
    let motions = [
        Motion { name: "idle", duration: 2.4, keys: 24, frame: &idle },
        Motion { name: "run", duration: RUN_SECONDS, keys: 36, frame: &run },
    ];
    rig::model(mesh().geometry(), material, image, &JOINTS, &motions)
}
