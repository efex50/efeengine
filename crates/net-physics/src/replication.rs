//! Opt-in markers and replicated pose components for authoritative multiplayer physics.

use efeengine_core::prelude::script_component;

use crate::config::{canon_angle, canon_finite, canon_quat, canon_vec3, lerp_angle, slerp_quat};

/// Opt-in server marker for entities whose authoritative physics pose is captured into
/// [`NetworkPose2d`] or [`NetworkPose3d`] and replicated to clients.
///
/// Entities without this marker are ignored by pose capture, so games pay nothing for un-networked
/// or cosmetic bodies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkBody;

/// Marker identifying a kinematic character entity driven by `CharacterMotor2d` or
/// `CharacterMotor3d` prediction and visual correction smoothing on the owning client.
///
/// On the server, entities with this marker sync their motor pose to `Transform` / `Transform3D`.
/// On the client, attach this marker to the owning player's avatar to enable decaying correction
/// offsets on `GlobalTransform` / `GlobalTransform3D` (other replicated entities carrying a motor
/// still mirror their pose directly into `Transform` / `Transform3D`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PredictedCharacter;

/// Marker for purely local cosmetic physics bodies (debris, ragdolls, client particles).
///
/// Entities carrying this marker are never captured by authoritative pose replication and never
/// overwritten by remote pose presentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CosmeticPhysics;

/// Replicated 2D world-space pose captured after the server physics step (16 bytes on the wire).
///
/// Always register this component with [`Replicate::INTERPOLATED`](efeengine_multiplayer::Replicate::INTERPOLATED)
/// and [`interpolate_pose_2d`] (handled automatically by [`NetPhysics2dPlugin`](crate::NetPhysics2dPlugin)).
/// Do **not** mark dynamic rigid-body transforms as `PREDICTED`: multiplayer replay only re-runs
/// the registered simulation callback, not the full Rapier step.
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct NetworkPose2d {
    /// World-space X position.
    pub x: f32,
    /// World-space Y position.
    pub y: f32,
    /// World-space rotation in radians, canonicalized to `(-PI, PI]`.
    pub angle: f32,
    /// Incremented on teleports, respawns, or jumps above `teleport_distance` so clients snap
    /// instead of interpolating across unrelated positions.
    pub discontinuity: u32,
}

impl NetworkPose2d {
    /// Construct a canonicalized 2D pose.
    pub fn new(x: f32, y: f32, angle: f32, discontinuity: u32) -> Self {
        Self { x: canon_finite(x), y: canon_finite(y), angle: canon_angle(angle), discontinuity }
    }

    /// Return a canonicalized copy (no `-0.0`, non-finite coerced to `0.0`, angle wrapped).
    pub fn canonicalized(self) -> Self {
        Self::new(self.x, self.y, self.angle, self.discontinuity)
    }

    /// Bitwise equality (avoids treating `-0.0 == +0.0` inconsistently or ignoring NaN).
    #[inline]
    pub fn same_bits(self, other: Self) -> bool {
        self.x.to_bits() == other.x.to_bits()
            && self.y.to_bits() == other.y.to_bits()
            && self.angle.to_bits() == other.angle.to_bits()
            && self.discontinuity == other.discontinuity
    }
}

/// Replicated 3D world-space pose captured after the server physics step (32 bytes on the wire).
///
/// Always register this component with [`Replicate::INTERPOLATED`](efeengine_multiplayer::Replicate::INTERPOLATED)
/// and [`interpolate_pose_3d`] (handled automatically by [`NetPhysics3dPlugin`](crate::NetPhysics3dPlugin)).
/// Do **not** mark dynamic rigid-body transforms as `PREDICTED`: multiplayer replay only re-runs
/// the registered simulation callback, not the full Rapier step.
#[script_component]
#[derive(Debug, PartialEq)]
pub struct NetworkPose3d {
    /// World-space position `[x, y, z]`.
    pub position: [f32; 3],
    /// World-space unit rotation quaternion `[x, y, z, w]` in canonical positive hemisphere.
    pub rotation: [f32; 4],
    /// Incremented on teleports, respawns, or jumps above `teleport_distance` so clients snap
    /// instead of interpolating across unrelated positions.
    pub discontinuity: u32,
}

impl Default for NetworkPose3d {
    fn default() -> Self {
        Self { position: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], discontinuity: 0 }
    }
}

impl NetworkPose3d {
    /// Construct a canonicalized 3D pose (identity quaternion if `rotation` is zero or non-finite).
    pub fn new(position: [f32; 3], rotation: [f32; 4], discontinuity: u32) -> Self {
        Self { position: canon_vec3(position), rotation: canon_quat(rotation), discontinuity }
    }

    /// Return a canonicalized copy.
    pub fn canonicalized(self) -> Self {
        Self::new(self.position, self.rotation, self.discontinuity)
    }

    /// Bitwise equality on position, canonical quaternion, and discontinuity counter.
    #[inline]
    pub fn same_bits(self, other: Self) -> bool {
        self.position.iter().zip(other.position).all(|(a, b)| a.to_bits() == b.to_bits())
            && self.rotation.iter().zip(other.rotation).all(|(a, b)| a.to_bits() == b.to_bits())
            && self.discontinuity == other.discontinuity
    }
}

/// Typed interpolator for [`NetworkPose2d`]: linear position, shortest-arc angle, and instant
/// snap whenever `discontinuity` changes or any input is non-finite.
pub fn interpolate_pose_2d(a: NetworkPose2d, b: NetworkPose2d, t: f32) -> NetworkPose2d {
    let b_ok = b.x.is_finite() && b.y.is_finite() && b.angle.is_finite();
    let a_ok = a.x.is_finite() && a.y.is_finite() && a.angle.is_finite();
    if !t.is_finite() || t >= 1.0 || a.discontinuity != b.discontinuity || !a_ok || !b_ok {
        return b.canonicalized();
    }
    if t <= 0.0 {
        return a.canonicalized();
    }
    NetworkPose2d {
        x: canon_finite(a.x + (b.x - a.x) * t),
        y: canon_finite(a.y + (b.y - a.y) * t),
        angle: lerp_angle(a.angle, b.angle, t),
        discontinuity: a.discontinuity,
    }
}

/// Typed interpolator for [`NetworkPose3d`]: linear position, normalized shortest-path slerp
/// quaternion (invalid/zero quaternions replaced with identity), and instant snap whenever
/// `discontinuity` changes or any position component is non-finite.
pub fn interpolate_pose_3d(a: NetworkPose3d, b: NetworkPose3d, t: f32) -> NetworkPose3d {
    let a_pos_ok = a.position.iter().all(|v| v.is_finite());
    let b_pos_ok = b.position.iter().all(|v| v.is_finite());
    if !t.is_finite() || t >= 1.0 || a.discontinuity != b.discontinuity || !a_pos_ok || !b_pos_ok {
        return b.canonicalized();
    }
    if t <= 0.0 {
        return a.canonicalized();
    }
    NetworkPose3d {
        position: canon_vec3([
            a.position[0] + (b.position[0] - a.position[0]) * t,
            a.position[1] + (b.position[1] - a.position[1]) * t,
            a.position[2] + (b.position[2] - a.position[2]) * t,
        ]),
        rotation: slerp_quat(a.rotation, b.rotation, t),
        discontinuity: a.discontinuity,
    }
}
