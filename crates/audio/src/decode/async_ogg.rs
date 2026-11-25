//! Ogg playback over an asynchronous packet decoder (WebCodecs `AudioDecoder` on the web).
//!
//! Packets are submitted and the decoded output comes back later, in submit order and in any grouping,
//! so positions are tracked by summing output frames from a known start granule (the stream start, or
//! a seek page's `prev_granule`), like the non-priming path of the sync `OggStream`. The decoder
//! trims nothing (the web side passes the browser an `OpusHead` with pre-skip zeroed); this layer
//! applies pre-skip, the part before a seek target and the end trim.
//!
//! The codec is created lazily by its [`CodecSpec`](super::ogg_stream::CodecSpec) builder (no browser
//! objects exist before its first `submit`), because `prepare` runs on the main thread.

use std::sync::Arc;

use super::ogg::PacketReader;
use super::ogg_stream::ClipData;
use super::stream::{ClipInfo, DecodeError, PcmStream, ReadStatus};

/// Decoded audio to keep ready or in flight: 200 ms at 48 kHz (scaled to the clip's rate).
const AHEAD_FRAMES: u64 = 9600;
/// Packet size assumed until outputs tell otherwise (20 ms at 48 kHz).
const FIRST_PACKET_FRAMES: u64 = 960;
/// Consumed samples in `pending` below this are not worth compacting.
const PENDING_COMPACT_MIN: usize = 4096;
/// At most this many packets are submitted per `read`.
const MAX_SUBMIT_PER_READ: usize = 64;

/// An asynchronous packet decoder (WebCodecs on the web). Output comes back in submit order, in any grouping.
/// It must not trim anything itself (no pre-skip): the stream layer does.
pub trait AsyncPacketCodec: Send {
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
    /// Frames at the start of the stream that the stream layer discards (from the header).
    fn pre_skip(&self) -> u64;
    /// Frames to decode (and drop) before a seek target after `reset`.
    fn seek_preroll(&self) -> u64 {
        0
    }
    /// Queue one packet (in stream order).
    fn submit(&mut self, packet: &[u8]) -> Result<(), DecodeError>;
    /// End of input: ask the decoder to emit everything still queued.
    fn flush(&mut self) -> Result<(), DecodeError>;
    /// True once a `flush` has completed and every output has been taken by `take_output`.
    fn flushed(&self) -> bool;
    /// Packets submitted but not decoded yet (WebCodecs `decodeQueueSize` plus local queue).
    fn queued(&self) -> usize;
    /// Appends the interleaved f32 output decoded so far (any grouping) to `out`; returns the frames appended (0 = nothing ready).
    /// A decoder error is returned here (and keeps being returned until `reset`).
    fn take_output(&mut self, out: &mut Vec<f32>) -> Result<usize, DecodeError>;
    /// Drop everything queued or in flight; output from before the reset is never returned.
    fn reset(&mut self);
}

/// Which part of `[start, start + frames)` is kept: not before `skip_until`, not past `end`.
/// Returns the kept range as offsets into the output (empty when nothing is kept).
fn keep_range(start: u64, frames: u64, skip_until: u64, end: u64) -> std::ops::Range<usize> {
    let lo = start.max(skip_until);
    let hi = (start + frames).min(end);
    if lo < hi {
        (lo - start) as usize..(hi - start) as usize
    } else {
        0..0
    }
}

pub(super) struct AsyncOggStream {
    clip: Arc<ClipData>,
    codec: Box<dyn AsyncPacketCodec>,
    reader: PacketReader,
    channels: usize,
    len: u64,
    /// Granule of the next frame the decoder will output.
    pos: u64,
    /// Decoded frames before this granule are dropped (pre-skip, or the part before a seek target).
    skip_until: u64,
    /// Trimmed frames not yet handed out (`pending_at..` is the unread part).
    pending: Vec<f32>,
    pending_at: usize,
    scratch: Vec<f32>,
    /// Every packet was submitted and `flush` was called.
    input_done: bool,
    /// The end granule was reached: nothing more is fed, later output is ignored.
    ended: bool,
    /// A decoder error; returned once the frames collected before it are read, until the next seek.
    error: Option<DecodeError>,
    /// Packets submitted and frames received since the last seek (for the packet size estimate).
    submitted: u64,
    received: u64,
}

