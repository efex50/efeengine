//! Self-contained WebM / EBML demuxer for AV1 video and Opus/Vorbis audio.

use std::collections::VecDeque;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// EBML / Matroska / WebM Element IDs
// ---------------------------------------------------------------------------

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_EBML_READ_VERSION: u32 = 0x42F7;
const ID_EBML_MAX_ID_LENGTH: u32 = 0x42F2;
const ID_EBML_MAX_SIZE_LENGTH: u32 = 0x42F3;
const ID_DOC_TYPE: u32 = 0x4282;

const ID_SEGMENT: u32 = 0x1853_8067;
const ID_SEEK_HEAD: u32 = 0x114D_9B74;
const ID_INFO: u32 = 0x1549_A966;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_CUES: u32 = 0x1C53_BB6B;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_TAGS: u32 = 0x1254_C367;
const ID_CHAPTERS: u32 = 0x1043_A770;
const ID_ATTACHMENTS: u32 = 0x1941_A469;
const ID_VOID: u32 = 0xEC;
const ID_CRC32: u32 = 0xBF;

// Info children
const ID_TIMESTAMP_SCALE: u32 = 0x002A_D7B1;
const ID_DURATION: u32 = 0x4489;

// Tracks children
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_NUMBER: u32 = 0xD7;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_CODEC_ID: u32 = 0x86;
const ID_CODEC_PRIVATE: u32 = 0x63A2;
const ID_DEFAULT_DURATION: u32 = 0x0023_E383;
const ID_CODEC_DELAY: u32 = 0x56AA;
const ID_SEEK_PREROLL: u32 = 0x56BB;
const ID_VIDEO: u32 = 0xE0;
const ID_PIXEL_WIDTH: u32 = 0xB0;
const ID_PIXEL_HEIGHT: u32 = 0xBA;
const ID_COLOUR: u32 = 0x55B0;
const ID_MATRIX_COEFFICIENTS: u32 = 0x55B1;
const ID_RANGE: u32 = 0x55B9;
const ID_AUDIO: u32 = 0xE1;
const ID_SAMPLING_FREQUENCY: u32 = 0xB5;
const ID_CHANNELS: u32 = 0x9F;

// Cues children
const ID_CUE_POINT: u32 = 0xBB;
const ID_CUE_TIME: u32 = 0xB3;
const ID_CUE_TRACK_POSITIONS: u32 = 0xB7;
const ID_CUE_TRACK: u32 = 0xF7;
const ID_CUE_CLUSTER_POSITION: u32 = 0xF1;

// Cluster children
const ID_CLUSTER_TIMESTAMP: u32 = 0xE7;
const ID_CLUSTER_POSITION: u32 = 0xA7;
const ID_CLUSTER_PREV_SIZE: u32 = 0xAB;
const ID_CLUSTER_SILENT_TRACKS: u32 = 0x5854;
const ID_SIMPLE_BLOCK: u32 = 0xA3;
const ID_BLOCK_GROUP: u32 = 0xA0;
const ID_BLOCK: u32 = 0xA1;
const ID_BLOCK_DURATION: u32 = 0x9B;
const ID_REFERENCE_BLOCK: u32 = 0xFB;
const ID_DISCARD_PADDING: u32 = 0x75A2;
const ID_ENCRYPTED_BLOCK: u32 = 0xAF;

const DEFAULT_TIMESTAMP_SCALE_NS: u64 = 1_000_000;
const TRACK_TYPE_VIDEO: u64 = 1;
const TRACK_TYPE_AUDIO: u64 = 2;

