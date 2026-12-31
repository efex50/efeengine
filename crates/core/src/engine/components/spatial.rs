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
        let (q, valid) = checked_quat(self.rotation);
        (Affine3A::from_scale_rotation_translation(Vec3::from_array(self.scale), q, Vec3::from_array(self.position)), valid)
    }
}

/// Normalise `rotation`; a zero or non-finite quaternion returns `Quat::IDENTITY` and `false`.
fn checked_quat(rotation: [f32; 4]) -> (Quat, bool) {
    let q = Quat::from_array(rotation);
    let len2 = q.length_squared();
    // NaN and infinity fail the range test too.
    let valid = (1e-12..f32::MAX).contains(&len2);
    if valid {
        let q = if (len2 - 1.0).abs() <= 1e-6 { q } else { q * len2.sqrt().recip() };
        (q, true)
    } else {
        (Quat::IDENTITY, false)
    }
}

/// Interpolate between two local 3D transforms: lerp `position` and `scale`, shortest-path slerp
/// `rotation` (normalising both quaternions first; a zero or non-finite quaternion counts as no
/// rotation). Non-finite `t` snaps to `b`; values outside `[0, 1]` are clamped.
pub fn interpolate_transform_3d(a: Transform3D, b: Transform3D, t: f32) -> Transform3D {
    if !t.is_finite() || t >= 1.0 {
        return Transform3D { position: b.position, rotation: checked_quat(b.rotation).0.to_array(), scale: b.scale };
    }
    if t <= 0.0 {
        return Transform3D { position: a.position, rotation: checked_quat(a.rotation).0.to_array(), scale: a.scale };
    }
    let position = Vec3::from_array(a.position).lerp(Vec3::from_array(b.position), t).to_array();
    let scale = Vec3::from_array(a.scale).lerp(Vec3::from_array(b.scale), t).to_array();
    let qa = checked_quat(a.rotation).0;
    let mut qb = checked_quat(b.rotation).0;
    if qa.dot(qb) < 0.0 {
        qb = -qb;
    }
    let s = qa.slerp(qb, t);
    let (rotation, valid) = checked_quat(s.to_array());
    let rotation = if valid { rotation } else { qb }.to_array();
    Transform3D { position, rotation, scale }
}

/// Opt-in render interpolation for a [`Transform3D`] updated in `FixedUpdate`.
///
/// Attach this component to an entity whose `Transform3D` moves in `FixedUpdate`. At the start of
/// each fixed step the engine snapshots the previous local pose; in `PostUpdate` the entity's
/// [`GlobalTransform3D`] is derived from [`interpolate_transform_3d`] between that snapshot and
/// the current `Transform3D` using [`Time::alpha`](crate::engine::time::Time::alpha). The
/// authoritative `Transform3D` is never modified.
///
/// No interpolation is performed before the first fixed step captures a baseline, after a
/// [`Parent`](super::Parent) change, after [`teleport`](Self::teleport), or when a translation
/// jump exceeds [`snap_distance`](Self::snap_distance).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PreviousTransform3D {
    /// Local transform captured at the start of the most recent fixed step.
    pub previous: Transform3D,
    /// Whether `previous` holds a usable baseline (`false` until the first fixed step or after
    /// [`teleport`](Self::teleport)).
    pub valid: bool,
    /// Effective 3D parent recorded alongside `previous`; a change snaps to the current pose.
    pub(crate) parent: Option<hecs::Entity>,
    /// Optional local-space translation threshold above which the rendered pose snaps instead of
    /// interpolating (`None` disables automatic teleport detection).
    pub snap_distance: Option<f32>,
}

impl PreviousTransform3D {
    /// Create a component seeded with `current`, awaiting the first fixed step before interpolating.
    pub fn new(current: Transform3D) -> Self {
        Self { previous: current, valid: false, parent: None, snap_distance: None }
    }

