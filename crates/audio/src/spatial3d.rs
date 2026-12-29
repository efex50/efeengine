//! 3D positional audio: the distance/occlusion model, pure attenuation and pan functions, the
//! 3D ECS components and the per-voice state kept inside [`Audio`](crate::Audio).
//!
//! # Model
//!
//! Right-handed 3D space (+Y up), matching `Transform3D` and perspective `Camera`: at identity
//! rotation a listener faces local `-Z` (`forward = -Z`) with `right = +X`. With the listener at
//! `L` and a source at `S`:
//!
//! * `off = S - L`, `d = |off|`.
//! * **Distance attenuation** uses [`Rolloff`] (`Inverse`, `Linear`, or `Exponential`) with
//!   [`Spatial3D::min_distance`], [`Spatial3D::max_distance`], and [`Spatial3D::rolloff_factor`],
//!   reusing [`Spatial::gain_at`].
//! * **Occlusion** (optional, `0..=1`): lowers gain with [`occlusion_gain`] (`1.0` at `0`, `0.25`
//!   at `1`, about -12 dB) and applies a per-voice RBJ biquad low-pass filter sweeping
//!   log-frequency from 20 kHz down to 400 Hz ([`occlusion_cutoff_hz`]). Because the pure-Rust
//!   mixer runs identically on native (SDL3), headless, and web (AudioWorklet), occlusion works
//!   the same on all backends (including wasm32).
//! * **Stereo pan**: `dot(off, right_unit) / max(d, min_distance)` clamped to `-1..=1`. Beyond
//!   `min_distance` this equals `dot(direction, right_unit)`. Inside `min_distance` (including
//!   `d == 0`, listener exactly at the source) pan scales linearly to `0` with no NaN and no
//!   sudden left/right flip.
//!
//! Updates reach the mixer as ramped commands (`SPATIAL_RAMP_FRAMES`, 20 ms at 48 kHz), stacking
//! on the voice's own `set_volume` / `set_pan` without clicks.
//!
//! # ECS and camera fallback
//!
//! * [`AudioListener3D`] marks the 3D listener entity (lowest entity id wins), reading
//!   `GlobalTransform3D` or else `Transform3D`.
//! * Without any `AudioListener3D`, the active perspective `Camera` (`Camera::PERSPECTIVE &&
//!   active != 0`, lowest entity id) is used as the 3D listener, reading `GlobalTransform3D` /
//!   `Transform3D` or lifting its 2D `GlobalTransform` / `Transform` when no 3D transform is
//!   attached (matching `crates/core`'s renderer).
//! * 2D and 3D listeners are tracked independently: when a scene has both an active 2D camera and
//!   an active 3D camera, 2D emitters / `play_at` follow the 2D listener and 3D emitters /
//!   `play_at_3d` follow the 3D listener. Neither overrides the other.
//! * [`AudioEmitter3D`] follows its entity's `GlobalTransform3D` (or `Transform3D`) for `voice`.
//!   Despawning the entity stops updating its position, leaving the voice at its last world
//!   position (and last mix while the listener stays still).
//! * One-shot voices started with [`Audio::play_at_3d`](crate::Audio::play_at_3d) are tracked
//!   until [`AudioEvent::Finished`](crate::AudioEvent::Finished), so they follow a moving or
//!   turning listener while they play.

use std::collections::HashMap;

use efeengine_core::math::{Affine3A, Quat, Vec3};

use crate::{
    spatial::{Rolloff, Spatial},
    types::VoiceId,
};

/// Minimum gain multiplier applied at full occlusion (`occlusion == 1.0`, about -12 dB).
const OCCLUSION_MIN_GAIN: f32 = 0.25;

/// Distance and optional occlusion model of a 3D emitter.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spatial3D {
    /// Up to this distance distance-attenuation is 1.0 and pan scales down towards the centre.
    pub min_distance: f32,
    /// The distance after which gain does not fall any further.
    pub max_distance: f32,
    pub rolloff: Rolloff,
    /// Steepness: 1 is the plain model, 0 disables distance attenuation, 2 falls twice as fast.
    pub rolloff_factor: f32,
    /// Optional occlusion in `0..=1` (0 = unobstructed, 1 = fully muffled behind an obstacle).
    pub occlusion: Option<f32>,
}

