//! Native AV1 decoder wrapper using `rav1d` 1.1.0.

#[allow(unsafe_code)]
mod ffi;

use rav1d::include::dav1d::headers::{DAV1D_MC_BT470BG, DAV1D_MC_BT601, DAV1D_MC_BT709, DAV1D_PIXEL_LAYOUT_I420, Dav1dMatrixCoefficients};

use crate::backend::{ColorMatrix, ColorRange, VideoError, YuvFrame};

/// Bounds retry loops when `dav1d_send_data` returns `EAGAIN` without producing output.
const MAX_EAGAIN_RETRIES: usize = 64;
/// Bounds pictures emitted from a single `decode_packet` or `flush` call on hostile streams.
const MAX_FRAMES_PER_CALL: usize = 1024;

/// Native AV1 decoder wrapping `rav1d` with synchronous tile parallelism.
pub struct Av1Decoder {
    ctx: ffi::Context,
    default_range: ColorRange,
    default_matrix: ColorMatrix,
}

impl Av1Decoder {
    /// Creates a new AV1 decoder with `threads.clamp(1, 256)` worker threads.
    ///
    /// Configures `max_frame_delay = 1` (tile parallelism only, no async frame reordering), lenient
    /// standard compliance, silenced logging, and a 120 MP frame size limit.
    pub fn new(threads: u32, default_range: ColorRange, default_matrix: ColorMatrix) -> Result<Self, VideoError> {
        let ctx = ffi::Context::open(threads)?;
        Ok(Self { ctx, default_range, default_matrix })
    }

    /// Feeds one AV1 packet (temporal unit) and appends any decoded frames to `out`.
    pub fn decode_packet(&mut self, data: &[u8], pts_secs: f64, out: &mut Vec<YuvFrame>) -> Result<(), VideoError> {
        let mut packet = ffi::Data::from_slice(data)?;
        let mut emitted = 0usize;
        let mut stalled_eagain = 0usize;

        loop {
            match self.ctx.send_data(&mut packet) {
                Ok(()) => break,
                Err(ffi::SendError::Again) => {
                    let drained = self.drain_pictures(pts_secs, out, &mut emitted)?;
                    if drained == 0 {
                        stalled_eagain += 1;
                        if stalled_eagain >= MAX_EAGAIN_RETRIES {
                            return Err(VideoError::Decode("AV1 decoder stalled with repeated EAGAIN".into()));
                        }
                    } else {
                        stalled_eagain = 0;
                    }
                }
                Err(ffi::SendError::Other(code)) => {
                    return Err(VideoError::Decode(format!("AV1 decode failed: error {code}")));
                }
            }
        }

        let _ = self.drain_pictures(pts_secs, out, &mut emitted)?;
        Ok(())
    }

    /// Drains any buffered frames from the decoder and resets internal state.
    pub fn flush(&mut self, last_pts_secs: f64, out: &mut Vec<YuvFrame>) -> Result<(), VideoError> {
        // Drain before calling `dav1d_flush`, which discards pending input and buffered frames.
        let mut pending = Vec::new();
        let mut emitted = 0usize;
        let drained = self.drain_pictures(last_pts_secs, &mut pending, &mut emitted);
        self.ctx.flush();
        drained?;
        out.extend(pending);
        Ok(())
    }

    /// Resets the decoder state cleanly for seeking or looping.
    pub fn reset(&mut self) -> Result<(), VideoError> {
        self.ctx.flush();
        Ok(())
    }

    fn drain_pictures(&mut self, pts_secs: f64, out: &mut Vec<YuvFrame>, emitted: &mut usize) -> Result<usize, VideoError> {
        let mut count = 0usize;
        loop {
            match self.ctx.get_picture() {
                Ok(Some(pic)) => {
                    if *emitted >= MAX_FRAMES_PER_CALL {
                        return Err(VideoError::Decode("AV1 decoder exceeded maximum frames per call".into()));
                    }
                    out.push(frame_to_yuv(&pic, pts_secs, self.default_range, self.default_matrix)?);
                    *emitted += 1;
                    count += 1;
                }
                Ok(None) => return Ok(count),
                Err(code) => return Err(VideoError::Decode(format!("AV1 get_frame failed: error {code}"))),
            }
        }
    }
}

