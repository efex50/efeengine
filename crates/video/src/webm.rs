//! Self-contained WebM / EBML demuxer for AV1 video and Opus/Vorbis audio.

mod demux;
mod ebml;
#[cfg(test)]
mod tests;
mod types;

pub use demux::{VorbisHeaders, WebmDemuxer, WebmFile, parse_vorbis_codec_private};
pub use types::{AudioCodec, AudioTrackInfo, ColorMatrix, ColorRange, CueEntry, Packet, TrackKind, VideoTrackInfo, WebmError, WebmInfo};