impl Spatial3D {
    /// Default 3D distance model in world units (meters): 1 to 50, inverse rolloff, no occlusion.
    pub const DEFAULT: Spatial3D =
        Spatial3D { min_distance: 1.0, max_distance: 50.0, rolloff: Rolloff::Inverse, rolloff_factor: 1.0, occlusion: None };

    pub fn new(min_distance: f32, max_distance: f32) -> Self {
        Self { min_distance, max_distance, ..Self::DEFAULT }
    }

    pub fn rolloff(mut self, rolloff: Rolloff) -> Self {
        self.rolloff = rolloff;
        self
    }

    pub fn rolloff_factor(mut self, k: f32) -> Self {
        self.rolloff_factor = k;
        self
    }

    /// Sets occlusion in `0..=1` (lowers gain and drives the per-voice low-pass filter).
    pub fn occlusion(mut self, occlusion: f32) -> Self {
        self.occlusion = Some(occlusion);
        self
    }

    /// Clears occlusion (`None`).
    pub fn without_occlusion(mut self) -> Self {
        self.occlusion = None;
        self
    }

    /// Valid values: finite fields replaced by defaults, `min_distance >= 0.001`,
    /// `max_distance > min_distance`, `rolloff_factor >= 0`, and `Some(occ)` clamped to `0..=1`
    /// (non-finite becomes `0`).
    pub fn sanitized(self) -> Self {
        let base = Spatial {
            min_distance: self.min_distance,
            max_distance: self.max_distance,
            rolloff: self.rolloff,
            rolloff_factor: self.rolloff_factor,
        }
        .sanitized();
        let occlusion = self.occlusion.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
        Self {
            min_distance: base.min_distance,
            max_distance: base.max_distance,
            rolloff: base.rolloff,
            rolloff_factor: base.rolloff_factor,
            occlusion,
        }
    }

    /// Effective occlusion amount in `0..=1` (`0.0` when `None` or non-finite).
    pub fn effective_occlusion(&self) -> f32 {
        self.occlusion.filter(|v| v.is_finite()).map_or(0.0, |v| v.clamp(0.0, 1.0))
    }

    /// Distance attenuation only (ignoring occlusion) at distance `d`, in `0..=1`.
    pub fn distance_gain(&self, d: f32) -> f32 {
        let s = self.sanitized();
        Spatial { min_distance: s.min_distance, max_distance: s.max_distance, rolloff: s.rolloff, rolloff_factor: s.rolloff_factor }
            .gain_at(d)
    }

    /// Combined gain (distance attenuation times occlusion gain) at distance `d`, in `0..=1`.
    pub fn gain_at(&self, d: f32) -> f32 {
        attenuation_3d(d, self)
    }
}

impl Default for Spatial3D {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl From<Spatial> for Spatial3D {
    fn from(s: Spatial) -> Self {
        Self {
            min_distance: s.min_distance,
            max_distance: s.max_distance,
            rolloff: s.rolloff,
            rolloff_factor: s.rolloff_factor,
            occlusion: None,
        }
    }
}

/// The 3D listener's pose: world position and `right` / `forward` basis vectors (right-handed,
/// +Y up; identity faces `-Z` with `right = +X`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ListenerPose3D {
    pub position: Vec3,
    pub right: Vec3,
    pub forward: Vec3,
}

impl ListenerPose3D {
    pub fn new(position: Vec3, right: Vec3, forward: Vec3) -> Self {
        Self { position, right, forward }
    }

    /// Builds a pose from world `position` and quaternion `rotation` (`+X` right, `-Z` forward).
    /// Zero or non-finite quaternions count as no rotation (matching `Transform3D`).
    pub fn from_rotation(position: Vec3, rotation: Quat) -> Self {
        let len2 = rotation.length_squared();
        let q = if (1e-12..f32::MAX).contains(&len2) { rotation * len2.sqrt().recip() } else { Quat::IDENTITY };
        Self { position, right: q * Vec3::X, forward: q * Vec3::NEG_Z }
    }

