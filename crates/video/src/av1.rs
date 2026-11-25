//! Native AV1 decoder wrapper using `rav1d-safe`.

use crate::backend::{ColorMatrix, ColorRange, VideoError, YuvFrame};
use rav1d_safe::src::managed::{
    ColorRange as Rav1dColorRange, Decoder, Frame, MatrixCoefficients, PixelLayout, PlaneView16, PlaneView8,
    Planes, Settings, Strictness,
};

/// Native AV1 decoder wrapping `rav1d-safe` with synchronous tile parallelism.
pub struct Av1Decoder {
    inner: Decoder,
    default_range: ColorRange,
    default_matrix: ColorMatrix,
}

impl Av1Decoder {
    /// Creates a new AV1 decoder with `threads.max(1)` worker threads.
    ///
    /// Configures `max_frame_delay = 1` (tile parallelism only, no async frame
    /// reordering) and `Strictness::Lenient` for resilient video playback.
    pub fn new(
        threads: u32,
        default_range: ColorRange,
        default_matrix: ColorMatrix,
    ) -> Result<Self, VideoError> {
        let mut settings = Settings::default();
        settings.threads = threads.max(1);
        settings.max_frame_delay = 1;
        settings.strictness = Strictness::Lenient;

        let inner = Decoder::with_settings(settings)
            .map_err(|e| VideoError::Backend(format!("AV1 decoder init failed: {}", e.error())))?;

        Ok(Self {
            inner,
            default_range,
            default_matrix,
        })
    }

    /// Feeds one AV1 packet (temporal unit) and appends any decoded frames to `out`.
    pub fn decode_packet(
        &mut self,
        data: &[u8],
        pts_secs: f64,
        out: &mut Vec<YuvFrame>,
    ) -> Result<(), VideoError> {
        if let Some(frame) = self
            .inner
            .decode(data)
            .map_err(|e| VideoError::Decode(format!("AV1 decode failed: {}", e.error())))?
        {
            out.push(frame_to_yuv(
                &frame,
                pts_secs,
                self.default_range,
                self.default_matrix,
            )?);
        }

        while let Some(frame) = self
            .inner
            .get_frame()
            .map_err(|e| VideoError::Decode(format!("AV1 get_frame failed: {}", e.error())))?
        {
            out.push(frame_to_yuv(
                &frame,
                pts_secs,
                self.default_range,
                self.default_matrix,
            )?);
        }

        Ok(())
    }

    /// Drains any buffered frames from the decoder and resets internal state.
    pub fn flush(&mut self, last_pts_secs: f64, out: &mut Vec<YuvFrame>) -> Result<(), VideoError> {
        let frames = self
            .inner
            .flush()
            .map_err(|e| VideoError::Decode(format!("AV1 flush failed: {}", e.error())))?;

        for frame in frames {
            out.push(frame_to_yuv(
                &frame,
                last_pts_secs,
                self.default_range,
                self.default_matrix,
            )?);
        }

        Ok(())
    }

    /// Resets the decoder state cleanly for seeking or looping.
    pub fn reset(&mut self) -> Result<(), VideoError> {
        let _ = self.inner.flush();
        Ok(())
    }
}

/// Converts a decoded `rav1d-safe` `Frame` into tightly packed I420 planes: one byte per sample at
/// 8 bits, little-endian `u16` per sample at 10 bits (12-bit is refused).
fn frame_to_yuv(
    frame: &Frame,
    pts_secs: f64,
    default_range: ColorRange,
    default_matrix: ColorMatrix,
) -> Result<YuvFrame, VideoError> {
    if frame.pixel_layout() != PixelLayout::I420 {
        return Err(VideoError::Unsupported(format!(
            "unsupported AV1 pixel layout {:?} (only 4:2:0 / I420 is supported)",
            frame.pixel_layout()
        )));
    }

    let missing = |plane: &str| VideoError::Decode(format!("AV1 I420 frame missing {plane} plane"));
    let differ = || VideoError::Decode("AV1 I420 frame U and V plane dimensions differ".into());

    let (bit_depth, width, height, uv_width, uv_height, y, u, v) = match frame.planes() {
        Planes::Depth8(planes) => {
            let (yp, up, vp) = (
                planes.y(),
                planes.u().ok_or_else(|| missing("U"))?,
                planes.v().ok_or_else(|| missing("V"))?,
            );
            if (vp.width(), vp.height()) != (up.width(), up.height()) {
                return Err(differ());
            }
            (
                8u8,
                yp.width() as u32,
                yp.height() as u32,
                up.width() as u32,
                up.height() as u32,
                pack_plane(&yp),
                pack_plane(&up),
                pack_plane(&vp),
            )
        }
        Planes::Depth16(planes) => {
            let depth = frame.bit_depth();
            if depth != 10 {
                return Err(VideoError::Unsupported(format!(
                    "{depth}-bit AV1 is not supported (only 8-bit and 10-bit 4:2:0)"
                )));
            }
            let (yp, up, vp) = (
                planes.y(),
                planes.u().ok_or_else(|| missing("U"))?,
                planes.v().ok_or_else(|| missing("V"))?,
            );
            if (vp.width(), vp.height()) != (up.width(), up.height()) {
                return Err(differ());
            }
            (
                10u8,
                yp.width() as u32,
                yp.height() as u32,
                up.width() as u32,
                up.height() as u32,
                pack_plane16(&yp),
                pack_plane16(&up),
                pack_plane16(&vp),
            )
        }
    };

    let _ = default_range;
    let color_info = frame.color_info();
    let range = map_color_range(color_info.color_range);
    let matrix = map_color_matrix(color_info.matrix_coefficients, default_matrix);

    Ok(YuvFrame {
        width,
        height,
        uv_width,
        uv_height,
        y,
        u,
        v,
        pts_secs,
        range,
        matrix,
        bit_depth,
    })
}

