//! The linear gain ramp shared by the mixer and the bus effects.

/// A gain that moves linearly to `target` over `left` frames.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ramp {
    pub(crate) cur: f32,
    pub(crate) target: f32,
    pub(crate) left: u32,
}

impl Ramp {
    pub(crate) fn at(v: f32) -> Self {
        Self { cur: v, target: v, left: 0 }
    }

    pub(crate) fn to(&mut self, target: f32, frames: u32) {
        self.target = target;
        self.left = if target == self.cur { 0 } else { frames.max(1) };
        if self.left == 0 {
            self.cur = target;
        }
    }

    /// Moves `n` frames ahead and returns the values at the start and at the end of that span.
    pub(crate) fn advance(&mut self, n: u32) -> (f32, f32) {
        let start = self.cur;
        if self.left <= n {
            self.cur = self.target;
            self.left = 0;
        } else {
            self.cur += (self.target - self.cur) * (n as f32 / self.left as f32);
            self.left -= n;
        }
        (start, self.cur)
    }

    pub(crate) fn silent(&self) -> bool {
        self.left == 0 && self.cur == 0.0
    }
}
