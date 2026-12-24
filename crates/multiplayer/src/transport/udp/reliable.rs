//! The reliable ordered stream of one connection: sequence numbers, a cumulative ack plus a
//! bitfield of what arrived after it, resends on an RTT based timeout with backoff, and bounded
//! send and receive windows.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use efeengine_platform::time::Instant;

/// Segments in flight, and how far ahead of the next expected one the receiver keeps data.
const WINDOW: usize = 64;
const INITIAL_RTO: Duration = Duration::from_millis(250);
const MIN_RTO: Duration = Duration::from_millis(50);
const MAX_RTO: Duration = Duration::from_secs(1);
/// A segment unacknowledged for this long ends the connection.
const GIVE_UP: Duration = Duration::from_secs(10);

struct Segment {
    seq: u32,
    data: Arc<[u8]>,
    first_sent: Instant,
    sent: Instant,
    tries: u32,
    acked: bool,
}

pub struct Reliable {
    next_seq: u32,
    in_flight: VecDeque<Segment>,
    pending: VecDeque<Arc<[u8]>>,
    /// Smoothed round trip time and its variation.
    rtt: Option<(Duration, Duration)>,
    expected: u32,
    /// Slot `i` holds segment `expected + i`.
    received: VecDeque<Option<Arc<[u8]>>>,
    /// Something arrived that the peer has not been told about.
    pub ack_due: bool,
}

impl Reliable {
    /// `rtt`: the round trip measured by the handshake, if it was.
    pub fn new(rtt: Option<Duration>) -> Self {
        Self { rtt: rtt.map(|r| (r, r / 2)), ..Self::starting_at(0) }
    }

    fn starting_at(seq: u32) -> Self {
        Self {
            next_seq: seq,
            in_flight: VecDeque::new(),
            pending: VecDeque::new(),
            rtt: None,
            expected: seq,
            received: std::iter::repeat_with(|| None).take(WINDOW).collect(),
            ack_due: false,
        }
    }

    /// `false` if `max_pending` segments already wait for the window.
    pub fn queue(&mut self, data: Arc<[u8]>, max_pending: usize) -> bool {
        if self.pending.len() >= max_pending {
            return false;
        }
        self.pending.push_back(data);
        true
    }

    /// Nothing left to deliver to the peer.
    pub fn idle(&self) -> bool {
        self.pending.is_empty() && self.in_flight.is_empty()
    }

    fn rto(&self) -> Duration {
        self.rtt.map_or(INITIAL_RTO, |(srtt, var)| (srtt + (var * 4).max(Duration::from_millis(20))).clamp(MIN_RTO, MAX_RTO))
    }

    /// The segments to put on the wire now: timed out ones and new ones the window has room for.
    /// `None` once the peer has stopped answering.
    pub fn due(&mut self, now: Instant) -> Option<Vec<(u32, Arc<[u8]>)>> {
        let rto = self.rto();
        // later segments arriving first is reordering up to about this long
        let overtaken = self.rtt.map_or(INITIAL_RTO, |(srtt, var)| srtt + var);
        let mut out = Vec::new();
        let mut later_acked = 0;
        let head = self.in_flight.iter().find(|s| !s.acked).map(|s| s.seq);
        let tail = self.in_flight.iter().rfind(|s| !s.acked).map(|s| s.seq);
        for s in self.in_flight.iter_mut().rev() {
            if s.acked {
                later_acked += 1;
                continue;
            }
            let age = now - s.sent;
            // no backoff for the first unacknowledged segment, which holds everything up, and
            // the last, whose loss nothing sent after it can reveal
            let backoff = if [head, tail].contains(&Some(s.seq)) { 0 } else { (s.tries - 1).min(2) };
            let timeout = (rto * (1 << backoff)).min(MAX_RTO);
            // three later segments arriving means this one is very likely lost
            if age >= timeout || (later_acked >= 3 && age >= overtaken) {
                if now - s.first_sent >= GIVE_UP {
                    return None;
                }
                s.tries += 1;
                s.sent = now;
                out.push((s.seq, s.data.clone()));
            }
        }
        out.reverse();
        while self.in_flight.len() < WINDOW {
            let Some(data) = self.pending.pop_front() else { break };
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            out.push((seq, data.clone()));
            self.in_flight.push_back(Segment { seq, data, first_sent: now, sent: now, tries: 1, acked: false });
        }
        Some(out)
    }