fn pack_plane(plane: &PlaneView8<'_>) -> Vec<u8> {
    let width = plane.width();
    let height = plane.height();
    let mut buf = Vec::with_capacity(width * height);
    for row in plane.rows() {
        buf.extend_from_slice(&row[..width]);
    }
    buf
}

/// Packs a 10-bit plane as little-endian `u16` bytes (samples clamped to 10 bits).
fn pack_plane16(plane: &PlaneView16<'_>) -> Vec<u8> {
    let width = plane.width();
    let height = plane.height();
    let mut buf = Vec::with_capacity(width * height * 2);
    for row in plane.rows() {
        for &sample in &row[..width] {
            buf.extend_from_slice(&sample.min(1023).to_le_bytes());
        }
    }
    buf
}

fn map_color_range(range: Rav1dColorRange) -> ColorRange {
    match range {
        Rav1dColorRange::Full => ColorRange::Full,
        Rav1dColorRange::Limited => ColorRange::Limited,
    }
}

fn map_color_matrix(matrix: MatrixCoefficients, default_matrix: ColorMatrix) -> ColorMatrix {
    match matrix {
        MatrixCoefficients::BT709 => ColorMatrix::Bt709,
        MatrixCoefficients::BT601 | MatrixCoefficients::BT470BG => ColorMatrix::Bt601,
        _ => default_matrix,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_reset_and_empty_flush() {
        let mut decoder = Av1Decoder::new(0, ColorRange::Limited, ColorMatrix::Bt709)
            .expect("decoder init with threads=0 should clamp to 1 and succeed");

        let mut frames = Vec::new();
        decoder.flush(0.0, &mut frames).expect("empty flush should succeed");
        assert!(frames.is_empty());

        decoder.reset().expect("reset should succeed");

        decoder
            .decode_packet(&[], 0.0, &mut frames)
            .expect("empty packet should not fail");
        assert!(frames.is_empty());
    }

    #[test]
    fn color_range_mapping() {
        assert_eq!(map_color_range(Rav1dColorRange::Limited), ColorRange::Limited);
        assert_eq!(map_color_range(Rav1dColorRange::Full), ColorRange::Full);
    }

    #[test]
    fn color_matrix_mapping_and_fallback() {
        assert_eq!(
            map_color_matrix(MatrixCoefficients::BT709, ColorMatrix::Bt601),
            ColorMatrix::Bt709
        );
        assert_eq!(
            map_color_matrix(MatrixCoefficients::BT601, ColorMatrix::Bt709),
            ColorMatrix::Bt601
        );
        assert_eq!(
            map_color_matrix(MatrixCoefficients::BT470BG, ColorMatrix::Bt709),
            ColorMatrix::Bt601
        );
        assert_eq!(
            map_color_matrix(MatrixCoefficients::Unspecified, ColorMatrix::Bt709),
            ColorMatrix::Bt709
        );
        assert_eq!(
            map_color_matrix(MatrixCoefficients::Unspecified, ColorMatrix::Bt601),
            ColorMatrix::Bt601
        );
        assert_eq!(
            map_color_matrix(MatrixCoefficients::BT2020NCL, ColorMatrix::Bt709),
            ColorMatrix::Bt709
        );
    }

    const FIXTURE_10BIT: &[u8] = include_bytes!("../tests/fixtures/av1_10bit.webm");
    const FIXTURE_OPUS: &[u8] = include_bytes!("../tests/fixtures/av1_opus.webm");

    /// Decodes the first frame of a fixture.
    fn first_frame(bytes: &'static [u8]) -> YuvFrame {
        use crate::webm::{TrackKind, WebmFile};
        let file = WebmFile::parse(std::sync::Arc::from(bytes)).expect("fixture parses");
        let mut demuxer = file.video_demuxer();
        let mut decoder = Av1Decoder::new(1, ColorRange::Limited, ColorMatrix::Bt709).unwrap();
        let mut frames = Vec::new();
        while frames.is_empty() {
            let packet = demuxer.next_packet().expect("demux").expect("fixture has a frame");
            assert_eq!(packet.track, TrackKind::Video);
            decoder
                .decode_packet(&packet.data, packet.timestamp_ns as f64 / 1e9, &mut frames)
                .expect("decode");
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
}
