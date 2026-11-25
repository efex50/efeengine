//! Backend trait and shared types exchanged between the video plugin and backends.

use std::sync::Arc;

use efeengine_audio::{Audio, Bus};
use efeengine_core::{
    prelude::TextureHandle,
    render::{Gpu, GpuAttachments, Textures, YuvImage},
};

/// Errors produced by video demuxing, decoding, or playback backends.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VideoError {
    #[error("unsupported video: {0}")]
    Unsupported(String),
    #[error("malformed video: {0}")]
    Malformed(String),
    #[error("decode error: {0}")]
    Decode(String),
    #[error("backend error: {0}")]
    Backend(String),
}

/// A registered video asset handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VideoHandle(pub u32);

/// One playing video instance. `0` is invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PlayerId(pub u64);

/// Static stream metadata extracted from a video container.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub duration_secs: Option<f64>,
    pub fps: f64,
    pub has_audio: bool,
    pub video_codec: String,
    pub audio_codec: Option<String>,
}

/// Parameters controlling how a video instance starts playing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayVideo {
    pub looping: bool,
    pub bus: Bus,
    pub volume: f32,
    pub muted: bool,
    pub start_secs: f64,
}

impl PlayVideo {
    pub const fn new() -> Self {
        Self {
            looping: false,
            bus: Bus::MUSIC,
            volume: 1.0,
            muted: false,
            start_secs: 0.0,
        }
    }

    pub const fn looping(mut self, looping: bool) -> Self {
        self.looping = looping;
        self
    }

    pub const fn bus(mut self, bus: Bus) -> Self {
        self.bus = bus;
        self
    }

    pub const fn volume(mut self, volume: f32) -> Self {
        self.volume = volume;
        self
    }

    pub const fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    pub const fn start(mut self, start_secs: f64) -> Self {
        self.start_secs = start_secs;
        self
    }
}

impl Default for PlayVideo {
    fn default() -> Self {
        Self::new()
    }
}

/// Lifecycle events emitted by video players.
#[derive(Debug, Clone, PartialEq)]
pub enum VideoEvent {
    Started(PlayerId),
    /// A non-looping player reached its end.
    Finished(PlayerId),
    /// The player was skipped ([`Videos::skip`](crate::Videos::skip) or a [`Cutscene`](crate::Cutscene)
    /// input trigger) and has been stopped. A skipped player never also emits `Finished`.
    Skipped(PlayerId),
    Error(PlayerId, VideoError),
}

/// Current playback state of a video player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Playing,
    Paused,
    Finished,
    Stopped,
}

/// Sample value range of a decoded YUV frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorRange {
    Limited,
    Full,
}

/// YCbCr-to-RGB color matrix coefficients of a decoded YUV frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMatrix {
    Bt709,
    Bt601,
}

/// A planar YUV 4:2:0 frame with tightly packed planes, 8-bit or 10-bit.
///
/// 8-bit planes hold one byte per sample. 10-bit planes (`bit_depth == 10`) hold each sample as
/// a little-endian `u16` (two bytes, value 0..=1023), so `y.len()` is `width * height * 2`.
#[derive(Debug, Clone)]
pub struct YuvFrame {
    pub width: u32,
    pub height: u32,
    pub uv_width: u32,
    pub uv_height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub pts_secs: f64,
    pub range: ColorRange,
    pub matrix: ColorMatrix,
    /// 8 or 10.
    pub bit_depth: u8,
}

/// Reads sample `i` of a plane (1 byte at 8 bits, little-endian `u16` above).
#[inline]
fn plane_sample(plane: &[u8], i: usize, wide: bool) -> u32 {
    if wide {
        u32::from(plane[2 * i]) | (u32::from(plane[2 * i + 1]) << 8)
    } else {
        u32::from(plane[i])
    }
}

impl YuvFrame {
    /// Bytes per sample in the plane buffers: 1 for 8-bit, 2 above.
    pub fn bytes_per_sample(&self) -> usize {
        if self.bit_depth > 8 { 2 } else { 1 }
    }

