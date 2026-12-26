//! 3D transforms: the local pose game code writes and the world matrix propagation derives from
//! it. Independent of the 2D [`Transform`](super::Transform): an entity may carry both (its
//! sprite uses the 2D pose, its mesh the 3D one). Server-safe (no `client` feature).

use efeengine_macros::script_component;
use glam::{Affine3A, Mat3A, Mat4, Quat, Vec3, Vec3A};

/// Position, rotation and scale of an entity in 3D space (right-handed, +Y up), relative to its
/// `Parent` when that one has a `Transform3D` too.
#[script_component(tracked)]
#[derive(Debug, PartialEq)]
pub struct Transform3D {
    /// Position.
    pub position: [f32; 3],
    /// Rotation as a quaternion, x y z w. Normalised before use; an all-zero or non-finite one
    /// counts as no rotation (and is logged once).
    pub rotation: [f32; 4],
    /// Scale per axis; 1 is the natural size.
    pub scale: [f32; 3],
}

impl Default for Transform3D {
    fn default() -> Self {
        Self { position: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] }
    }
}

impl Transform3D {
    /// A transform at `position` with no rotation and scale 1.
    pub fn from_position(position: Vec3) -> Self {
        Self { position: position.to_array(), ..Self::default() }
    }

    pub fn set_rotation(&mut self, rotation: Quat) {
        self.rotation = rotation.to_array();
    }

    /// The local matrix: scale, then rotate, then translate.
    pub fn affine(&self) -> Affine3A {
        self.checked_affine().0
    }

    /// [`affine`](Self::affine), and whether the stored rotation was usable.
    pub(crate) fn checked_affine(&self) -> (Affine3A, bool) {
        let q = Quat::from_array(self.rotation);
        let len2 = q.length_squared();
        // NaN and infinity fail the range test too.
        let valid = (1e-12..f32::MAX).contains(&len2);
        let q = if valid { q * len2.sqrt().recip() } else { Quat::IDENTITY };
        (Affine3A::from_scale_rotation_translation(Vec3::from_array(self.scale), q, Vec3::from_array(self.position)), valid)
    }
}

/// World-space 3D affine transform, computed every frame in `PostUpdate` from `Transform3D` and
/// the `Parent` chain. Read-only, like [`GlobalTransform`](super::GlobalTransform). A full affine
/// matrix: a rotated child of a non-uniformly scaled parent is sheared.
#[script_component(tracked, readonly)]
#[derive(Debug, PartialEq)]
pub struct GlobalTransform3D {
    /// World direction (and length) of the local x axis.
    x_axis: [f32; 3],
    /// World direction (and length) of the local y axis.
    y_axis: [f32; 3],
    /// World direction (and length) of the local z axis.
    z_axis: [f32; 3],
    /// World position of the origin.
    translation: [f32; 3],
}

impl Default for GlobalTransform3D {
    fn default() -> Self {
        Self::from_affine(Affine3A::IDENTITY)
    }
}

impl GlobalTransform3D {
    pub(crate) fn from_affine(a: Affine3A) -> Self {
        Self {
            x_axis: a.matrix3.x_axis.to_array(),
            y_axis: a.matrix3.y_axis.to_array(),
            z_axis: a.matrix3.z_axis.to_array(),
            translation: a.translation.to_array(),
        }
    }

    pub fn affine(&self) -> Affine3A {
        Affine3A {
            matrix3: Mat3A::from_cols(Vec3A::from_array(self.x_axis), Vec3A::from_array(self.y_axis), Vec3A::from_array(self.z_axis)),
            translation: Vec3A::from_array(self.translation),
        }
    }

    /// Column-major when flattened with `to_cols_array_2d`.
    pub fn to_mat4(&self) -> Mat4 {
        Mat4::from(self.affine())
    }

    /// World position of the origin.
    pub fn position(&self) -> Vec3 {
        Vec3::from_array(self.translation)
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use efevm::Prim;

    use super::*;
    use crate::engine::types::ScriptType;

    #[test]
    fn layouts_are_frozen() {
        assert_eq!((size_of::<Transform3D>(), align_of::<Transform3D>()), (40, 4));
        assert_eq!((size_of::<GlobalTransform3D>(), align_of::<GlobalTransform3D>()), (48, 4));
        let t = Transform3D::layout();
        let f: Vec<_> = t.fields.iter().map(|f| (f.name.as_str(), f.offset, f.ty, f.count)).collect();
        assert_eq!(
            f,
            [
                ("position", offset_of!(Transform3D, position) as u32, Prim::F32, 3),
                ("rotation", offset_of!(Transform3D, rotation) as u32, Prim::F32, 4),
                ("scale", offset_of!(Transform3D, scale) as u32, Prim::F32, 3),
            ]
        );
        assert_eq!([0, 12, 28], [f[0].1, f[1].1, f[2].1]);
        t.validate().unwrap();
        let g = GlobalTransform3D::layout();
        let f: Vec<_> = g.fields.iter().map(|f| (f.name.as_str(), f.offset, f.count)).collect();
        assert_eq!(f, [("x_axis", 0, 3), ("y_axis", 12, 3), ("z_axis", 24, 3), ("translation", 36, 3)]);
        g.validate().unwrap();
    }

    #[test]
    fn defaults_are_identity() {
        let t = Transform3D::default();
        assert_eq!((t.position, t.rotation, t.scale), ([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3]));
        assert_eq!(t.affine(), Affine3A::IDENTITY);
        assert_eq!(GlobalTransform3D::default().affine(), Affine3A::IDENTITY);
    }

    #[test]
    fn rotation_is_normalised_and_bad_quaternions_mean_none() {
        let turn = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let scaled = Transform3D { rotation: (turn * 3.0).to_array(), ..Transform3D::default() };
        let (a, valid) = scaled.checked_affine();
        assert!(valid);
        assert!(a.transform_vector3(Vec3::X).abs_diff_eq(Vec3::NEG_Z, 1e-6));
        for bad in [[0.0; 4], [f32::NAN, 0.0, 0.0, 1.0], [f32::INFINITY, 0.0, 0.0, 1.0]] {
            let (a, valid) = Transform3D { rotation: bad, ..Transform3D::default() }.checked_affine();
            assert!(!valid);
            assert_eq!(a, Affine3A::IDENTITY);
        }
    }
}
