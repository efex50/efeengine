//! Deterministic RNG, spawn clock (rate accumulator + burst queue) and range helpers shared
//! between 2D and 3D particle emitters.
//!
//! This module has no dependency on `efeengine-core` so `efeengine-render3d` can depend on it
//! with `default-features = false`.

/// Returns `v` if finite, otherwise `0.0`.
pub fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Returns `v` if finite and strictly positive, otherwise `0.0`.
pub fn non_neg_or_zero(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

/// Returns `v` if finite and strictly positive, otherwise `0.0`.
pub fn positive_or_zero(v: f32) -> f32 {
    non_neg_or_zero(v)
}

/// Returns `(a, b)` ordered ascending (`lo <= hi`).
pub fn ordered_pair(a: f32, b: f32) -> (f32, f32) {
    if a <= b { (a, b) } else { (b, a) }
}

/// SplitMix64 step (deterministic across native and wasm32).
pub fn next_u64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Samples a uniform `f32` in `[0.0, 1.0)` from `state`.
pub fn next_unit_f32(state: &mut u64) -> f32 {
    ((next_u64(state) >> 40) as f32) * (1.0 / (1u32 << 24) as f32)
}

/// Samples a uniform value in `[lo, hi]` using `lo + (hi - lo) * next_unit_f32(state)`.
pub fn sample_range(state: &mut u64, lo: f32, hi: f32) -> f32 {
    lo + (hi - lo) * next_unit_f32(state)
}

/// Spawn counts produced by one call to [`SpawnClock::advance`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpawnBatch {
    /// Number of queued burst particles to spawn at sub-age `0.0`.
    pub burst_count: usize,
    /// Number of continuous-rate particles to spawn across the step.
    pub rate_count: usize,
    /// Effective finite positive rate used for sub-age calculation (`0.0` when disabled).
    pub rate: f64,
    /// Fractional spawn remainder carried into the next step.
    pub remainder: f64,
}

impl SpawnBatch {
    /// Total requested particles (`burst_count + rate_count`, saturating).
    pub fn total(self) -> usize {
        self.burst_count.saturating_add(self.rate_count)
    }

    /// Sub-age (seconds elapsed inside the step) of the `k`-th rate-spawned particle.
    pub fn rate_sub_age(self, k: usize) -> f32 {
        if self.rate > 0.0 { (((self.rate_count - 1 - k) as f64 + self.remainder) / self.rate) as f32 } else { 0.0 }
    }
}

/// Per-emitter deterministic PRNG state, fractional rate accumulator and burst queue.
#[derive(Clone, Debug)]
pub struct SpawnClock {
    accumulator: f64,
    pending_burst: u32,
    rng_state: u64,
    initialized_rng: bool,
}

impl SpawnClock {
    /// Creates a new spawn clock seeded lazily from `seed` on its first active step.
    pub fn new(seed: u64) -> Self {
        Self { accumulator: 0.0, pending_burst: 0, rng_state: seed, initialized_rng: false }
    }

    /// Ensures the PRNG has been initialised from `seed` at least once.
    pub fn ensure_rng(&mut self, seed: u64) {
        if !self.initialized_rng {
            self.rng_state = seed;
            self.initialized_rng = true;
        }
    }

    /// Queues `count` burst particles, saturating and clamping to `max_cap`.
    pub fn queue_burst(&mut self, count: u32, max_cap: usize) {
        self.pending_burst = self.pending_burst.saturating_add(count).min(max_cap as u32);
    }

    /// Clears the pending burst count and rate accumulator without touching the PRNG state.
    pub fn clear_pending(&mut self) {
        self.accumulator = 0.0;
        self.pending_burst = 0;
    }

    /// Clears pending bursts and accumulator, and resets the PRNG state to `seed`.
    pub fn clear(&mut self, seed: u64) {
        self.accumulator = 0.0;
        self.pending_burst = 0;
        self.rng_state = seed;
        self.initialized_rng = true;
    }