    /// Byte lengths `(y, uv)` the planes must have, or `None` for zero or overflowing dimensions
    /// or a plane buffer that is too small.
    pub fn plane_byte_lens(&self) -> Option<(usize, usize)> {
        if self.width == 0 || self.height == 0 || self.uv_width == 0 || self.uv_height == 0 {
            return None;
        }
        let bps = self.bytes_per_sample();
        let y_len = (self.width as usize).checked_mul(self.height as usize)?.checked_mul(bps)?;
        let uv_len = (self.uv_width as usize).checked_mul(self.uv_height as usize)?.checked_mul(bps)?;
        if self.y.len() < y_len || self.u.len() < uv_len || self.v.len() < uv_len {
            return None;
        }
        Some((y_len, uv_len))
    }

    /// A copy with 8-bit planes: 10-bit samples are rounded down by two bits, 8-bit frames are cloned.
    /// Returns `None` when the planes are malformed. Used by uploads that only take 8-bit YUV
    /// (`SDL_UpdateYUVTexture` with `IYUV`).
    pub fn to_8bit(&self) -> Option<YuvFrame> {
        let (y_len, uv_len) = self.plane_byte_lens()?;
        if self.bytes_per_sample() == 1 {
            let mut out = self.clone();
            out.y.truncate(y_len);
            out.u.truncate(uv_len);
            out.v.truncate(uv_len);
            return Some(out);
        }
        let shift = u32::from(self.bit_depth) - 8;
        let narrow = |plane: &[u8], len: usize| -> Vec<u8> {
            (0..len / 2)
                .map(|i| ((plane_sample(plane, i, true) + (1 << (shift - 1))) >> shift).min(255) as u8)
                .collect()
        };
        Some(YuvFrame {
            y: narrow(&self.y, y_len),
            u: narrow(&self.u, uv_len),
            v: narrow(&self.v, uv_len),
            bit_depth: 8,
            ..self.clone()
        })
    }

    /// Converts into the 8-bit planar image `Textures::replace_yuv` takes (SDL mode: uploaded with
    /// `SDL_UpdateYUVTexture`, `IYUV`). 10-bit frames are narrowed to 8 bits first. `None` for
    /// malformed frames or chroma planes that are not `ceil(w/2) x ceil(h/2)`.
    pub fn into_yuv_image(self) -> Option<YuvImage> {
        let mut frame = if self.bytes_per_sample() == 1 { self } else { self.to_8bit()? };
        let (y_len, uv_len) = frame.plane_byte_lens()?;
        frame.y.truncate(y_len);
        frame.u.truncate(uv_len);
        frame.v.truncate(uv_len);
        YuvImage::new(
            frame.width,
            frame.height,
            frame.y,
            frame.u,
            frame.v,
            frame.matrix == ColorMatrix::Bt709,
            frame.range == ColorRange::Full,
        )
        .ok()
    }

    /// Converts planar YUV 4:2:0 (8 or 10 bit) into tightly packed sRGB `RGBA8` bytes.
    ///
    /// Uses the same BT.709 / BT.601 and limited / full range coefficients as `yuv.wgsl`
    /// so CPU fallback (SDL mode / offscreen tests) matches GPU output within ±1 LSB.
    /// Returns an empty `Vec` if dimensions are zero, overflow, or plane buffers are too small.
    pub fn to_rgba8(&self) -> Vec<u8> {
        let Some(_) = self.plane_byte_lens() else {
            return Vec::new();
        };
        let w = self.width as usize;
        let h = self.height as usize;
        let uw = self.uv_width as usize;
        let uh = self.uv_height as usize;
        let Some(rgba_len) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
            return Vec::new();
        };

        let wide = self.bytes_per_sample() == 2;
        // Sample values scale with `k` (1 at 8-bit, 4 at 10-bit): black 16k, chroma centre 128k.
        let k = (1u32 << (self.bit_depth.max(8) - 8)) as f32;
        let full_scale = 256.0 * k - 1.0;
        let (y_off, y_scale, c_scale) = match self.range {
            ColorRange::Limited => (16.0 * k, 1.0 / (219.0 * k), 1.0 / (224.0 * k)),
            ColorRange::Full => (0.0, 1.0 / full_scale, 1.0 / full_scale),
        };
        let c_off = 128.0 * k;

        let mut rgba = Vec::with_capacity(rgba_len);
        let std_420_x = uw == w.div_ceil(2);
        let std_420_y = uh == h.div_ceil(2);

