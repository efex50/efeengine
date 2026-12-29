//! 2D positional audio (A.9): the model, the ECS components and the per-voice state the
//! [`Audio`](crate::Audio) resource keeps. For 3D positional audio see [`spatial3d`](crate::spatial3d).
//!
//! # Model
//!
//! Positions are world units of the 2D engine space (pixels at camera zoom 1). With the listener
//! at `L` (rotation `r`, counter-clockwise radians) and a source at `S`:
//!
//! * `d = |S - L|`.
//! * **Attenuation** with [`Spatial::min_distance`] `m` and [`Spatial::max_distance`] `M`, and
//!   [`Spatial::rolloff_factor`] `k`:
//!   * `d <= m`: gain 1 for both models.
//!   * [`Rolloff::Inverse`] (OpenAL "inverse distance clamped"): `m / (m + k (min(d, M) - m))`.
//!     Gain stops falling beyond `M`, it does not reach 0.
//!   * [`Rolloff::Linear`]: `1 - k (min(d, M) - m) / (M - m)` clamped to 0..=1. With `k = 1` it is
//!     silent from `M` on.
//!   * [`Rolloff::Exponential`] (OpenAL "exponent distance clamped"): `(min(d, M) / m) ^ -k`,
//!     clamped to 0..=1. Gain stops falling beyond `M`, it does not reach 0.
//! * **Pan**: the source's offset on the listener's right axis divided by `max(d, m)`, in -1..=1
//!   (the sine of the angle to the facing direction). A source level with the listener (above or
//!   below) is centred, one far to the side is hard panned, and inside `m` the pan grows linearly,
//!   so a source passing through the listener does not jump from one ear to the other. The mixer
//!   applies it with the same pan law as `set_pan`, added to the voice's own pan.
//!
//! The result is sent to the mixer as a separate *spatial* pan and gain per voice
//! ([`AudioCommand::SetSpatial`](crate::AudioCommand)): both are ramped (20 ms) and multiply with
//! the user's volume and add to the user's pan, so `set_volume` / `set_pan` are never overwritten.
//!
//! # ECS
//!
//! * [`AudioListener`] marks the listener entity. Its `GlobalTransform` (or `Transform`) is used;
//!   with several, the lowest entity id wins. With none the active 2D `Camera` is the listener;
//!   with neither, positional voices are not spatialised (pan 0, gain 1).
//! * [`AudioEmitter`] on an entity with a transform follows that position for its `voice`. Set
//!   `voice` after `Audio::play` (or spawn the emitter with the voice from `Audio::play_at`).
//!   Despawning the entity leaves the voice at its last mix.
//!
//! The `audio_spatial` system (`PostUpdate`, after transform propagation) reads both every frame.
//! Positions can also be set directly with [`Audio::set_voice_position`](crate::Audio), which is
//! what `audio.set_position` of scripts does.

use std::collections::HashMap;

use efeengine_core::prelude::Vec2;

use crate::types::VoiceId;

/// How the gain falls with distance (see the module docs).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Rolloff {
    #[default]
    Inverse,
    Linear,
    /// OpenAL exponent distance clamped: `(min(d, max) / min) ^ -factor`.
    Exponential,
}

/// Distance model of one emitter.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spatial {
    /// Up to this distance the voice is at full gain and the pan scales down towards the centre.
    pub min_distance: f32,
    /// The distance after which the gain does not fall any further.
    pub max_distance: f32,
    pub rolloff: Rolloff,
    /// Steepness: 1 is the plain model, 0 disables attenuation, 2 falls twice as fast.
    pub rolloff_factor: f32,
}

impl Spatial {
    pub const DEFAULT: Spatial = Spatial { min_distance: 100.0, max_distance: 1000.0, rolloff: Rolloff::Inverse, rolloff_factor: 1.0 };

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