impl AsyncOggStream {
    pub(super) fn new(codec: Box<dyn AsyncPacketCodec>, clip: Arc<ClipData>) -> Self {
        // Without a known length, fall back to the last page's granule minus pre-skip.
        let len = clip.info.len_frames.unwrap_or_else(|| clip.end.saturating_sub(clip.pre_skip));
        Self {
            codec,
            reader: PacketReader::resume(clip.serial, clip.audio_start),
            channels: clip.info.channels as usize,
            len,
            pos: 0,
            skip_until: clip.pre_skip,
            pending: Vec::new(),
            pending_at: 0,
            scratch: Vec::new(),
            input_done: false,
            ended: len == 0,
            error: None,
            submitted: 0,
            received: 0,
            clip,
        }
    }

    fn pending_frames(&self) -> usize {
        (self.pending.len() - self.pending_at) / self.channels
    }

    /// Estimated frames per packet: a running average of what came out per packet decoded so far.
    fn est_packet_frames(&self) -> u64 {
        let decoded = self.submitted.saturating_sub(self.codec.queued() as u64);
        if decoded >= 4 && self.received > 0 {
            (self.received / decoded).max(1)
        } else {
            FIRST_PACKET_FRAMES * u64::from(self.clip.info.sample_rate) / 48_000
        }
    }

    /// Submits packets until about `AHEAD_FRAMES` are decoded or in flight; flushes at the input end.
    fn feed(&mut self) -> Result<(), DecodeError> {
        let ahead = AHEAD_FRAMES * u64::from(self.clip.info.sample_rate) / 48_000;
        for _ in 0..MAX_SUBMIT_PER_READ {
            if self.ended || self.input_done {
                break;
            }
            let est = self.est_packet_frames();
            if self.pending_frames() as u64 + self.codec.queued() as u64 * est >= ahead {
                break;
            }
            match self.reader.next_packet(&self.clip.bytes) {
                None => {
                    self.input_done = true;
                    self.codec.flush()?;
                }
                // Empty packets decode to nothing (as in the sync stream).
                Some(p) if p.data.is_empty() => {}
                Some(p) => {
                    self.codec.submit(&p.data)?;
                    self.submitted += 1;
                }
            }
        }
        Ok(())
    }

    /// Moves what the decoder has ready into `pending`, trimmed.
    fn collect(&mut self) -> Result<(), DecodeError> {
        self.scratch.clear();
        let n = self.codec.take_output(&mut self.scratch)?;
        if n == 0 || self.ended {
            return Ok(());
        }
        let ch = self.channels;
        let frames = (self.scratch.len() / ch) as u64;
        self.received += frames;
        let keep = keep_range(self.pos, frames, self.skip_until, self.clip.end);
        self.pending
            .extend_from_slice(&self.scratch[keep.start * ch..keep.end * ch]);
        self.pos += frames;
        self.ended = self.pos >= self.clip.end;
        Ok(())
    }

    /// Collects first (so frames decoded before an error are kept and the packet size estimate sees
    /// the latest output), then feeds.
    fn step(&mut self) -> Result<(), DecodeError> {
        self.collect()?;
        self.feed()
    }
}

impl PcmStream for AsyncOggStream {
    fn info(&self) -> ClipInfo {
        self.clip.info
    }

