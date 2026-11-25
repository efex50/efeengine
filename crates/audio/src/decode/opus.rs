//! Ogg Opus (RFC 7845) through libopus. Native only: the web build decodes Opus with WebCodecs.

use std::sync::Arc;

use ::opus::{Channels, Decoder};

use super::ogg_stream::{self, CodecBuild, CodecSpec, OggClip};
use super::stream::{DecodeError, PacketCodec, PcmDecoder, PreparedClip};

/// Opus always decodes at 48 kHz; the header's input rate is informational.
const RATE: u32 = 48_000;
/// 120 ms, the longest Opus packet.
const MAX_FRAME: usize = 5760;
/// RFC 7845 recommends 80 ms of pre-roll when seeking.
const PREROLL: u64 = 3840;

static SPEC: CodecSpec = CodecSpec {
    header_packets: 2,
    probe: |p| p.starts_with(b"OpusHead"),
    build: CodecBuild::Sync(|headers| {
        if !headers[1].starts_with(b"OpusTags") {
            return Err(DecodeError::Malformed("missing OpusTags".into()));
        }
        Ok(Box::new(OpusPacketDecoder::new(&headers[0])?))
    }),
};

/// Ogg Opus decoder (mapping family 0: mono or stereo).
#[derive(Debug, Default, Clone, Copy)]
pub struct OpusDecoder;

impl PcmDecoder for OpusDecoder {
    fn name(&self) -> &str {
        "opus"
    }

    fn probe(&self, bytes: &[u8]) -> bool {
        ogg_stream::probe(bytes, &SPEC)
    }

    fn prepare(&self, bytes: Arc<[u8]>) -> Result<Arc<dyn PreparedClip>, DecodeError> {
        OggClip::prepare(bytes, &SPEC)
    }
}

/// Decodes raw Opus packets with libopus, whoever demuxed them.
///
/// The header's output gain is applied by libopus itself (`10^(gain / (20 * 256))`); pre-skip is only
/// reported by `pre_skip()` and left to the stream layer.
pub struct OpusPacketDecoder {
    decoder: Decoder,
    channels: u16,
    pre_skip: u64,
    buf: Vec<f32>,
}

impl OpusPacketDecoder {
    /// `opus_head` is the identification header packet ("OpusHead...").
    pub fn new(opus_head: &[u8]) -> Result<Self, DecodeError> {
        if opus_head.len() < 19 || !opus_head.starts_with(b"OpusHead") {
            return Err(DecodeError::Malformed("bad OpusHead".into()));
        }
        if opus_head[8] >> 4 != 0 {
            return Err(DecodeError::Unsupported(format!(
                "OpusHead version {}",
                opus_head[8]
            )));
        }
        let channels = opus_head[9];
        let pre_skip = u16::from_le_bytes([opus_head[10], opus_head[11]]);
        let gain = i16::from_le_bytes([opus_head[16], opus_head[17]]);
        if opus_head[18] != 0 {
            return Err(DecodeError::Unsupported(format!(
                "Opus channel mapping family {}",
                opus_head[18]
            )));
        }
        let layout = match channels {
            1 => Channels::Mono,
            2 => Channels::Stereo,
            n => return Err(DecodeError::Unsupported(format!("{n} Opus channels"))),
        };
        let codec_err = |e: ::opus::Error| DecodeError::Codec(e.to_string());
        let mut decoder = Decoder::new(RATE, layout).map_err(codec_err)?;
        decoder.set_gain(i32::from(gain)).map_err(codec_err)?;
        Ok(Self {
            decoder,
            channels: u16::from(channels),
            pre_skip: u64::from(pre_skip),
            buf: vec![0.0; MAX_FRAME * usize::from(channels)],
        })
    }
}

impl PacketCodec for OpusPacketDecoder {
    fn sample_rate(&self) -> u32 {
        RATE
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn pre_skip(&self) -> u64 {
        self.pre_skip
    }

    fn seek_preroll(&self) -> u64 {
        PREROLL
    }

    fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<usize, DecodeError> {
        let frames = self
            .decoder
            .decode_float(packet, &mut self.buf, false)
            .map_err(|e| DecodeError::Codec(e.to_string()))?;
        let samples = self
            .buf
            .get(..frames * usize::from(self.channels))
            .ok_or_else(|| DecodeError::Codec("frame count".into()))?;
        out.extend_from_slice(samples);
        Ok(frames)
    }

    fn reset(&mut self) {
        // Cannot fail for a live decoder; a failed reset would only cost seek accuracy.
        let _ = self.decoder.reset_state();
    }
}