    /// Snap instead of interpolating when a single fixed step moves the local position farther
    /// than `distance`. Non-finite or negative values disable automatic snapping.
    pub fn with_snap_distance(mut self, distance: f32) -> Self {
        self.snap_distance = (distance.is_finite() && distance >= 0.0).then_some(distance);
        self
    }

    /// Skip interpolation until the next fixed step captures a new baseline (call after
    /// teleporting the entity).
    pub fn teleport(&mut self) {
        self.valid = false;
    }

    /// Effective 3D parent recorded alongside [`previous`](Self::previous).
    pub fn parent(&self) -> Option<hecs::Entity> {
        self.parent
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

    /// Move where the entity is presented, until the next propagation recomputes it. For
    /// systems after `order::TRANSFORM`; `Transform3D` is not changed.
    pub fn pre_transform(&mut self, by: Affine3A) {
        *self = Self::from_affine(by * self.affine());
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
    fn global_pre_transform_shifts_world_pose() {
        let mut g = GlobalTransform3D::from_affine(Affine3A::from_translation(Vec3::new(1.0, 2.0, 3.0)));
        g.pre_transform(Affine3A::from_translation(Vec3::new(-0.5, 4.0, 1.5)));
        assert!(g.position().abs_diff_eq(Vec3::new(0.5, 6.0, 4.5), 1e-6));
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

    #[test]
    fn interpolate_lerps_position_and_scale_and_takes_shortest_arc() {
        let a = Transform3D { position: [1.0, 2.0, 3.0], rotation: Quat::from_rotation_y(0.2).to_array(), scale: [1.0, 2.0, 4.0] };
        let qb = Quat::from_rotation_y(1.0);
        // Negate b's quaternion: identical rotation in the opposite hemisphere.
        let b = Transform3D { position: [5.0, -2.0, 11.0], rotation: (-qb).to_array(), scale: [3.0, 6.0, 8.0] };

        let mid = interpolate_transform_3d(a, b, 0.5);
        assert!(Vec3::from_array(mid.position).abs_diff_eq(Vec3::new(3.0, 0.0, 7.0), 1e-6));
        assert!(Vec3::from_array(mid.scale).abs_diff_eq(Vec3::new(2.0, 4.0, 6.0), 1e-6));
        let expected_q = Quat::from_rotation_y(0.6);
        let got_q = Quat::from_array(mid.rotation);
        assert!(got_q.dot(expected_q).abs() > 1.0 - 1e-6, "got {got_q:?}, expected {expected_q:?}");
        assert!((got_q.length() - 1.0).abs() < 1e-6);

        // Unnormalised inputs and nearly equal quaternions stay unit and finite.
        let unnorm_a = Transform3D { rotation: (Quat::from_rotation_x(0.01) * 5.0).to_array(), ..a };
        let unnorm_b = Transform3D { rotation: (Quat::from_rotation_x(0.0101) * -3.0).to_array(), ..b };
        let near = interpolate_transform_3d(unnorm_a, unnorm_b, 0.25);
        assert!(Quat::from_array(near.rotation).is_finite());
        assert!((Quat::from_array(near.rotation).length() - 1.0).abs() < 1e-6);

        // Clamping, non-finite t, and bad quaternions never produce NaN.
        assert_eq!(interpolate_transform_3d(a, b, -1.0).position, a.position);
        assert_eq!(interpolate_transform_3d(a, b, 2.0).position, b.position);
        assert_eq!(interpolate_transform_3d(a, b, f32::NAN).position, b.position);
        let bad = Transform3D { rotation: [0.0; 4], ..a };
        let res = interpolate_transform_3d(bad, b, 0.5);
        assert!(Quat::from_array(res.rotation).is_finite());
        assert!((Quat::from_array(res.rotation).length() - 1.0).abs() < 1e-6);

        let mut prev = PreviousTransform3D::new(a);
        assert_eq!(prev.parent(), None);
        prev.parent = Some(hecs::Entity::DANGLING);
        assert_eq!(prev.parent(), Some(hecs::Entity::DANGLING));
    }
}