    /// Valid values: finite fields replaced by the defaults, `min_distance >= 0.001`,
    /// `max_distance > min_distance`, `rolloff_factor >= 0`.
    pub fn sanitized(self) -> Self {
        let d = Self::DEFAULT;
        let f = |v: f32, d: f32| if v.is_finite() { v } else { d };
        let min = f(self.min_distance, d.min_distance).max(0.001);
        let max = f(self.max_distance, d.max_distance).max(min + 0.001);
        Self { min_distance: min, max_distance: max, rolloff: self.rolloff, rolloff_factor: f(self.rolloff_factor, 1.0).max(0.0) }
    }

    /// Gain (0..=1) at distance `d`.
    pub fn gain_at(&self, d: f32) -> f32 {
        let s = self.sanitized();
        let d = if d.is_finite() { d.max(0.0) } else { s.max_distance };
        if d <= s.min_distance {
            return 1.0;
        }
        let dc = d.min(s.max_distance);
        let g = match s.rolloff {
            Rolloff::Inverse => s.min_distance / (s.min_distance + s.rolloff_factor * (dc - s.min_distance)),
            Rolloff::Linear => 1.0 - s.rolloff_factor * (dc - s.min_distance) / (s.max_distance - s.min_distance),
            Rolloff::Exponential => (dc / s.min_distance).powf(-s.rolloff_factor),
        };
        if g.is_finite() { g.clamp(0.0, 1.0) } else { 0.0 }
    }
}

impl Default for Spatial {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The listener's place: position and rotation (counter-clockwise radians, 0 = facing +y with
/// "right" = +x).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct ListenerPose {
    pub position: Vec2,
    pub rotation: f32,
}

/// `(pan, gain)` of a source at `source` for a listener at `listener`.
pub fn spatial_mix(listener: ListenerPose, source: Vec2, spatial: &Spatial) -> (f32, f32) {
    let s = spatial.sanitized();
    let off = source - listener.position;
    let d = off.length();
    if !d.is_finite() {
        return (0.0, 0.0);
    }
    let (sin, cos) = listener.rotation.sin_cos();
    // Component of the offset along the listener's right axis (cos r, sin r).
    let right = off.x * cos + off.y * sin;
    let pan = (right / d.max(s.min_distance)).clamp(-1.0, 1.0);
    (pan, s.gain_at(d))
}

/// Marks the entity whose position is the listener (see the module docs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioListener;

/// A positional sound source following its entity's transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioEmitter {
    /// The voice to spatialise; `None` (or a finished voice) does nothing.
    pub voice: Option<VoiceId>,
    pub spatial: Spatial,
}

impl AudioEmitter {
    pub fn new(voice: VoiceId) -> Self {
        Self { voice: Some(voice), spatial: Spatial::DEFAULT }
    }
    pub fn with_spatial(mut self, spatial: Spatial) -> Self {
        self.spatial = spatial;
        self
    }
}

impl Default for AudioEmitter {
    fn default() -> Self {
        Self { voice: None, spatial: Spatial::DEFAULT }
    }
}

/// One positional voice.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Source {
    pub position: Vec2,
    pub spatial: Spatial,
    /// What the mixer was last told.
    pub sent: Option<(f32, f32)>,
}

#[derive(Default)]
pub(crate) struct SpatialState {
    pub listener: Option<ListenerPose>,
    pub default: Option<Spatial>,
    pub sources: HashMap<VoiceId, Source>,
}

impl SpatialState {
    pub fn default_spatial(&self) -> Spatial {
        self.default.unwrap_or(Spatial::DEFAULT)
    }

