//! Pure helpers of the WebCodecs Opus adapter (`opus_web`): `OpusHead` validation, the pre-skip-zeroed
//! description handed to the browser, and conversion of `AudioData` sample bytes to interleaved f32.
//! Target independent so they are unit-tested natively.

use super::stream::DecodeError;

/// What the adapter needs from the identification header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OpusHeadInfo {
    pub channels: u16,
    pub pre_skip: u64,
}

/// Validates `OpusHead` / `OpusTags` exactly like the native `OpusPacketDecoder` (+ the tags check of
/// its spec): version 0, channel mapping family 0, one or two channels.
pub(super) fn parse_opus_head(head: &[u8], tags: &[u8]) -> Result<OpusHeadInfo, DecodeError> {
    if head.len() < 19 || !head.starts_with(b"OpusHead") {
        return Err(DecodeError::Malformed("bad OpusHead".into()));
    }
    if !tags.starts_with(b"OpusTags") {
        return Err(DecodeError::Malformed("missing OpusTags".into()));
    }
    if head[8] >> 4 != 0 {
        return Err(DecodeError::Unsupported(format!(
            "OpusHead version {}",
            head[8]
        )));
    }
    let channels = head[9];
    let pre_skip = u16::from_le_bytes([head[10], head[11]]);
    if head[18] != 0 {
        return Err(DecodeError::Unsupported(format!(
            "Opus channel mapping family {}",
            head[18]
        )));
    }
    if !(1..=2).contains(&channels) {
        return Err(DecodeError::Unsupported(format!("{channels} Opus channels")));
    }
    Ok(OpusHeadInfo {
        channels: u16::from(channels),
        pre_skip: u64::from(pre_skip),
    })
}

/// A copy of `OpusHead` with the pre-skip field zeroed, so the browser trims nothing (the stream layer
/// applies pre-skip). Everything else, including the output gain, is kept.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(super) fn head_without_pre_skip(head: &[u8]) -> Vec<u8> {
    let mut d = head.to_vec();
    if let Some(b) = d.get_mut(10..12) {
        b.fill(0);
    }
    d
}

/// Sample type of an `AudioData` plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SampleKind {
    F32,
    S16,
    S32,
    U8,
}

impl SampleKind {
    fn width(self) -> usize {
        match self {
            Self::F32 | Self::S32 => 4,
            Self::S16 => 2,
            Self::U8 => 1,
        }
    }

    fn read(self, b: &[u8]) -> f32 {
        match self {
            Self::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Self::S16 => f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0,
            Self::S32 => (f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 2_147_483_648.0) as f32,
            Self::U8 => (f32::from(b[0]) - 128.0) / 128.0,
        }
    }
}

/// An `AudioSampleFormat` string, parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PcmFormat {
    pub kind: SampleKind,
    pub planar: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(super) fn parse_format(s: &str) -> Option<PcmFormat> {
    let (name, planar) = match s.strip_suffix("-planar") {
        Some(n) => (n, true),
        None => (s, false),
    };
    let kind = match name {
        "f32" => SampleKind::F32,
        "s16" => SampleKind::S16,
        "s32" => SampleKind::S32,
        "u8" => SampleKind::U8,
        _ => return None,
    };
    Some(PcmFormat { kind, planar })
}

