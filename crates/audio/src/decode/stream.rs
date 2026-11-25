//! The decoder-facing contract: [`PcmStream`] (a source of PCM) and [`PcmDecoder`] (a codec).

use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DecodeError {
    #[error("unsupported stream: {0}")]
    Unsupported(String),
    #[error("malformed data: {0}")]
    Malformed(String),
    #[error("codec error: {0}")]
    Codec(String),
}

/// Format of a decoded stream. `len_frames`: total PCM frames after trimming (Opus pre-skip and
/// end trimming applied), `None` if unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub len_frames: Option<u64>,
}

/// Result of one `PcmStream::read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadStatus {
    /// This many frames were written to the start of `out` (may be fewer than asked; not the end).
    Frames(usize),
    /// No data right now but more will come (async decoders such as WebCodecs on the web). The caller
    /// outputs silence and tries again later. Native decoders never return this.
    Pending,
    /// End of stream; nothing written.
    End,
}

/// A source of interleaved f32 PCM at its own rate. Shared by clips and (later) video.
pub trait PcmStream: Send {
    fn info(&self) -> ClipInfo;
    /// Fill `out` (interleaved; `out.len()` is a multiple of `info().channels`). Never returns
    /// `Frames(0)` (except for an empty `out`): it returns `End` or `Pending` instead.
    fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError>;
    /// Sample-accurate seek to `frame` (at the stream's own rate). `frame >= len` positions at the
    /// end (the next read returns `End`); it is not an error.
    fn seek(&mut self, frame: u64) -> Result<(), DecodeError>;
}

/// A codec: recognises encoded bytes and prepares clips over them. Swappable and mockable.
pub trait PcmDecoder: Send + Sync + 'static {
    fn name(&self) -> &str;
    /// Cheap check of the first bytes (e.g. Ogg BOS packet starts with "OpusHead" / "\x01vorbis").
    fn probe(&self, bytes: &[u8]) -> bool;
    /// Parse headers and build the page index once (when a clip is added, never per play).
    fn prepare(&self, bytes: Arc<[u8]>) -> Result<Arc<dyn PreparedClip>, DecodeError>;
}

/// An encoded clip ready to play: cheap to open many times (shares the bytes and the page index).
pub trait PreparedClip: Send + Sync + 'static {
    fn info(&self) -> ClipInfo;
    fn open(&self) -> Result<Box<dyn PcmStream>, DecodeError>;
    /// True when its streams decode asynchronously (their `read` may return `Pending`, e.g. WebCodecs
    /// on the web). `ClipMode::Preload` then decodes on the mixer thread and reports
    /// `AudioEvent::Ready` when done, instead of decoding in `Clips::add_bytes_with`.
    fn decodes_async(&self) -> bool {
        false
    }
}

/// Decodes the packets of one codec, whoever demuxed them (our Ogg layer, or later Matroska).
///
/// Pre-skip is reported, not applied: the stream layer drops those frames, because a decoder
/// that handles it itself (WebCodecs on the web) must not drop them twice.
pub trait PacketCodec: Send {
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
    /// Frames at the start of the decoded output that the stream layer must discard.
    fn pre_skip(&self) -> u64;
    /// Frames to decode (and drop) before a seek target after `reset`, so the decoder converges.
    fn seek_preroll(&self) -> u64 {
        0
    }
    /// After `reset` the first packet decodes to nothing and only primes the overlap window (Vorbis),
    /// so the stream position is unknown until the end of a page.
    fn first_packet_is_primer(&self) -> bool {
        false
    }
    /// Decodes one packet, appending interleaved f32 frames to `out`; returns the frame count.
    fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<usize, DecodeError>;
    fn reset(&mut self);
}

/// PCM held in memory (preloaded clips, `Clips::add_pcm`, tests).
pub struct MemoryStream {
    samples: Arc<[f32]>,
    sample_rate: u32,
    channels: u16,
    /// Next sample index (a multiple of `channels`).
    pos: usize,
}

impl MemoryStream {
    /// A trailing partial frame in `samples` is never returned.
    pub fn new(samples: Arc<[f32]>, sample_rate: u32, channels: u16) -> Self {
        Self {
            samples,
            sample_rate,
            channels: channels.max(1),
            pos: 0,
        }
    }

    fn len_frames(&self) -> usize {
        self.samples.len() / self.channels as usize
    }
}

impl PcmStream for MemoryStream {
    fn info(&self) -> ClipInfo {
        ClipInfo {
            sample_rate: self.sample_rate,
            channels: self.channels,
            len_frames: Some(self.len_frames() as u64),
        }
    }

    fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
        let ch = self.channels as usize;
        let want = out.len() / ch;
        if want == 0 {
            return Ok(ReadStatus::Frames(0));
        }
        let left = self.len_frames() - self.pos / ch;
        let n = want.min(left);
        if n == 0 {
            return Ok(ReadStatus::End);
        }
        out[..n * ch].copy_from_slice(&self.samples[self.pos..self.pos + n * ch]);
        self.pos += n * ch;
        Ok(ReadStatus::Frames(n))
    }

    fn seek(&mut self, frame: u64) -> Result<(), DecodeError> {
        let frame = usize::try_from(frame)
            .unwrap_or(usize::MAX)
            .min(self.len_frames());
        self.pos = frame * self.channels as usize;
        Ok(())
    }
}

/// Reads a stream to the end (for preloading). `Pending` is treated as an error
/// (`DecodeError::Codec("decoder is asynchronous")`).
pub fn decode_all(stream: &mut dyn PcmStream) -> Result<Vec<f32>, DecodeError> {
    let info = stream.info();
    let ch = info.channels.max(1) as usize;
    // The length is only a hint: never let a corrupt value allocate more than 16M samples up front.
    let hint = info.len_frames.and_then(|n| usize::try_from(n).ok()).and_then(|n| n.checked_mul(ch));
    let mut all = Vec::with_capacity(hint.map_or(0, |c| c.min(16 * 1024 * 1024)));
    let mut buf = vec![0.0; 4096 * ch];
    loop {
        match stream.read(&mut buf)? {
            ReadStatus::End => return Ok(all),
            ReadStatus::Frames(0) => return Err(DecodeError::Codec("stream returned an empty read".into())),
            ReadStatus::Frames(n) => all.extend_from_slice(&buf[..n.min(4096) * ch]),
            ReadStatus::Pending => {
                return Err(DecodeError::Codec("decoder is asynchronous".into()));
            }
        }
    }
}

/// A clip held as PCM (preloaded or generated).
pub struct PcmClip {
    samples: Arc<[f32]>,
    sample_rate: u32,
    channels: u16,
}

impl PcmClip {
    pub fn new(samples: Arc<[f32]>, sample_rate: u32, channels: u16) -> Self {
        Self {
            samples,
            sample_rate,
            channels: channels.max(1),
        }
    }
}

impl PreparedClip for PcmClip {
    fn info(&self) -> ClipInfo {
        MemoryStream::new(Arc::clone(&self.samples), self.sample_rate, self.channels).info()
    }

    fn open(&self) -> Result<Box<dyn PcmStream>, DecodeError> {
        Ok(Box::new(MemoryStream::new(
            Arc::clone(&self.samples),
            self.sample_rate,
            self.channels,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers a script of read results, then `End`.
    struct Script {
        len_frames: Option<u64>,
        script: Vec<ReadStatus>,
    }

    impl PcmStream for Script {
        fn info(&self) -> ClipInfo {
            ClipInfo { sample_rate: 48_000, channels: 2, len_frames: self.len_frames }
        }
        fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
            if self.script.is_empty() {
                return Ok(ReadStatus::End);
            }
            let s = self.script.remove(0);
            if let ReadStatus::Frames(n) = s {
                let k = n.min(out.len() / 2) * 2;
                out[..k].fill(1.0);
            }
            Ok(s)
        }
        fn seek(&mut self, _frame: u64) -> Result<(), DecodeError> {
            Ok(())
        }
    }

    fn script(len_frames: Option<u64>, script: Vec<ReadStatus>) -> Script {
        Script { len_frames, script }
    }

    #[test]
    fn decode_all_rejects_an_empty_read() {
        let err = decode_all(&mut script(None, vec![ReadStatus::Frames(3), ReadStatus::Frames(0)])).unwrap_err();
        assert!(matches!(err, DecodeError::Codec(_)));
    }

    #[test]
    fn decode_all_clamps_an_oversized_read() {
        let all = decode_all(&mut script(None, vec![ReadStatus::Frames(10_000)])).unwrap();
        assert_eq!(all.len(), 4096 * 2);
    }

    #[test]
    fn decode_all_rejects_pending() {
        let err = decode_all(&mut script(None, vec![ReadStatus::Pending])).unwrap_err();
        assert!(matches!(err, DecodeError::Codec(_)));
    }

    #[test]
    fn decode_all_survives_a_huge_length_hint() {
        let all = decode_all(&mut script(Some(u64::MAX), vec![ReadStatus::Frames(5)])).unwrap();
        assert_eq!(all, vec![1.0; 10]);
    }
}
