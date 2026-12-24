//! Lock-free single-producer single-consumer ring of interleaved f32 samples.
//!
//! The mixer thread writes, the output side (SDL callback, AudioWorklet) reads. The layout is what
//! the web worklet reads through `Uint32Array` + `Atomics` (step A.6): two free-running `u32`
//! indices in sample units, a power-of-two capacity, and the samples as `f32` bit patterns.
//!
//! There is no `unsafe`: samples are stored as `AtomicU32` bit patterns with relaxed ordering, and
//! the index stores/loads (`Release` / `Acquire`) publish them. That is exactly the ordering an
//! `UnsafeCell` ring would need, without having to argue about `Send`/`Sync`. `RingWriter` and
//! `RingReader` take `&mut self` and are not `Clone`, which enforces the single-producer /
//! single-consumer rule. [`RingStats::raw_layout`] gives the byte addresses of the buffer, the
//! indices and the counters for an external reader (the AudioWorklet); it is safe to call, only
//! the reading through those addresses is the caller's business.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

struct Shared {
    buf: Box<[AtomicU32]>,
    /// Capacity in samples minus one (the capacity is a power of two).
    mask: u32,
    channels: usize,
    /// Free-running write index (samples). Only the writer stores it.
    head: AtomicU32,
    /// Free-running read index (samples). Only the reader stores it.
    tail: AtomicU32,
    /// 32 bits so a worklet can bump it with `Atomics`; it wraps at 2^32.
    underruns: AtomicU32,
    /// Frames the output side consumed, data plus silence. Wraps at 2^32.
    output_frames: AtomicU32,
    /// Data frames actually read (mixed audio that reached the output). Wraps at 2^32.
    played_frames: AtomicU32,
}

impl Shared {
    fn capacity_samples(&self) -> u32 {
        self.mask + 1
    }
}

/// `capacity_frames` is rounded up to a power of two (in samples, so for a non power of two
/// channel count the capacity can be a little larger).
pub fn channel(capacity_frames: usize, channels: usize) -> (RingWriter, RingReader) {
    channel_at(capacity_frames, channels, 0)
}

fn channel_at(capacity_frames: usize, channels: usize, start: u32) -> (RingWriter, RingReader) {
    assert!(channels >= 1, "a ring needs at least one channel");
    let samples = capacity_frames.max(1).checked_mul(channels).and_then(usize::checked_next_power_of_two).expect("ring capacity overflow");
    assert!((1..=1usize << 31).contains(&samples), "ring capacity must fit the 32-bit indices");
    let shared = Arc::new(Shared {
        buf: (0..samples).map(|_| AtomicU32::new(0)).collect(),
        mask: (samples - 1) as u32,
        channels,
        head: AtomicU32::new(start),
        tail: AtomicU32::new(start),
        underruns: AtomicU32::new(0),
        output_frames: AtomicU32::new(0),
        played_frames: AtomicU32::new(0),
    });
    (RingWriter { shared: shared.clone() }, RingReader { shared, started: false })
}

pub struct RingWriter {
    shared: Arc<Shared>,
}

impl RingWriter {
    pub fn free_frames(&self) -> usize {
        let s = &*self.shared;
        let used = s.head.load(Ordering::Relaxed).wrapping_sub(s.tail.load(Ordering::Acquire));
        (s.capacity_samples() - used) as usize / s.channels
    }

    /// Writes as many whole frames as fit; returns the number of samples written.
    pub fn write(&mut self, samples: &[f32]) -> usize {
        let s = &*self.shared;
        let head = s.head.load(Ordering::Relaxed);
        let used = head.wrapping_sub(s.tail.load(Ordering::Acquire));
        let free = (s.capacity_samples() - used) as usize;
        let n = samples.len().min(free) / s.channels * s.channels;
        for (i, &x) in samples[..n].iter().enumerate() {
            s.buf[(head.wrapping_add(i as u32) & s.mask) as usize].store(x.to_bits(), Ordering::Relaxed);
        }
        if n > 0 {
            s.head.store(head.wrapping_add(n as u32), Ordering::Release);
        }
        n
    }

    pub fn stats(&self) -> RingStats {
        RingStats { shared: self.shared.clone() }
    }
}

pub struct RingReader {
    shared: Arc<Shared>,
    /// A read has returned data once; the silence before that is not an underrun.
    started: bool,
}

impl RingReader {
    pub fn available_frames(&self) -> usize {
        let s = &*self.shared;
        s.head.load(Ordering::Acquire).wrapping_sub(s.tail.load(Ordering::Relaxed)) as usize / s.channels
    }

