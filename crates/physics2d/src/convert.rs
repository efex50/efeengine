//! Single border module converting between engine math (`glam` 0.34) and Rapier math
//! (`rapier2d::glamx` / `glam` 0.33). No `glamx` types cross the crate's public API outside
//! the documented raw Rapier accessors.
//!
//! Angles go through `libm`, not through `f32::sin` and the like: those call the platform's own
//! functions, whose last bits differ, and then the same scene runs differently on a native server
//! and in a browser.

use efeengine_core::math::{Affine2, Mat2, Vec2};
use efeengine_core::prelude::Transform;
use rapier2d::math as rmath;

use crate::error::Physics2DError;

/// Minimum squared vector length accepted as a non-zero direction.
const MIN_DIR_LEN_SQ: f32 = 1e-12;
/// Minimum absolute determinant accepted when inverting a parent transform matrix.
const MIN_DET: f32 = 1e-12;
/// Minimum axis length accepted when extracting rotation from a matrix.
const MIN_AXIS_LEN: f32 = 1e-6;

/// Convert an engine `Vec2` (`glam` 0.34) into a Rapier vector (`glam` 0.33).
#[inline]
pub(crate) fn vec2_to_rapier(v: Vec2) -> rmath::Vector {
    rmath::Vector::new(v.x, v.y)
}

/// Convert a Rapier vector (`glam` 0.33) into an engine `Vec2` (`glam` 0.34).
#[inline]
pub(crate) fn vec2_from_rapier(v: rmath::Vector) -> Vec2 {
    Vec2::new(v.x, v.y)
}

/// Convert an engine angle in radians (CCW) into a Rapier `Rotation` (`glamx::Rot2`).
#[inline]
pub(crate) fn rot_to_rapier(angle: f32) -> rmath::Rotation {
    let (sin, cos) = libm::sincosf(angle);
    rmath::Rotation::from_cos_sin_unchecked(cos, sin)
}

/// Convert a Rapier `Rotation` (`glamx::Rot2`) into an angle in radians (CCW).
#[inline]
pub(crate) fn rot_from_rapier(rot: rmath::Rotation) -> f32 {
    libm::atan2f(rot.im, rot.re)
}

/// Convert an engine `(position, angle)` pair into a Rapier `Pose`.
#[inline]
pub(crate) fn pose_to_rapier(pos: Vec2, angle: f32) -> rmath::Pose {
    rmath::Pose::from_parts(vec2_to_rapier(pos), rot_to_rapier(angle))
}

/// Convert a Rapier `Pose` into an engine `(position, angle)` pair.
#[inline]
pub(crate) fn pose_from_rapier(pose: &rmath::Pose) -> (Vec2, f32) {
    (vec2_from_rapier(pose.translation), rot_from_rapier(pose.rotation))
}

/// Check that a scalar is finite.
#[inline]
pub(crate) fn validate_finite(val: f32, name: &'static str) -> Result<f32, Physics2DError> {
    if val.is_finite() { Ok(val) } else { Err(Physics2DError::InvalidValue { name, reason: "must be finite" }) }
}

/// Check that a scalar is finite and strictly greater than zero.
#[inline]
pub(crate) fn validate_positive(val: f32, name: &'static str) -> Result<f32, Physics2DError> {
    if val.is_finite() && val > 0.0 { Ok(val) } else { Err(Physics2DError::InvalidValue { name, reason: "must be finite and > 0" }) }
}

/// Check that a scalar is finite and non-negative (`>= 0`).
#[inline]
pub(crate) fn validate_non_negative(val: f32, name: &'static str) -> Result<f32, Physics2DError> {
    if val.is_finite() && val >= 0.0 { Ok(val) } else { Err(Physics2DError::InvalidValue { name, reason: "must be finite and >= 0" }) }
}

/// Check that both components of a `Vec2` are finite.
#[inline]
pub(crate) fn validate_vec2(v: Vec2, name: &'static str) -> Result<Vec2, Physics2DError> {
    if v.is_finite() { Ok(v) } else { Err(Physics2DError::InvalidValue { name, reason: "components must be finite" }) }
}

/// Normalize a direction vector after rejecting zero or non-finite input.
#[inline]
pub(crate) fn validate_unit_dir(dir: Vec2, name: &'static str) -> Result<Vec2, Physics2DError> {
    validate_vec2(dir, name)?;
    let len_sq = dir.length_squared();
    if !len_sq.is_finite() || len_sq <= MIN_DIR_LEN_SQ {
        return Err(Physics2DError::InvalidValue { name, reason: "must be finite and non-zero" });
    }
    Ok(dir * len_sq.sqrt().recip())
}

/// Validate a rotation angle in radians.
#[inline]
pub(crate) fn validate_angle(angle: f32) -> Result<f32, Physics2DError> {
    if angle.is_finite() { Ok(angle) } else { Err(Physics2DError::InvalidRotation) }
}

