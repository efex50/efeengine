//! Skinning done again, by hand: what the tests of poses and of skinned images compare with.
//! Nothing here calls the crate's pose evaluation.

#![allow(dead_code)] // each test binary uses a part

use std::f32::consts::FRAC_PI_2;

use efeengine_core::glam::{Mat4, Quat, Vec3};
use efeengine_render3d::contract::{ModelAsset, SkinVertex};

/// The joint matrices (joint global times inverse bind) of `fixtures::character` with the elbow
/// at `elbow` radians about +Z and the shoulder at `shoulder` about +X.
pub fn arm_joints(shoulder: f32, elbow: f32) -> [Mat4; 3] {
    let lower = Mat4::from_rotation_x(shoulder);
    let y = Mat4::from_translation(Vec3::Y);
    let upper = lower * y * Mat4::from_rotation_z(elbow) * y.inverse();
    // the wrist follows the elbow and has the same matrix at rest offsets
    [lower, upper, upper]
}

/// The elbow angle of the clip `bend` at `time`.
pub fn bend(time: f32) -> f32 {
    time * FRAC_PI_2
}

/// Where the cube of `fixtures::character` is while `bend` plays.
pub fn cube_in_bend(time: f32) -> Mat4 {
    let spin = Quat::IDENTITY.slerp(Quat::from_rotation_y(FRAC_PI_2 * 1.9), time);
    Mat4::from_scale_rotation_translation(Vec3::splat(0.5), spin, Vec3::new(1.4, 0.25, 0.0))
}

/// The joint matrices of `fixtures::chain(joints, _)` at `time` of `curl`.
pub fn chain_joints(joints: u32, time: f32) -> Vec<Mat4> {
    let step = time * FRAC_PI_2 / (joints - 1) as f32;
    let mut position = Vec3::ZERO;
    (0..joints)
        .map(|j| {
            if j > 0 {
                position += Quat::from_rotation_z(step * (j - 1) as f32) * (Vec3::Y * 0.1);
            }
            let turn = Quat::from_rotation_z(step * j as f32);
            Mat4::from_rotation_translation(turn, position) * Mat4::from_translation(Vec3::Y * (j as f32 * -0.1))
        })
        .collect()
}

/// Linear blend skinning of one point.
pub fn skin(joints: &[Mat4], v: &SkinVertex, position: Vec3) -> Vec3 {
    v.joints.iter().zip(v.weights).map(|(&j, w)| joints[usize::from(j)].transform_point3(position) * w).sum()
}

/// Every vertex of geometry `g`, skinned.
pub fn skinned(model: &ModelAsset, g: usize, joints: &[Mat4]) -> Vec<Vec3> {
    let geometry = &model.geometries[g];
    geometry.vertices.iter().zip(&geometry.skin).map(|(v, s)| skin(joints, s, Vec3::from_array(v.position))).collect()
}