    /// Everything still unacknowledged, for a last attempt before closing.
    pub fn unacked(&self) -> impl Iterator<Item = (u32, &[u8])> {
        self.in_flight.iter().filter(|s| !s.acked).map(|s| (s.seq, &*s.data))
    }

    /// The peer has everything before `ack`, and segment `ack + 1 + i` where bit `i` is set.
    pub fn on_ack(&mut self, ack: u32, bits: u64, now: Instant) {
        let base = self.in_flight.front().map_or(self.next_seq, |s| s.seq);
        let count = ack.wrapping_sub(base) as usize;
        if count > self.in_flight.len() {
            return; // old, or about data never sent
        }
        let mut sample: Option<Duration> = None;
        // a resent segment's ack does not say which copy it answers
        let mut measure = |s: &Segment| {
            if !s.acked && s.tries == 1 {
                // the shortest: the others may have waited for an earlier ack that was lost
                let age = now - s.sent;
                sample = Some(sample.map_or(age, |least| least.min(age)));
            }
        };
        for s in self.in_flight.drain(..count) {
            measure(&s);
        }
        for (i, s) in self.in_flight.iter_mut().skip(1).enumerate().take(64) {
            if bits & (1 << i) != 0 {
                measure(s);
                s.acked = true;
            }
        }
        if let Some(sample) = sample {
            self.rtt = Some(match self.rtt {
                None => (sample, sample / 2),
                Some((srtt, var)) => ((srtt * 7 + sample) / 8, (var * 3 + srtt.abs_diff(sample)) / 4),
            });
        }
    }

    /// Take one received segment and append what is now in order to `out`.
    pub fn on_data(&mut self, seq: u32, data: &[u8], out: &mut Vec<Arc<[u8]>>) {
        self.ack_due = true;
        let offset = seq.wrapping_sub(self.expected) as usize;
        let Some(slot) = self.received.get_mut(offset) else { return };
        slot.get_or_insert_with(|| Arc::from(data));
        while let Some(data) = self.received.front_mut().and_then(Option::take) {
            out.push(data);
            self.received.pop_front();
            self.received.push_back(None);
            self.expected = self.expected.wrapping_add(1);
        }
    }

    pub fn ack(&self) -> (u32, u64) {
        let mut bits = 0;
        for (i, slot) in self.received.iter().skip(1).enumerate() {
            bits |= u64::from(slot.is_some()) << i;
        }
        (self.expected, bits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivers_in_order_across_sequence_wrap() {
        let start = u32::MAX - 20;
        let (mut a, mut b) = (Reliable::starting_at(start), Reliable::starting_at(start));
        for i in 0..200u32 {
            assert!(a.queue(Arc::from(i.to_le_bytes()), 1000));
        }
        let mut now = Instant::now();
        let mut got = Vec::new();
        let mut round = 0;
        while !a.idle() {
            let segments = a.due(now).expect("alive");
            assert!(segments.len() <= WINDOW);
            // every third one is lost, the rest arrive backwards
            for (i, (seq, data)) in segments.iter().enumerate().rev() {
                if (i + round) % 3 != 0 {
                    b.on_data(*seq, data, &mut got);
                }
            }
            let (ack, bits) = b.ack();
            a.on_ack(ack, bits, now);
            now += MAX_RTO;
            round += 1;
            assert!(round < 100);
        }
        let got: Vec<u32> = got.iter().map(|d| u32::from_le_bytes((**d).try_into().unwrap())).collect();
        assert_eq!(got, (0..200).collect::<Vec<_>>());
    }

    #[test]
    fn a_silent_peer_ends_the_stream_and_the_queue_is_bounded() {
        let mut a = Reliable::new(None);
        for _ in 0..4 {
            assert!(a.queue(Arc::from([0]), 4));
        }
        assert!(!a.queue(Arc::from([0]), 4));
        let mut now = Instant::now();
        let dead = (0..100).any(|_| {
            now += MAX_RTO;
            a.due(now).is_none()
        });
        assert!(dead);
    }
}
