//! The codec-independent part of Ogg playback: prepare a clip once (headers + page index), then open
//! cheap streams over it with sample-accurate seek, pre-skip and end trimming.
//!
//! Positions are counted in granule units: for Opus that includes the pre-skip, so output frame `n`
//! is at granule `n + pre_skip`. The decoder's output position is tracked from page granules, never
//! by counting from the start, which is what makes seeks exact.

use std::sync::Arc;

use super::async_ogg::{AsyncOggStream, AsyncPacketCodec};
use super::ogg::{PacketReader, PageEntry, index_pages, parse_page};
use super::stream::{ClipInfo, DecodeError, PacketCodec, PcmStream, PreparedClip, ReadStatus};

type BuildSync = fn(&[Vec<u8>]) -> Result<Box<dyn PacketCodec>, DecodeError>;
type BuildAsync = fn(&[Vec<u8>]) -> Result<Box<dyn AsyncPacketCodec>, DecodeError>;

/// How a codec is built from the header packets: a synchronous decoder (libopus, lewton) or an
/// asynchronous one (WebCodecs). Either must be cheap to construct and must not create browser
/// objects until its first packet, because `OggClip::prepare` builds one on the caller's thread just
/// to read the format.
pub(super) enum CodecBuild {
    // Not built by the web-Opus-only wasm build.
    #[cfg_attr(all(not(test), target_arch = "wasm32", not(feature = "vorbis")), allow(dead_code))]
    Sync(BuildSync),
    // Only the web Opus decoder (and the tests) build one for now.
    #[cfg_attr(not(test), allow(dead_code))]
    Async(BuildAsync),
}

/// What differs between Ogg codecs.
pub(super) struct CodecSpec {
    /// Number of header packets before the audio.
    pub header_packets: usize,
    /// Does the first packet of a BOS page belong to this codec?
    pub probe: fn(&[u8]) -> bool,
    pub build: CodecBuild,
}

/// Cheap check of a file's first page.
pub(super) fn probe(bytes: &[u8], spec: &CodecSpec) -> bool {
    parse_page(bytes).is_some_and(|p| p.bos() && (spec.probe)(p.body))
}

/// The prepared clip, shared by every stream opened on it (sync and async).
pub(super) struct ClipData {
    spec: &'static CodecSpec,
    pub(super) bytes: Arc<[u8]>,
    pub(super) serial: u32,
    headers: Vec<Vec<u8>>,
    /// Audio pages only.
    pages: Vec<PageEntry>,
    /// Byte offset of the first audio page.
    pub(super) audio_start: usize,
    /// Granule of the last page that has one.
    pub(super) end: u64,
    pub(super) pre_skip: u64,
    pub(super) info: ClipInfo,
}

impl ClipData {
    /// Where to restart decoding to reach granule `target`: the byte offset of a page and the granule
    /// of its first output frame (`None` while unknown, which only happens for a priming codec).
    ///
    /// The latest page we can start at and still be settled before the target. A priming codec needs
    /// the page's own end granule to be at or before the target (that is where it snaps); otherwise
    /// the page's start position minus the pre-roll must be. No such page: the start of the audio.
    pub(super) fn seek_start(&self, target: u64, preroll: u64, primer: bool) -> (usize, Option<u64>) {
        let page = self.pages.iter().rev().find(|e| {
            !e.continued
                && if primer {
                    e.granule.is_some_and(|g| g <= target)
                } else {
                    e.prev_granule + preroll <= target
                }
        });
        match page {
            Some(e) => (e.offset, (!primer).then_some(e.prev_granule)),
            None => (self.audio_start, Some(0)),
        }
    }
}

/// A prepared Ogg clip of any codec.
pub(super) struct OggClip(Arc<ClipData>);

impl OggClip {
    pub(super) fn prepare(
        bytes: Arc<[u8]>,
        spec: &'static CodecSpec,
    ) -> Result<Arc<dyn PreparedClip>, DecodeError> {
        Ok(Arc::new(Self::build(bytes, spec)?))
    }

    /// The concrete async stream, for tests that look inside it.
    #[cfg(test)]
    pub(super) fn open_async(&self) -> Option<AsyncOggStream> {
        let clip = Arc::clone(&self.0);
        match &clip.spec.build {
            CodecBuild::Async(build) => Some(AsyncOggStream::new(build(&clip.headers).ok()?, clip)),
            CodecBuild::Sync(_) => None,
        }
    }

    pub(super) fn build(bytes: Arc<[u8]>, spec: &'static CodecSpec) -> Result<Self, DecodeError> {
        let mut reader = PacketReader::new();
        let mut headers = Vec::with_capacity(spec.header_packets);
        for _ in 0..spec.header_packets {
            let packet = reader
                .next_packet(&bytes)
                .ok_or_else(|| DecodeError::Malformed("truncated headers".into()))?;
            headers.push(packet.data);
        }
        // Headers must end on a page boundary (Ogg mapping rule); anything else is not a stream we know.
        let serial = reader.serial().filter(|_| reader.at_page_boundary());
        let serial =
            serial.ok_or_else(|| DecodeError::Malformed("audio data on a header page".into()))?;
        let (sample_rate, channels, pre_skip) = match &spec.build {
            CodecBuild::Sync(build) => {
                let c = build(&headers)?;
                (c.sample_rate(), c.channels(), c.pre_skip())
            }
            CodecBuild::Async(build) => {
                let c = build(&headers)?;
                (c.sample_rate(), c.channels(), c.pre_skip())
            }
        };
        if channels == 0 || sample_rate == 0 {
            return Err(DecodeError::Unsupported(
                "zero channels or sample rate".into(),
            ));
        }
        let audio_start = reader.offset();
        let pages = index_pages(&bytes, serial, audio_start);
        let end = pages.iter().rev().find_map(|p| p.granule).unwrap_or(0);
        let info = ClipInfo {
            sample_rate,
            channels,
            len_frames: Some(end.saturating_sub(pre_skip)),
        };
        Ok(OggClip(Arc::new(ClipData {
            spec,
            bytes,
            serial,
            headers,
            pages,
            audio_start,
            end,
            pre_skip,
            info,
        })))
    }
}

