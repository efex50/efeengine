//! The game's input type and the server's per-client input buffer.

use std::collections::BTreeMap;

use efe_net_protocol::{Limits, Reader, WireError, Writer, seq_diff};

/// What a client sends every tick. Clients send only this: never state.
pub trait NetInput: Clone + Default + PartialEq + Send + Sync + 'static {
    fn encode(&self, w: &mut Writer);
    /// Decode; reject out-of-type values. Range and rate checks belong in the validator
    /// ([`NetAppExt::set_input_validator`](crate::NetAppExt::set_input_validator)).
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError>;

    /// Clear what must act in one tick only, such as "jump was pressed". Called on
    /// [`LocalInput`](crate::LocalInput) after a fixed step used it, and by the server before it
    /// repeats the last input for a tick whose input did not arrive. Held buttons and axes stay.
    ///
    /// Frames and fixed steps do not match: a frame may run no step or several. So set such a flag
    /// with `|=` when the button goes down and let this method clear it.
    fn clear_edges(&mut self) {}
}

/// Context of the server-side input validator.
pub struct InputInfo<'a, I> {
    pub client: u64,
    /// The tick the input is for.
    pub tick: u32,
    /// The input applied on the previous tick.
    pub previous: &'a I,
}

pub(crate) fn to_bytes<I: NetInput>(input: &I) -> Vec<u8> {
    let mut w = Writer::new();
    input.encode(&mut w);
    w.buf
}

pub(crate) fn from_bytes<I: NetInput>(bytes: &[u8]) -> Result<I, WireError> {
    let mut r = Reader::new(bytes);
    let input = I::decode(&mut r)?;
    r.finish()?;
    Ok(input)
}

/// How many missing ticks repeat the last input before it counts as released.
const REPEAT_TICKS: u32 = 30;

/// Inputs of one client, by the tick they apply to.
#[derive(Debug)]
pub(crate) struct InputBuffer<I> {
    pub pending: BTreeMap<u32, I>,
    pub last: I,
    missing: u32,
    pub newest: Option<u32>,
    pub rejected_window: u64,
    pub missed: u64,
}

impl<I: NetInput> Default for InputBuffer<I> {
    fn default() -> Self {
        Self { pending: BTreeMap::new(), last: I::default(), missing: 0, newest: None, rejected_window: 0, missed: 0 }
    }
}

impl<I: NetInput> InputBuffer<I> {
    /// Offer the input for `tick` while the server has simulated `now`.
    pub fn accept(&mut self, tick: u32, input: I, now: u32, limits: &Limits) {
        // the newest tick seen (even one outside the window) tells the client how far off it is
        if self.newest.is_none_or(|n| seq_diff(tick, n) > 0) {
            self.newest = Some(tick);
        }
        let ahead = seq_diff(tick, now);
        if ahead > limits.input_ahead as i32 || -ahead > limits.input_late as i32 {
            self.rejected_window += 1;
        } else if ahead > 0 {
            // the bound holds whether or not anyone takes: only ticks after `now` stay, and the
            // window has `input_ahead` of them
            self.pending.retain(|&t, _| seq_diff(t, now) > 0);
            // the first value for a tick wins: redundant copies cannot change it
            self.pending.entry(tick).or_insert(input);
        }
    }

    /// The input to simulate `tick` with. `None` if it did not arrive.
    pub fn take(&mut self, tick: u32) -> Option<I> {
        let found = self.pending.remove(&tick);
        self.pending.retain(|&t, _| seq_diff(t, tick) > 0);
        match found {
            Some(input) => {
                self.missing = 0;
                Some(input)
            }
            None => {
                self.missing += 1;
                self.missed += 1;
                if self.missing > REPEAT_TICKS {
                    self.last = I::default();
                } else {
                    self.last.clear_edges();
                }
                None
            }
        }
    }

    pub fn margin(&self, now: u32) -> i16 {
        self.newest.map_or(0, |n| seq_diff(n, now).clamp(i16::MIN.into(), i16::MAX.into()) as i16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Default, PartialEq, Debug)]
    struct B(u8);
    impl NetInput for B {
        fn encode(&self, w: &mut Writer) {
            w.u8(self.0);
        }
        fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
            r.u8().map(B)
        }
    }

    #[test]
    fn acceptance_window() {
        let limits = Limits::default();
        let mut b = InputBuffer::<B>::default();
        for tick in [91, 92, 100, 101, 104, 105] {
            b.accept(tick, B(tick as u8), 100, &limits);
        }
        assert_eq!(b.rejected_window, 2, "91 is 9 late, 105 is 5 ahead");
        assert_eq!(b.margin(100), 5);
        assert_eq!(b.take(101), Some(B(101)));
        b.accept(104, B(0), 101, &limits);
        assert_eq!(b.take(102), None);
        assert_eq!(b.take(104), Some(B(104)), "a later copy does not replace the first");
        assert_eq!(b.missed, 1);
    }

    #[test]
    fn inputs_nobody_takes_stay_within_the_window() {
        let limits = Limits::default();
        let mut b = InputBuffer::<B>::default();
        for now in 0..1000 {
            for tick in now..now + 8 {
                b.accept(tick, B(1), now, &limits);
            }
            assert!(b.pending.len() <= limits.input_ahead as usize, "{}", b.pending.len());
        }
    }

    #[test]
    fn held_input_is_released_after_silence() {
        let mut b = InputBuffer::<B> { last: B(5), ..Default::default() };
        for t in 1..=REPEAT_TICKS {
            b.take(t);
        }
        assert_eq!(b.last, B(5));
        b.take(REPEAT_TICKS + 1);
        assert_eq!(b.last, B(0));
    }

    #[derive(Clone, Default, PartialEq, Debug)]
    struct Edge {
        held: u8,
        pressed: u8,
    }
    impl NetInput for Edge {
        fn encode(&self, w: &mut Writer) {
            w.u8(self.held);
            w.u8(self.pressed);
        }
        fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
            Ok(Self { held: r.u8()?, pressed: r.u8()? })
        }
        fn clear_edges(&mut self) {
            self.pressed = 0;
        }
    }

    #[test]
    fn repeated_input_keeps_held_buttons_but_not_presses() {
        let mut b = InputBuffer::<Edge> { last: Edge { held: 1, pressed: 1 }, ..Default::default() };
        assert_eq!(b.take(1), None);
        assert_eq!(b.last, Edge { held: 1, pressed: 0 });
    }
}