        for py in 0..h {
            let uy = if std_420_y { py >> 1 } else { (py * uh) / h };
            for px in 0..w {
                let ux = if std_420_x { px >> 1 } else { (px * uw) / w };
                let y = (plane_sample(&self.y, py * w + px, wide) as f32 - y_off) * y_scale;
                let u = (plane_sample(&self.u, uy * uw + ux, wide) as f32 - c_off) * c_scale;
                let v = (plane_sample(&self.v, uy * uw + ux, wide) as f32 - c_off) * c_scale;

                let (r, g, b) = match self.matrix {
                    ColorMatrix::Bt709 => (
                        y + 1.5748 * v,
                        y - 0.187324 * u - 0.468124 * v,
                        y + 1.8556 * u,
                    ),
                    ColorMatrix::Bt601 => (
                        y + 1.402 * v,
                        y - 0.344136 * u - 0.714136 * v,
                        y + 1.772 * u,
                    ),
                };

                rgba.push((r.clamp(0.0, 1.0) * 255.0).round() as u8);
                rgba.push((g.clamp(0.0, 1.0) * 255.0).round() as u8);
                rgba.push((b.clamp(0.0, 1.0) * 255.0).round() as u8);
                rgba.push(255);
            }
        }

        rgba
    }
}

/// Output frame produced by a decoder or browser video element.
#[derive(Debug, Clone)]
pub enum DecodedFrame {
    Yuv(YuvFrame),
    Rgba {
        width: u32,
        height: u32,
        rgba8: Vec<u8>,
        pts_secs: f64,
    },
    /// Frame backed by a Web `HTMLVideoElement` for direct GPU texture copy.
    External {
        width: u32,
        height: u32,
        pts_secs: f64,
    },
}

/// Per-frame engine context passed to [`VideoBackend`] methods.
pub struct VideoBackendCx<'a> {
    pub dt: f64,
    pub elapsed: f64,
    pub textures: &'a mut Textures,
    pub audio: Option<&'a Audio>,
}