/// Validate a 2D `Transform` and return `(local_affine, validated_scale)`.
pub(crate) fn transform_to_local_affine(t: &Transform) -> Result<(Affine2, Vec2), Physics2DError> {
    let pos = validate_vec2(t.position, "Transform.position")?;
    let angle = validate_angle(t.rotation)?;
    let scale = t.scale;
    if !scale.is_finite() || scale.x <= 0.0 || scale.y <= 0.0 {
        return Err(Physics2DError::InvalidScale { scale: scale.to_array() });
    }
    let (sin, cos) = libm::sincosf(angle);
    let axes = Mat2::from_cols(Vec2::new(cos, sin) * scale.x, Vec2::new(-sin, cos) * scale.y);
    Ok((Affine2::from_mat2_translation(axes, pos), scale))
}

/// Extract `(position, angle_rad, positive_scale)` from a 2D affine transform.
/// Returns `Err` for singular, reflected, or non-finite matrices instead of panicking.
pub(crate) fn affine_to_pose_scale(a: Affine2) -> Result<(Vec2, f32, Vec2), Physics2DError> {
    let pos = a.translation;
    if !pos.is_finite() {
        return Err(Physics2DError::InvalidParentTransform);
    }
    let m = a.matrix2;
    let det = m.determinant();
    if !det.is_finite() || det <= MIN_DET {
        return Err(Physics2DError::InvalidParentTransform);
    }
    let sx = m.x_axis.length();
    let sy = m.y_axis.length();
    if !sx.is_finite() || !sy.is_finite() || sx <= MIN_AXIS_LEN || sy <= MIN_AXIS_LEN {
        return Err(Physics2DError::InvalidParentTransform);
    }
    let ux = m.x_axis / sx;
    let angle = libm::atan2f(ux.y, ux.x);
    if !angle.is_finite() {
        return Err(Physics2DError::InvalidParentTransform);
    }
    Ok((pos, angle, Vec2::new(sx, sy)))
}

/// Convert a body's world pose `(world_pos, world_angle)` into a local `Transform` relative to
/// `parent_world`, preserving `local_scale`.
pub(crate) fn world_pose_to_local_transform(
    parent_world: Affine2,
    world_pos: Vec2,
    world_angle: f32,
    local_scale: Vec2,
) -> Result<Transform, Physics2DError> {
    let (_, parent_angle, _) = affine_to_pose_scale(parent_world)?;
    let parent_inv = parent_world.inverse();
    let local_pos = parent_inv.transform_point2(world_pos);
    if !local_pos.is_finite() {
        return Err(Physics2DError::InvalidParentTransform);
    }
    let local_angle = validate_angle(world_angle - parent_angle)?;
    Ok(Transform { position: local_pos, rotation: local_angle, scale: local_scale })
}

/// Bitwise representation of an `Affine2` for exact change checks without epsilon drift.
pub(crate) fn affine_bits(a: Affine2) -> [u32; 6] {
    [
        a.matrix2.x_axis.x.to_bits(),
        a.matrix2.x_axis.y.to_bits(),
        a.matrix2.y_axis.x.to_bits(),
        a.matrix2.y_axis.y.to_bits(),
        a.translation.x.to_bits(),
        a.translation.y.to_bits(),
    ]
}

/// Bitwise representation of a `Transform`'s position and rotation.
pub(crate) fn transform_pose_bits(t: &Transform) -> ([u32; 2], u32) {
    ([t.position.x.to_bits(), t.position.y.to_bits()], t.rotation.to_bits())
}

/// Bitwise representation of a `Transform`'s scale.
pub(crate) fn transform_scale_bits(t: &Transform) -> [u32; 2] {
    [t.scale.x.to_bits(), t.scale.y.to_bits()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bit patterns of `libm`. The functions of the platform may give others, which would make the
    /// same scene run differently on a native server and in a browser.
    #[test]
    fn angles_have_the_same_bits_everywhere() {
        let angles: [(f32, u32, u32); 2] = [(0.229_400_01, 0x3f79_4b27, 0x3e68_d9c9), (5.2142, 0x3ef6_477b, 0xbf60_7041)];
        for (angle, cos, sin) in angles {
            let rot = rot_to_rapier(angle);
            assert_eq!((rot.re.to_bits(), rot.im.to_bits()), (cos, sin), "rotation {angle}");
            let t = Transform { position: Vec2::ZERO, rotation: angle, scale: Vec2::ONE };
            let x = transform_to_local_affine(&t).unwrap().0.matrix2.x_axis;
            assert_eq!((x.x.to_bits(), x.y.to_bits()), (cos, sin), "affine {angle}");
        }
    }
}