    /// Extracts position and orthonormal `right` / `forward` from a world affine transform
    /// (scale and mirroring removed, matching `camera_matrices_3d`). Returns `None` if the
    /// transform is degenerate or non-finite.
    pub fn from_affine(world: Affine3A) -> Option<Self> {
        let position = Vec3::from(world.translation);
        let forward = world.transform_vector3(Vec3::NEG_Z).try_normalize()?;
        let up = world.transform_vector3(Vec3::Y).try_normalize()?;
        let right = forward.cross(up);
        if !position.is_finite() || right.length_squared() <= 1e-10 {
            return None;
        }
        Some(Self { position, right: right.normalize(), forward })
    }

    /// True when position, right and forward are all finite.
    pub fn is_finite(&self) -> bool {
        self.position.is_finite() && self.right.is_finite() && self.forward.is_finite()
    }
}

impl Default for ListenerPose3D {
    fn default() -> Self {
        Self { position: Vec3::ZERO, right: Vec3::X, forward: Vec3::NEG_Z }
    }
}

/// Gain multiplier (in `0.25..=1.0`) for occlusion in `0..=1` (non-finite treated as `0`).
pub fn occlusion_gain(occlusion: f32) -> f32 {
    let o = if occlusion.is_finite() { occlusion.clamp(0.0, 1.0) } else { 0.0 };
    1.0 - (1.0 - OCCLUSION_MIN_GAIN) * o
}

/// Low-pass cutoff frequency in Hz for occlusion in `0..=1` (20 kHz down to 400 Hz, log-scaled).
pub fn occlusion_cutoff_hz(occlusion: f32) -> f32 {
    crate::effects::occlusion_cutoff_hz(occlusion)
}

/// Total attenuation (0..=1) at `distance` for `spatial`: distance rolloff times occlusion gain.
pub fn attenuation_3d(distance: f32, spatial: &Spatial3D) -> f32 {
    let s = spatial.sanitized();
    let dist_gain =
        Spatial { min_distance: s.min_distance, max_distance: s.max_distance, rolloff: s.rolloff, rolloff_factor: s.rolloff_factor }
            .gain_at(distance);
    (dist_gain * occlusion_gain(s.effective_occlusion())).clamp(0.0, 1.0)
}

/// Stereo pan (-1..=1) of `source` relative to `listener` using `dot(direction, listener.right)`.
///
/// Within `min_distance` (including `source == listener.position`), pan scales linearly to `0` so
/// there is no NaN and no sudden left/right flip. Degenerate or non-finite inputs yield `0.0`.
pub fn pan_3d(listener: ListenerPose3D, source: Vec3, min_distance: f32) -> f32 {
    let min = if min_distance.is_finite() { min_distance.max(0.001) } else { Spatial3D::DEFAULT.min_distance };
    let off = source - listener.position;
    let d = off.length();
    if !d.is_finite() {
        return 0.0;
    }
    let Some(right) = listener.right.try_normalize() else { return 0.0 };
    let pan = off.dot(right) / d.max(min);
    if pan.is_finite() { pan.clamp(-1.0, 1.0) } else { 0.0 }
}

/// `(pan, gain)` of a 3D source at `source` for `listener`. Non-finite positions or distances
/// yield `(0.0, 0.0)`.
pub fn spatial_mix_3d(listener: ListenerPose3D, source: Vec3, spatial: &Spatial3D) -> (f32, f32) {
    let s = spatial.sanitized();
    let off = source - listener.position;
    let d = off.length();
    if !d.is_finite() {
        return (0.0, 0.0);
    }
    let pan = pan_3d(listener, source, s.min_distance);
    let gain = attenuation_3d(d, &s);
    (pan, gain)
}

/// Marks the entity whose 3D transform (`GlobalTransform3D` or `Transform3D`) is the 3D listener.
/// With several, the lowest entity id wins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioListener3D;

/// A 3D positional sound source following its entity's `GlobalTransform3D` (or `Transform3D`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioEmitter3D {
    /// The voice to spatialise; `None` (or a finished voice) does nothing.
    pub voice: Option<VoiceId>,
    pub spatial: Spatial3D,
}