/// Platform / test implementation driving video demuxing, decoding, and frame upload.
pub trait VideoBackend: 'static {
    fn name(&self) -> &str;
    /// Validates and inspects encoded video metadata without starting playback.
    fn prepare(&mut self, bytes: Arc<[u8]>) -> Result<VideoInfo, VideoError>;
    fn play(
        &mut self,
        player: PlayerId,
        bytes: Arc<[u8]>,
        params: PlayVideo,
        texture: TextureHandle,
        cx: &mut VideoBackendCx<'_>,
    ) -> Result<VideoInfo, VideoError>;
    fn pause(&mut self, player: PlayerId, cx: &mut VideoBackendCx<'_>);
    fn resume(&mut self, player: PlayerId, cx: &mut VideoBackendCx<'_>);
    fn seek(&mut self, player: PlayerId, secs: f64, cx: &mut VideoBackendCx<'_>);
    fn stop(&mut self, player: PlayerId, cx: &mut VideoBackendCx<'_>);
    fn set_looping(&mut self, player: PlayerId, looping: bool);
    fn set_volume(&mut self, player: PlayerId, volume: f32, cx: &mut VideoBackendCx<'_>);
    fn position(&self, player: PlayerId) -> Option<f64>;
    fn state(&self, player: PlayerId) -> Option<PlaybackState>;
    fn update(&mut self, cx: &mut VideoBackendCx<'_>, events: &mut Vec<VideoEvent>);
    fn shutdown(&mut self) {}
    /// Called when the engine resolves graphics to SDL mode (no wgpu), so native backends can
    /// fall back to CPU YUV -> RGBA uploads via `Textures::replace`.
    fn set_cpu_mode(&mut self, _cpu: bool) {}
    /// SDL mode only (after `set_cpu_mode(true)`): hand frames over as planar YUV
    /// (`Textures::replace_yuv`, uploaded with `SDL_UpdateYUVTexture`) instead of converting on the CPU.
    fn set_sdl_yuv(&mut self, _yuv: bool) {}
    /// Main thread, wgpu mode: write GPU-owned textures and hand each (re)created one to
    /// `attach` (never store a `wgpu::Texture` in `Textures`).
    fn gpu_prepare(&mut self, _gpu: &Gpu<'_>, _textures: &mut Textures, _attach: &mut GpuAttachments) {}
}

impl From<crate::webm::WebmError> for VideoError {
    fn from(e: crate::webm::WebmError) -> Self {
        match e {
            crate::webm::WebmError::Unsupported(s) => VideoError::Unsupported(s),
            crate::webm::WebmError::Malformed(s) => VideoError::Malformed(s),
        }
    }
}

impl From<crate::webm::WebmInfo> for VideoInfo {
    fn from(i: crate::webm::WebmInfo) -> Self {
        Self {
            width: i.width,
            height: i.height,
            duration_secs: i.duration_secs,
            fps: i.fps,
            has_audio: i.has_audio,
            video_codec: i.video_codec,
            audio_codec: i.audio_codec,
        }
    }
}

impl From<crate::webm::ColorRange> for ColorRange {
    fn from(r: crate::webm::ColorRange) -> Self {
        match r {
            crate::webm::ColorRange::Limited => ColorRange::Limited,
            crate::webm::ColorRange::Full => ColorRange::Full,
        }
    }
}

impl From<crate::webm::ColorMatrix> for ColorMatrix {
    fn from(m: crate::webm::ColorMatrix) -> Self {
        match m {
            crate::webm::ColorMatrix::Bt709 => ColorMatrix::Bt709,
            crate::webm::ColorMatrix::Bt601 => ColorMatrix::Bt601,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_video_defaults_and_builder() {
        let def = PlayVideo::default();
        assert!(!def.looping);
        assert_eq!(def.bus, Bus::MUSIC);
        assert_eq!(def.volume, 1.0);
        assert!(!def.muted);
        assert_eq!(def.start_secs, 0.0);

        let custom = PlayVideo::new()
            .looping(true)
            .bus(Bus::SFX)
            .volume(0.5)
            .muted(true)
            .start(12.5);
        assert!(custom.looping);
        assert_eq!(custom.bus, Bus::SFX);
        assert_eq!(custom.volume, 0.5);
        assert!(custom.muted);
        assert_eq!(custom.start_secs, 12.5);
    }

    #[test]
    fn yuv_limited_black_and_white_bt709() {
        let frame = YuvFrame {
            width: 2,
            height: 2,
            uv_width: 1,
            uv_height: 1,
            y: vec![16, 235, 16, 235],
            u: vec![128],
            v: vec![128],
            pts_secs: 0.0,
            range: ColorRange::Limited,
            matrix: ColorMatrix::Bt709,
            bit_depth: 8,
        };
        let rgba = frame.to_rgba8();
        assert_eq!(
            rgba,
            vec![
                0, 0, 0, 255,
                255, 255, 255, 255,
                0, 0, 0, 255,
                255, 255, 255, 255,
            ]
        );
    }

    #[test]
    fn yuv_full_range_and_bt601_red() {
        let full = YuvFrame {
            width: 2,
            height: 2,
            uv_width: 1,
            uv_height: 1,
            y: vec![0, 255, 128, 128],
            u: vec![128],
            v: vec![128],
            pts_secs: 0.0,
            range: ColorRange::Full,
            matrix: ColorMatrix::Bt601,
            bit_depth: 8,
        };
        let rgba = full.to_rgba8();
        assert_eq!(&rgba[0..4], &[0, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[255, 255, 255, 255]);
        assert_eq!(&rgba[8..12], &[128, 128, 128, 255]);

        // BT.601 limited-range red (~ Y=81, U=90, V=240)
        let red_601 = YuvFrame {
            width: 2,
            height: 2,
            uv_width: 1,
            uv_height: 1,
            y: vec![81; 4],
            u: vec![90],
            v: vec![240],
            pts_secs: 0.0,
            range: ColorRange::Limited,
            matrix: ColorMatrix::Bt601,
            bit_depth: 8,
        };
        let rgba_red = red_601.to_rgba8();
        assert!(rgba_red[0] >= 253);
        assert!(rgba_red[1] <= 2);
        assert!(rgba_red[2] <= 2);
        assert_eq!(rgba_red[3], 255);
    }

    #[test]
    fn yuv_malformed_dimensions_do_not_panic() {
        let empty = YuvFrame {
            width: 0,
            height: 2,
            uv_width: 1,
            uv_height: 1,
            y: vec![],
            u: vec![128],
            v: vec![128],
            pts_secs: 0.0,
            range: ColorRange::Limited,
            matrix: ColorMatrix::Bt709,
            bit_depth: 8,
        };
        assert!(empty.to_rgba8().is_empty());

        let short = YuvFrame {
            width: 4,
            height: 4,
            uv_width: 2,
            uv_height: 2,
            y: vec![16; 3],
            u: vec![128; 4],
            v: vec![128; 4],
            pts_secs: 0.0,
            range: ColorRange::Limited,
            matrix: ColorMatrix::Bt709,
            bit_depth: 8,
        };
        assert!(short.to_rgba8().is_empty());

        let huge = YuvFrame {
            width: u32::MAX,
            height: u32::MAX,
            uv_width: 1,
            uv_height: 1,
            y: vec![16],
            u: vec![128],
            v: vec![128],
            pts_secs: 0.0,
            range: ColorRange::Limited,
            matrix: ColorMatrix::Bt709,
            bit_depth: 8,
        };
        assert!(huge.to_rgba8().is_empty());
    }

    fn le(samples: &[u16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn frame10(y: &[u16], u: &[u16], v: &[u16], range: ColorRange, matrix: ColorMatrix) -> YuvFrame {
        YuvFrame {
            width: 2,
            height: 2,
            uv_width: 1,
            uv_height: 1,
            y: le(y),
            u: le(u),
            v: le(v),
            pts_secs: 0.0,
            range,
            matrix,
            bit_depth: 10,
        }
    }

    #[test]
    fn yuv_10bit_limited_and_full_range_conversion() {
        // limited range 10-bit: black = 64, white = 940, chroma centre = 512
        let f = frame10(&[64, 940, 64, 940], &[512], &[512], ColorRange::Limited, ColorMatrix::Bt709);
        assert_eq!(f.bytes_per_sample(), 2);
        assert_eq!(
            f.to_rgba8(),
            vec![0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255]
        );
        // full range 10-bit: 0 .. 1023
        let f = frame10(&[0, 1023, 512, 512], &[512], &[512], ColorRange::Full, ColorMatrix::Bt601);
        let rgba = f.to_rgba8();
        assert_eq!(&rgba[0..4], &[0, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[255, 255, 255, 255]);
        assert!((i32::from(rgba[8]) - 128).abs() <= 1);
    }

    #[test]
    fn yuv_10bit_matches_the_8bit_conversion_of_the_same_colors() {
        // 4x the 8-bit values: the same colour, so the RGB must agree within 1 LSB.
        let eight = YuvFrame {
            width: 2,
            height: 2,
            uv_width: 1,
            uv_height: 1,
            y: vec![81, 145, 41, 200],
            u: vec![90],
            v: vec![240],
            pts_secs: 0.0,
            range: ColorRange::Limited,
            matrix: ColorMatrix::Bt709,
            bit_depth: 8,
        };
        let ten = frame10(&[324, 580, 164, 800], &[360], &[960], ColorRange::Limited, ColorMatrix::Bt709);
        for (a, b) in eight.to_rgba8().iter().zip(ten.to_rgba8()) {
            assert!((i32::from(*a) - i32::from(b)).abs() <= 1, "{a} vs {b}");
        }
    }

    #[test]
    fn yuv_10bit_narrowing_and_yuv_image() {
        let f = frame10(&[0, 2, 3, 1023], &[512], &[1], ColorRange::Limited, ColorMatrix::Bt601);
        let narrow = f.to_8bit().expect("valid frame");
        assert_eq!(narrow.bit_depth, 8);
        // (v + 2) >> 2, clamped to 255
        assert_eq!(narrow.y, vec![0, 1, 1, 255]);
        assert_eq!(narrow.u, vec![128]);
        assert_eq!(narrow.v, vec![0]);
        let img = f.into_yuv_image().expect("2x2 4:2:0 fits IYUV");
        assert_eq!(img.size(), (2, 2));
        assert_eq!(img.y(), &[0, 1, 1, 255]);
        assert!(!img.bt709 && !img.full_range);
    }

    #[test]
    fn yuv_10bit_malformed_planes_do_not_panic() {
        // 8-bit sized buffers in a 10-bit frame are too short
        let mut f = frame10(&[64; 4], &[512], &[512], ColorRange::Limited, ColorMatrix::Bt709);
        f.y.truncate(4);
        assert!(f.to_rgba8().is_empty());
        assert!(f.to_8bit().is_none());
        assert!(f.into_yuv_image().is_none());
    }
}
