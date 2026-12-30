//! Single border module converting between engine math (`glam` 0.34) and Rapier math
//! (`rapier3d::glamx` / `glam` 0.33). No `glamx` types cross the crate's public API outside
//! the documented raw Rapier accessors.

use efeengine_core::math::{Affine3A, Mat3, Quat, Vec3};
use efeengine_core::prelude::Transform3D;
use rapier3d::math as rmath;

use crate::error::Physics3DError;

/// Minimum squared quaternion length accepted as a valid rotation (matches `Transform3D`).
const MIN_QUAT_LEN_SQ: f32 = 1e-12;
/// Minimum absolute determinant accepted when inverting a parent transform matrix.
const MIN_DET: f32 = 1e-12;
/// Minimum axis length accepted when extracting rotation from a matrix.
const MIN_AXIS_LEN: f32 = 1e-6;

/// Convert an engine `Vec3` (`glam` 0.34) into a Rapier vector (`glam` 0.33).
#[inline]
pub(crate) fn vec3_to_rapier(v: Vec3) -> rmath::Vector {
    rmath::Vector::new(v.x, v.y, v.z)
}

/// Convert a Rapier vector (`glam` 0.33) into an engine `Vec3` (`glam` 0.34).
#[inline]
pub(crate) fn vec3_from_rapier(v: rmath::Vector) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

/// Convert an engine `Quat` (`glam` 0.34) into a Rapier rotation (`glamx::Rot3`).
#[inline]
pub(crate) fn quat_to_rapier(q: Quat) -> rmath::Rotation {
    rmath::Rotation::from_xyzw(q.x, q.y, q.z, q.w)
}

/// Convert a Rapier rotation (`glamx::Rot3`) into an engine `Quat` (`glam` 0.34).
#[inline]
pub(crate) fn quat_from_rapier(q: rmath::Rotation) -> Quat {
    Quat::from_xyzw(q.x, q.y, q.z, q.w)
}

/// Convert an engine `(position, rotation)` pair into a Rapier `Pose`.
#[inline]
pub(crate) fn pose_to_rapier(pos: Vec3, rot: Quat) -> rmath::Pose {
    rmath::Pose::from_parts(vec3_to_rapier(pos), quat_to_rapier(rot))
}

/// Convert a Rapier `Pose` into an engine `(position, rotation)` pair.
#[inline]
pub(crate) fn pose_from_rapier(pose: &rmath::Pose) -> (Vec3, Quat) {
    (vec3_from_rapier(pose.translation), quat_from_rapier(pose.rotation))
}

/// Check that a scalar is finite.
#[inline]
pub(crate) fn validate_finite(val: f32, name: &'static str) -> Result<f32, Physics3DError> {
    if val.is_finite() { Ok(val) } else { Err(Physics3DError::InvalidValue { name, reason: "must be finite" }) }
}

/// Check that a scalar is finite and strictly greater than zero.
#[inline]
pub(crate) fn validate_positive(val: f32, name: &'static str) -> Result<f32, Physics3DError> {
    if val.is_finite() && val > 0.0 { Ok(val) } else { Err(Physics3DError::InvalidValue { name, reason: "must be finite and > 0" }) }
}

/// Check that a scalar is finite and non-negative (`>= 0`).
#[inline]
pub(crate) fn validate_non_negative(val: f32, name: &'static str) -> Result<f32, Physics3DError> {
    if val.is_finite() && val >= 0.0 { Ok(val) } else { Err(Physics3DError::InvalidValue { name, reason: "must be finite and >= 0" }) }
}

/// Check that all components of a `Vec3` are finite.
#[inline]
pub(crate) fn validate_vec3(v: Vec3, name: &'static str) -> Result<Vec3, Physics3DError> {
    if v.is_finite() { Ok(v) } else { Err(Physics3DError::InvalidValue { name, reason: "components must be finite" }) }
}

/// Normalize a direction vector after rejecting zero or non-finite input.
#[inline]
pub(crate) fn validate_unit_dir(dir: Vec3, name: &'static str) -> Result<Vec3, Physics3DError> {
    validate_vec3(dir, name)?;
    let len_sq = dir.length_squared();
    if !len_sq.is_finite() || len_sq <= MIN_QUAT_LEN_SQ {
        return Err(Physics3DError::InvalidValue { name, reason: "must be finite and non-zero" });
    }
    Ok(dir * len_sq.sqrt().recip())
}

/// Normalize a raw `[x, y, z, w]` quaternion, rejecting zero or non-finite values.
#[inline]
pub(crate) fn normalize_quat_array(raw: [f32; 4]) -> Result<Quat, Physics3DError> {
    let q = Quat::from_array(raw);
    let len_sq = q.length_squared();
    if (MIN_QUAT_LEN_SQ..f32::MAX).contains(&len_sq) { Ok(q * len_sq.sqrt().recip()) } else { Err(Physics3DError::InvalidRotation) }
}