/// Converts a decoded `rav1d` picture into tightly packed I420 planes: one byte per sample at
/// 8 bits, little-endian `u16` per sample at 10 bits (12-bit is refused).
fn frame_to_yuv(pic: &ffi::Picture, pts_secs: f64, default_range: ColorRange, default_matrix: ColorMatrix) -> Result<YuvFrame, VideoError> {
    let layout = pic.pixel_layout();
    if layout != DAV1D_PIXEL_LAYOUT_I420 {
        return Err(VideoError::Unsupported(format!("unsupported AV1 pixel layout {layout} (only 4:2:0 / I420 is supported)")));
    }

    let raw_bpc = pic.bit_depth();
    let (bit_depth, bps): (u8, usize) = match raw_bpc {
        8 => (8, 1),
        10 => (10, 2),
        other => {
            return Err(VideoError::Unsupported(format!("{other}-bit AV1 is not supported (only 8-bit and 10-bit 4:2:0)")));
        }
    };

    let (raw_w, raw_h) = (pic.width(), pic.height());
    let width = usize::try_from(raw_w).ok().filter(|&w| w > 0).ok_or_else(|| VideoError::Decode(format!("invalid AV1 width {raw_w}")))?;
    let height = usize::try_from(raw_h).ok().filter(|&h| h > 0).ok_or_else(|| VideoError::Decode(format!("invalid AV1 height {raw_h}")))?;
    if (width as u64).saturating_mul(height as u64) > u64::from(ffi::FRAME_SIZE_LIMIT) {
        return Err(VideoError::Unsupported(format!("AV1 frame {width}x{height} exceeds limit")));
    }

    let uv_width = width.div_ceil(2);
    let uv_height = height.div_ceil(2);

    let y = pack_plane(pic.plane_rows(0, width, height, bps)?, width, height, bit_depth)?;
    let u = pack_plane(pic.plane_rows(1, uv_width, uv_height, bps)?, uv_width, uv_height, bit_depth)?;
    let v = pack_plane(pic.plane_rows(2, uv_width, uv_height, bps)?, uv_width, uv_height, bit_depth)?;

    let (range, matrix) = match pic.color_info() {
        Some((raw_range, raw_matrix)) => (map_color_range(raw_range), map_color_matrix(raw_matrix, default_matrix)),
        None => (default_range, default_matrix),
    };

    Ok(YuvFrame {
        width: width as u32,
        height: height as u32,
        uv_width: uv_width as u32,
        uv_height: uv_height as u32,
        y,
        u,
        v,
        pts_secs,
        range,
        matrix,
        bit_depth,
    })
}

/// Copies rows from a checked strided plane into tightly packed bytes. For 10-bit planes, samples
/// are clamped to 0..=1023 and emitted as little-endian `u16`.
fn pack_plane<'a>(rows: impl Iterator<Item = &'a [u8]>, width: usize, height: usize, bit_depth: u8) -> Result<Vec<u8>, VideoError> {
    if bit_depth == 8 {
        let mut buf = Vec::with_capacity(width * height);
        for row in rows {
            buf.extend_from_slice(row);
        }
        Ok(buf)
    } else {
        let mut buf = Vec::with_capacity(width * height * 2);
        for row in rows {
            let (chunks, rem) = row.as_chunks::<2>();
            if !rem.is_empty() {
                return Err(VideoError::Decode("AV1 10-bit plane row has odd byte length".into()));
            }
            for &chunk in chunks {
                buf.extend_from_slice(&u16::from_ne_bytes(chunk).min(1023).to_le_bytes());
            }
        }
        Ok(buf)
    }
}

fn map_color_range(range: u8) -> ColorRange {
    if range != 0 { ColorRange::Full } else { ColorRange::Limited }
}

fn map_color_matrix(matrix: Dav1dMatrixCoefficients, default_matrix: ColorMatrix) -> ColorMatrix {
    match matrix {
        DAV1D_MC_BT709 => ColorMatrix::Bt709,
        DAV1D_MC_BT601 | DAV1D_MC_BT470BG => ColorMatrix::Bt601,
        _ => default_matrix,
    }
}

#[cfg(test)]
mod tests {
    use rav1d::include::dav1d::headers::{DAV1D_MC_BT2020_NCL, DAV1D_MC_UNKNOWN};

    use super::*;
    use crate::webm::{TrackKind, WebmFile};

    #[test]
    fn init_reset_and_empty_flush() {
        let mut decoder =
            Av1Decoder::new(0, ColorRange::Limited, ColorMatrix::Bt709).expect("decoder init with threads=0 should clamp to 1 and succeed");

        let mut frames = Vec::new();
        decoder.flush(0.0, &mut frames).expect("empty flush should succeed");
        assert!(frames.is_empty());

        decoder.reset().expect("reset should succeed");

        decoder.decode_packet(&[], 0.0, &mut frames).expect("empty packet should not fail");
        assert!(frames.is_empty());
    }

