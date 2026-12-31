//! Configuration, errors and canonical math helpers shared by 2D and 3D network physics.

use std::f32::consts::{PI, TAU};
use std::time::Duration;

use efeengine_core::engine::components::{Transform3D, interpolate_transform_3d};
use thiserror::Error;

/// Authority mode for a dimension's network physics plugin.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PhysicsNetMode {
    /// Server simulates physics and replicates authoritative poses; clients interpolate them.
    #[default]
    Authoritative,
    /// Authoritative body replication plus opt-in prediction for the local kinematic character
    /// against a static collision world. (Currently implemented for `dim2`.)
    PredictLocalCharacter,
}

/// Settings shared by [`NetPhysics2dPlugin`](crate::NetPhysics2dPlugin) and
/// [`NetPhysics3dPlugin`](crate::NetPhysics3dPlugin).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NetPhysicsConfig {
    /// Authority/prediction mode. Defaults to [`PhysicsNetMode::Authoritative`].
    pub mode: PhysicsNetMode,
    /// Maximum ticks to extrapolate when snapshots stop arriving (reserved; `0` disables).
    pub max_extrapolation_ticks: u8,
    /// World-space distance above which pose capture bumps `discontinuity` so clients snap instead
    /// of interpolating, and above which a predicted character correction snaps immediately.
    pub teleport_distance: f32,
    /// Half-life for decaying a predicted character's visual correction offset
    /// (`keep = 0.5^(dt / correction_time)`). `Duration::ZERO` snaps corrections immediately.
    pub correction_time: Duration,
}

impl Default for NetPhysicsConfig {
    fn default() -> Self {
        Self {
            mode: PhysicsNetMode::Authoritative,
            max_extrapolation_ticks: 0,
            teleport_distance: 64.0,
            correction_time: Duration::from_millis(80),
        }
    }
}

impl NetPhysicsConfig {
    /// Authoritative dynamic-body replication only.
    pub fn authoritative() -> Self {
        Self::default()
    }

    /// Authoritative replication plus local kinematic character prediction (`dim2`).
    pub fn predict_local_character() -> Self {
        Self { mode: PhysicsNetMode::PredictLocalCharacter, ..Self::default() }
    }

    /// Override [`teleport_distance`](Self::teleport_distance) (world units).
    pub fn with_teleport_distance(mut self, distance: f32) -> Self {
        self.teleport_distance = if distance.is_finite() && distance >= 0.0 { distance } else { 0.0 };
        self
    }

    /// Override [`correction_time`](Self::correction_time) (visual offset half-life).
    pub fn with_correction_time(mut self, time: Duration) -> Self {
        self.correction_time = time;
        self
    }
}

/// Errors returned by network physics helpers and static collision builders.
#[derive(Debug, Error)]
pub enum NetPhysicsError {
    #[error("non-finite value in {0}")]
    NonFinite(&'static str),
    #[error("invalid quaternion in {0}")]
    InvalidQuaternion(&'static str),
    #[error("invalid {name}: {reason}")]
    InvalidValue { name: &'static str, reason: &'static str },
    #[error("multiplayer error: {0}")]
    Net(#[from] efeengine_multiplayer::NetError),
    #[cfg(feature = "dim2")]
    #[error("2D physics error: {0}")]
    Physics2D(#[from] efeengine_physics2d::Physics2DError),
    #[cfg(feature = "dim3")]
    #[error("3D physics error: {0}")]
    Physics3D(#[from] efeengine_physics3d::Physics3DError),
}

/// Normalize `-0.0` to `+0.0` while keeping other values unchanged.
#[inline]
pub(crate) fn canon_f32(v: f32) -> f32 {
    if v == 0.0 { 0.0 } else { v }
}

/// Replace non-finite values with `0.0` and normalize `-0.0` to `+0.0`.
#[inline]
pub(crate) fn canon_finite(v: f32) -> f32 {
    if v.is_finite() { canon_f32(v) } else { 0.0 }
}

/// Wrap an angle in radians into `(-PI, PI]` and normalize `-0.0` to `+0.0`.
#[inline]
pub(crate) fn canon_angle(angle: f32) -> f32 {
    if !angle.is_finite() {
        return 0.0;
    }
    let wrapped = (angle + PI).rem_euclid(TAU) - PI;
    let wrapped = if wrapped <= -PI { PI } else { wrapped };
    canon_f32(wrapped)
}

/// Canonicalize a `[f32; 3]` vector: replace non-finite elements with `0.0` and normalize `-0.0`.
#[inline]
pub(crate) fn canon_vec3(v: [f32; 3]) -> [f32; 3] {
    [canon_finite(v[0]), canon_finite(v[1]), canon_finite(v[2])]
}

/// Canonicalize an `[x, y, z, w]` quaternion: reject zero/non-finite quaternions (returning
/// identity `[0, 0, 0, 1]`), normalize, enforce the positive canonical hemisphere (so `q` and `-q`
/// produce identical wire bytes), and normalize `-0.0` to `+0.0`.
pub(crate) fn canon_quat(q: [f32; 4]) -> [f32; 4] {
    let len2 = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if !(1e-12..f32::MAX).contains(&len2) {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let mut out = if (len2 - 1.0).abs() <= 1e-6 {
        q
    } else {
        let inv = len2.sqrt().recip();
        [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
    };
    let neg = out[3] < 0.0 || (out[3] == 0.0 && (out[2] < 0.0 || (out[2] == 0.0 && (out[1] < 0.0 || (out[1] == 0.0 && out[0] < 0.0)))));
    if neg {
        out = [-out[0], -out[1], -out[2], -out[3]];
    }
    [canon_f32(out[0]), canon_f32(out[1]), canon_f32(out[2]), canon_f32(out[3])]
}

/// Shortest-arc blend between two angles in radians.
#[inline]
pub(crate) fn lerp_angle(a: f32, b: f32, t: f32) -> f32 {
    let diff = (b - a + PI).rem_euclid(TAU) - PI;
    canon_angle(a + diff * t)
}

/// Normalized shortest-path slerp between two `[x, y, z, w]` quaternions, reusing core's
/// [`interpolate_transform_3d`] validation and slerp implementation.
pub(crate) fn slerp_quat(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let ta = Transform3D { position: [0.0; 3], rotation: a, scale: [1.0; 3] };
    let tb = Transform3D { position: [0.0; 3], rotation: b, scale: [1.0; 3] };
    canon_quat(interpolate_transform_3d(ta, tb, t).rotation)
}

/// Exponential decay factor keeping `0.5` after `half_life`.
#[cfg(feature = "dim2")]
#[inline]
pub(crate) fn decay_factor(dt: f32, half_life: Duration) -> f32 {
    let hl = half_life.as_secs_f32();
    if !dt.is_finite() || dt <= 0.0 {
        return 1.0;
    }
    if !hl.is_finite() || hl <= 0.0 {
        return 0.0;
    }
    0.5_f32.powf(dt / hl)
}