/// Appends `frames` interleaved f32 frames of `out_channels` to `out`, from the raw bytes copied out of
/// an `AudioData`: one plane for interleaved formats, `src_channels` planes for planar ones. When the
/// channel counts differ, output channel `c` takes source channel `c % src_channels` (take / duplicate).
/// On error `out` is left unchanged.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(super) fn append_interleaved(
    fmt: PcmFormat,
    frames: usize,
    src_channels: usize,
    planes: &[Vec<u8>],
    out_channels: usize,
    out: &mut Vec<f32>,
) -> Result<(), String> {
    if src_channels == 0 || out_channels == 0 {
        return Err("AudioData without channels".into());
    }
    let want_planes = if fmt.planar { src_channels } else { 1 };
    if planes.len() != want_planes {
        return Err(format!("{} planes, expected {want_planes}", planes.len()));
    }
    let w = fmt.kind.width();
    let too_big = || "AudioData too large".to_string();
    let plane_samples = if fmt.planar { Some(frames) } else { frames.checked_mul(src_channels) };
    let plane_bytes = plane_samples.and_then(|n| n.checked_mul(w)).ok_or_else(too_big)?;
    if planes.iter().any(|p| p.len() < plane_bytes) {
        return Err("AudioData plane shorter than its frame count".into());
    }
    out.reserve(frames.checked_mul(out_channels).ok_or_else(too_big)?);
    for f in 0..frames {
        for c in 0..out_channels {
            let sc = c % src_channels;
            let (plane, idx) = if fmt.planar {
                (&planes[sc], f)
            } else {
                (&planes[0], f * src_channels + sc)
            };
            out.push(fmt.kind.read(&plane[idx * w..idx * w + w]));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(channels: u8, pre_skip: u16, gain: i16, family: u8) -> Vec<u8> {
        let mut h = b"OpusHead".to_vec();
        h.push(1);
        h.push(channels);
        h.extend_from_slice(&pre_skip.to_le_bytes());
        h.extend_from_slice(&44_100u32.to_le_bytes());
        h.extend_from_slice(&gain.to_le_bytes());
        h.push(family);
        h
    }

    #[test]
    fn head_valid() {
        let info = parse_opus_head(&head(2, 312, -5, 0), b"OpusTags....").unwrap();
        assert_eq!(info, OpusHeadInfo { channels: 2, pre_skip: 312 });
        assert_eq!(parse_opus_head(&head(1, 0, 0, 0), b"OpusTags").unwrap().channels, 1);
    }

    #[test]
    fn head_errors() {
        let tags = b"OpusTags";
        assert!(matches!(parse_opus_head(b"OpusHead", tags), Err(DecodeError::Malformed(_))));
        let mut bad = head(2, 0, 0, 0);
        bad[0] = b'X';
        assert!(matches!(parse_opus_head(&bad, tags), Err(DecodeError::Malformed(_))));
        assert!(matches!(parse_opus_head(&head(2, 0, 0, 0), b"Nope"), Err(DecodeError::Malformed(_))));
        let mut v = head(2, 0, 0, 0);
        v[8] = 0x10;
        assert!(matches!(parse_opus_head(&v, tags), Err(DecodeError::Unsupported(_))));
        assert!(matches!(parse_opus_head(&head(2, 0, 0, 1), tags), Err(DecodeError::Unsupported(_))));
        assert!(matches!(parse_opus_head(&head(6, 0, 0, 0), tags), Err(DecodeError::Unsupported(_))));
        assert!(matches!(parse_opus_head(&head(0, 0, 0, 0), tags), Err(DecodeError::Unsupported(_))));
    }

    #[test]
    fn pre_skip_zeroed_rest_identical() {
        let h = head(2, 312, -300, 0);
        let z = head_without_pre_skip(&h);
        assert_eq!(&z[10..12], &[0, 0]);
        assert_eq!(&z[..10], &h[..10]);
        assert_eq!(&z[12..], &h[12..]);
        assert_eq!(z.len(), h.len());
        // The original is untouched and still parses with its pre-skip.
        assert_eq!(parse_opus_head(&h, b"OpusTags").unwrap().pre_skip, 312);
    }

    #[test]
    fn format_names() {
        let f = |s| parse_format(s).map(|p| (p.kind, p.planar));
        assert_eq!(f("f32"), Some((SampleKind::F32, false)));
        assert_eq!(f("f32-planar"), Some((SampleKind::F32, true)));
        assert_eq!(f("s16"), Some((SampleKind::S16, false)));
        assert_eq!(f("s32-planar"), Some((SampleKind::S32, true)));
        assert_eq!(f("u8-planar"), Some((SampleKind::U8, true)));
        assert_eq!(f("u8"), Some((SampleKind::U8, false)));
        assert_eq!(f("alaw"), None);
    }

    fn fmt(s: &str) -> PcmFormat {
        parse_format(s).unwrap()
    }

    fn bytes_f32(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn f32_interleaved_and_planar() {
        let mut out = Vec::new();
        let inter = bytes_f32(&[0.1, 0.2, 0.3, 0.4]);
        append_interleaved(fmt("f32"), 2, 2, &[inter], 2, &mut out).unwrap();
        assert_eq!(out, [0.1, 0.2, 0.3, 0.4]);
        out.clear();
        let planes = [bytes_f32(&[0.1, 0.3]), bytes_f32(&[0.2, 0.4])];
        append_interleaved(fmt("f32-planar"), 2, 2, &planes, 2, &mut out).unwrap();
        assert_eq!(out, [0.1, 0.2, 0.3, 0.4]);
    }

    #[test]
    fn s16_conversion() {
        let raw: Vec<u8> = [i16::MIN, 0, 16384, i16::MAX].iter().flat_map(|x| x.to_le_bytes()).collect();
        let mut out = Vec::new();
        append_interleaved(fmt("s16"), 4, 1, std::slice::from_ref(&raw), 1, &mut out).unwrap();
        assert_eq!(out, [-1.0, 0.0, 0.5, 32767.0 / 32768.0]);
        out.clear();
        append_interleaved(fmt("s16-planar"), 2, 2, &[raw[..4].to_vec(), raw[4..].to_vec()], 2, &mut out).unwrap();
        assert_eq!(out, [-1.0, 0.5, 0.0, 32767.0 / 32768.0]);
    }

    #[test]
    fn s32_conversion() {
        let raw: Vec<u8> = [i32::MIN, 0, 1 << 30].iter().flat_map(|x| x.to_le_bytes()).collect();
        let mut out = Vec::new();
        append_interleaved(fmt("s32"), 3, 1, &[raw], 1, &mut out).unwrap();
        assert_eq!(out, [-1.0, 0.0, 0.5]);
        out.clear();
        let planes = [(i32::MIN).to_le_bytes().to_vec(), (1i32 << 30).to_le_bytes().to_vec()];
        append_interleaved(fmt("s32-planar"), 1, 2, &planes, 2, &mut out).unwrap();
        assert_eq!(out, [-1.0, 0.5]);
    }

    #[test]
    fn u8_conversion() {
        let mut out = Vec::new();
        append_interleaved(fmt("u8"), 4, 1, &[vec![0, 128, 192, 255]], 1, &mut out).unwrap();
        assert_eq!(out, [-1.0, 0.0, 0.5, 127.0 / 128.0]);
        out.clear();
        append_interleaved(fmt("u8-planar"), 2, 2, &[vec![0, 192], vec![128, 255]], 2, &mut out).unwrap();
        assert_eq!(out, [-1.0, 0.0, 0.5, 127.0 / 128.0]);
    }

    #[test]
    fn channel_mismatch_maps() {
        let mut out = Vec::new();
        // mono source -> stereo header: duplicated.
        append_interleaved(fmt("f32"), 2, 1, &[bytes_f32(&[0.5, -0.5])], 2, &mut out).unwrap();
        assert_eq!(out, [0.5, 0.5, -0.5, -0.5]);
        out.clear();
        // stereo source -> mono header: first channel.
        let planes = [bytes_f32(&[0.1, 0.3]), bytes_f32(&[0.2, 0.4])];
        append_interleaved(fmt("f32-planar"), 2, 2, &planes, 1, &mut out).unwrap();
        assert_eq!(out, [0.1, 0.3]);
        out.clear();
        append_interleaved(fmt("f32"), 1, 2, &[bytes_f32(&[0.1, 0.2])], 1, &mut out).unwrap();
        assert_eq!(out, [0.1]);
    }

    #[test]
    fn bad_input_is_an_error_and_leaves_out_alone() {
        let mut out = vec![9.0];
        assert!(append_interleaved(fmt("f32"), 2, 1, &[vec![0; 4]], 1, &mut out).is_err());
        assert!(append_interleaved(fmt("f32-planar"), 1, 2, &[vec![0; 4]], 2, &mut out).is_err());
        assert!(append_interleaved(fmt("f32"), 1, 0, &[vec![0; 4]], 1, &mut out).is_err());
        assert_eq!(out, [9.0]);
        append_interleaved(fmt("f32"), 0, 2, &[vec![]], 2, &mut out).unwrap();
        assert_eq!(out, [9.0]);
    }
}