    #[test]
    fn color_range_mapping() {
        assert_eq!(map_color_range(0), ColorRange::Limited);
        assert_eq!(map_color_range(1), ColorRange::Full);
    }

    #[test]
    fn color_matrix_mapping_and_fallback() {
        assert_eq!(map_color_matrix(DAV1D_MC_BT709, ColorMatrix::Bt601), ColorMatrix::Bt709);
        assert_eq!(map_color_matrix(DAV1D_MC_BT601, ColorMatrix::Bt709), ColorMatrix::Bt601);
        assert_eq!(map_color_matrix(DAV1D_MC_BT470BG, ColorMatrix::Bt709), ColorMatrix::Bt601);
        assert_eq!(map_color_matrix(DAV1D_MC_UNKNOWN, ColorMatrix::Bt709), ColorMatrix::Bt709);
        assert_eq!(map_color_matrix(DAV1D_MC_UNKNOWN, ColorMatrix::Bt601), ColorMatrix::Bt601);
        assert_eq!(map_color_matrix(DAV1D_MC_BT2020_NCL, ColorMatrix::Bt709), ColorMatrix::Bt709);
    }

    const FIXTURE_10BIT: &[u8] = include_bytes!("../../tests/fixtures/av1_10bit.webm");
    const FIXTURE_OPUS: &[u8] = include_bytes!("../../tests/fixtures/av1_opus.webm");

    /// Decodes the first frame of a fixture.
    fn first_frame(bytes: &'static [u8]) -> YuvFrame {
        let file = WebmFile::parse(std::sync::Arc::from(bytes)).expect("fixture parses");
        let mut demuxer = file.video_demuxer();
        let mut decoder = Av1Decoder::new(1, ColorRange::Limited, ColorMatrix::Bt709).unwrap();
        let mut frames = Vec::new();
        while frames.is_empty() {
            let packet = demuxer.next_packet().expect("demux").expect("fixture has a frame");
            assert_eq!(packet.track, TrackKind::Video);
            decoder.decode_packet(&packet.data, packet.timestamp_ns as f64 / 1e9, &mut frames).expect("decode");
        }
        frames.swap_remove(0)
    }

    fn fnv(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
    }

    #[test]
    fn ten_bit_fixture_decodes_to_16bit_planes() {
        let f = first_frame(FIXTURE_10BIT);
        assert_eq!((f.width, f.height, f.uv_width, f.uv_height), (160, 90, 80, 45));
        assert_eq!(f.bit_depth, 10);
        assert_eq!(f.bytes_per_sample(), 2);
        assert_eq!(f.y.len(), 160 * 90 * 2);
        assert_eq!(f.u.len(), 80 * 45 * 2);
        let samples: Vec<u16> = f.y.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        assert!(samples.iter().all(|&s| s <= 1023));
        // testsrc2 is a bright colourful pattern: limited-range luma spans most of 64..=940
        let (min, max) = (samples.iter().min().unwrap(), samples.iter().max().unwrap());
        assert!(*min < 200 && *max > 700, "implausible luma range {min}..{max}");
        // the 10-bit codes use more than 8 bits of precision (not just multiples of 4)
        assert!(samples.iter().any(|s| s % 4 != 0));
        // Pinned: the decoder is deterministic, so a change here means the pixels changed.
        assert_eq!(fnv(&f.y), 5_372_240_331_132_182_967);
    }

    #[test]
    fn ten_bit_cpu_conversion_is_close_to_the_8bit_fixture() {
        let ten = first_frame(FIXTURE_10BIT);
        let eight = first_frame(FIXTURE_OPUS);
        assert_eq!(eight.bit_depth, 8);
        let (a, b) = (ten.to_rgba8(), eight.to_rgba8());
        assert_eq!(a.len(), b.len());
        assert!(!a.is_empty());
        // Same lavfi source, different encodes: the mean error stays small.
        let total: u64 = a.iter().zip(&b).map(|(x, y)| u64::from(x.abs_diff(*y))).sum();
        let mean = total as f64 / a.len() as f64;
        assert!(mean < 6.0, "mean abs RGBA difference {mean}");
        // And narrowing to 8 bits first (the SDL path) gives nearly the same picture.
        let narrow = ten.to_8bit().unwrap().to_rgba8();
        let total: u64 = a.iter().zip(&narrow).map(|(x, y)| u64::from(x.abs_diff(*y))).sum();
        assert!((total as f64 / a.len() as f64) < 1.5);
    }