impl AudioEmitter3D {
    pub fn new(voice: VoiceId) -> Self {
        Self { voice: Some(voice), spatial: Spatial3D::DEFAULT }
    }

    pub fn with_spatial(mut self, spatial: Spatial3D) -> Self {
        self.spatial = spatial;
        self
    }
}

impl Default for AudioEmitter3D {
    fn default() -> Self {
        Self { voice: None, spatial: Spatial3D::DEFAULT }
    }
}

/// One tracked 3D positional voice.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Source3D {
    pub position: Vec3,
    pub spatial: Spatial3D,
    /// Last `(pan, gain)` sent to the mixer.
    pub sent: Option<(f32, f32)>,
    /// Last occlusion value sent to the mixer.
    pub sent_occlusion: f32,
}

#[derive(Default)]
pub(crate) struct SpatialState3D {
    pub listener: Option<ListenerPose3D>,
    pub default: Option<Spatial3D>,
    pub sources: HashMap<VoiceId, Source3D>,
}

impl SpatialState3D {
    pub fn default_spatial(&self) -> Spatial3D {
        self.default.unwrap_or(Spatial3D::DEFAULT)
    }

    /// `(pan, gain, occlusion)` now; without a 3D listener the voice is not spatialised.
    pub fn mix(&self, position: Vec3, spatial: &Spatial3D) -> (f32, f32, f32) {
        match self.listener {
            Some(l) => {
                let (pan, gain) = spatial_mix_3d(l, position, spatial);
                (pan, gain, spatial.effective_occlusion())
            }
            None => (0.0, 1.0, 0.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn attenuation_supports_inverse_linear_exponential_and_occlusion() {
        let inv = Spatial3D::new(2.0, 20.0);
        assert_eq!(attenuation_3d(0.0, &inv), 1.0);
        assert_eq!(attenuation_3d(2.0, &inv), 1.0);
        assert!(near(attenuation_3d(4.0, &inv), 0.5));
        assert!(near(attenuation_3d(20.0, &inv), 0.1));
        assert!(near(attenuation_3d(500.0, &inv), 0.1));

        let lin = Spatial3D::new(2.0, 12.0).rolloff(Rolloff::Linear);
        assert_eq!(attenuation_3d(2.0, &lin), 1.0);
        assert!(near(attenuation_3d(7.0, &lin), 0.5));
        assert!(near(attenuation_3d(12.0, &lin), 0.0));
        assert_eq!(attenuation_3d(100.0, &lin), 0.0);

        let exp = Spatial3D::new(2.0, 20.0).rolloff(Rolloff::Exponential);
        assert_eq!(attenuation_3d(2.0, &exp), 1.0);
        assert!(near(attenuation_3d(4.0, &exp), 0.5));
        assert!(near(attenuation_3d(8.0, &exp), 0.25));
        assert!(near(attenuation_3d(20.0, &exp), 0.1));
        assert!(near(attenuation_3d(500.0, &exp), 0.1));

        // Occlusion lowers gain and cutoff monotonically.
        assert_eq!(occlusion_gain(0.0), 1.0);
        assert!(near(occlusion_gain(0.5), 0.625));
        assert!(near(occlusion_gain(1.0), 0.25));
        assert!(occlusion_cutoff_hz(0.0) > occlusion_cutoff_hz(0.5));
        assert!(occlusion_cutoff_hz(0.5) > occlusion_cutoff_hz(1.0));
        let occ = inv.occlusion(1.0);
        assert!(near(occ.gain_at(4.0), 0.5 * 0.25));
    }

    #[test]
    fn pan_uses_dot_with_right_and_never_nans_at_origin() {
        let l = ListenerPose3D::default();
        assert!(near(pan_3d(l, Vec3::new(10.0, 0.0, 0.0), 1.0), 1.0));
        assert!(near(pan_3d(l, Vec3::new(-10.0, 0.0, 0.0), 1.0), -1.0));
        assert!(near(pan_3d(l, Vec3::new(0.0, 0.0, -10.0), 1.0), 0.0), "ahead");
        assert!(near(pan_3d(l, Vec3::new(0.0, 0.0, 10.0), 1.0), 0.0), "behind");
        assert!(near(pan_3d(l, Vec3::new(0.0, 10.0, 0.0), 1.0), 0.0), "above");
        assert!(near(pan_3d(l, Vec3::new(10.0, 0.0, -10.0), 1.0), std::f32::consts::FRAC_1_SQRT_2));
        // Inside min_distance pan ramps linearly; exactly on listener is (0, gain) with no NaN.
        assert!(near(pan_3d(l, Vec3::new(0.5, 0.0, 0.0), 1.0), 0.5));
        let (p, g) = spatial_mix_3d(l, Vec3::ZERO, &Spatial3D::DEFAULT);
        assert!(!p.is_nan() && !g.is_nan());
        assert_eq!((p, g), (0.0, 1.0));
    }

    #[test]
    fn rotated_basis_turns_the_pan_and_unnormalized_right_is_handled() {
        // Turned +90 deg around Y: faces -X, right is -Z.
        let l = ListenerPose3D::from_rotation(Vec3::new(5.0, 1.0, 2.0), Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        assert!(l.forward.abs_diff_eq(Vec3::NEG_X, 1e-5));
        assert!(l.right.abs_diff_eq(Vec3::NEG_Z, 1e-5));
        assert!(near(pan_3d(l, Vec3::new(5.0, 1.0, -8.0), 1.0), 1.0));
        assert!(near(pan_3d(l, Vec3::new(5.0, 1.0, 12.0), 1.0), -1.0));
        assert!(near(pan_3d(l, Vec3::new(-5.0, 1.0, 2.0), 1.0), 0.0));

        let scaled_right = ListenerPose3D::new(Vec3::ZERO, Vec3::new(4.0, 0.0, 0.0), Vec3::NEG_Z);
        assert!(near(pan_3d(scaled_right, Vec3::new(10.0, 0.0, 0.0), 1.0), 1.0));

        let affine = Affine3A::from_scale_rotation_translation(
            Vec3::new(3.0, 2.0, 5.0),
            Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2),
            Vec3::new(1.0, 2.0, 3.0),
        );
        let from_aff = ListenerPose3D::from_affine(affine).expect("valid affine");
        assert!(from_aff.position.abs_diff_eq(Vec3::new(1.0, 2.0, 3.0), 1e-5));
        assert!(from_aff.forward.abs_diff_eq(Vec3::X, 1e-5));
        assert!(from_aff.right.abs_diff_eq(Vec3::Z, 1e-5));
    }

    #[test]
    fn non_finite_and_degenerate_inputs_are_safe() {
        let s = Spatial3D {
            min_distance: f32::NAN,
            max_distance: -3.0,
            rolloff: Rolloff::Linear,
            rolloff_factor: f32::INFINITY,
            occlusion: Some(f32::NAN),
        }
        .sanitized();
        assert!(s.min_distance > 0.0 && s.max_distance > s.min_distance && s.rolloff_factor.is_finite());
        assert_eq!(s.effective_occlusion(), 0.0);
        assert_eq!(Spatial3D::DEFAULT.occlusion(5.0).sanitized().occlusion, Some(1.0));
        assert_eq!(Spatial3D::DEFAULT.occlusion(-2.0).sanitized().occlusion, Some(0.0));
        assert_eq!(occlusion_gain(f32::NAN), 1.0);
        assert_eq!(occlusion_gain(2.0), 0.25);
        assert_eq!(spatial_mix_3d(ListenerPose3D::default(), Vec3::new(f32::NAN, 0.0, 0.0), &Spatial3D::DEFAULT), (0.0, 0.0));
        assert_eq!(pan_3d(ListenerPose3D::new(Vec3::ZERO, Vec3::ZERO, Vec3::NEG_Z), Vec3::X * 5.0, 1.0), 0.0);
        assert!(ListenerPose3D::from_affine(Affine3A::from_scale(Vec3::new(1.0, 0.0, 1.0))).is_none());
        assert!(ListenerPose3D::from_rotation(Vec3::ZERO, Quat::from_array([0.0; 4])).right.abs_diff_eq(Vec3::X, 1e-6));
    }
}