    /// The mix of a source now (not spatialised without a listener).
    pub fn mix(&self, position: Vec2, spatial: &Spatial) -> (f32, f32) {
        match self.listener {
            Some(l) => spatial_mix(l, position, spatial),
            None => (0.0, 1.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: ListenerPose = ListenerPose { position: Vec2::ZERO, rotation: 0.0 };
    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn inverse_rolloff() {
        let s = Spatial::new(10.0, 100.0);
        assert_eq!(s.gain_at(0.0), 1.0);
        assert_eq!(s.gain_at(10.0), 1.0);
        assert!(near(s.gain_at(20.0), 0.5));
        assert!(near(s.gain_at(40.0), 10.0 / 40.0));
        // beyond the maximum it stops falling
        assert!(near(s.gain_at(100.0), 0.1));
        assert!(near(s.gain_at(5000.0), 0.1));
        // the factor makes it steeper, 0 turns it off
        assert!(near(s.rolloff_factor(2.0).gain_at(20.0), 10.0 / 30.0));
        assert_eq!(s.rolloff_factor(0.0).gain_at(90.0), 1.0);
    }

    #[test]
    fn linear_rolloff_reaches_zero_at_max() {
        let s = Spatial::new(10.0, 110.0).rolloff(Rolloff::Linear);
        assert_eq!(s.gain_at(10.0), 1.0);
        assert!(near(s.gain_at(60.0), 0.5));
        assert!(near(s.gain_at(110.0), 0.0));
        assert_eq!(s.gain_at(1e9), 0.0);
        assert!(near(s.rolloff_factor(0.5).gain_at(110.0), 0.5));
    }

    #[test]
    fn pan_follows_the_horizontal_offset() {
        let s = Spatial::new(10.0, 1000.0);
        let mix = |p: Vec2| spatial_mix(ORIGIN, p, &s);
        assert!(near(mix(Vec2::new(100.0, 0.0)).0, 1.0));
        assert!(near(mix(Vec2::new(-100.0, 0.0)).0, -1.0));
        assert!(near(mix(Vec2::new(0.0, 100.0)).0, 0.0), "straight ahead is centred");
        assert!(near(mix(Vec2::new(0.0, -100.0)).0, 0.0));
        let diag = mix(Vec2::new(100.0, 100.0)).0;
        assert!(near(diag, std::f32::consts::FRAC_1_SQRT_2));
        // Inside the minimum distance the pan scales down; on the listener it is centred.
        assert!(near(mix(Vec2::new(5.0, 0.0)).0, 0.5));
        assert_eq!(mix(Vec2::ZERO), (0.0, 1.0));
    }

    #[test]
    fn the_listener_rotation_turns_the_pan() {
        let s = Spatial::new(10.0, 1000.0);
        // Listener turned 90 degrees counter-clockwise: its right axis is world +y.
        let l = ListenerPose { position: Vec2::new(50.0, 50.0), rotation: std::f32::consts::FRAC_PI_2 };
        assert!(near(spatial_mix(l, Vec2::new(50.0, 150.0), &s).0, 1.0));
        assert!(near(spatial_mix(l, Vec2::new(150.0, 50.0), &s).0, 0.0));
    }

    #[test]
    fn exponential_rolloff_clamps_at_min_and_max() {
        let s = Spatial::new(10.0, 100.0).rolloff(Rolloff::Exponential);
        assert_eq!(s.gain_at(0.0), 1.0);
        assert_eq!(s.gain_at(10.0), 1.0);
        assert!(near(s.gain_at(20.0), 0.5));
        assert!(near(s.gain_at(40.0), 0.25));
        assert!(near(s.gain_at(100.0), 0.1));
        assert!(near(s.gain_at(5000.0), 0.1));
        assert!(near(s.rolloff_factor(2.0).gain_at(20.0), 0.25));
        assert_eq!(s.rolloff_factor(0.0).gain_at(90.0), 1.0);
    }

    #[test]
    fn bad_values_are_sanitized() {
        let s = Spatial { min_distance: f32::NAN, max_distance: -5.0, rolloff: Rolloff::Linear, rolloff_factor: f32::INFINITY }.sanitized();
        assert!(s.min_distance > 0.0 && s.max_distance > s.min_distance && s.rolloff_factor.is_finite());
        let (pan, gain) = spatial_mix(ORIGIN, Vec2::new(f32::NAN, 0.0), &Spatial::DEFAULT);
        assert_eq!((pan, gain), (0.0, 0.0));
    }
}
