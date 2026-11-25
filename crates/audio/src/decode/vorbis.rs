//! Ogg Vorbis through the pure-Rust `lewton` low-level API (identical on every target).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use lewton::audio::{PreviousWindowRight, read_audio_packet_generic};
use lewton::header::{
    IdentHeader, SetupHeader, read_header_comment, read_header_ident, read_header_setup,
};

use super::ogg_stream::{self, CodecBuild, CodecSpec, OggClip};
use super::stream::{DecodeError, PacketCodec, PcmDecoder, PreparedClip};

static SPEC: CodecSpec = CodecSpec {
    header_packets: 3,
    probe: |p| p.starts_with(b"\x01vorbis"),
    build: CodecBuild::Sync(|h| Ok(Box::new(VorbisPacketDecoder::new(&h[0], &h[1], &h[2])?))),
};

/// Ogg Vorbis decoder. More than two channels are kept as they are (the mixer downmixes).
#[derive(Debug, Default, Clone, Copy)]
pub struct VorbisDecoder;

impl PcmDecoder for VorbisDecoder {
    fn name(&self) -> &str {
        "vorbis"
    }

    fn probe(&self, bytes: &[u8]) -> bool {
        ogg_stream::probe(bytes, &SPEC)
    }

    fn prepare(&self, bytes: Arc<[u8]>) -> Result<Arc<dyn PreparedClip>, DecodeError> {
        OggClip::prepare(bytes, &SPEC)
    }
}

/// Decodes raw Vorbis packets, whoever demuxed them.
pub struct VorbisPacketDecoder {
    ident: IdentHeader,
    setup: SetupHeader,
    window: PreviousWindowRight,
}

impl VorbisPacketDecoder {
    /// The three header packets: identification, comment, setup.
    pub fn new(ident: &[u8], comment: &[u8], setup: &[u8]) -> Result<Self, DecodeError> {
        let bad = |e| DecodeError::Malformed(format!("vorbis header: {e:?}"));
        let ident = read_header_ident(ident).map_err(bad)?;
        read_header_comment(comment).map_err(bad)?;
        let setup = read_header_setup(
            setup,
            ident.audio_channels,
            (ident.blocksize_0, ident.blocksize_1),
        )
        .map_err(bad)?;
        Ok(Self {
            ident,
            setup,
            window: PreviousWindowRight::new(),
        })
    }
}

impl PacketCodec for VorbisPacketDecoder {
    fn sample_rate(&self) -> u32 {
        self.ident.audio_sample_rate
    }

    fn channels(&self) -> u16 {
        u16::from(self.ident.audio_channels)
    }

    fn pre_skip(&self) -> u64 {
        0
    }

    /// The first packet after a reset only primes the overlap window: it yields no samples.
    fn first_packet_is_primer(&self) -> bool {
        true
    }

    fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<usize, DecodeError> {
        // lewton can still panic on hostile streams (it is fuzzed, not proven); a bad packet must
        // never take the audio thread down.
        let decoded = catch_unwind(AssertUnwindSafe(|| {
            read_audio_packet_generic::<Vec<Vec<f32>>>(
                &self.ident,
                &self.setup,
                packet,
                &mut self.window,
            )
        }));
        let channels = match decoded {
            Ok(Ok(channels)) => channels,
            Ok(Err(e)) => return Err(DecodeError::Codec(format!("{e:?}"))),
            Err(_) => {
                self.window = PreviousWindowRight::new();
                return Err(DecodeError::Codec("vorbis decoder panicked".into()));
            }
        };
        let frames = channels.first().map_or(0, Vec::len);
        out.reserve(frames * channels.len());
        for i in 0..frames {
            out.extend(channels.iter().map(|c| c.get(i).copied().unwrap_or(0.0)));
        }
        Ok(frames)
    }

    fn reset(&mut self) {
        self.window = PreviousWindowRight::new();
    }
}
