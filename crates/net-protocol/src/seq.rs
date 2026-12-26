//! Wrapping `u32` sequence numbers and ticks (serial number arithmetic).

/// `a - b` as a signed distance; correct while the two are less than 2^31 apart.
pub fn seq_diff(a: u32, b: u32) -> i32 {
    a.wrapping_sub(b) as i32
}

/// Whether `a` comes after `b`.
pub fn seq_newer(a: u32, b: u32) -> bool {
    seq_diff(a, b) > 0
}

/// Rejects duplicate and very old sequence numbers (a 64-wide sliding window).
#[derive(Debug, Clone, Default)]
pub struct ReplayWindow {
    newest: u32,
    seen: u64,
    started: bool,
}

impl ReplayWindow {
    /// `true` the first time `seq` is offered, `false` for a duplicate or one that fell out of
    /// the window.
    pub fn accept(&mut self, seq: u32) -> bool {
        if !self.started {
            *self = Self { newest: seq, seen: 1, started: true };
            return true;
        }
        let d = seq_diff(seq, self.newest);
        if d > 0 {
            self.seen = if d >= 64 { 1 } else { (self.seen << d) | 1 };
            self.newest = seq;
            return true;
        }
        let back = d.unsigned_abs();
        if back >= 64 || self.seen & (1 << back) != 0 {
            return false;
        }
        self.seen |= 1 << back;
        true
    }
}
