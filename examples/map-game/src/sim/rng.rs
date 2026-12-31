//! Deterministic integer PRNG (SplitMix64) and FNV-1a state hashing.
//!
//! No external dependencies and identical results on native and wasm32.

/// Deterministic pseudo-random number generator with serializable 64-bit state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rng {
    state: u64,
}

impl Rng {
    /// Creates a new generator from `seed`.
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Restores a generator from a previously saved [`state`](Self::state).
    pub fn from_state(state: u64) -> Self {
        Self { state }
    }

    /// Returns the raw internal state for saving and state hashing.
    pub fn state(self) -> u64 {
        self.state
    }

    /// Advances the generator and returns a well-mixed `u64`.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Returns a value in `0..bound` (returns `0` when `bound == 0`).
    pub fn next_bounded(&mut self, bound: u32) -> u32 {
        if bound == 0 {
            return 0;
        }
        let b = u64::from(bound);
        ((self.next_u64() as u128 * b as u128) >> 64) as u32
    }

    /// Returns a value in `low..high` (returns `low` when `high <= low`).
    pub fn range_u32(&mut self, low: u32, high: u32) -> u32 {
        if high <= low {
            return low;
        }
        low + self.next_bounded(high - low)
    }

    /// Returns `true` with probability `pct` percent (`0..=100`).
    pub fn chance_pct(&mut self, pct: u32) -> bool {
        if pct == 0 {
            return false;
        }
        if pct >= 100 {
            return true;
        }
        self.next_bounded(100) < pct
    }
}

/// Deterministic 64-bit FNV-1a hash of a string (independent of `std::collections::RandomState`).
pub fn fnv1a_str(s: &str) -> u64 {
    let mut h = Hasher::new();
    h.write_bytes(s.as_bytes());
    h.finish()
}

/// Mixes `seed` and a string key into a deterministic `u64` (used for per-country personality).
pub fn mix_seed_key(seed: u64, key: &str) -> u64 {
    let mut rng = Rng::new(seed ^ fnv1a_str(key));
    rng.next_u64()
}

/// Incremental 64-bit FNV-1a hasher for deterministic simulation snapshots.
#[derive(Debug, Clone, Copy)]
pub struct Hasher(u64);

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Hasher {
    const OFFSET: u64 = 0xCBF2_9CE4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01B3;

    pub fn new() -> Self {
        Self(Self::OFFSET)
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(Self::PRIME);
        }
        self.0 = h;
    }

    pub fn write_u8(&mut self, v: u8) {
        self.write_bytes(&[v]);
    }

    pub fn write_bool(&mut self, v: bool) {
        self.write_u8(u8::from(v));
    }

    pub fn write_u16(&mut self, v: u16) {
        self.write_bytes(&v.to_le_bytes());
    }

    pub fn write_i16(&mut self, v: i16) {
        self.write_bytes(&v.to_le_bytes());
    }

    pub fn write_u32(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }

    pub fn write_u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    pub fn finish(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic_and_bounded() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let saved = a.state();
        let next_a = a.next_u64();
        let mut c = Rng::from_state(saved);
        assert_eq!(c.next_u64(), next_a);

        for _ in 0..200 {
            let v = a.range_u32(85, 116);
            assert!((85..116).contains(&v));
        }
        assert!(!a.chance_pct(0));
        assert!(a.chance_pct(100));
    }

    #[test]
    fn hasher_distinguishes_inputs() {
        let mut a = Hasher::new();
        a.write_u32(1);
        a.write_u32(2);
        let mut b = Hasher::new();
        b.write_u32(2);
        b.write_u32(1);
        assert_ne!(a.finish(), b.finish());
        assert_eq!(fnv1a_str("TR"), fnv1a_str("TR"));
        assert_ne!(fnv1a_str("TR"), fnv1a_str("GR"));
    }
}