/// Normalize an engine `Quat`, rejecting zero or non-finite values.
#[inline]
pub(crate) fn normalize_quat(q: Quat) -> Result<Quat, Physics3DError> {
    normalize_quat_array(q.to_array())
}

/// Validate a `Transform3D` and return `(local_affine, validated_scale)`.
pub(crate) fn transform_to_local_affine(t: &Transform3D) -> Result<(Affine3A, Vec3), Physics3DError> {
    let pos = validate_vec3(Vec3::from_array(t.position), "Transform3D.position")?;
    let rot = normalize_quat_array(t.rotation)?;
    let scale = Vec3::from_array(t.scale);
    if !scale.is_finite() || scale.x <= 0.0 || scale.y <= 0.0 || scale.z <= 0.0 {
        return Err(Physics3DError::InvalidScale { scale: t.scale });
    }
    Ok((Affine3A::from_scale_rotation_translation(scale, rot, pos), scale))
}

/// Extract `(position, rotation, positive_scale)` from an affine transform.
/// Returns `Err` for singular, reflected, or non-finite matrices instead of panicking.
pub(crate) fn affine_to_pose_scale(a: Affine3A) -> Result<(Vec3, Quat, Vec3), Physics3DError> {
    let pos = Vec3::from(a.translation);
    if !pos.is_finite() {
        return Err(Physics3DError::InvalidParentTransform);
    }
    let m = Mat3::from(a.matrix3);
    let det = m.determinant();
    if !det.is_finite() || det <= MIN_DET {
        return Err(Physics3DError::InvalidParentTransform);
    }
    let sx = m.x_axis.length();
    let sy = m.y_axis.length();
    let sz = m.z_axis.length();
    if !sx.is_finite() || !sy.is_finite() || !sz.is_finite() || sx <= MIN_AXIS_LEN || sy <= MIN_AXIS_LEN || sz <= MIN_AXIS_LEN {
        return Err(Physics3DError::InvalidParentTransform);
    }
    let ortho = Mat3::from_cols(m.x_axis / sx, m.y_axis / sy, m.z_axis / sz);
    let rot = Quat::from_mat3(&ortho);
    let rot = normalize_quat(rot).map_err(|_| Physics3DError::InvalidParentTransform)?;
    Ok((pos, rot, Vec3::new(sx, sy, sz)))
}

/// Convert a body's world pose `(world_pos, world_rot)` into a local `Transform3D` relative to
/// `parent_world`, preserving `local_scale`.
pub(crate) fn world_pose_to_local_transform(
    parent_world: Affine3A,
    world_pos: Vec3,
    world_rot: Quat,
    local_scale: Vec3,
) -> Result<Transform3D, Physics3DError> {
    let (_, parent_rot, _) = affine_to_pose_scale(parent_world)?;
    let parent_inv = parent_world.inverse();
    let local_pos = parent_inv.transform_point3(world_pos);
    if !local_pos.is_finite() {
        return Err(Physics3DError::InvalidParentTransform);
    }
    let local_rot = normalize_quat(parent_rot.inverse() * world_rot)?;
    Ok(Transform3D { position: local_pos.to_array(), rotation: local_rot.to_array(), scale: local_scale.to_array() })
}

/// Bitwise representation of an `Affine3A` for exact change checks without epsilon drift.
pub(crate) fn affine_bits(a: Affine3A) -> [u32; 12] {
    let cols = [a.matrix3.x_axis, a.matrix3.y_axis, a.matrix3.z_axis, a.translation];
    let mut out = [0u32; 12];
    for (i, c) in cols.iter().enumerate() {
        out[i * 3] = c.x.to_bits();
        out[i * 3 + 1] = c.y.to_bits();
        out[i * 3 + 2] = c.z.to_bits();
    }
    out
}

/// Bitwise representation of a `Transform3D`'s position and rotation.
pub(crate) fn transform_pose_bits(t: &Transform3D) -> ([u32; 3], [u32; 4]) {
    (
        [t.position[0].to_bits(), t.position[1].to_bits(), t.position[2].to_bits()],
        [t.rotation[0].to_bits(), t.rotation[1].to_bits(), t.rotation[2].to_bits(), t.rotation[3].to_bits()],
    )
}

/// Bitwise representation of a `Transform3D`'s scale.
pub(crate) fn transform_scale_bits(t: &Transform3D) -> [u32; 3] {
    [t.scale[0].to_bits(), t.scale[1].to_bits(), t.scale[2].to_bits()]
}