    #[test]
    fn garbage_and_truncated_packets_do_not_panic_or_hang() {
        let mut decoder = Av1Decoder::new(1, ColorRange::Limited, ColorMatrix::Bt709).expect("init");
        let mut frames = Vec::new();
        let garbage: [&[u8]; 6] = [
            &[0xff],
            &[0x00; 32],
            &[0x12, 0x00, 0x0a, 0x0f, 0xff, 0xff, 0xff, 0xff],
            &[0x0a, 0xff, 0xff, 0xff, 0xff, 0xff],
            &[0x32; 512],
            &[0x02, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80],
        ];
        for pkt in garbage {
            let _ = decoder.decode_packet(pkt, 0.0, &mut frames);
        }
        let _ = decoder.flush(0.0, &mut frames);

        // Truncate every prefix of a real packet.
        let file = WebmFile::parse(std::sync::Arc::from(FIXTURE_OPUS)).expect("fixture parses");
        let first_pkt = file.video_demuxer().next_packet().expect("demux").expect("packet");
        for len in [1, 2, 4, 8, 16, first_pkt.data.len() / 2, first_pkt.data.len().saturating_sub(1)] {
            decoder.reset().expect("reset");
            let _ = decoder.decode_packet(&first_pkt.data[..len], 0.0, &mut frames);
            let _ = decoder.flush(0.0, &mut frames);
        }

        // Decoder remains usable after hostile input.
        decoder.reset().expect("reset");
        frames.clear();
        decoder.decode_packet(&first_pkt.data, 0.0, &mut frames).expect("valid packet after reset");
        decoder.flush(0.0, &mut frames).expect("flush after valid packet");
        assert!(!frames.is_empty());
    }

    #[test]
    fn repeated_create_and_drop_cycles() {
        for i in 0..64 {
            let threads = (i % 4) as u32 + 1;
            let mut decoder = Av1Decoder::new(threads, ColorRange::Limited, ColorMatrix::Bt709).expect("init");
            decoder.reset().expect("reset");
            drop(decoder);
        }
    }

    #[test]
    fn reset_mid_stream_restarts_cleanly() {
        let file = WebmFile::parse(std::sync::Arc::from(FIXTURE_OPUS)).expect("fixture parses");
        let mut demux = file.video_demuxer();
        let mut packets = Vec::new();
        while let Some(pkt) = demux.next_packet().expect("demux") {
            if pkt.track == TrackKind::Video {
                packets.push(pkt);
            }
            if packets.len() >= 10 {
                break;
            }
        }
        assert!(packets.len() >= 5);

        let mut decoder = Av1Decoder::new(2, ColorRange::Limited, ColorMatrix::Bt709).expect("init");
        let mut first_run = Vec::new();
        decoder.decode_packet(&packets[0].data, 0.0, &mut first_run).expect("first keyframe");
        let first_hash = fnv(&first_run[0].y);

        // Decode further into the stream, then reset mid-stream without flushing.
        let mut mid = Vec::new();
        for pkt in &packets[1..5] {
            decoder.decode_packet(&pkt.data, pkt.timestamp_ns as f64 / 1e9, &mut mid).expect("mid packet");
        }
        decoder.reset().expect("mid-stream reset");

        // Decoding from the keyframe again must reproduce the exact first frame.
        let mut second_run = Vec::new();
        decoder.decode_packet(&packets[0].data, 0.0, &mut second_run).expect("post-reset keyframe");
        assert!(!second_run.is_empty());
        assert_eq!(fnv(&second_run[0].y), first_hash);
    }

    #[test]
    fn decoder_can_move_across_threads() {
        let file = WebmFile::parse(std::sync::Arc::from(FIXTURE_OPUS)).expect("fixture parses");
        let mut demux = file.video_demuxer();
        let pkt = demux.next_packet().expect("demux").expect("packet");

        let decoder = Av1Decoder::new(2, ColorRange::Limited, ColorMatrix::Bt709).expect("init");
        let handle = std::thread::spawn(move || {
            let mut decoder = decoder;
            let mut frames = Vec::new();
            decoder.decode_packet(&pkt.data, 0.0, &mut frames).expect("decode on spawned thread");
            decoder.flush(0.0, &mut frames).expect("flush on spawned thread");
            (decoder, frames)
        });
        let (mut decoder, frames) = handle.join().expect("thread join");
        assert!(!frames.is_empty());
        decoder.reset().expect("reset back on original thread");
    }
}
