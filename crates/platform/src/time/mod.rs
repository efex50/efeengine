//! Clocks and timers. Native uses `std::time`; the browser uses `performance.now()` plus the time
//! origin, so instants taken in different workers are comparable.

#[cfg(not(target_family = "wasm"))]
mod native;
#[cfg(target_family = "wasm")]
mod web;

use std::{
    ops::{Add, AddAssign, Sub},
    time::Duration,
};

use crate::{Request, Result};

#[cfg(not(target_family = "wasm"))]
use native as imp;
#[cfg(target_family = "wasm")]
use web as imp;

/// A monotonic point in time.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Instant(
    /// Time since an arbitrary fixed origin.
    Duration,
);

impl Instant {
    pub fn now() -> Self {
        Self(imp::monotonic())
    }
    pub fn elapsed(self) -> Duration {
        Self::now().saturating_duration_since(self)
    }
    pub fn saturating_duration_since(self, earlier: Self) -> Duration {
        self.0.saturating_sub(earlier.0)
    }
    pub fn checked_duration_since(self, earlier: Self) -> Option<Duration> {
        self.0.checked_sub(earlier.0)
    }
}

impl Add<Duration> for Instant {
    type Output = Instant;
    fn add(self, d: Duration) -> Instant {
        Instant(self.0 + d)
    }
}
impl AddAssign<Duration> for Instant {
    fn add_assign(&mut self, d: Duration) {
        self.0 += d;
    }
}
impl Sub for Instant {
    type Output = Duration;
    /// Saturates at zero, like `std`.
    fn sub(self, earlier: Instant) -> Duration {
        self.saturating_duration_since(earlier)
    }
}

/// Milliseconds since the Unix epoch (wall clock; may jump).
pub fn unix_millis() -> Result<u64> {
    imp::unix_millis()
}

/// Completes after at least `duration`.
pub fn delay(duration: Duration) -> Result<Request<()>> {
    imp::delay(duration)
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[test]
    fn instants_advance() {
        let a = Instant::now();
        std::thread::sleep(Duration::from_millis(10));
        let b = Instant::now();
        assert!(b - a >= Duration::from_millis(10));
        assert_eq!(a - b, Duration::ZERO);
        assert_eq!(a.checked_duration_since(b), None);
        assert!(unix_millis().unwrap() > 1_600_000_000_000);
    }

    #[test]
    fn delays_fire_in_deadline_order() {
        let start = Instant::now();
        let long = delay(Duration::from_millis(80)).unwrap();
        let mut short = delay(Duration::from_millis(20)).unwrap();
        assert!(short.try_take().is_none());
        short.wait().unwrap();
        assert!(start.elapsed() >= Duration::from_millis(20));
        assert!(start.elapsed() < Duration::from_millis(80));
        long.wait().unwrap();
        assert!(start.elapsed() >= Duration::from_millis(80));
    }
}