    /// Drains pending bursts and advances the rate accumulator over `dt` seconds.
    ///
    /// Hostile `rate` or accumulated counts are sanitised and clamped to `cap`.
    pub fn advance(&mut self, dt: f32, rate: f32, cap: usize) -> SpawnBatch {
        let burst_count = (self.pending_burst as usize).min(cap);
        self.pending_burst = 0;
        let rate = if rate.is_finite() && rate > 0.0 { f64::from(rate) } else { 0.0 };
        let (rate_count, rem) = if rate > 0.0 {
            let prev = if self.accumulator.is_finite() && self.accumulator >= 0.0 { self.accumulator } else { 0.0 };
            let acc = prev + rate * f64::from(dt);
            if acc.is_finite() {
                let whole = acc.floor();
                let rem = if acc <= 1e15 { acc - whole } else { 0.0 };
                (whole.min(cap as f64) as usize, rem)
            } else {
                (cap, 0.0)
            }
        } else {
            (0, 0.0)
        };
        self.accumulator = rem;
        SpawnBatch { burst_count, rate_count, rate, remainder: rem }
    }

    /// Returns a mutable reference to the raw SplitMix64 state.
    pub fn rng_state_mut(&mut self) -> &mut u64 {
        &mut self.rng_state
    }

    /// Samples a uniform `f32` in `[0.0, 1.0)`.
    pub fn next_unit_f32(&mut self) -> f32 {
        next_unit_f32(&mut self.rng_state)
    }

    /// Samples a uniform value in `[lo, hi]`.
    pub fn sample_range(&mut self, lo: f32, hi: f32) -> f32 {
        sample_range(&mut self.rng_state, lo, hi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic_and_bounded() {
        let mut a = 42u64;
        let mut b = 42u64;
        for _ in 0..1024 {
            let va = next_unit_f32(&mut a);
            let vb = next_unit_f32(&mut b);
            assert_eq!(va.to_bits(), vb.to_bits());
            assert!((0.0..1.0).contains(&va));
        }
        let mut c = 0u64;
        let v = sample_range(&mut c, 2.0, 5.0);
        assert!((2.0..=5.0).contains(&v));
    }

    #[test]
    fn helpers_sanitize_hostile_values() {
        assert_eq!(finite_or_zero(f32::NAN), 0.0);
        assert_eq!(finite_or_zero(f32::INFINITY), 0.0);
        assert_eq!(finite_or_zero(-3.5), -3.5);
        assert_eq!(non_neg_or_zero(-2.0), 0.0);
        assert_eq!(non_neg_or_zero(f32::NAN), 0.0);
        assert_eq!(positive_or_zero(f32::NEG_INFINITY), 0.0);
        assert_eq!(non_neg_or_zero(4.0), 4.0);
        assert_eq!(ordered_pair(5.0, 2.0), (2.0, 5.0));
        assert_eq!(ordered_pair(1.0, 3.0), (1.0, 3.0));
    }

    #[test]
    fn clock_accumulates_sub_ages_clamps_bursts_and_resets() {
        let mut c = SpawnClock::new(7);
        c.queue_burst(u32::MAX, 16);
        let b1 = c.advance(0.1, 15.0, 16);
        assert_eq!(b1.burst_count, 16);
        assert_eq!(b1.rate_count, 1);
        assert_eq!(b1.total(), 17);
        assert!((b1.remainder - 0.5).abs() < 1e-6);
        let sub0 = b1.rate_sub_age(0);
        assert!((sub0 - (0.5 / 15.0) as f32).abs() < 1e-6);

        let b2 = c.advance(0.1, 15.0, 16);
        assert_eq!(b2.burst_count, 0);
        assert_eq!(b2.rate_count, 2);
        assert!(b2.rate_sub_age(0) > b2.rate_sub_age(1));

        let hostile = c.advance(1.0, f32::INFINITY, 10);
        assert_eq!(hostile.rate_count, 0);
        let huge = c.advance(1e300_f64 as f32, f32::MAX, 10);
        assert!(huge.rate_count <= 10);

        c.ensure_rng(7);
        let first = c.next_unit_f32().to_bits();
        c.queue_burst(5, 10);
        c.clear(7);
        assert_eq!(c.next_unit_f32().to_bits(), first);
        assert_eq!(c.advance(0.1, 0.0, 10).total(), 0);
    }
}