impl PreparedClip for OggClip {
    fn info(&self) -> ClipInfo {
        self.0.info
    }

    fn open(&self) -> Result<Box<dyn PcmStream>, DecodeError> {
        let clip = Arc::clone(&self.0);
        let codec = match &clip.spec.build {
            CodecBuild::Sync(build) => build(&clip.headers)?,
            CodecBuild::Async(build) => {
                return Ok(Box::new(AsyncOggStream::new(build(&clip.headers)?, clip)));
            }
        };
        let mut stream = OggStream {
            codec,
            reader: PacketReader::resume(clip.serial, clip.audio_start),
            channels: clip.info.channels as usize,
            len: clip.info.len_frames.unwrap_or(0),
            clip,
            pos: Some(0),
            skip_until: 0,
            pending: Vec::new(),
            pending_at: 0,
            scratch: Vec::new(),
            eof: false,
            error: None,
        };
        stream.skip_until = stream.clip.pre_skip;
        stream.eof = stream.len == 0;
        Ok(Box::new(stream))
    }

    fn decodes_async(&self) -> bool {
        matches!(self.0.spec.build, CodecBuild::Async(_))
    }
}

struct OggStream {
    clip: Arc<ClipData>,
    codec: Box<dyn PacketCodec>,
    reader: PacketReader,
    channels: usize,
    len: u64,
    /// Granule of the next frame the decoder will output; `None` until the end of the next page
    /// (after a seek with a codec whose first packet only primes it).
    pos: Option<u64>,
    /// Decoded frames before this granule are dropped (pre-skip, or the part before a seek target).
    skip_until: u64,
    /// Decoded, trimmed frames not yet handed out (`pending_at..` is the unread part).
    pending: Vec<f32>,
    pending_at: usize,
    scratch: Vec<f32>,
    eof: bool,
    /// A decode error hit while frames were already collected; reported by the next read.
    error: Option<DecodeError>,
}

impl OggStream {
    /// Decodes one packet into `pending`, or sets `eof`.
    fn refill(&mut self) -> Result<(), DecodeError> {
        let Some(packet) = self.reader.next_packet(&self.clip.bytes) else {
            self.eof = true;
            return Ok(());
        };
        self.scratch.clear();
        if !packet.data.is_empty() {
            self.codec.decode(&packet.data, &mut self.scratch)?;
        }
        let Some(start) = self.pos else {
            // Output before the first page end has no known position: drop it and snap.
            self.pos = packet.page_end_granule;
            return Ok(());
        };
        let stop = start + (self.scratch.len() / self.channels) as u64;
        let (lo, hi) = (start.max(self.skip_until), stop.min(self.clip.end));
        if lo < hi {
            let ch = self.channels;
            self.pending.extend_from_slice(
                &self.scratch[(lo - start) as usize * ch..(hi - start) as usize * ch],
            );
        }
        self.pos = Some(stop);
        self.eof |= stop >= self.clip.end;
        Ok(())
    }
}

impl PcmStream for OggStream {
    fn info(&self) -> ClipInfo {
        self.clip.info
    }

    fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
        let ch = self.channels;
        let want = out.len() / ch;
        if want == 0 {
            return Ok(ReadStatus::Frames(0));
        }
        if let Some(e) = self.error.take() {
            return Err(e);
        }
        let mut done = 0;
        while done < want {
            if self.pending_at == self.pending.len() {
                self.pending.clear();
                self.pending_at = 0;
                if self.eof {
                    break;
                }
                if let Err(e) = self.refill() {
                    if done == 0 {
                        return Err(e);
                    }
                    self.error = Some(e);
                    break;
                }
                continue;
            }
            let n = ((self.pending.len() - self.pending_at) / ch).min(want - done);
            out[done * ch..(done + n) * ch]
                .copy_from_slice(&self.pending[self.pending_at..self.pending_at + n * ch]);
            self.pending_at += n * ch;
            done += n;
        }
        Ok(if done > 0 {
            ReadStatus::Frames(done)
        } else {
            ReadStatus::End
        })
    }

    fn seek(&mut self, frame: u64) -> Result<(), DecodeError> {
        self.pending.clear();
        self.pending_at = 0;
        self.error = None;
        if frame >= self.len {
            self.eof = true;
            return Ok(());
        }
        let target = frame + self.clip.pre_skip;
        let preroll = self.codec.seek_preroll();
        let primer = self.codec.first_packet_is_primer();
        let (offset, pos) = self.clip.seek_start(target, preroll, primer);
        self.reader.seek_to(offset);
        self.pos = pos;
        self.codec.reset();
        self.skip_until = target;
        self.eof = false;
        Ok(())
    }
}