    /// `Pending` while the decoder has nothing ready; `End` only at the end granule, or once the input
    /// was flushed and everything came out. A decoder error is returned after the frames collected before
    /// it, and again on every read until a `seek`.
    fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
        let ch = self.channels;
        let want = out.len() / ch;
        if want == 0 {
            return Ok(ReadStatus::Frames(0));
        }
        if self.error.is_none()
            && !self.ended
            && let Err(e) = self.step()
        {
            self.error = Some(e);
        }
        let n = self.pending_frames().min(want);
        if n > 0 {
            out[..n * ch].copy_from_slice(&self.pending[self.pending_at..self.pending_at + n * ch]);
            self.pending_at += n * ch;
            if self.pending_at == self.pending.len() {
                self.pending.clear();
                self.pending_at = 0;
            } else if self.pending_at >= PENDING_COMPACT_MIN && self.pending_at * 2 >= self.pending.len() {
                // Steady playback never drains `pending` fully; drop the consumed half so it stays bounded.
                self.pending.drain(..self.pending_at);
                self.pending_at = 0;
            }
            return Ok(ReadStatus::Frames(n));
        }
        if let Some(e) = &self.error {
            return Err(e.clone());
        }
        Ok(if self.ended || (self.input_done && self.codec.flushed()) {
            ReadStatus::End
        } else {
            ReadStatus::Pending
        })
    }

    fn seek(&mut self, frame: u64) -> Result<(), DecodeError> {
        self.pending.clear();
        self.pending_at = 0;
        self.error = None;
        self.codec.reset();
        self.submitted = 0;
        self.received = 0;
        if frame >= self.len {
            self.ended = true;
            return Ok(());
        }
        let target = frame + self.clip.pre_skip;
        let (offset, pos) = self.clip.seek_start(target, self.codec.seek_preroll(), false);
        self.reader.seek_to(offset);
        self.pos = pos.unwrap_or(0);
        self.skip_until = target;
        self.input_done = false;
        self.ended = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::VecDeque;

    use super::super::ogg_stream::{CodecBuild, CodecSpec, OggClip};
    use super::super::stream::PreparedClip;
    use super::*;

    // ---- trimming core

    #[test]
    fn keep_range_trims_both_ends() {
        // Output frames cover granules [100, 200).
        assert_eq!(keep_range(100, 100, 0, 1000), 0..100);
        assert_eq!(keep_range(100, 100, 130, 1000), 30..100);
        assert_eq!(keep_range(100, 100, 0, 150), 0..50);
        assert_eq!(keep_range(100, 100, 130, 150), 30..50);
        assert_eq!(keep_range(100, 100, 250, 1000), 0..0);
        assert_eq!(keep_range(100, 100, 0, 90), 0..0);
        assert_eq!(keep_range(100, 100, 200, 1000), 0..0);
    }

    // ---- helpers

    fn crc(bytes: &[u8]) -> u32 {
        let mut crc = 0u32;
        for &b in bytes {
            crc ^= u32::from(b) << 24;
            for _ in 0..8 {
                crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04c1_1db7 } else { crc << 1 };
            }
        }
        crc
    }

    /// A page holding whole packets (each under 255 bytes).
    fn page(flags: u8, granule: i64, serial: u32, seq: u32, packets: &[&[u8]]) -> Vec<u8> {
        let mut p = b"OggS".to_vec();
        p.push(0);
        p.push(flags);
        p.extend_from_slice(&granule.to_le_bytes());
        p.extend_from_slice(&serial.to_le_bytes());
        p.extend_from_slice(&seq.to_le_bytes());
        p.extend_from_slice(&[0; 4]);
        p.push(packets.len() as u8);
        p.extend(packets.iter().map(|k| k.len() as u8));
        for k in packets {
            p.extend_from_slice(k);
        }
        let c = crc(&p);
        p[22..26].copy_from_slice(&c.to_le_bytes());
        p
    }

    /// Reads to the end, retrying on `Pending`. Never accepts `Frames(0)`.
    fn read_all(s: &mut dyn PcmStream, chunk: usize, limit: usize) -> Vec<f32> {
        let ch = s.info().channels as usize;
        let mut buf = vec![0.0; chunk * ch];
        let mut all = Vec::new();
        for _ in 0..1_000_000 {
            match s.read(&mut buf).unwrap() {
                ReadStatus::Frames(n) => {
                    assert!(n > 0 && n <= chunk);
                    all.extend_from_slice(&buf[..n * ch]);
                    if all.len() >= limit * ch {
                        all.truncate(limit * ch);
                        return all;
                    }
                }
                ReadStatus::Pending => {}
                ReadStatus::End => return all,
            }
        }
        panic!("stream never ended");
    }

    // ---- synthetic codec: packet = u32 counter, decodes to 480 stereo frames whose value is the
    // absolute granule (counter * 480 + i), so the output proves where every frame was placed.

    const PACKET_FRAMES: u32 = 480;
    const PER_PAGE: u32 = 5;
    const PAGES: u32 = 8;
    const SYNTH_PRE_SKIP: u64 = 312;
    const SYNTH_PREROLL: u64 = 960;
    /// The last page ends 100 frames early (end trimming).
    const SYNTH_END: u64 = (PER_PAGE * PAGES * PACKET_FRAMES) as u64 - 100;

    thread_local! {
        /// Counter of the first packet submitted after each reset (or ever).
        static FIRST_SUBMIT: Cell<Option<u32>> = const { Cell::new(None) };
        static SYNTH_FLUSHED: Cell<bool> = const { Cell::new(false) };
    }

    #[derive(Default)]
    struct Synth {
        queue: VecDeque<u32>,
        calls: u32,
        flush_asked: bool,
        fail_at: Option<u32>,
        failed: bool,
    }

    impl AsyncPacketCodec for Synth {
        fn sample_rate(&self) -> u32 {
            48_000
        }
        fn channels(&self) -> u16 {
            2
        }
        fn pre_skip(&self) -> u64 {
            SYNTH_PRE_SKIP
        }
        fn seek_preroll(&self) -> u64 {
            SYNTH_PREROLL
        }
        fn submit(&mut self, packet: &[u8]) -> Result<(), DecodeError> {
            let c = u32::from_le_bytes(packet.try_into().unwrap());
            if self.queue.is_empty() && FIRST_SUBMIT.get().is_none() {
                FIRST_SUBMIT.set(Some(c));
            }
            self.queue.push_back(c);
            Ok(())
        }
        fn flush(&mut self) -> Result<(), DecodeError> {
            self.flush_asked = true;
            SYNTH_FLUSHED.set(true);
            Ok(())
        }
        fn flushed(&self) -> bool {
            self.flush_asked && self.queue.is_empty()
        }
        fn queued(&self) -> usize {
            self.queue.len()
        }
        fn take_output(&mut self, out: &mut Vec<f32>) -> Result<usize, DecodeError> {
            self.calls += 1;
            if self.failed || self.fail_at == Some(self.calls) {
                self.failed = true;
                return Err(DecodeError::Codec("boom".into()));
            }
            // Every other call is empty; a ready call hands out up to two packets.
            if self.calls % 2 == 1 && !self.flush_asked {
                return Ok(0);
            }
            let mut frames = 0;
            for _ in 0..2 {
                let Some(c) = self.queue.pop_front() else { break };
                for i in 0..PACKET_FRAMES {
                    let v = (c * PACKET_FRAMES + i) as f32;
                    out.extend_from_slice(&[v, -v]);
                }
                frames += PACKET_FRAMES as usize;
            }
            Ok(frames)
        }
        fn reset(&mut self) {
            self.queue.clear();
            self.failed = false;
            self.flush_asked = false;
            FIRST_SUBMIT.set(None);
        }
    }

    thread_local! {
        static SYNTH_FAIL_AT: Cell<Option<u32>> = const { Cell::new(None) };
    }

    static SYNTH_SPEC: CodecSpec = CodecSpec {
        header_packets: 2,
        probe: |p| p.starts_with(b"SYNH"),
        build: CodecBuild::Async(|h| {
            if h.len() != 2 {
                return Err(DecodeError::Malformed("headers".into()));
            }
            Ok(Box::new(Synth { fail_at: SYNTH_FAIL_AT.get(), ..Synth::default() }))
        }),
    };

    /// BOS page, a tags page, then `PAGES` audio pages of `PER_PAGE` packets.
    fn synth_file() -> Arc<[u8]> {
        synth_file_pages(PAGES)
    }

    fn synth_file_pages(pages: u32) -> Arc<[u8]> {
        let mut f = page(2, 0, 7, 0, &[b"SYNH"]);
        f.extend(page(0, 0, 7, 1, &[b"tags"]));
        for p in 0..pages {
            let packets: Vec<[u8; 4]> =
                (0..PER_PAGE).map(|k| (p * PER_PAGE + k).to_le_bytes()).collect();
            let refs: Vec<&[u8]> = packets.iter().map(|k| &k[..]).collect();
            let last = p == pages - 1;
            let granule = if last { (pages * PER_PAGE * PACKET_FRAMES) as u64 - 100 } else { u64::from((p + 1) * PER_PAGE * PACKET_FRAMES) };
            f.extend(page(if last { 4 } else { 0 }, granule as i64, 7, 2 + p, &refs));
        }
        f.into()
    }

    fn synth_stream() -> (Arc<dyn PreparedClip>, Box<dyn PcmStream>) {
        FIRST_SUBMIT.set(None);
        SYNTH_FLUSHED.set(false);
        let clip = OggClip::prepare(synth_file(), &SYNTH_SPEC).unwrap();
        let s = clip.open().unwrap();
        (clip, s)
    }

    const SYNTH_LEN: u64 = SYNTH_END - SYNTH_PRE_SKIP;

    fn check_values(samples: &[f32], first_frame: u64) {
        for (j, f) in samples.chunks(2).enumerate() {
            let v = (first_frame + j as u64 + SYNTH_PRE_SKIP) as f32;
            assert_eq!(f, [v, -v], "frame {}", first_frame + j as u64);
        }
    }

    #[test]
    fn synth_clip_reports_async_and_exact_length() {
        let (clip, s) = synth_stream();
        assert!(clip.decodes_async());
        assert_eq!(clip.info().len_frames, Some(SYNTH_LEN));
        assert_eq!(s.info().channels, 2);
    }

    #[test]
    fn synth_full_read_trims_pre_skip_and_end() {
        for chunk in [1, 7, 480, 5000] {
            let (_, mut s) = synth_stream();
            let all = read_all(&mut *s, chunk, usize::MAX / 4);
            assert_eq!(all.len() as u64, SYNTH_LEN * 2, "chunk {chunk}");
            check_values(&all, 0);
        }
    }

    #[test]
    fn synth_seek_is_exact_and_uses_the_preroll_page() {
        let page_frames = u64::from(PER_PAGE * PACKET_FRAMES);
        for frame in [0, 1, 100, 600, 1500, 2400, 2500, 9999, SYNTH_LEN - 1] {
            let (_, mut s) = synth_stream();
            // Let it run a bit first so the seek has state to drop.
            let _ = read_all(&mut *s, 100, 3000);
            s.seek(frame).unwrap();
            FIRST_SUBMIT.set(None);
            let all = read_all(&mut *s, 333, usize::MAX / 4);
            assert_eq!(all.len() as u64, (SYNTH_LEN - frame) * 2, "frame {frame}");
            check_values(&all, frame);
            // The first packet submitted is the start of the latest page whose start + pre-roll fits.
            let target = frame + SYNTH_PRE_SKIP;
            let page = (0..u64::from(PAGES))
                .rev()
                .find(|p| p * page_frames + SYNTH_PREROLL <= target)
                .unwrap_or(0);
            assert_eq!(FIRST_SUBMIT.get(), Some((page * u64::from(PER_PAGE)) as u32), "frame {frame}");
        }
    }

    #[test]
    fn synth_long_stream_keeps_pending_bounded() {
        let pages = 400;
        FIRST_SUBMIT.set(None);
        let clip = OggClip::build(synth_file_pages(pages), &SYNTH_SPEC).unwrap();
        let mut s = clip.open_async().unwrap();
        let mut buf = [0.0f32; 2 * 100];
        let (mut frames, mut max_len) = (0u64, 0usize);
        loop {
            match s.read(&mut buf).unwrap() {
                ReadStatus::Frames(n) => frames += n as u64,
                ReadStatus::Pending => {}
                ReadStatus::End => break,
            }
            max_len = max_len.max(s.pending.len());
        }
        assert_eq!(frames, u64::from(pages * PER_PAGE * PACKET_FRAMES) - 100 - SYNTH_PRE_SKIP);
        // The whole clip is ~1.9M samples; the buffer holds a small multiple of the 200 ms lookahead.
        assert!(max_len < 60_000, "pending grew to {max_len}");
    }

    #[test]
    fn synth_seek_past_the_end_ends() {
        for frame in [SYNTH_LEN, SYNTH_LEN + 1, u64::MAX] {
            let (_, mut s) = synth_stream();
            s.seek(frame).unwrap();
            let mut buf = [0.0; 64];
            assert_eq!(s.read(&mut buf).unwrap(), ReadStatus::End);
            // Seeking back revives it.
            s.seek(10).unwrap();
            check_values(&read_all(&mut *s, 64, 100), 10);
        }
    }

    #[test]
    fn synth_pending_then_frames_and_end_only_after_flush() {
        let (_, mut s) = synth_stream();
        let mut buf = [0.0; 2 * 4096];
        // The first call finds nothing decoded yet.
        assert_eq!(s.read(&mut buf).unwrap(), ReadStatus::Pending);
        assert!(!SYNTH_FLUSHED.get());
        // Read the stream to its end granule: the end granule, not the flush, ends it, but all input
        // was consumed by then only if the flush came first.
        let mut total = 0;
        let mut ended = false;
        for _ in 0..100_000 {
            match s.read(&mut buf).unwrap() {
                ReadStatus::Frames(n) => {
                    assert!(n > 0);
                    total += n as u64;
                }
                ReadStatus::Pending => {}
                ReadStatus::End => {
                    ended = true;
                    break;
                }
            }
        }
        assert!(ended);
        assert_eq!(total, SYNTH_LEN);
        // Further reads keep returning End.
        assert_eq!(s.read(&mut buf).unwrap(), ReadStatus::End);
    }

    #[test]
    fn synth_ends_after_flush_when_the_file_is_truncated() {
        // Cut the last pages off: no end granule is ever reached, so End needs flush + drained.
        let full = synth_file();
        let mut cut = Vec::new();
        let mut at = 0;
        let mut pages = 0;
        while pages < 2 + 3 {
            let segs = full[at + 26] as usize;
            let body: usize = full[at + 27..at + 27 + segs].iter().map(|&b| b as usize).sum();
            at += 27 + segs + body;
            pages += 1;
        }
        cut.extend_from_slice(&full[..at]);
        FIRST_SUBMIT.set(None);
        SYNTH_FLUSHED.set(false);
        let clip = OggClip::prepare(cut.into(), &SYNTH_SPEC).unwrap();
        let mut s = clip.open().unwrap();
        let all = read_all(&mut *s, 500, usize::MAX / 4);
        assert!(SYNTH_FLUSHED.get());
        // Three pages of audio, none of them with an end past the pre-skip.
        assert_eq!(all.len() as u64, (3 * u64::from(PER_PAGE * PACKET_FRAMES) - SYNTH_PRE_SKIP) * 2);
        check_values(&all, 0);
    }

    #[test]
    fn synth_error_is_returned_after_earlier_frames_and_sticks_until_seek() {
        SYNTH_FAIL_AT.set(Some(6));
        let (_, mut s) = synth_stream();
        SYNTH_FAIL_AT.set(None);
        let mut buf = [0.0; 2 * 100];
        let mut got = 0;
        let err = loop {
            match s.read(&mut buf) {
                Ok(ReadStatus::Frames(n)) => {
                    assert!(n > 0);
                    got += n;
                }
                Ok(ReadStatus::Pending) => {}
                Ok(ReadStatus::End) => panic!("ended without the error"),
                Err(e) => break e,
            }
        };
        assert!(got > 0);
        assert_eq!(err, DecodeError::Codec("boom".into()));
        assert!(s.read(&mut buf).is_err());
        s.seek(0).unwrap();
        check_values(&read_all(&mut *s, 100, 500), 0);
    }

    // ---- real libopus behind a delaying mock, compared bit-for-bit with the sync stream

    #[cfg(all(feature = "opus", not(target_arch = "wasm32")))]
    mod opus {
        use super::super::super::{OpusDecoder, OpusPacketDecoder, PacketCodec, PcmDecoder, decode_all};
        use super::*;
        use std::cell::RefCell;

        thread_local! {
            /// (a batch is produced on every k-th `take_output`, seed)
            static CONFIG: Cell<(u32, u64)> = const { Cell::new((3, 1)) };
            static FAIL_AT: Cell<Option<u32>> = const { Cell::new(None) };
            static FLUSHED: Cell<bool> = const { Cell::new(false) };
            static NEXT_PACKETS: RefCell<usize> = const { RefCell::new(0) };
        }

        struct Delayed {
            inner: OpusPacketDecoder,
            queue: VecDeque<Vec<u8>>,
            every: u32,
            calls: u32,
            lcg: u64,
            flush_asked: bool,
            fail_at: Option<u32>,
            failed: bool,
        }

        impl Delayed {
            fn new(head: &[u8]) -> Result<Self, DecodeError> {
                let (every, lcg) = CONFIG.get();
                Ok(Self {
                    inner: OpusPacketDecoder::new(head)?,
                    queue: VecDeque::new(),
                    every,
                    calls: 0,
                    lcg,
                    flush_asked: false,
                    fail_at: FAIL_AT.get(),
                    failed: false,
                })
            }
        }

        impl AsyncPacketCodec for Delayed {
            fn sample_rate(&self) -> u32 {
                self.inner.sample_rate()
            }
            fn channels(&self) -> u16 {
                self.inner.channels()
            }
            fn pre_skip(&self) -> u64 {
                self.inner.pre_skip()
            }
            fn seek_preroll(&self) -> u64 {
                self.inner.seek_preroll()
            }
            fn submit(&mut self, packet: &[u8]) -> Result<(), DecodeError> {
                NEXT_PACKETS.with(|n| *n.borrow_mut() += 1);
                self.queue.push_back(packet.to_vec());
                Ok(())
            }
            fn flush(&mut self) -> Result<(), DecodeError> {
                self.flush_asked = true;
                FLUSHED.set(true);
                Ok(())
            }
            fn flushed(&self) -> bool {
                self.flush_asked && self.queue.is_empty()
            }
            fn queued(&self) -> usize {
                self.queue.len()
            }
            fn take_output(&mut self, out: &mut Vec<f32>) -> Result<usize, DecodeError> {
                self.calls += 1;
                if self.failed || self.fail_at == Some(self.calls) {
                    self.failed = true;
                    return Err(DecodeError::Codec("boom".into()));
                }
                let ready = self.flush_asked || self.calls.is_multiple_of(self.every);
                if !ready {
                    return Ok(0);
                }
                let mut frames = 0;
                // Flush drains everything; otherwise a batch of 1-3 packets.
                let batch = if self.flush_asked {
                    usize::MAX
                } else {
                    self.lcg = self.lcg.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    1 + (self.lcg >> 33) as usize % 3
                };
                for _ in 0..batch {
                    let Some(p) = self.queue.pop_front() else { break };
                    frames += self.inner.decode(&p, out)?;
                }
                Ok(frames)
            }
            fn reset(&mut self) {
                self.queue.clear();
                self.inner.reset();
                self.failed = false;
                self.flush_asked = false;
            }
        }

        static DELAYED_SPEC: CodecSpec = CodecSpec {
            header_packets: 2,
            probe: |p| p.starts_with(b"OpusHead"),
            build: CodecBuild::Async(|h| Ok(Box::new(Delayed::new(&h[0])?))),
        };

        fn fixture(name: &str) -> Arc<[u8]> {
            let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
            std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")).into()
        }

        const FILES: [&str; 2] = ["sine440_stereo.opus", "sweep_stereo.opus"];

        fn open_async(file: &str, every: u32, seed: u64) -> Box<dyn PcmStream> {
            CONFIG.set((every, seed));
            FLUSHED.set(false);
            let clip = OggClip::prepare(fixture(file), &DELAYED_SPEC).unwrap();
            assert!(clip.decodes_async());
            clip.open().unwrap()
        }

        fn open_sync(file: &str) -> Box<dyn PcmStream> {
            OpusDecoder.prepare(fixture(file)).unwrap().open().unwrap()
        }

        #[test]
        fn async_stream_is_bit_identical_to_the_sync_stream() {
            for file in FILES {
                let expected = decode_all(&mut *open_sync(file)).unwrap();
                for (every, seed, chunk) in [(1, 1, 1024), (3, 7, 333), (5, 99, 4096), (2, 5, 1)] {
                    let mut s = open_async(file, every, seed);
                    let len = s.info().len_frames.unwrap();
                    // Chunk 1 on the long file is slow; one frame at a time is only for the first part.
                    let got = if chunk == 1 {
                        read_all(&mut *s, chunk, 3000)
                    } else {
                        read_all(&mut *s, chunk, usize::MAX / 4)
                    };
                    if chunk == 1 {
                        assert_eq!(got[..], expected[..got.len()], "{file}");
                    } else {
                        assert_eq!(got.len() as u64, len * 2, "{file} every {every}");
                        assert_eq!(got, expected, "{file} every {every}");
                    }
                }
            }
        }

        #[test]
        fn async_seek_is_bit_identical_to_the_sync_seek() {
            for file in FILES {
                let len = open_sync(file).info().len_frames.unwrap();
                for frame in [0, 1, len / 2, len - 100, len - 1, len, len + 1000] {
                    let mut a = open_async(file, 3, frame ^ 0x55);
                    let mut s = open_sync(file);
                    // Disturb both with some reads first.
                    let _ = read_all(&mut *a, 500, 5000);
                    let _ = read_all(&mut *s, 500, 5000);
                    a.seek(frame).unwrap();
                    s.seek(frame).unwrap();
                    let want = read_all(&mut *s, 777, 6000);
                    let got = read_all(&mut *a, 777, 6000);
                    assert_eq!(got, want, "{file} seek {frame}");
                    if frame >= len {
                        assert!(got.is_empty());
                    }
                }
            }
        }

        #[test]
        fn first_read_is_pending_and_never_frames_zero() {
            let mut s = open_async("sine440_stereo.opus", 4, 3);
            let mut buf = vec![0.0; 2 * 960];
            assert_eq!(s.read(&mut buf).unwrap(), ReadStatus::Pending);
            // Frames(0) only for an empty buffer.
            assert_eq!(s.read(&mut []).unwrap(), ReadStatus::Frames(0));
            let mut seen = 0;
            for _ in 0..100_000 {
                match s.read(&mut buf).unwrap() {
                    ReadStatus::Frames(n) => {
                        assert!(n > 0);
                        seen += n;
                    }
                    ReadStatus::Pending => {}
                    ReadStatus::End => break,
                }
            }
            assert_eq!(seen as u64, s.info().len_frames.unwrap());
        }

        #[test]
        fn decoder_error_propagates_and_clears_on_seek() {
            FAIL_AT.set(Some(10));
            let mut s = open_async("sweep_stereo.opus", 2, 1);
            FAIL_AT.set(None);
            let mut buf = vec![0.0; 2 * 512];
            let err = loop {
                match s.read(&mut buf) {
                    Ok(ReadStatus::End) => panic!("no error"),
                    Ok(_) => {}
                    Err(e) => break e,
                }
            };
            assert_eq!(err, DecodeError::Codec("boom".into()));
            assert!(s.read(&mut buf).is_err());
            s.seek(0).unwrap();
            let expected = decode_all(&mut *open_sync("sweep_stereo.opus")).unwrap();
            assert_eq!(read_all(&mut *s, 512, 2000), expected[..4000]);
        }

        #[test]
        fn submission_stays_bounded_ahead_of_the_reader() {
            NEXT_PACKETS.with(|n| *n.borrow_mut() = 0);
            let mut s = open_async("sweep_stereo.opus", 1000, 1);
            let mut buf = vec![0.0; 2 * 256];
            for _ in 0..50 {
                let _ = s.read(&mut buf).unwrap();
            }
            // Nothing is ever decoded (k = 1000): only about 200 ms of 20 ms packets in flight.
            let n = NEXT_PACKETS.with(|n| *n.borrow());
            assert!((8..=16).contains(&n), "{n} packets submitted");
        }
    }
}
