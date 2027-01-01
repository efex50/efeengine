//! EBML primitives and WebM header, info, track, cue and cluster scanning.

use super::types::*;

// ---------------------------------------------------------------------------
// EBML Primitives
// ---------------------------------------------------------------------------

pub(super) fn malformed(msg: impl Into<String>) -> WebmError {
    WebmError::Malformed(msg.into())
}

fn unsupported(msg: impl Into<String>) -> WebmError {
    WebmError::Unsupported(msg.into())
}

pub(super) fn checked_add_usize(a: usize, b: usize, context: &str) -> Result<usize, WebmError> {
    a.checked_add(b).ok_or_else(|| malformed(format!("{context}: offset overflow")))
}

pub(super) fn read_element_id(data: &[u8], pos: usize, end: usize) -> Result<(u32, usize), WebmError> {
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
pub(super) fn read_element_size(data: &[u8], pos: usize, end: usize) -> Result<(Option<usize>, usize), WebmError> {
    let (val, len, next) = read_vint_raw(data, pos, end)?;
    let unknown_sentinel = (1u64 << (7 * len)) - 1;
    if val == unknown_sentinel {
        return Ok((None, next));
    }
    let size = usize::try_from(val).map_err(|_| malformed("element size exceeds usize"))?;
    Ok((Some(size), next))
}

pub(super) fn read_known_size(data: &[u8], pos: usize, end: usize) -> Result<(usize, usize), WebmError> {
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

pub(super) fn read_vint_u64(data: &[u8], pos: usize, end: usize) -> Result<(u64, usize), WebmError> {
    let (val, len, next) = read_vint_raw(data, pos, end)?;
    let all_ones = (1u64 << (7 * len)) - 1;
    if val == all_ones {
        return Err(malformed("reserved all-ones VINT value"));
    }
    Ok((val, next))
}

pub(super) fn read_signed_vint(data: &[u8], pos: usize, end: usize) -> Result<(i64, usize), WebmError> {
    let (val, len, next) = read_vint_raw(data, pos, end)?;
    let bias = (1i64 << (7 * len - 1)) - 1;
    Ok(((val as i64) - bias, next))
}

pub(super) fn read_uint(slice: &[u8]) -> Result<u64, WebmError> {
    if slice.len() > 8 {
        return Err(malformed("EBML uint exceeds 8 bytes"));
    }
    let mut val = 0u64;
    for &b in slice {
        val = (val << 8) | (b as u64);
    }
    Ok(val)
}

pub(super) fn read_sint(slice: &[u8]) -> Result<i64, WebmError> {
    if slice.len() > 8 {
        return Err(malformed("EBML sint exceeds 8 bytes"));
    }
    if slice.is_empty() {
        return Ok(0);
    }
    let mut buf = if (slice[0] & 0x80) != 0 { [0xFFu8; 8] } else { [0x00u8; 8] };
    buf[8 - slice.len()..].copy_from_slice(slice);
    Ok(i64::from_be_bytes(buf))
}

fn read_float(slice: &[u8]) -> Result<f64, WebmError> {
    match slice.len() {
        0 => Ok(0.0),
        4 => {
            let arr: [u8; 4] = slice.try_into().map_err(|_| malformed("invalid 4-byte float"))?;
            Ok(f32::from_be_bytes(arr) as f64)
        }
        8 => {
            let arr: [u8; 8] = slice.try_into().map_err(|_| malformed("invalid 8-byte float"))?;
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

pub(super) fn is_segment_level_id(id: u32) -> bool {
    matches!(id, ID_EBML | ID_SEEK_HEAD | ID_INFO | ID_TRACKS | ID_CUES | ID_CLUSTER | ID_TAGS | ID_CHAPTERS | ID_ATTACHMENTS)
}

pub(super) fn is_cluster_child_id(id: u32) -> bool {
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

pub(super) fn parse_ebml_header(data: &[u8], end: usize) -> Result<usize, WebmError> {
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
        return Err(unsupported(format!("unsupported EBMLReadVersion {read_version}")));
    }
    if max_id_len == 0 || max_id_len > 4 {
        return Err(unsupported(format!("unsupported EBMLMaxIDLength {max_id_len}")));
    }
    if max_size_len == 0 || max_size_len > 8 {
        return Err(unsupported(format!("unsupported EBMLMaxSizeLength {max_size_len}")));
    }
    match doc_type.as_deref() {
        Some("webm") => Ok(header_end),
        Some(other) => Err(unsupported(format!("expected DocType \"webm\", got {other:?}"))),
        None => Err(malformed("missing EBML DocType")),
    }
}

pub(super) struct ParsedInfo {
    pub(super) timestamp_scale: u64,
    pub(super) duration_raw: Option<f64>,
}

pub(super) fn parse_info(data: &[u8], start: usize, end: usize) -> Result<ParsedInfo, WebmError> {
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
    Ok(ParsedInfo { timestamp_scale, duration_raw })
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

fn parse_colour(data: &[u8], start: usize, end: usize, raw: &mut RawTrack) -> Result<(), WebmError> {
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

fn parse_video_settings(data: &[u8], start: usize, end: usize, raw: &mut RawTrack) -> Result<(), WebmError> {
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

fn parse_audio_settings(data: &[u8], start: usize, end: usize, raw: &mut RawTrack) -> Result<(), WebmError> {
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

pub(super) fn parse_av1c_codec_string(codec_private: &[u8]) -> Result<String, WebmError> {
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

    if twelve_bit == 1 || monochrome == 1 || chroma_subsampling_x != 1 || chroma_subsampling_y != 1 {
        return Err(unsupported(
            "only 8-bit and 10-bit 4:2:0 AV1 (yuv420p, yuv420p10le) is supported; \
             12-bit, 4:2:2, 4:4:4 and monochrome are not",
        ));
    }

    let tier = if seq_tier_0 == 0 { 'M' } else { 'H' };
    let depth = if high_bitdepth == 1 { 10 } else { 8 };
    Ok(format!("av01.{seq_profile}.{seq_level_idx_0:02}{tier}.{depth:02}"))
}

pub(super) fn parse_tracks(data: &[u8], start: usize, end: usize) -> Result<(VideoTrackInfo, Option<AudioTrackInfo>), WebmError> {
    let mut video_tracks = Vec::new();
    let mut audio_tracks = Vec::new();

    let mut cur = start;
    while cur < end {
        let (id, after_id) = read_element_id(data, cur, end)?;
        let (size, payload_start) = read_known_size(data, after_id, end)?;
        let payload_end = payload_start + size;

        if id == ID_TRACK_ENTRY {
            let raw = parse_track_entry(data, payload_start, payload_end)?;
            let track_number =
                raw.track_number.filter(|&n| n > 0).ok_or_else(|| malformed("TrackEntry missing valid nonzero TrackNumber"))?;
            let track_type = raw.track_type.ok_or_else(|| malformed("TrackEntry missing TrackType"))?;
            let codec_id = raw.codec_id.as_deref().ok_or_else(|| malformed("TrackEntry missing CodecID"))?;

            match track_type {
                TRACK_TYPE_VIDEO => {
                    if codec_id != "V_AV1" {
                        return Err(unsupported(format!("unsupported video codec: {codec_id}")));
                    }
                    let pw = raw.pixel_width.ok_or_else(|| malformed("video track missing PixelWidth"))?;
                    let ph = raw.pixel_height.ok_or_else(|| malformed("video track missing PixelHeight"))?;
                    let width = u32::try_from(pw).ok().filter(|&v| v > 0).ok_or_else(|| malformed("invalid video PixelWidth"))?;
                    let height = u32::try_from(ph).ok().filter(|&v| v > 0).ok_or_else(|| malformed("invalid video PixelHeight"))?;

                    let codec_string = parse_av1c_codec_string(&raw.codec_private)?;
                    let color_range = match raw.color_range {
                        Some(2) => ColorRange::Full,
                        _ => ColorRange::Limited,
                    };
                    let color_matrix = match raw.matrix_coefficients {
                        Some(5 | 6) => ColorMatrix::Bt601,
                        _ => ColorMatrix::Bt709,
                    };
                    let fps =
                        raw.default_duration_ns.map(|d| 1_000_000_000.0 / (d as f64)).filter(|f| f.is_finite() && *f > 0.0).unwrap_or(30.0);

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
                    let channels = u16::try_from(ch_u64).ok().filter(|&c| c > 0).ok_or_else(|| malformed("invalid audio Channels"))?;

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

pub(super) struct RawCue {
    pub(super) time_ticks: u64,
    pub(super) track: u64,
    pub(super) cluster_pos: u64,
}

pub(super) fn parse_cues(data: &[u8], start: usize, end: usize) -> Result<Vec<RawCue>, WebmError> {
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
                            let (tp_size, tp_payload_start) = read_known_size(data, tp_after, pt_payload_end)?;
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
                    cues.push(RawCue { time_ticks: t_ticks, track, cluster_pos });
                }
            }
        }
        cur = payload_end;
    }
    Ok(cues)
}

/// Scans a Cluster element starting after its ID+size, returning `(cluster_timestamp_ticks, cluster_end)`.
pub(super) fn scan_cluster(data: &[u8], payload_start: usize, known_end: Option<usize>, seg_end: usize) -> Result<(u64, usize), WebmError> {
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