    /// Reads whole frames into `out`; returns the number of samples read.
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        let s = &*self.shared;
        let tail = s.tail.load(Ordering::Relaxed);
        let avail = s.head.load(Ordering::Acquire).wrapping_sub(tail) as usize;
        let n = out.len().min(avail) / s.channels * s.channels;
        for (i, o) in out[..n].iter_mut().enumerate() {
            *o = f32::from_bits(s.buf[(tail.wrapping_add(i as u32) & s.mask) as usize].load(Ordering::Relaxed));
        }
        if n > 0 {
            s.tail.store(tail.wrapping_add(n as u32), Ordering::Release);
            s.played_frames.fetch_add((n / s.channels) as u32, Ordering::Relaxed);
            self.started = true;
        }
        n
    }

    /// Real-time path: copies what is there and fills the rest with silence. Returns true on an
    /// underrun, which is counted once per call, and only after a read has returned data once. A
    /// trailing partial frame in `out` is never data, so it is not an underrun either.
    pub fn read_or_silence(&mut self, out: &mut [f32]) -> bool {
        let n = self.read(out);
        out[n..].fill(0.0);
        let whole = out.len() / self.shared.channels * self.shared.channels;
        self.shared.output_frames.fetch_add((out.len() / self.shared.channels) as u32, Ordering::Relaxed);
        let underrun = n < whole && self.started;
        if underrun {
            self.shared.underruns.fetch_add(1, Ordering::Relaxed);
        }
        underrun
    }

    /// Adds to the counters for backends whose real output happens elsewhere and is reported back
    /// (the web fallback: the worklet reports what it consumed). Wrapping adds.
    pub fn count_output(&mut self, output_frames: u32, played_frames: u32, underruns: u32) {
        let s = &*self.shared;
        s.output_frames.fetch_add(output_frames, Ordering::Relaxed);
        s.played_frames.fetch_add(played_frames, Ordering::Relaxed);
        s.underruns.fetch_add(underruns, Ordering::Relaxed);
    }

    pub fn stats(&self) -> RingStats {
        RingStats { shared: self.shared.clone() }
    }
}

/// Byte addresses and sizes of a ring, for an external reader (the AudioWorklet through
/// `Uint32Array` / `Float32Array` views over the wasm memory and `Atomics`).
///
/// - Samples are `f32` bit patterns in `u32` slots: `capacity_samples` of them starting at `buf`.
///   Frames are interleaved, `channels` samples each. The capacity is a power of two, so the slot
///   of a free-running index `i` is `buf + 4 * (i & (capacity_samples - 1))`.
/// - `head` and `tail` are free-running `u32` sample indices (they wrap at 2^32; the queued samples
///   are `head.wrapping_sub(tail)`). The writer stores `head` with `Release` after the samples, the
///   reader stores `tail` with `Release` after it has read them.
/// - `underruns`, `output_frames` and `played_frames` are `u32` counters (wrapping), bumped by the
///   reader side with `Atomics.add`.
/// - An external reader must take over the reader role entirely: the Rust [`RingReader`] must not
///   be used any more, but it must be kept alive (or leaked) for as long as the external reader may
///   run.
/// - Every address stays valid while any handle of the ring lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawRingLayout {
    pub buf: usize,
    pub capacity_samples: u32,
    pub channels: u32,
    pub head: usize,
    pub tail: usize,
    pub underruns: usize,
    pub output_frames: usize,
    pub played_frames: usize,
}

/// A read-only view of the ring's counters, for any thread.
#[derive(Clone)]
pub struct RingStats {
    shared: Arc<Shared>,
}

impl RingStats {
    pub fn buffered_frames(&self) -> usize {
        let s = &*self.shared;
        let tail = s.tail.load(Ordering::Acquire);
        let used = s.head.load(Ordering::Acquire).wrapping_sub(tail);
        // The two loads are not one snapshot; never report more than the ring can hold.
        used.min(s.capacity_samples()) as usize / s.channels
    }

    pub fn capacity_frames(&self) -> usize {
        self.shared.capacity_samples() as usize / self.shared.channels
    }

    /// Underruns so far; the counter is 32 bits and wraps at 2^32, so take deltas with `wrapping_sub`.
    pub fn underruns(&self) -> u64 {
        self.shared.underruns.load(Ordering::Relaxed) as u64
    }

    pub fn channels(&self) -> usize {
        self.shared.channels
    }

    /// Frames the output side consumed, data and silence together; 32 bits, wraps at 2^32 (take
    /// deltas with `wrapping_sub`).
    pub fn output_frames(&self) -> u64 {
        self.shared.output_frames.load(Ordering::Relaxed) as u64
    }

    /// Data frames the output side actually read; same wrapping as [`underruns`](Self::underruns).
    pub fn played_frames(&self) -> u64 {
        self.shared.played_frames.load(Ordering::Relaxed) as u64
    }