// ---------------------------------------------------------------------------
// Public Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WebmError {
    #[error("unsupported webm: {0}")]
    Unsupported(String),
    #[error("malformed webm: {0}")]
    Malformed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    Opus,
    Vorbis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorRange {
    Limited,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMatrix {
    Bt709,
    Bt601,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoTrackInfo {
    pub track_number: u64,
    pub width: u32,
    pub height: u32,
    pub default_duration_ns: Option<u64>,
    pub fps: f64,
    pub codec_private: Vec<u8>,
    pub codec_string: String,
    pub color_range: ColorRange,
    pub color_matrix: ColorMatrix,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioTrackInfo {
    pub track_number: u64,
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u16,
    pub codec_private: Vec<u8>,
    pub codec_delay_ns: u64,
    pub seek_preroll_ns: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebmInfo {
    pub width: u32,
    pub height: u32,
    pub duration_secs: Option<f64>,
    pub fps: f64,
    pub has_audio: bool,
    pub video_codec: String,
    pub audio_codec: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub track: TrackKind,
    pub timestamp_ns: i64,
    pub duration_ns: Option<u64>,
    pub keyframe: bool,
    pub discard_padding_ns: i64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CueEntry {
    pub time_ns: u64,
    pub cluster_offset: usize,
}

// ---------------------------------------------------------------------------
// EBML Primitives
// ---------------------------------------------------------------------------

fn malformed(msg: impl Into<String>) -> WebmError {
    WebmError::Malformed(msg.into())
}

fn unsupported(msg: impl Into<String>) -> WebmError {
    WebmError::Unsupported(msg.into())
}

fn checked_add_usize(a: usize, b: usize, context: &str) -> Result<usize, WebmError> {
    a.checked_add(b)
        .ok_or_else(|| malformed(format!("{context}: offset overflow")))
}

fn read_element_id(data: &[u8], pos: usize, end: usize) -> Result<(u32, usize), WebmError> {
    if pos >= end || end > data.len() {
        return Err(malformed("unexpected EOF reading element ID"));
    }
    let b0 = data[pos];
    if b0 == 0 {
        return Err(malformed("invalid EBML element ID (leading zero byte)"));
    }
    let len = b0.leading_zeros() as usize + 1;
    if len > 4 {
        return Err(malformed("EBML element ID exceeds 4 bytes"));
    }
    let next = checked_add_usize(pos, len, "element ID")?;
    if next > end {
        return Err(malformed("truncated EBML element ID"));
    }
    let mut id = 0u32;
    for &b in &data[pos..next] {
        id = (id << 8) | (b as u32);
    }
    Ok((id, next))
}

/// Reads a 1..=8 byte EBML VINT, returning `(masked_value, byte_len, next_pos)`.
fn read_vint_raw(data: &[u8], pos: usize, end: usize) -> Result<(u64, usize, usize), WebmError> {
    if pos >= end || end > data.len() {
        return Err(malformed("unexpected EOF reading VINT"));
    }
    let b0 = data[pos];
    if b0 == 0 {
        return Err(malformed("invalid EBML VINT (leading zero byte)"));
    }
    let len = b0.leading_zeros() as usize + 1;
    let next = checked_add_usize(pos, len, "EBML VINT")?;
    if next > end {
        return Err(malformed("truncated EBML VINT"));
    }
    let mask = 0xFFu8.checked_shr(len as u32).unwrap_or(0);
    let mut val = (b0 & mask) as u64;
    for &b in &data[pos + 1..next] {
        val = (val << 8) | (b as u64);
    }
    Ok((val, len, next))
}

/// Reads an EBML data size VINT (1..=8 bytes). Returns `None` for the unknown-size sentinel.
fn read_element_size(
    data: &[u8],
    pos: usize,
    end: usize,
) -> Result<(Option<usize>, usize), WebmError> {
    let (val, len, next) = read_vint_raw(data, pos, end)?;
    let unknown_sentinel = (1u64 << (7 * len)) - 1;
    if val == unknown_sentinel {
        return Ok((None, next));
    }
    let size = usize::try_from(val).map_err(|_| malformed("element size exceeds usize"))?;
    Ok((Some(size), next))
}

fn read_known_size(data: &[u8], pos: usize, end: usize) -> Result<(usize, usize), WebmError> {
    let (size_opt, next) = read_element_size(data, pos, end)?;
    match size_opt {
        Some(size) => {
            let payload_end = checked_add_usize(next, size, "element payload")?;
            if payload_end > end {
                return Err(malformed("element payload extends past parent bounds"));
            }
            Ok((size, next))
        }
        None => Err(malformed("unexpected unknown-size sentinel on bounded element")),
    }
}

fn read_vint_u64(data: &[u8], pos: usize, end: usize) -> Result<(u64, usize), WebmError> {
    let (val, len, next) = read_vint_raw(data, pos, end)?;
    let all_ones = (1u64 << (7 * len)) - 1;
    if val == all_ones {
        return Err(malformed("reserved all-ones VINT value"));
    }
    Ok((val, next))
}

fn read_signed_vint(data: &[u8], pos: usize, end: usize) -> Result<(i64, usize), WebmError> {
    let (val, len, next) = read_vint_raw(data, pos, end)?;
    let bias = (1i64 << (7 * len - 1)) - 1;
    Ok(((val as i64) - bias, next))
}

fn read_uint(slice: &[u8]) -> Result<u64, WebmError> {
    if slice.len() > 8 {
        return Err(malformed("EBML uint exceeds 8 bytes"));
    }
    let mut val = 0u64;
    for &b in slice {
        val = (val << 8) | (b as u64);
    }
    Ok(val)
}

fn read_sint(slice: &[u8]) -> Result<i64, WebmError> {
    if slice.len() > 8 {
        return Err(malformed("EBML sint exceeds 8 bytes"));
    }
    if slice.is_empty() {
        return Ok(0);
    }
    let mut buf = if (slice[0] & 0x80) != 0 {
        [0xFFu8; 8]
    } else {
        [0x00u8; 8]
    };
    buf[8 - slice.len()..].copy_from_slice(slice);
    Ok(i64::from_be_bytes(buf))
}

fn read_float(slice: &[u8]) -> Result<f64, WebmError> {
    match slice.len() {
        0 => Ok(0.0),
        4 => {
            let arr: [u8; 4] = slice
                .try_into()
                .map_err(|_| malformed("invalid 4-byte float"))?;
            Ok(f32::from_be_bytes(arr) as f64)
        }
        8 => {
            let arr: [u8; 8] = slice
                .try_into()
                .map_err(|_| malformed("invalid 8-byte float"))?;
            Ok(f64::from_be_bytes(arr))
        }
        _ => Err(malformed("EBML float must be 0, 4, or 8 bytes")),
    }
}

fn read_ebml_str(slice: &[u8]) -> Result<&str, WebmError> {
    let trimmed = match slice.iter().position(|&b| b == 0) {
        Some(idx) => &slice[..idx],
        None => slice,
    };
    std::str::from_utf8(trimmed).map_err(|_| malformed("invalid UTF-8 string in EBML element"))
}

fn is_segment_level_id(id: u32) -> bool {
    matches!(
        id,
        ID_EBML
            | ID_SEEK_HEAD
            | ID_INFO
            | ID_TRACKS
            | ID_CUES
            | ID_CLUSTER
            | ID_TAGS
            | ID_CHAPTERS
            | ID_ATTACHMENTS
    )
}

fn is_cluster_child_id(id: u32) -> bool {
    matches!(
        id,
        ID_CLUSTER_TIMESTAMP
            | ID_CLUSTER_POSITION
            | ID_CLUSTER_PREV_SIZE
            | ID_CLUSTER_SILENT_TRACKS
            | ID_SIMPLE_BLOCK
            | ID_BLOCK_GROUP
            | ID_ENCRYPTED_BLOCK
            | ID_VOID
            | ID_CRC32
    )
}

// ---------------------------------------------------------------------------
// Header / Track / Cue Parsing
// ---------------------------------------------------------------------------

fn parse_ebml_header(data: &[u8], end: usize) -> Result<usize, WebmError> {
    let (id, pos) = read_element_id(data, 0, end)?;
    if id != ID_EBML {
        return Err(malformed("missing EBML header at start of file"));
    }
    let (size, header_start) = read_known_size(data, pos, end)?;
    let header_end = header_start + size;

    let mut doc_type: Option<String> = None;
    let mut read_version = 1u64;
    let mut max_id_len = 4u64;
    let mut max_size_len = 8u64;

    let mut cur = header_start;
    while cur < header_end {
        let (child_id, after_id) = read_element_id(data, cur, header_end)?;
        let (child_size, payload_start) = read_known_size(data, after_id, header_end)?;
        let payload_end = payload_start + child_size;
        let payload = &data[payload_start..payload_end];

        match child_id {
            ID_EBML_READ_VERSION => read_version = read_uint(payload)?,
            ID_EBML_MAX_ID_LENGTH => max_id_len = read_uint(payload)?,
            ID_EBML_MAX_SIZE_LENGTH => max_size_len = read_uint(payload)?,
            ID_DOC_TYPE => doc_type = Some(read_ebml_str(payload)?.to_string()),
            _ => {}
        }
        cur = payload_end;
    }

    if read_version > 1 {
        return Err(unsupported(format!(
            "unsupported EBMLReadVersion {read_version}"
        )));
    }
    if max_id_len == 0 || max_id_len > 4 {
        return Err(unsupported(format!(
            "unsupported EBMLMaxIDLength {max_id_len}"
        )));
    }
    if max_size_len == 0 || max_size_len > 8 {
        return Err(unsupported(format!(
            "unsupported EBMLMaxSizeLength {max_size_len}"
        )));
    }
    match doc_type.as_deref() {
        Some("webm") => Ok(header_end),
        Some(other) => Err(unsupported(format!("expected DocType \"webm\", got {other:?}"))),
        None => Err(malformed("missing EBML DocType")),
    }
}

struct ParsedInfo {
    timestamp_scale: u64,
    duration_raw: Option<f64>,
}

fn parse_info(data: &[u8], start: usize, end: usize) -> Result<ParsedInfo, WebmError> {
    let mut timestamp_scale = DEFAULT_TIMESTAMP_SCALE_NS;
    let mut duration_raw = None;
    let mut cur = start;
    while cur < end {
        let (id, after_id) = read_element_id(data, cur, end)?;
        let (size, payload_start) = read_known_size(data, after_id, end)?;
        let payload_end = payload_start + size;
        let payload = &data[payload_start..payload_end];

        match id {
            ID_TIMESTAMP_SCALE => {
                let scale = read_uint(payload)?;
                if scale == 0 {
                    return Err(malformed("TimestampScale must be nonzero"));
                }
                timestamp_scale = scale;
            }
            ID_DURATION => {
                let dur = read_float(payload)?;
                if dur.is_finite() && dur >= 0.0 {
                    duration_raw = Some(dur);
                } else {
                    return Err(malformed("invalid Duration float"));
                }
            }
            _ => {}
        }
        cur = payload_end;
    }
    Ok(ParsedInfo {
        timestamp_scale,
        duration_raw,
    })
}

#[derive(Default)]
struct RawTrack {
    track_number: Option<u64>,
    track_type: Option<u64>,
    codec_id: Option<String>,
    codec_private: Vec<u8>,
    default_duration_ns: Option<u64>,
    codec_delay_ns: u64,
    seek_preroll_ns: u64,
    pixel_width: Option<u64>,
    pixel_height: Option<u64>,
    color_range: Option<u64>,
    matrix_coefficients: Option<u64>,
    sampling_frequency: Option<f64>,
    channels: Option<u64>,
}

fn parse_colour(
    data: &[u8],
    start: usize,
    end: usize,
    raw: &mut RawTrack,
) -> Result<(), WebmError> {
    let mut cur = start;
    while cur < end {
        let (id, after_id) = read_element_id(data, cur, end)?;
        let (size, payload_start) = read_known_size(data, after_id, end)?;
        let payload_end = payload_start + size;
        let payload = &data[payload_start..payload_end];
        match id {
            ID_MATRIX_COEFFICIENTS => raw.matrix_coefficients = Some(read_uint(payload)?),
            ID_RANGE => raw.color_range = Some(read_uint(payload)?),
            _ => {}
        }
        cur = payload_end;
    }
    Ok(())
}

fn parse_video_settings(
    data: &[u8],
    start: usize,
    end: usize,
    raw: &mut RawTrack,
) -> Result<(), WebmError> {
    let mut cur = start;
    while cur < end {
        let (id, after_id) = read_element_id(data, cur, end)?;
        let (size, payload_start) = read_known_size(data, after_id, end)?;
        let payload_end = payload_start + size;
        let payload = &data[payload_start..payload_end];
        match id {
            ID_PIXEL_WIDTH => raw.pixel_width = Some(read_uint(payload)?),
            ID_PIXEL_HEIGHT => raw.pixel_height = Some(read_uint(payload)?),
            ID_COLOUR => parse_colour(data, payload_start, payload_end, raw)?,
            _ => {}
        }
        cur = payload_end;
    }
    Ok(())
}

fn parse_audio_settings(
    data: &[u8],
    start: usize,
    end: usize,
    raw: &mut RawTrack,
) -> Result<(), WebmError> {
    let mut cur = start;
    while cur < end {
        let (id, after_id) = read_element_id(data, cur, end)?;
        let (size, payload_start) = read_known_size(data, after_id, end)?;
        let payload_end = payload_start + size;
        let payload = &data[payload_start..payload_end];
        match id {
            ID_SAMPLING_FREQUENCY => raw.sampling_frequency = Some(read_float(payload)?),
            ID_CHANNELS => raw.channels = Some(read_uint(payload)?),
            _ => {}
        }
        cur = payload_end;
    }
    Ok(())
}

fn parse_track_entry(data: &[u8], start: usize, end: usize) -> Result<RawTrack, WebmError> {
    let mut raw = RawTrack::default();
    let mut cur = start;
    while cur < end {
        let (id, after_id) = read_element_id(data, cur, end)?;
        let (size, payload_start) = read_known_size(data, after_id, end)?;
        let payload_end = payload_start + size;
        let payload = &data[payload_start..payload_end];
        match id {
            ID_TRACK_NUMBER => raw.track_number = Some(read_uint(payload)?),
            ID_TRACK_TYPE => raw.track_type = Some(read_uint(payload)?),
            ID_CODEC_ID => raw.codec_id = Some(read_ebml_str(payload)?.to_string()),
            ID_CODEC_PRIVATE => raw.codec_private = payload.to_vec(),
            ID_DEFAULT_DURATION => {
                let d = read_uint(payload)?;
                if d > 0 {
                    raw.default_duration_ns = Some(d);
                }
            }
            ID_CODEC_DELAY => raw.codec_delay_ns = read_uint(payload)?,
            ID_SEEK_PREROLL => raw.seek_preroll_ns = read_uint(payload)?,
            ID_VIDEO => parse_video_settings(data, payload_start, payload_end, &mut raw)?,
            ID_AUDIO => parse_audio_settings(data, payload_start, payload_end, &mut raw)?,
            _ => {}
        }
        cur = payload_end;
    }
    Ok(raw)
}

fn parse_av1c_codec_string(codec_private: &[u8]) -> Result<String, WebmError> {
    if codec_private.is_empty() {
        return Ok("av01.0.04M.08".to_string());
    }
    if codec_private.len() < 4 {
        return Err(malformed("av1C CodecPrivate shorter than 4 bytes"));
    }
    let b0 = codec_private[0];
    if (b0 & 0x80) == 0 || (b0 & 0x7F) != 1 {
        return Err(malformed("invalid av1C marker/version"));
    }
    let b1 = codec_private[1];
    let seq_profile = (b1 >> 5) & 0x07;
    let seq_level_idx_0 = b1 & 0x1F;

    let b2 = codec_private[2];
    let seq_tier_0 = (b2 >> 7) & 0x01;
    let high_bitdepth = (b2 >> 6) & 0x01;
    let twelve_bit = (b2 >> 5) & 0x01;
    let monochrome = (b2 >> 4) & 0x01;
    let chroma_subsampling_x = (b2 >> 3) & 0x01;
    let chroma_subsampling_y = (b2 >> 2) & 0x01;

    if twelve_bit == 1
        || monochrome == 1
        || chroma_subsampling_x != 1
        || chroma_subsampling_y != 1
    {
        return Err(unsupported(
            "only 8-bit and 10-bit 4:2:0 AV1 (yuv420p, yuv420p10le) is supported; \
             12-bit, 4:2:2, 4:4:4 and monochrome are not",
        ));
    }

    let tier = if seq_tier_0 == 0 { 'M' } else { 'H' };
    let depth = if high_bitdepth == 1 { 10 } else { 8 };
    Ok(format!("av01.{seq_profile}.{seq_level_idx_0:02}{tier}.{depth:02}"))
}

fn parse_tracks(
    data: &[u8],
    start: usize,
    end: usize,
) -> Result<(VideoTrackInfo, Option<AudioTrackInfo>), WebmError> {
    let mut video_tracks = Vec::new();
    let mut audio_tracks = Vec::new();

    let mut cur = start;
    while cur < end {
        let (id, after_id) = read_element_id(data, cur, end)?;
        let (size, payload_start) = read_known_size(data, after_id, end)?;
        let payload_end = payload_start + size;

        if id == ID_TRACK_ENTRY {
            let raw = parse_track_entry(data, payload_start, payload_end)?;
            let track_number = raw
                .track_number
                .filter(|&n| n > 0)
                .ok_or_else(|| malformed("TrackEntry missing valid nonzero TrackNumber"))?;
            let track_type = raw
                .track_type
                .ok_or_else(|| malformed("TrackEntry missing TrackType"))?;
            let codec_id = raw
                .codec_id
                .as_deref()
                .ok_or_else(|| malformed("TrackEntry missing CodecID"))?;

            match track_type {
                TRACK_TYPE_VIDEO => {
                    if codec_id != "V_AV1" {
                        return Err(unsupported(format!("unsupported video codec: {codec_id}")));
                    }
                    let pw = raw
                        .pixel_width
                        .ok_or_else(|| malformed("video track missing PixelWidth"))?;
                    let ph = raw
                        .pixel_height
                        .ok_or_else(|| malformed("video track missing PixelHeight"))?;
                    let width = u32::try_from(pw)
                        .ok()
                        .filter(|&v| v > 0)
                        .ok_or_else(|| malformed("invalid video PixelWidth"))?;
                    let height = u32::try_from(ph)
                        .ok()
                        .filter(|&v| v > 0)
                        .ok_or_else(|| malformed("invalid video PixelHeight"))?;

                    let codec_string = parse_av1c_codec_string(&raw.codec_private)?;
                    let color_range = match raw.color_range {
                        Some(2) => ColorRange::Full,
                        _ => ColorRange::Limited,
                    };
                    let color_matrix = match raw.matrix_coefficients {
                        Some(5 | 6) => ColorMatrix::Bt601,
                        _ => ColorMatrix::Bt709,
                    };
                    let fps = raw
                        .default_duration_ns
                        .map(|d| 1_000_000_000.0 / (d as f64))
                        .filter(|f| f.is_finite() && *f > 0.0)
                        .unwrap_or(30.0);

                    video_tracks.push(VideoTrackInfo {
                        track_number,
                        width,
                        height,
                        default_duration_ns: raw.default_duration_ns,
                        fps,
                        codec_private: raw.codec_private,
                        codec_string,
                        color_range,
                        color_matrix,
                    });
                }
                TRACK_TYPE_AUDIO => {
                    let codec = match codec_id {
                        "A_OPUS" => AudioCodec::Opus,
                        "A_VORBIS" => AudioCodec::Vorbis,
                        _ => {
                            return Err(unsupported(format!("unsupported audio codec: {codec_id}")));
                        }
                    };
                    let default_sr = match codec {
                        AudioCodec::Opus => 48_000.0,
                        AudioCodec::Vorbis => 8_000.0,
                    };
                    let sr_f = raw.sampling_frequency.unwrap_or(default_sr);
                    if !sr_f.is_finite() || sr_f <= 0.0 || sr_f > (u32::MAX as f64) {
                        return Err(malformed("invalid audio SamplingFrequency"));
                    }
                    let sample_rate = sr_f.round() as u32;
                    if sample_rate == 0 {
                        return Err(malformed("audio SamplingFrequency must be > 0"));
                    }
                    let ch_u64 = raw.channels.unwrap_or(1);
                    let channels = u16::try_from(ch_u64)
                        .ok()
                        .filter(|&c| c > 0)
                        .ok_or_else(|| malformed("invalid audio Channels"))?;

                    audio_tracks.push(AudioTrackInfo {
                        track_number,
                        codec,
                        sample_rate,
                        channels,
                        codec_private: raw.codec_private,
                        codec_delay_ns: raw.codec_delay_ns,
                        seek_preroll_ns: raw.seek_preroll_ns,
                    });
                }
                _ => {}
            }
        }
        cur = payload_end;
    }

    if video_tracks.is_empty() {
        return Err(malformed("no video track"));
    }
    if video_tracks.len() > 1 {
        return Err(unsupported("multiple video tracks"));
    }
    let video = video_tracks.remove(0);
    let audio = audio_tracks.into_iter().next();
    if let Some(ref a) = audio
        && a.track_number == video.track_number
    {
        return Err(malformed("video and audio tracks share TrackNumber"));
    }
    Ok((video, audio))
}

struct RawCue {
    time_ticks: u64,
    track: u64,
    cluster_pos: u64,
}

fn parse_cues(data: &[u8], start: usize, end: usize) -> Result<Vec<RawCue>, WebmError> {
    let mut cues = Vec::new();
    let mut cur = start;
    while cur < end {
        let (id, after_id) = read_element_id(data, cur, end)?;
        let (size, payload_start) = read_known_size(data, after_id, end)?;
        let payload_end = payload_start + size;

        if id == ID_CUE_POINT {
            let mut time_ticks = None;
            let mut positions = Vec::new();
            let mut pt_cur = payload_start;
            while pt_cur < payload_end {
                let (pt_id, pt_after) = read_element_id(data, pt_cur, payload_end)?;
                let (pt_size, pt_payload_start) = read_known_size(data, pt_after, payload_end)?;
                let pt_payload_end = pt_payload_start + pt_size;
                let pt_payload = &data[pt_payload_start..pt_payload_end];

                match pt_id {
                    ID_CUE_TIME => time_ticks = Some(read_uint(pt_payload)?),
                    ID_CUE_TRACK_POSITIONS => {
                        let mut track = None;
                        let mut cluster_pos = None;
                        let mut tp_cur = pt_payload_start;
                        while tp_cur < pt_payload_end {
                            let (tp_id, tp_after) = read_element_id(data, tp_cur, pt_payload_end)?;
                            let (tp_size, tp_payload_start) =
                                read_known_size(data, tp_after, pt_payload_end)?;
                            let tp_payload_end = tp_payload_start + tp_size;
                            let tp_payload = &data[tp_payload_start..tp_payload_end];

                            match tp_id {
                                ID_CUE_TRACK => track = Some(read_uint(tp_payload)?),
                                ID_CUE_CLUSTER_POSITION => {
                                    cluster_pos = Some(read_uint(tp_payload)?);
                                }
                                _ => {}
                            }
                            tp_cur = tp_payload_end;
                        }
                        if let (Some(t), Some(cp)) = (track, cluster_pos) {
                            positions.push((t, cp));
                        }
                    }
                    _ => {}
                }
                pt_cur = pt_payload_end;
            }
            if let Some(t_ticks) = time_ticks {
                for (track, cluster_pos) in positions {
                    cues.push(RawCue {
                        time_ticks: t_ticks,
                        track,
                        cluster_pos,
                    });
                }
            }
        }
        cur = payload_end;
    }
    Ok(cues)
}

/// Scans a Cluster element starting after its ID+size, returning `(cluster_timestamp_ticks, cluster_end)`.
fn scan_cluster(
    data: &[u8],
    payload_start: usize,
    known_end: Option<usize>,
    seg_end: usize,
) -> Result<(u64, usize), WebmError> {
    let limit = known_end.unwrap_or(seg_end);
    let mut timestamp = 0u64;
    let mut cur = payload_start;

    while cur < limit {
        let (id, after_id) = read_element_id(data, cur, limit)?;
        if known_end.is_none() && !is_cluster_child_id(id) && is_segment_level_id(id) {
            return Ok((timestamp, cur));
        }
        let (size, child_payload_start) = read_known_size(data, after_id, limit)?;
        let child_payload_end = child_payload_start + size;
        if id == ID_CLUSTER_TIMESTAMP {
            timestamp = read_uint(&data[child_payload_start..child_payload_end])?;
        }
        cur = child_payload_end;
    }

    Ok((timestamp, limit))
}

// ---------------------------------------------------------------------------
// Block & Lacing Parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lacing {
    None,
    Xiph,
    Fixed,
    Ebml,
}

struct ParsedBlockHeader {
    track_number: u64,
    relative_ts: i16,
    keyframe: bool,
    lacing: Lacing,
    payload_offset: usize,
}

fn parse_block_header(block: &[u8]) -> Result<ParsedBlockHeader, WebmError> {
    let (track_number, after_track) = read_vint_u64(block, 0, block.len())?;
    if track_number == 0 {
        return Err(malformed("block has TrackNumber 0"));
    }
    let after_ts = checked_add_usize(after_track, 2, "block timestamp")?;
    let after_flags = checked_add_usize(after_ts, 1, "block flags")?;
    if after_flags > block.len() {
        return Err(malformed("truncated block header"));
    }
    let relative_ts = i16::from_be_bytes([block[after_track], block[after_track + 1]]);
    let flags = block[after_ts];
    let keyframe = (flags & 0x80) != 0;
    let lacing = match (flags >> 1) & 0x03 {
        0 => Lacing::None,
        1 => Lacing::Xiph,
        2 => Lacing::Fixed,
        3 => Lacing::Ebml,
        _ => unreachable!(),
    };
    Ok(ParsedBlockHeader {
        track_number,
        relative_ts,
        keyframe,
        lacing,
        payload_offset: after_flags,
    })
}

/// Unpacks a block's laced (or unlaced) frame slices from `block_payload`.
fn unpack_laced_frames(block_payload: &[u8], lacing: Lacing) -> Result<Vec<&[u8]>, WebmError> {
    if lacing == Lacing::None {
        return Ok(vec![block_payload]);
    }
    if block_payload.is_empty() {
        return Err(malformed("laced block missing frame count byte"));
    }
    let frame_count = block_payload[0] as usize + 1;
    let mut pos = 1usize;

    match lacing {
        Lacing::None => unreachable!(),
        Lacing::Xiph => {
            let mut sizes = Vec::with_capacity(frame_count);
            let mut sum = 0usize;
            for _ in 0..(frame_count - 1) {
                let mut frame_size = 0usize;
                loop {
                    if pos >= block_payload.len() {
                        return Err(malformed("truncated Xiph lacing header"));
                    }
                    let b = block_payload[pos];
                    pos += 1;
                    frame_size = checked_add_usize(frame_size, b as usize, "Xiph frame size")?;
                    if b < 255 {
                        break;
                    }
                }
                sum = checked_add_usize(sum, frame_size, "Xiph total size")?;
                sizes.push(frame_size);
            }
            let remaining = block_payload.len() - pos;
            if sum > remaining {
                return Err(malformed("Xiph laced frames exceed block payload"));
            }
            sizes.push(remaining - sum);
            slice_frames(&block_payload[pos..], &sizes)
        }
        Lacing::Fixed => {
            let data = &block_payload[pos..];
            if !data.len().is_multiple_of(frame_count) {
                return Err(malformed(
                    "fixed-size laced payload not divisible by frame count",
                ));
            }
            let frame_size = data.len() / frame_count;
            let mut frames = Vec::with_capacity(frame_count);
            for i in 0..frame_count {
                let start = i * frame_size;
                frames.push(&data[start..start + frame_size]);
            }
            Ok(frames)
        }
        Lacing::Ebml => {
            let mut sizes = Vec::with_capacity(frame_count);
            let (first_u64, next_pos) = read_vint_u64(block_payload, pos, block_payload.len())?;
            pos = next_pos;
            let first =
                usize::try_from(first_u64).map_err(|_| malformed("EBML frame size overflow"))?;
            sizes.push(first);
            let mut sum = first;
            let mut prev = first as i64;

            for _ in 1..(frame_count - 1) {
                let (delta, next_pos) = read_signed_vint(block_payload, pos, block_payload.len())?;
                pos = next_pos;
                let cur_i64 = prev
                    .checked_add(delta)
                    .ok_or_else(|| malformed("EBML lacing size overflow"))?;
                if cur_i64 < 0 {
                    return Err(malformed("negative EBML lacing frame size"));
                }
                let cur_usize = usize::try_from(cur_i64)
                    .map_err(|_| malformed("EBML frame size exceeds usize"))?;
                sum = checked_add_usize(sum, cur_usize, "EBML total size")?;
                sizes.push(cur_usize);
                prev = cur_i64;
            }

            let remaining = block_payload.len() - pos;
            if sum > remaining {
                return Err(malformed("EBML laced frames exceed block payload"));
            }
            sizes.push(remaining - sum);
            slice_frames(&block_payload[pos..], &sizes)
        }
    }
}

fn slice_frames<'a>(data: &'a [u8], sizes: &[usize]) -> Result<Vec<&'a [u8]>, WebmError> {
    let mut frames = Vec::with_capacity(sizes.len());
    let mut off = 0usize;
    for &sz in sizes {
        let end = checked_add_usize(off, sz, "frame slice")?;
        if end > data.len() {
            return Err(malformed("laced frame extends past block end"));
        }
        frames.push(&data[off..end]);
        off = end;
    }
    Ok(frames)
}

/// The three Vorbis header packets `(ident, comment, setup)`.
pub type VorbisHeaders = (Vec<u8>, Vec<u8>, Vec<u8>);

/// Unpacks Matroska's Xiph-laced Vorbis `CodecPrivate` into `(ident, comment, setup)` packets.
pub fn parse_vorbis_codec_private(data: &[u8]) -> Result<VorbisHeaders, WebmError> {
    if data.len() < 3 {
        return Err(malformed("vorbis CodecPrivate too short"));
    }
    if data[0] != 2 {
        return Err(malformed(format!(
            "vorbis CodecPrivate must have 3 packets (count-1 == 2), got {}",
            data[0]
        )));
    }
    let frames = unpack_laced_frames(data, Lacing::Xiph)?;
    if frames.len() != 3 {
        return Err(malformed("vorbis CodecPrivate did not unpack to 3 packets"));
    }
    Ok((frames[0].to_vec(), frames[1].to_vec(), frames[2].to_vec()))
}

// ---------------------------------------------------------------------------
// WebmFile & WebmDemuxer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct WebmFile {
    bytes: Arc<[u8]>,
    segment_end: usize,
    timestamp_scale: u64,
    duration_secs: Option<f64>,
    video_track: VideoTrackInfo,
    audio_track: Option<AudioTrackInfo>,
    cues: Arc<[CueEntry]>,
    clusters: Arc<[CueEntry]>,
    first_cluster_offset: usize,
}

impl WebmFile {
    pub fn parse(bytes: Arc<[u8]>) -> Result<Self, WebmError> {
        let total_len = bytes.len();
        let mut cur = parse_ebml_header(&bytes, total_len)?;

        // Skip optional Void / CRC-32 before Segment.
        let (segment_data_offset, segment_end) = loop {
            if cur >= total_len {
                return Err(malformed("missing Segment element"));
            }
            let (id, after_id) = read_element_id(&bytes, cur, total_len)?;
            if id == ID_SEGMENT {
                let (size_opt, seg_payload_start) =
                    read_element_size(&bytes, after_id, total_len)?;
                let seg_end = match size_opt {
                    Some(sz) => {
                        let end = checked_add_usize(seg_payload_start, sz, "Segment")?;
                        if end > total_len {
                            return Err(malformed("Segment extends past EOF"));
                        }
                        end
                    }
                    None => total_len,
                };
                break (seg_payload_start, seg_end);
            } else if id == ID_VOID || id == ID_CRC32 {
                let (sz, payload_start) = read_known_size(&bytes, after_id, total_len)?;
                cur = payload_start + sz;
            } else {
                return Err(malformed(format!("expected Segment element, got 0x{id:X}")));
            }
        };

        let mut parsed_info: Option<ParsedInfo> = None;
        let mut parsed_tracks: Option<(VideoTrackInfo, Option<AudioTrackInfo>)> = None;
        let mut raw_cues: Vec<RawCue> = Vec::new();
        let mut raw_clusters: Vec<(u64, usize)> = Vec::new();
        let mut first_cluster_offset: Option<usize> = None;

        cur = segment_data_offset;
        while cur < segment_end {
            let (id, after_id) = read_element_id(&bytes, cur, segment_end)?;
            if id == ID_EBML {
                // New logical stream / concatenated segment; stop at first segment boundary.
                break;
            }
            let (size_opt, payload_start) = read_element_size(&bytes, after_id, segment_end)?;

            if id == ID_CLUSTER {
                if first_cluster_offset.is_none() {
                    first_cluster_offset = Some(cur);
                }
                let known_end = match size_opt {
                    Some(sz) => {
                        let end = checked_add_usize(payload_start, sz, "Cluster")?;
                        if end > segment_end {
                            return Err(malformed("Cluster extends past Segment end"));
                        }
                        Some(end)
                    }
                    None => None,
                };
                let (ts_ticks, cluster_end) =
                    scan_cluster(&bytes, payload_start, known_end, segment_end)?;
                raw_clusters.push((ts_ticks, cur));
                cur = cluster_end;
                continue;
            }

            let payload_end = match size_opt {
                Some(sz) => {
                    let end = checked_add_usize(payload_start, sz, "Segment child")?;
                    if end > segment_end {
                        return Err(malformed("Segment child extends past Segment end"));
                    }
                    end
                }
                None => return Err(malformed("unexpected unknown-size element inside Segment")),
            };

            match id {
                ID_INFO => parsed_info = Some(parse_info(&bytes, payload_start, payload_end)?),
                ID_TRACKS => {
                    parsed_tracks = Some(parse_tracks(&bytes, payload_start, payload_end)?)
                }
                ID_CUES => raw_cues.extend(parse_cues(&bytes, payload_start, payload_end)?),
                _ => {}
            }

            cur = payload_end;
        }

        let (video_track, audio_track) =
            parsed_tracks.ok_or_else(|| malformed("no video track"))?;
        let info = parsed_info.unwrap_or(ParsedInfo {
            timestamp_scale: DEFAULT_TIMESTAMP_SCALE_NS,
            duration_raw: None,
        });
        let timestamp_scale = info.timestamp_scale;

        let duration_secs = info
            .duration_raw
            .map(|d| d * (timestamp_scale as f64) / 1_000_000_000.0);

        let mut clusters = Vec::with_capacity(raw_clusters.len());
        for (ts_ticks, offset) in raw_clusters {
            let time_ns = ts_ticks
                .checked_mul(timestamp_scale)
                .ok_or_else(|| malformed("Cluster timestamp overflow"))?;
            clusters.push(CueEntry {
                time_ns,
                cluster_offset: offset,
            });
        }

        let mut cues = Vec::new();
        for rc in raw_cues {
            if rc.track != video_track.track_number {
                continue;
            }
            let pos_usize = usize::try_from(rc.cluster_pos)
                .map_err(|_| malformed("CueClusterPosition exceeds usize"))?;
            let cluster_offset =
                checked_add_usize(segment_data_offset, pos_usize, "CueClusterPosition")?;
            if cluster_offset >= segment_end {
                return Err(malformed("CueClusterPosition out of Segment bounds"));
            }
            let (target_id, _) = read_element_id(&bytes, cluster_offset, segment_end)?;
            if target_id != ID_CLUSTER {
                return Err(malformed("CueClusterPosition does not point to a Cluster"));
            }
            let time_ns = rc
                .time_ticks
                .checked_mul(timestamp_scale)
                .ok_or_else(|| malformed("CueTime overflow"))?;
            cues.push(CueEntry {
                time_ns,
                cluster_offset,
            });
        }
        cues.sort_by_key(|c| c.time_ns);

        let first_cluster_offset = first_cluster_offset.unwrap_or(segment_end);

        let mut file = Self {
            bytes,
            segment_end,
            timestamp_scale,
            duration_secs,
            video_track,
            audio_track,
            cues: Arc::from(cues),
            clusters: Arc::from(clusters),
            first_cluster_offset,
        };

        if file.video_track.default_duration_ns.is_none()
            && let Some(estimated_fps) = file.estimate_fps_from_packets()
        {
            file.video_track.fps = estimated_fps;
        }

        Ok(file)
    }

    fn estimate_fps_from_packets(&self) -> Option<f64> {
        let mut demux = self.video_demuxer();
        let mut timestamps = Vec::with_capacity(8);
        for _ in 0..8 {
            match demux.next_packet() {
                Ok(Some(pkt)) => timestamps.push(pkt.timestamp_ns),
                _ => break,
            }
        }
        if timestamps.len() < 2 {
            return None;
        }
        timestamps.sort_unstable();
        let span = timestamps.last().copied()? - timestamps.first().copied()?;
        if span <= 0 {
            return None;
        }
        let avg_ns = (span as f64) / ((timestamps.len() - 1) as f64);
        let fps = 1_000_000_000.0 / avg_ns;
        if fps.is_finite() && fps > 0.0 {
            Some(fps)
        } else {
            None
        }
    }

    pub fn info(&self) -> WebmInfo {
        WebmInfo {
            width: self.video_track.width,
            height: self.video_track.height,
            duration_secs: self.duration_secs,
            fps: self.video_track.fps,
            has_audio: self.audio_track.is_some(),
            video_codec: self.video_track.codec_string.clone(),
            audio_codec: self.audio_track.as_ref().map(|a| match a.codec {
                AudioCodec::Opus => "opus".to_string(),
                AudioCodec::Vorbis => "vorbis".to_string(),
            }),
        }
    }

    pub fn video_track(&self) -> &VideoTrackInfo {
        &self.video_track
    }

    pub fn audio_track(&self) -> Option<&AudioTrackInfo> {
        self.audio_track.as_ref()
    }

    pub fn cues(&self) -> &[CueEntry] {
        &self.cues
    }

    pub fn demuxer(&self) -> WebmDemuxer {
        self.make_demuxer(true, true)
    }

    pub fn video_demuxer(&self) -> WebmDemuxer {
        self.make_demuxer(true, false)
    }

    pub fn audio_demuxer(&self) -> WebmDemuxer {
        self.make_demuxer(false, true)
    }

    fn make_demuxer(&self, want_video: bool, want_audio: bool) -> WebmDemuxer {
        WebmDemuxer {
            bytes: Arc::clone(&self.bytes),
            segment_end: self.segment_end,
            timestamp_scale: self.timestamp_scale,
            video_track_number: if want_video {
                Some(self.video_track.track_number)
            } else {
                None
            },
            audio_track_number: if want_audio {
                self.audio_track.as_ref().map(|a| a.track_number)
            } else {
                None
            },
            cues: Arc::clone(&self.cues),
            clusters: Arc::clone(&self.clusters),
            pos: self.first_cluster_offset,
            in_cluster: false,
            cluster_end: None,
            cluster_timestamp: 0,
            pending: VecDeque::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct WebmDemuxer {
    bytes: Arc<[u8]>,
    segment_end: usize,
    timestamp_scale: u64,
    video_track_number: Option<u64>,
    audio_track_number: Option<u64>,
    cues: Arc<[CueEntry]>,
    clusters: Arc<[CueEntry]>,
    pos: usize,
    in_cluster: bool,
    cluster_end: Option<usize>,
    cluster_timestamp: u64,
    pending: VecDeque<Packet>,
}

impl WebmDemuxer {
    pub fn seek_ns(&mut self, target_ns: u64) -> Result<(), WebmError> {
        self.pending.clear();
        self.in_cluster = false;
        self.cluster_end = None;
        self.cluster_timestamp = 0;

        let index = if !self.cues.is_empty() {
            &self.cues[..]
        } else {
            &self.clusters[..]
        };

        if index.is_empty() {
            self.pos = self.segment_end;
            return Ok(());
        }

        let part = index.partition_point(|c| c.time_ns <= target_ns);
        let chosen = if part == 0 { 0 } else { part - 1 };
        let offset = index[chosen].cluster_offset;
        if offset >= self.segment_end {
            return Err(malformed("seek target cluster offset out of bounds"));
        }
        self.pos = offset;
        Ok(())
    }

    pub fn next_packet(&mut self) -> Result<Option<Packet>, WebmError> {
        loop {
            if let Some(pkt) = self.pending.pop_front() {
                return Ok(Some(pkt));
            }

            if !self.in_cluster {
                if !self.advance_to_next_cluster()? {
                    return Ok(None);
                }
                continue;
            }

            let limit = self.cluster_end.unwrap_or(self.segment_end);
            if self.pos >= limit {
                self.in_cluster = false;
                self.cluster_end = None;
                continue;
            }

            let (id, after_id) = read_element_id(&self.bytes, self.pos, limit)?;
            if self.cluster_end.is_none() && !is_cluster_child_id(id) && is_segment_level_id(id) {
                // Unknown-size Cluster ended at next Segment-level sibling.
                self.in_cluster = false;
                continue;
            }

            let (size, payload_start) = read_known_size(&self.bytes, after_id, limit)?;
            let payload_end = payload_start + size;
            self.pos = payload_end;

            match id {
                ID_CLUSTER_TIMESTAMP => {
                    self.cluster_timestamp = read_uint(&self.bytes[payload_start..payload_end])?;
                }
                ID_SIMPLE_BLOCK => {
                    self.emit_block(payload_start, payload_end, None, None, 0, true)?;
                }
                ID_BLOCK_GROUP => {
                    self.parse_block_group(payload_start, payload_end)?;
                }
                _ => {}
            }
        }
    }

    fn advance_to_next_cluster(&mut self) -> Result<bool, WebmError> {
        while self.pos < self.segment_end {
            let (id, after_id) = read_element_id(&self.bytes, self.pos, self.segment_end)?;
            if id == ID_EBML {
                self.pos = self.segment_end;
                return Ok(false);
            }
            let (size_opt, payload_start) =
                read_element_size(&self.bytes, after_id, self.segment_end)?;

            if id == ID_CLUSTER {
                self.cluster_end = match size_opt {
                    Some(sz) => {
                        let end = checked_add_usize(payload_start, sz, "Cluster")?;
                        if end > self.segment_end {
                            return Err(malformed("Cluster extends past Segment end"));
                        }
                        Some(end)
                    }
                    None => None,
                };
                self.pos = payload_start;
                self.in_cluster = true;
                self.cluster_timestamp = 0;
                return Ok(true);
            }

            match size_opt {
                Some(sz) => {
                    let end = checked_add_usize(payload_start, sz, "Segment element")?;
                    if end > self.segment_end {
                        return Err(malformed("Segment element extends past Segment end"));
                    }
                    self.pos = end;
                }
                None => return Err(malformed("unexpected unknown-size element between Clusters")),
            }
        }
        Ok(false)
    }

    fn parse_block_group(&mut self, start: usize, end: usize) -> Result<(), WebmError> {
        let mut block_range: Option<(usize, usize)> = None;
        let mut duration_ticks: Option<u64> = None;
        let mut discard_padding_ns: i64 = 0;
        let mut has_reference_block = false;

        let mut cur = start;
        while cur < end {
            let (id, after_id) = read_element_id(&self.bytes, cur, end)?;
            let (size, payload_start) = read_known_size(&self.bytes, after_id, end)?;
            let payload_end = payload_start + size;
            let payload = &self.bytes[payload_start..payload_end];

            match id {
                ID_BLOCK => block_range = Some((payload_start, payload_end)),
                ID_BLOCK_DURATION => duration_ticks = Some(read_uint(payload)?),
                ID_DISCARD_PADDING => discard_padding_ns = read_sint(payload)?,
                ID_REFERENCE_BLOCK => {
                    let _ = read_sint(payload)?;
                    has_reference_block = true;
                }
                _ => {}
            }
            cur = payload_end;
        }

        if let Some((b_start, b_end)) = block_range {
            let duration_ns = match duration_ticks {
                Some(ticks) => Some(
                    ticks
                        .checked_mul(self.timestamp_scale)
                        .ok_or_else(|| malformed("BlockDuration overflow"))?,
                ),
                None => None,
            };
            self.emit_block(
                b_start,
                b_end,
                Some(!has_reference_block),
                duration_ns,
                discard_padding_ns,
                false,
            )?;
        }

        Ok(())
    }

    fn emit_block(
        &mut self,
        start: usize,
        end: usize,
        keyframe_override: Option<bool>,
        duration_ns: Option<u64>,
        discard_padding_ns: i64,
        is_simple_block: bool,
    ) -> Result<(), WebmError> {
        let block = &self.bytes[start..end];
        let header = parse_block_header(block)?;
        let track = if self.video_track_number == Some(header.track_number) {
            TrackKind::Video
        } else if self.audio_track_number == Some(header.track_number) {
            TrackKind::Audio
        } else {
            return Ok(());
        };

        let abs_ticks = (self.cluster_timestamp as i128) + (header.relative_ts as i128);
        let ts_ns_i128 = abs_ticks * (self.timestamp_scale as i128);
        let timestamp_ns =
            i64::try_from(ts_ns_i128).map_err(|_| malformed("packet timestamp overflow"))?;

        let keyframe = match keyframe_override {
            Some(kf) => kf,
            None => is_simple_block && header.keyframe,
        };

        let frames = unpack_laced_frames(&block[header.payload_offset..], header.lacing)?;
        let count = frames.len();
        let per_frame_dur = duration_ns.map(|d| d / (count as u64));

        for (idx, frame_data) in frames.into_iter().enumerate() {
            let is_last = idx + 1 == count;
            self.pending.push_back(Packet {
                track,
                timestamp_ns,
                duration_ns: per_frame_dur,
                keyframe,
                discard_padding_ns: if is_last { discard_padding_ns } else { 0 },
                data: frame_data.to_vec(),
            });
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Arc<[u8]> {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        Arc::from(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}")))
    }

    fn vint_size_bytes(len: usize) -> Vec<u8> {
        if len < 0x7F {
            vec![0x80 | (len as u8)]
        } else if len < 0x3FFF {
            let v = 0x4000u16 | (len as u16);
            v.to_be_bytes().to_vec()
        } else {
            let v = 0x1000_0000u32 | (len as u32);
            v.to_be_bytes().to_vec()
        }
    }

    fn ebml_elem(id: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(id);
        out.extend_from_slice(&vint_size_bytes(payload.len()));
        out.extend_from_slice(payload);
        out
    }

    fn make_synthetic_webm(cluster_unknown_size: bool, blocks: &[Vec<u8>]) -> Arc<[u8]> {
        let ebml_body = [
            ebml_elem(&[0x42, 0x86], &[1]),
            ebml_elem(&[0x42, 0xF7], &[1]),
            ebml_elem(&[0x42, 0xF2], &[4]),
            ebml_elem(&[0x42, 0xF3], &[8]),
            ebml_elem(&[0x42, 0x82], b"webm"),
        ]
        .concat();
        let ebml = ebml_elem(&[0x1A, 0x45, 0xDF, 0xA3], &ebml_body);

        let info_body = ebml_elem(&[0x2A, 0xD7, 0xB1], &1_000_000u32.to_be_bytes());
        let info = ebml_elem(&[0x15, 0x49, 0xA9, 0x66], &info_body);

        let video_body = [
            ebml_elem(&[0xB0], &160u16.to_be_bytes()),
            ebml_elem(&[0xBA], &90u16.to_be_bytes()),
        ]
        .concat();
        let track1 = [
            ebml_elem(&[0xD7], &[1]),
            ebml_elem(&[0x83], &[1]),
            ebml_elem(&[0x86], b"V_AV1"),
            ebml_elem(&[0xE0], &video_body),
        ]
        .concat();
        let tracks_body = ebml_elem(&[0xAE], &track1);
        let tracks = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &tracks_body);

        let mut cluster_body = ebml_elem(&[0xE7], &0u16.to_be_bytes());
        for b in blocks {
            cluster_body.extend_from_slice(b);
        }
        let cluster = if cluster_unknown_size {
            let mut c = vec![0x1F, 0x43, 0xB6, 0x75, 0xFF];
            c.extend_from_slice(&cluster_body);
            c
        } else {
            ebml_elem(&[0x1F, 0x43, 0xB6, 0x75], &cluster_body)
        };

        let mut seg_body = Vec::new();
        seg_body.extend_from_slice(&info);
        seg_body.extend_from_slice(&tracks);
        seg_body.extend_from_slice(&cluster);

        let mut out = ebml;
        out.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0xFF]); // unknown-size Segment
        out.extend_from_slice(&seg_body);
        Arc::from(out)
    }

    #[test]
    fn parse_av1_opus_and_read_all_packets() {
        let webm = WebmFile::parse(fixture("av1_opus.webm")).expect("parse av1_opus.webm");
        let info = webm.info();
        assert_eq!(info.width, 160);
        assert_eq!(info.height, 90);
        assert!(info.has_audio);
        assert!(info.video_codec.starts_with("av01.0."));
        assert_eq!(info.audio_codec.as_deref(), Some("opus"));
        assert!(info.duration_secs.unwrap_or(0.0) > 1.5);
        assert!((info.fps - 30.0).abs() < 0.5);

        let audio = webm.audio_track().expect("audio track");
        assert_eq!(audio.codec, AudioCodec::Opus);
        assert_eq!(audio.sample_rate, 48_000);
        assert_eq!(audio.channels, 1);
        assert!(audio.codec_delay_ns > 0);
        assert!(audio.seek_preroll_ns > 0);

        let mut demux = webm.demuxer();
        let mut video_count = 0usize;
        let mut audio_count = 0usize;
        let mut prev_video_ts = i64::MIN;
        let mut saw_keyframe = false;

        while let Some(pkt) = demux.next_packet().expect("next_packet") {
            assert!(!pkt.data.is_empty());
            match pkt.track {
                TrackKind::Video => {
                    assert!(pkt.timestamp_ns >= prev_video_ts);
                    prev_video_ts = pkt.timestamp_ns;
                    saw_keyframe |= pkt.keyframe;
                    video_count += 1;
                }
                TrackKind::Audio => {
                    audio_count += 1;
                }
            }
        }
        assert_eq!(video_count, 60);
        assert!(audio_count > 50);
        assert!(saw_keyframe);

        let mut vdemux = webm.video_demuxer();
        let mut v_only = 0usize;
        while let Some(pkt) = vdemux.next_packet().expect("video next_packet") {
            assert_eq!(pkt.track, TrackKind::Video);
            v_only += 1;
        }
        assert_eq!(v_only, 60);

        let mut ademux = webm.audio_demuxer();
        let mut a_only = 0usize;
        while let Some(pkt) = ademux.next_packet().expect("audio next_packet") {
            assert_eq!(pkt.track, TrackKind::Audio);
            a_only += 1;
        }
        assert_eq!(a_only, audio_count);
    }

    #[test]
    fn parse_av1_vorbis_and_codec_private() {
        let webm = WebmFile::parse(fixture("av1_vorbis.webm")).expect("parse av1_vorbis.webm");
        let info = webm.info();
        assert_eq!(info.width, 160);
        assert_eq!(info.height, 90);
        assert_eq!(info.audio_codec.as_deref(), Some("vorbis"));

        let audio = webm.audio_track().expect("audio track");
        assert_eq!(audio.codec, AudioCodec::Vorbis);
        assert_eq!(audio.sample_rate, 44_100);
        assert_eq!(audio.channels, 1);

        let (ident, comment, setup) =
            parse_vorbis_codec_private(&audio.codec_private).expect("parse vorbis CodecPrivate");
        assert!(ident.starts_with(b"\x01vorbis"));
        assert!(comment.starts_with(b"\x03vorbis"));
        assert!(setup.starts_with(b"\x05vorbis"));

        let mut demux = webm.demuxer();
        let mut video_count = 0usize;
        let mut audio_count = 0usize;
        while let Some(pkt) = demux.next_packet().expect("next_packet") {
            assert!(!pkt.data.is_empty());
            match pkt.track {
                TrackKind::Video => video_count += 1,
                TrackKind::Audio => audio_count += 1,
            }
        }
        assert_eq!(video_count, 60);
        assert!(audio_count > 30);
    }

    #[test]
    fn parse_av1_red_no_audio() {
        let webm = WebmFile::parse(fixture("av1_red.webm")).expect("parse av1_red.webm");
        let info = webm.info();
        assert_eq!(info.width, 160);
        assert_eq!(info.height, 90);
        assert!(!info.has_audio);
        assert!(info.audio_codec.is_none());
        assert!(webm.audio_track().is_none());

        let mut demux = webm.demuxer();
        let mut count = 0usize;
        while let Some(pkt) = demux.next_packet().expect("next_packet") {
            assert_eq!(pkt.track, TrackKind::Video);
            assert!(!pkt.data.is_empty());
            count += 1;
        }
        assert_eq!(count, 30);

        let mut ademux = webm.audio_demuxer();
        assert!(ademux.next_packet().expect("empty audio demux").is_none());
    }

    #[test]
    fn reject_vp9_as_unsupported() {
        let err = WebmFile::parse(fixture("vp9_reject.webm")).unwrap_err();
        assert!(matches!(err, WebmError::Unsupported(_)), "got {err:?}");
    }

    #[test]
    fn seek_positions_on_opus_and_vorbis() {
        for name in ["av1_opus.webm", "av1_vorbis.webm"] {
            let webm = WebmFile::parse(fixture(name)).expect("parse fixture");
            assert!(!webm.cues().is_empty(), "{name} should have Cues");

            let mut demux = webm.video_demuxer();

            // Seek to 1.0s (middle)
            demux.seek_ns(1_000_000_000).expect("seek middle");
            let mid_pkt = demux
                .next_packet()
                .expect("packet after middle seek")
                .expect("expected video packet at middle");
            assert!(mid_pkt.keyframe);
            assert!(mid_pkt.timestamp_ns <= 1_050_000_000);
            assert!(mid_pkt.timestamp_ns >= 800_000_000);

            // Seek back to 0
            demux.seek_ns(0).expect("seek 0");
            let first_pkt = demux
                .next_packet()
                .expect("packet after seek 0")
                .expect("expected first video packet");
            assert!(first_pkt.keyframe);
            assert_eq!(first_pkt.timestamp_ns, 0);

            // Seek past end
            demux.seek_ns(60_000_000_000).expect("seek past end");
            while let Some(pkt) = demux.next_packet().expect("drain after past-end seek") {
                assert!(!pkt.data.is_empty());
            }
        }
    }

    #[test]
    fn lacing_xiph_fixed_and_ebml() {
        // Xiph lacing: 3 frames of sizes 3, 256, 4
        let mut xiph_payload = vec![2u8]; // 3 frames
        xiph_payload.push(3);
        xiph_payload.push(255);
        xiph_payload.push(1); // 255 + 1 = 256
        xiph_payload.extend_from_slice(&[0xAA; 3]);
        xiph_payload.extend_from_slice(&[0xBB; 256]);
        xiph_payload.extend_from_slice(&[0xCC; 4]);
        let frames = unpack_laced_frames(&xiph_payload, Lacing::Xiph).expect("xiph");
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0], &[0xAA; 3]);
        assert_eq!(frames[1], &[0xBB; 256]);
        assert_eq!(frames[2], &[0xCC; 4]);

        // Fixed-size lacing: 3 frames of size 4
        let mut fixed_payload = vec![2u8];
        fixed_payload.extend_from_slice(&[1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3]);
        let frames = unpack_laced_frames(&fixed_payload, Lacing::Fixed).expect("fixed");
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0], &[1, 1, 1, 1]);
        assert_eq!(frames[1], &[2, 2, 2, 2]);
        assert_eq!(frames[2], &[3, 3, 3, 3]);

        // EBML lacing: 3 frames of sizes 5, 3 (delta -2 -> 63 - 2 = 61 = 0xBD), 7
        // 1-byte unsigned VINT 5 -> 0x85; 1-byte signed VINT delta -2 -> 0x80 | (63 - 2) = 0xBD
        let mut ebml_payload = vec![2u8, 0x85, 0xBD];
        ebml_payload.extend_from_slice(&[0x11; 5]);
        ebml_payload.extend_from_slice(&[0x22; 3]);
        ebml_payload.extend_from_slice(&[0x33; 7]);
        let frames = unpack_laced_frames(&ebml_payload, Lacing::Ebml).expect("ebml");
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0], &[0x11; 5]);
        assert_eq!(frames[1], &[0x22; 3]);
        assert_eq!(frames[2], &[0x33; 7]);
    }

    #[test]
    fn block_group_discard_padding_and_unknown_size_cluster() {
        // Block (0xA1): track 1 (0x81), rel_ts 10 (0x00, 0x0A), flags 0x02 (Xiph lacing)
        let mut block = vec![0x81, 0x00, 0x0A, 0x02, 1, 2]; // 2 frames: len 2, len 3
        block.extend_from_slice(&[0xAA, 0xAA, 0xBB, 0xBB, 0xBB]);
        let mut bg_body = ebml_elem(&[0xA1], &block);
        bg_body.extend_from_slice(&ebml_elem(&[0x9B], &[20])); // BlockDuration = 20ms
        bg_body.extend_from_slice(&ebml_elem(&[0x75, 0xA2], &(-500_000i32).to_be_bytes()));
        let bg = ebml_elem(&[0xA0], &bg_body);

        let data = make_synthetic_webm(true, &[bg]);
        let webm = WebmFile::parse(data).expect("parse synthetic unknown-size cluster");
        let mut demux = webm.demuxer();

        let p0 = demux.next_packet().unwrap().unwrap();
        assert!(p0.keyframe); // no ReferenceBlock
        assert_eq!(p0.timestamp_ns, 10_000_000);
        assert_eq!(p0.duration_ns, Some(10_000_000));
        assert_eq!(p0.discard_padding_ns, 0);
        assert_eq!(p0.data, vec![0xAA, 0xAA]);

        let p1 = demux.next_packet().unwrap().unwrap();
        assert!(p1.keyframe);
        assert_eq!(p1.discard_padding_ns, -500_000);
        assert_eq!(p1.data, vec![0xBB, 0xBB, 0xBB]);

        assert!(demux.next_packet().unwrap().is_none());
    }

    #[test]
    fn av1c_accepts_10bit_and_rejects_12bit_and_non_420() {
        // high_bitdepth = 1, twelve_bit = 0: 10-bit 4:2:0
        let cs = parse_av1c_codec_string(&[0x81, 0x08, 0x4C, 0x00]).unwrap();
        assert_eq!(cs, "av01.0.08M.10");
        // high_bitdepth = 1, twelve_bit = 1: 12-bit
        let err = parse_av1c_codec_string(&[0x81, 0x00, 0x6C, 0x00]).unwrap_err();
        assert!(matches!(&err, WebmError::Unsupported(m) if m.contains("12-bit")));
        // 4:2:2 (x=1, y=0), 8 and 10 bit
        for b2 in [0x08, 0x48] {
            let err = parse_av1c_codec_string(&[0x81, 0x40, b2, 0x00]).unwrap_err();
            assert!(matches!(err, WebmError::Unsupported(_)));
        }
        // monochrome = 1
        let err = parse_av1c_codec_string(&[0x81, 0x00, 0x1C, 0x00]).unwrap_err();
        assert!(matches!(err, WebmError::Unsupported(_)));
        // chroma_subsampling = 4:4:4 (x=0, y=0)
        let err = parse_av1c_codec_string(&[0x81, 0x00, 0x00, 0x00]).unwrap_err();
        assert!(matches!(err, WebmError::Unsupported(_)));
        // valid 8-bit 4:2:0 tier H level 8 profile 0
        let cs = parse_av1c_codec_string(&[0x81, 0x08, 0x8C, 0x00]).unwrap();
        assert_eq!(cs, "av01.0.08H.08");
    }

    #[test]
    fn malformed_and_fuzz_inputs_never_panic() {
        // Truncated 0..=64 bytes
        let base = fixture("av1_red.webm");
        for len in 0..=64 {
            let slice: Arc<[u8]> = Arc::from(&base[..len]);
            if let Ok(webm) = WebmFile::parse(slice) {
                let mut d = webm.demuxer();
                while let Ok(Some(_)) = d.next_packet() {}
            }
        }

        // Deterministic PRNG bit-flips across av1_red.webm
        let mut state: u64 = 0xDEAD_BEEF_CAFE_BABE;
        let mut next_u64 = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        for _ in 0..500 {
            let mut mutated = base.to_vec();
            let flips = (next_u64() % 5) + 1;
            for _ in 0..flips {
                let idx = (next_u64() as usize) % mutated.len();
                let bit = 1u8 << ((next_u64() % 8) as u8);
                mutated[idx] ^= bit;
            }
            if let Ok(webm) = WebmFile::parse(Arc::from(mutated)) {
                let _ = webm.info();
                let mut d = webm.demuxer();
                let _ = d.seek_ns(500_000_000);
                for _ in 0..100 {
                    match d.next_packet() {
                        Ok(Some(_)) => continue,
                        _ => break,
                    }
                }
            }
        }

        // Wrong DocType ("matroska") must be rejected as Unsupported
        let mut matroska = base.to_vec();
        if let Some(pos) = matroska.windows(4).position(|w| w == b"webm") {
            matroska[pos..pos + 4].copy_from_slice(b"matr");
            let err = WebmFile::parse(Arc::from(matroska)).unwrap_err();
            assert!(matches!(err, WebmError::Unsupported(_)));
        }
    }

    #[test]
    fn fallback_cluster_seek_reference_block_fps_and_track_validation() {
        // Multi-cluster synthetic WebM without Cues and without DefaultDuration:
        // Cluster 0 @ 0ms: SimpleBlock keyframe (ts=0) + BlockGroup with ReferenceBlock (ts=40ms) + laced block
        // Cluster 1 @ 1000ms: SimpleBlock keyframe (ts=1000ms)
        let ebml_body = ebml_elem(&[0x42, 0x82], b"webm");
        let ebml = ebml_elem(&[0x1A, 0x45, 0xDF, 0xA3], &ebml_body);
        let info_body = ebml_elem(&[0x2A, 0xD7, 0xB1], &1_000_000u32.to_be_bytes());
        let info = ebml_elem(&[0x15, 0x49, 0xA9, 0x66], &info_body);

        let colour_body = [
            ebml_elem(&[0x55, 0xB1], &[6]), // BT.601
            ebml_elem(&[0x55, 0xB9], &[2]), // Full range
        ]
        .concat();
        let video_body = [
            ebml_elem(&[0xB0], &320u16.to_be_bytes()),
            ebml_elem(&[0xBA], &180u16.to_be_bytes()),
            ebml_elem(&[0x55, 0xB0], &colour_body),
        ]
        .concat();
        let track1 = [
            ebml_elem(&[0xD7], &[1]),
            ebml_elem(&[0x83], &[1]),
            ebml_elem(&[0x86], b"V_AV1"),
            ebml_elem(&[0xE0], &video_body),
        ]
        .concat();
        let tracks = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &ebml_elem(&[0xAE], &track1));

        // SimpleBlock @ ts 0, keyframe=true, laced 2 frames of size 2 each (fixed lacing)
        let sb0 = ebml_elem(&[0xA3], &[0x81, 0x00, 0x00, 0x84, 1, 1, 1, 2, 2]);
        // BlockGroup @ ts 40 with ReferenceBlock -> keyframe=false
        let bg1_body = [
            ebml_elem(&[0xA1], &[0x81, 0x00, 40, 0x00, 9, 9]),
            ebml_elem(&[0xFB], &(-40i8).to_be_bytes()),
        ]
        .concat();
        let bg1 = ebml_elem(&[0xA0], &bg1_body);
        let cluster0 = ebml_elem(
            &[0x1F, 0x43, 0xB6, 0x75],
            &[ebml_elem(&[0xE7], &[0]), sb0, bg1].concat(),
        );

        let sb2 = ebml_elem(&[0xA3], &[0x81, 0x00, 0x00, 0x80, 7, 7]);
        let cluster1 = ebml_elem(
            &[0x1F, 0x43, 0xB6, 0x75],
            &[ebml_elem(&[0xE7], &1000u16.to_be_bytes()), sb2].concat(),
        );

        let seg_body = [info.clone(), tracks.clone(), cluster0, cluster1].concat();
        let seg = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &seg_body);
        let full = [ebml.clone(), seg].concat();

        let webm = WebmFile::parse(Arc::from(full)).expect("parse multi-cluster");
        assert!(webm.cues().is_empty());
        assert_eq!(webm.video_track().color_range, ColorRange::Full);
        assert_eq!(webm.video_track().color_matrix, ColorMatrix::Bt601);
        assert_eq!(webm.video_track().codec_string, "av01.0.04M.08");
        assert!(webm.video_track().fps > 1.0 && webm.video_track().fps < 100.0);

        let mut demux = webm.demuxer();
        // Pop first laced frame, leaving 2nd in `pending`, then seek to cluster 1 -> clears pending
        let p0 = demux.next_packet().unwrap().unwrap();
        assert!(p0.keyframe);
        assert_eq!(p0.data, vec![1, 1]);

        demux.seek_ns(1_000_000_000).unwrap();
        let p_c1 = demux.next_packet().unwrap().unwrap();
        assert_eq!(p_c1.timestamp_ns, 1_000_000_000);
        assert_eq!(p_c1.data, vec![7, 7]);
        assert!(demux.next_packet().unwrap().is_none());

        // Seek back to 0 and check ReferenceBlock non-keyframe
        demux.seek_ns(0).unwrap();
        let _ = demux.next_packet().unwrap().unwrap();
        let _ = demux.next_packet().unwrap().unwrap();
        let p_ref = demux.next_packet().unwrap().unwrap();
        assert!(!p_ref.keyframe);
        assert_eq!(p_ref.timestamp_ns, 40_000_000);

        // Reject multiple video tracks
        let track2_v = [
            ebml_elem(&[0xD7], &[2]),
            ebml_elem(&[0x83], &[1]),
            ebml_elem(&[0x86], b"V_AV1"),
            ebml_elem(&[0xE0], &video_body),
        ]
        .concat();
        let tracks_2v = ebml_elem(
            &[0x16, 0x54, 0xAE, 0x6B],
            &[ebml_elem(&[0xAE], &track1), ebml_elem(&[0xAE], &track2_v)].concat(),
        );
        let seg_2v = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &[info.clone(), tracks_2v].concat());
        let err = WebmFile::parse(Arc::from([ebml.clone(), seg_2v].concat())).unwrap_err();
        assert!(matches!(err, WebmError::Unsupported(_)));

        // Reject unsupported audio codec ("A_AAC")
        let audio_aac = [
            ebml_elem(&[0xD7], &[2]),
            ebml_elem(&[0x83], &[2]),
            ebml_elem(&[0x86], b"A_AAC"),
        ]
        .concat();
        let tracks_aac = ebml_elem(
            &[0x16, 0x54, 0xAE, 0x6B],
            &[ebml_elem(&[0xAE], &track1), ebml_elem(&[0xAE], &audio_aac)].concat(),
        );
        let seg_aac = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &[info.clone(), tracks_aac].concat());
        let err = WebmFile::parse(Arc::from([ebml.clone(), seg_aac].concat())).unwrap_err();
        assert!(matches!(err, WebmError::Unsupported(_)));

        // Reject missing video track
        let seg_no_v = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &[info].concat());
        let err = WebmFile::parse(Arc::from([ebml, seg_no_v].concat())).unwrap_err();
        assert!(matches!(err, WebmError::Malformed(_)));
    }
}
