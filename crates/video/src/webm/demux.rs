//! Block lacing, Vorbis `CodecPrivate` unpacking, [`WebmFile`] and [`WebmDemuxer`].

use std::collections::VecDeque;
use std::sync::Arc;

use super::ebml::{
    ParsedInfo, RawCue, checked_add_usize, is_cluster_child_id, is_segment_level_id, malformed, parse_cues, parse_ebml_header, parse_info,
    parse_tracks, read_element_id, read_element_size, read_known_size, read_signed_vint, read_sint, read_uint, read_vint_u64, scan_cluster,
};
use super::types::*;

// ---------------------------------------------------------------------------
// Block & Lacing Parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lacing {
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
    Ok(ParsedBlockHeader { track_number, relative_ts, keyframe, lacing, payload_offset: after_flags })
}

/// Unpacks a block's laced (or unlaced) frame slices from `block_payload`.
pub(super) fn unpack_laced_frames(block_payload: &[u8], lacing: Lacing) -> Result<Vec<&[u8]>, WebmError> {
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
                return Err(malformed("fixed-size laced payload not divisible by frame count"));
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
            let first = usize::try_from(first_u64).map_err(|_| malformed("EBML frame size overflow"))?;
            sizes.push(first);
            let mut sum = first;
            let mut prev = first as i64;

            for _ in 1..(frame_count - 1) {
                let (delta, next_pos) = read_signed_vint(block_payload, pos, block_payload.len())?;
                pos = next_pos;
                let cur_i64 = prev.checked_add(delta).ok_or_else(|| malformed("EBML lacing size overflow"))?;
                if cur_i64 < 0 {
                    return Err(malformed("negative EBML lacing frame size"));
                }
                let cur_usize = usize::try_from(cur_i64).map_err(|_| malformed("EBML frame size exceeds usize"))?;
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
        return Err(malformed(format!("vorbis CodecPrivate must have 3 packets (count-1 == 2), got {}", data[0])));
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
                let (size_opt, seg_payload_start) = read_element_size(&bytes, after_id, total_len)?;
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
                let (ts_ticks, cluster_end) = scan_cluster(&bytes, payload_start, known_end, segment_end)?;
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
                ID_TRACKS => parsed_tracks = Some(parse_tracks(&bytes, payload_start, payload_end)?),
                ID_CUES => raw_cues.extend(parse_cues(&bytes, payload_start, payload_end)?),
                _ => {}
            }

            cur = payload_end;
        }

        let (video_track, audio_track) = parsed_tracks.ok_or_else(|| malformed("no video track"))?;
        let info = parsed_info.unwrap_or(ParsedInfo { timestamp_scale: DEFAULT_TIMESTAMP_SCALE_NS, duration_raw: None });
        let timestamp_scale = info.timestamp_scale;

        let duration_secs = info.duration_raw.map(|d| d * (timestamp_scale as f64) / 1_000_000_000.0);

        let mut clusters = Vec::with_capacity(raw_clusters.len());
        for (ts_ticks, offset) in raw_clusters {
            let time_ns = ts_ticks.checked_mul(timestamp_scale).ok_or_else(|| malformed("Cluster timestamp overflow"))?;
            clusters.push(CueEntry { time_ns, cluster_offset: offset });
        }

        let mut cues = Vec::new();
        for rc in raw_cues {
            if rc.track != video_track.track_number {
                continue;
            }
            let pos_usize = usize::try_from(rc.cluster_pos).map_err(|_| malformed("CueClusterPosition exceeds usize"))?;
            let cluster_offset = checked_add_usize(segment_data_offset, pos_usize, "CueClusterPosition")?;
            if cluster_offset >= segment_end {
                return Err(malformed("CueClusterPosition out of Segment bounds"));
            }
            let (target_id, _) = read_element_id(&bytes, cluster_offset, segment_end)?;
            if target_id != ID_CLUSTER {
                return Err(malformed("CueClusterPosition does not point to a Cluster"));
            }
            let time_ns = rc.time_ticks.checked_mul(timestamp_scale).ok_or_else(|| malformed("CueTime overflow"))?;
            cues.push(CueEntry { time_ns, cluster_offset });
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
        if fps.is_finite() && fps > 0.0 { Some(fps) } else { None }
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
            video_track_number: if want_video { Some(self.video_track.track_number) } else { None },
            audio_track_number: if want_audio { self.audio_track.as_ref().map(|a| a.track_number) } else { None },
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

        let index = if self.cues.is_empty() { &self.clusters[..] } else { &self.cues[..] };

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
            let (size_opt, payload_start) = read_element_size(&self.bytes, after_id, self.segment_end)?;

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
                Some(ticks) => Some(ticks.checked_mul(self.timestamp_scale).ok_or_else(|| malformed("BlockDuration overflow"))?),
                None => None,
            };
            self.emit_block(b_start, b_end, Some(!has_reference_block), duration_ns, discard_padding_ns, false)?;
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
        let timestamp_ns = i64::try_from(ts_ns_i128).map_err(|_| malformed("packet timestamp overflow"))?;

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