    /// See [`RawRingLayout`].
    pub fn raw_layout(&self) -> RawRingLayout {
        let s = &*self.shared;
        RawRingLayout {
            buf: s.buf.as_ptr() as usize,
            capacity_samples: s.capacity_samples(),
            channels: s.channels as u32,
            head: &s.head as *const _ as usize,
            tail: &s.tail as *const _ as usize,
            underruns: &s.underruns as *const _ as usize,
            output_frames: &s.output_frames as *const _ as usize,
            played_frames: &s.played_frames as *const _ as usize,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_rounds_up_to_a_power_of_two() {
        let (w, r) = channel(100, 2);
        assert_eq!(w.free_frames(), 128);
        assert_eq!(r.stats().capacity_frames(), 128);
        assert_eq!(r.stats().channels(), 2);
    }

    #[test]
    fn wraps_over_many_cycles() {
        let (mut w, mut r) = channel(8, 2);
        let mut next = 0.0_f32;
        let mut expect = 0.0_f32;
        for cycle in 0..500 {
            let frames = 1 + cycle % 7;
            let data: Vec<f32> = (0..frames * 2)
                .map(|_| {
                    next += 1.0;
                    next
                })
                .collect();
            assert_eq!(w.write(&data), data.len());
            let mut out = vec![0.0; frames * 2];
            assert_eq!(r.read(&mut out), out.len());
            for x in out {
                expect += 1.0;
                assert_eq!(x, expect);
            }
        }
    }

    #[test]
    fn u32_index_wrap() {
        let (mut w, mut r) = channel_at(8, 2, u32::MAX - 5);
        let mut counter = 0.0_f32;
        let mut expect = 0.0_f32;
        for _ in 0..50 {
            let data: Vec<f32> = (0..10)
                .map(|_| {
                    counter += 1.0;
                    counter
                })
                .collect();
            assert_eq!(w.write(&data), 10);
            assert_eq!(r.available_frames(), 5);
            let mut out = [0.0; 10];
            assert_eq!(r.read(&mut out), 10);
            for x in out {
                expect += 1.0;
                assert_eq!(x, expect);
            }
        }
        assert_eq!(w.free_frames(), 8);
    }

    #[test]
    fn partial_write_when_full() {
        let (mut w, mut r) = channel(4, 2);
        let data: Vec<f32> = (0..12).map(|i| i as f32).collect();
        assert_eq!(w.write(&data), 8);
        assert_eq!(w.free_frames(), 0);
        assert_eq!(w.write(&data), 0);
        assert_eq!(r.stats().buffered_frames(), 4);
        let mut out = [0.0; 4];
        assert_eq!(r.read(&mut out), 4);
        assert_eq!(out, [0.0, 1.0, 2.0, 3.0]);
        assert_eq!(w.free_frames(), 2);
        assert_eq!(w.write(&data[8..]), 4);
    }

    #[test]
    fn only_whole_frames_move() {
        let (mut w, mut r) = channel(4, 3);
        // 7 samples = two whole frames and one stray sample.
        assert_eq!(w.write(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]), 6);
        assert_eq!(r.available_frames(), 2);
        let mut out = [0.0; 5];
        assert_eq!(r.read(&mut out), 3);
        assert_eq!(&out[..3], &[1.0, 2.0, 3.0]);
        let mut out = [0.0; 3];
        assert_eq!(r.read(&mut out), 3);
        assert_eq!(out, [4.0, 5.0, 6.0]);
        assert_eq!(r.read(&mut out), 0);
    }

    #[test]
    fn underruns_count_only_after_the_first_write() {
        let (mut w, mut r) = channel(16, 2);
        let mut out = [1.0; 8];
        assert!(!r.read_or_silence(&mut out));
        assert_eq!(out, [0.0; 8]);
        assert_eq!(r.stats().underruns(), 0);

        w.write(&[0.5; 4]);
        assert!(r.read_or_silence(&mut out));
        assert_eq!(&out[..4], &[0.5; 4]);
        assert_eq!(&out[4..], &[0.0; 4]);
        assert_eq!(r.stats().underruns(), 1);

        w.write(&[0.25; 8]);
        assert!(!r.read_or_silence(&mut out));
        assert_eq!(out, [0.25; 8]);
        assert_eq!(w.stats().underruns(), 1);
    }

    #[test]
    fn odd_out_length_is_not_an_underrun() {
        let (mut w, mut r) = channel(16, 2);
        w.write(&[0.5; 4]);
        let mut out = [9.0; 5];
        assert!(!r.read_or_silence(&mut out));
        assert_eq!(out, [0.5, 0.5, 0.5, 0.5, 0.0]);
        assert_eq!(r.stats().underruns(), 0);
    }

    #[test]
    fn no_false_startup_underrun_when_the_first_write_races() {
        for _ in 0..500 {
            let (mut w, mut r) = channel(64, 2);
            std::thread::scope(|sc| {
                sc.spawn(move || {
                    w.write(&[1.0; 128]);
                });
                let mut got = 0;
                let mut buf = [0.0_f32; 8];
                while got < 128 {
                    r.read_or_silence(&mut buf);
                    got += buf.iter().filter(|&&x| x == 1.0).count();
                    std::thread::yield_now();
                }
                // All 128 samples were there from the first publish: every read was full.
                assert_eq!(r.stats().underruns(), 0);
            });
        }
    }

    #[test]
    fn read_or_silence_counts_output_and_played_frames() {
        let (mut w, mut r) = channel(16, 2);
        let stats = r.stats();
        let mut out = [0.0; 8];
        r.read_or_silence(&mut out);
        assert_eq!((stats.output_frames(), stats.played_frames()), (4, 0));
        w.write(&[0.5; 4]);
        r.read_or_silence(&mut out);
        assert_eq!((stats.output_frames(), stats.played_frames()), (8, 2));
        // A stray trailing sample is not a whole frame.
        let mut odd = [0.0; 5];
        r.read_or_silence(&mut odd);
        assert_eq!((stats.output_frames(), stats.played_frames()), (10, 2));
    }

    #[test]
    fn read_counts_played_only() {
        let (mut w, mut r) = channel(16, 2);
        w.write(&[0.5; 8]);
        let mut out = [0.0; 6];
        assert_eq!(r.read(&mut out), 6);
        assert_eq!((r.stats().output_frames(), r.stats().played_frames()), (0, 3));
    }

    #[test]
    fn count_output_adds_and_wraps() {
        let (_w, mut r) = channel(16, 2);
        let stats = r.stats();
        r.count_output(100, 60, 2);
        r.count_output(5, 5, 0);
        assert_eq!((stats.output_frames(), stats.played_frames(), stats.underruns()), (105, 65, 2));
        r.count_output(u32::MAX, u32::MAX, u32::MAX);
        assert_eq!((stats.output_frames(), stats.played_frames(), stats.underruns()), (104, 64, 1));
    }

    #[test]
    fn raw_layout_describes_the_ring() {
        let (mut w, mut r) = channel(8, 2);
        let l = r.stats().raw_layout();
        assert_eq!((l.capacity_samples, l.channels), (16, 2));
        assert_eq!(l, w.stats().raw_layout());
        let counters = [l.head, l.tail, l.underruns, l.output_frames, l.played_frames];
        for (i, a) in counters.iter().enumerate() {
            assert_eq!(a % 4, 0);
            assert!(!(l.buf..l.buf + 4 * l.capacity_samples as usize).contains(a));
            for b in &counters[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(l.buf % 4, 0);
        // SAFETY: the addresses are live `AtomicU32`s of the ring, which `r` keeps alive.
        let at = |addr: usize| unsafe { &*(addr as *const AtomicU32) };
        w.write(&[1.0, 2.0, 3.0, 4.0]);
        assert_eq!((at(l.head).load(Ordering::Acquire), at(l.tail).load(Ordering::Acquire)), (4, 0));
        assert_eq!(at(l.buf + 4).load(Ordering::Relaxed), 2.0_f32.to_bits());
        let mut out = [0.0; 2];
        r.read(&mut out);
        assert_eq!(at(l.tail).load(Ordering::Acquire), 2);
        assert_eq!(at(l.played_frames).load(Ordering::Relaxed), 1);
    }

    #[test]
    fn two_thread_stress_is_contiguous() {
        const FRAMES: u32 = 200_000;
        let (mut w, mut r) = channel(64, 2);
        let writer = std::thread::spawn(move || {
            let mut next = 0_u32;
            while next < FRAMES {
                let n = (FRAMES - next).min(17);
                let data: Vec<f32> = (next..next + n).flat_map(|i| [i as f32, -(i as f32)]).collect();
                let mut off = 0;
                while off < data.len() {
                    let done = w.write(&data[off..]);
                    off += done;
                    if done == 0 {
                        std::thread::yield_now();
                    }
                }
                next += n;
            }
        });
        let mut expect = 0_u32;
        let mut buf = [0.0_f32; 40];
        while expect < FRAMES {
            let n = r.read(&mut buf);
            if n == 0 {
                std::thread::yield_now();
            }
            for frame in buf[..n].as_chunks::<2>().0 {
                assert_eq!(frame[0], expect as f32);
                assert_eq!(frame[1], -(expect as f32));
                expect += 1;
            }
        }
        writer.join().unwrap();
    }
}
