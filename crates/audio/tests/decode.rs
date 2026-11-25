//! Decoding tests over the fixtures in `tests/fixtures` (see its README for how they were made).

use std::f32::consts::TAU;
use std::sync::Arc;

use efeengine_audio::{
    ClipInfo, DecodeError, MemoryStream, PcmClip, PcmDecoder, PcmStream, PreparedClip, ReadStatus,
    builtin_decoders, decode_all,
};

struct Case {
    file: &'static str,
    rate: u32,
    channels: u16,
    len: u64,
    /// Max abs difference allowed between a seeked read and the same range of the full decode.
    seek_tol: f32,
    /// `Some(hz)`: a pure 0.5-amplitude sine to check against analytically.
    sine: Option<f32>,
}

#[allow(unused_mut)]
fn cases() -> Vec<Case> {
    let mut v = Vec::new();
    #[cfg(all(feature = "opus", not(target_arch = "wasm32")))]
    {
        v.push(Case {
            file: "sine440_stereo.opus",
            rate: 48000,
            channels: 2,
            len: 48000,
            seek_tol: 0.02,
            sine: Some(440.0),
        });
        v.push(Case {
            file: "sweep_stereo.opus",
            rate: 48000,
            channels: 2,
            len: 96000,
            seek_tol: 0.02,
            sine: None,
        });
    }
    #[cfg(feature = "vorbis")]
    {
        v.push(Case {
            file: "sine440_mono_44k.ogg",
            rate: 44100,
            channels: 1,
            len: 44100,
            seek_tol: 1e-4,
            sine: Some(440.0),
        });
        v.push(Case {
            file: "sweep_stereo.ogg",
            rate: 48000,
            channels: 2,
            len: 96000,
            seek_tol: 1e-4,
            sine: None,
        });
    }
    v
}

fn fixture(name: &str) -> Arc<[u8]> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .into()
}

fn decoder_for(bytes: &[u8]) -> Option<Arc<dyn PcmDecoder>> {
    builtin_decoders().into_iter().find(|d| d.probe(bytes))
}

fn prepare(bytes: Arc<[u8]>) -> Result<Arc<dyn PreparedClip>, DecodeError> {
    decoder_for(&bytes)
        .ok_or_else(|| DecodeError::Unsupported("no decoder".into()))?
        .prepare(bytes)
}

fn open(file: &str) -> Box<dyn PcmStream> {
    prepare(fixture(file)).unwrap().open().unwrap()
}

/// Reads to the end in `frames`-sized chunks.
fn read_chunked(s: &mut dyn PcmStream, frames: usize) -> Vec<f32> {
    let ch = s.info().channels as usize;
    let mut buf = vec![0.0; frames * ch];
    let mut all = Vec::new();
    loop {
        match s.read(&mut buf).unwrap() {
            ReadStatus::Frames(n) => {
                assert!(n > 0 && n <= frames);
                all.extend_from_slice(&buf[..n * ch]);
            }
            ReadStatus::End => return all,
            ReadStatus::Pending => panic!("native decoders never return Pending"),
        }
    }
}

#[test]
fn fixtures_probe_and_report_exact_info() {
    for c in cases() {
        let clip = prepare(fixture(c.file)).unwrap();
        let info = ClipInfo {
            sample_rate: c.rate,
            channels: c.channels,
            len_frames: Some(c.len),
        };
        assert_eq!(clip.info(), info, "{}", c.file);
        let mut s = clip.open().unwrap();
        assert_eq!(s.info(), info);
        let all = decode_all(s.as_mut()).unwrap();
        assert_eq!(
            all.len() as u64,
            c.len * u64::from(c.channels),
            "{}",
            c.file
        );
    }
}

#[test]
fn each_decoder_probes_only_its_own_format() {
    for c in cases() {
        let bytes = fixture(c.file);
        let names: Vec<_> = builtin_decoders()
            .into_iter()
            .filter(|d| d.probe(&bytes))
            .map(|d| d.name().to_string())
            .collect();
        let want = if c.file.ends_with(".opus") {
            "opus"
        } else {
            "vorbis"
        };
        assert_eq!(names, vec![want], "{}", c.file);
    }
}

#[test]
fn clips_open_independently() {
    for c in cases() {
        let clip = prepare(fixture(c.file)).unwrap();
        let mut a = clip.open().unwrap();
        let mut b = clip.open().unwrap();
        let first = decode_all(a.as_mut()).unwrap();
        assert_eq!(decode_all(b.as_mut()).unwrap(), first, "{}", c.file);
    }
}

#[test]
fn matches_the_analytic_sine_with_no_lag() {
    for c in cases().into_iter().filter(|c| c.sine.is_some()) {
        let hz = c.sine.unwrap();
        let ch = c.channels as usize;
        let all = decode_all(open(c.file).as_mut()).unwrap();
        for channel in 0..ch {
            let got: Vec<f32> = all.iter().skip(channel).step_by(ch).copied().collect();
            let reference = |n: i64| 0.5 * (TAU * hz * n as f32 / c.rate as f32).sin();
            let (lo, hi) = (got.len() as i64 / 10, got.len() as i64 * 9 / 10);
            let corr = |lag: i64| {
                (lo..hi)
                    .map(|n| got[n as usize] * reference(n + lag))
                    .sum::<f32>()
            };
            let best = (-50..=50)
                .max_by(|&a, &b| corr(a).total_cmp(&corr(b)))
                .unwrap();
            assert!(best.abs() <= 2, "{}: best lag {best}", c.file);
            let mse = (lo..hi)
                .map(|n| (got[n as usize] - reference(n)).powi(2))
                .sum::<f32>()
                / (hi - lo) as f32;
            assert!(mse.sqrt() < 0.05, "{}: rms error {}", c.file, mse.sqrt());
        }
    }
}

#[test]
fn seek_matches_the_full_decode() {
    for c in cases() {
        let ch = c.channels as usize;
        let full = decode_all(open(c.file).as_mut()).unwrap();
        let mut s = open(c.file);
        for target in [0, 1, 777, c.len / 2, c.len / 2 + 1, c.len - 1500, c.len - 1] {
            s.seek(target).unwrap();
            let mut buf = vec![0.0; 2048 * ch];
            let mut got = 0;
            while got < 2048 {
                match s.read(&mut buf[got * ch..]).unwrap() {
                    ReadStatus::Frames(n) => got += n,
                    ReadStatus::End => break,
                    ReadStatus::Pending => unreachable!(),
                }
            }
            let expect = ((c.len - target) as usize).min(2048);
            assert_eq!(got, expect, "{} @ {target}", c.file);
            let want = &full[target as usize * ch..(target as usize + got) * ch];
            let err = buf[..got * ch]
                .iter()
                .zip(want)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(err <= c.seek_tol, "{} @ {target}: max error {err}", c.file);
        }
        for target in [c.len, c.len + 1000, u64::MAX] {
            s.seek(target).unwrap();
            let mut buf = vec![0.0; 64 * ch];
            assert_eq!(
                s.read(&mut buf).unwrap(),
                ReadStatus::End,
                "{} @ {target}",
                c.file
            );
        }
        // A stream can come back from the end.
        s.seek(5).unwrap();
        assert!(matches!(
            s.read(&mut vec![0.0; ch]).unwrap(),
            ReadStatus::Frames(1)
        ));
    }
}

#[test]
fn gapless_loop_repeats_the_first_pass() {
    for c in cases() {
        let mut s = open(c.file);
        let first = read_chunked(s.as_mut(), 1000);
        s.seek(0).unwrap();
        let second = read_chunked(s.as_mut(), 1000);
        let joined = [first.clone(), second.clone()].concat();
        assert_eq!(
            joined.len() as u64,
            2 * c.len * u64::from(c.channels),
            "{}",
            c.file
        );
        let err = first
            .iter()
            .zip(&second)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(
            err <= c.seek_tol,
            "{}: second pass differs by {err}",
            c.file
        );
    }
}

#[test]
fn odd_buffer_sizes_give_the_same_samples() {
    for c in cases() {
        let full = decode_all(open(c.file).as_mut()).unwrap();
        for frames in [1, 7, 4096] {
            assert_eq!(
                read_chunked(open(c.file).as_mut(), frames),
                full,
                "{} with {frames}-frame reads",
                c.file
            );
        }
    }
}

/// Drains a stream, tolerating errors; returns the samples that came out.
fn drain_lenient(mut s: Box<dyn PcmStream>) -> usize {
    let ch = s.info().channels as usize;
    let mut buf = vec![0.0; 512 * ch];
    let mut total = 0;
    for _ in 0..100_000 {
        match s.read(&mut buf) {
            Ok(ReadStatus::Frames(n)) => total += n,
            Ok(_) => return total,
            Err(_) => {}
        }
    }
    panic!("stream never ended");
}

#[test]
fn truncated_files_decode_up_to_the_cut() {
    for c in cases() {
        let bytes = fixture(c.file);
        let cut: Arc<[u8]> = bytes[..bytes.len() * 85 / 100].into();
        // A cut inside the headers is an error, not a panic.
        let Ok(clip) = prepare(cut) else { continue };
        let frames = drain_lenient(clip.open().unwrap());
        // The sine files have a single big audio page, which a cut removes entirely.
        assert!(frames > 0 || c.sine.is_some(), "{}: no frames", c.file);
        assert!((frames as u64) < c.len, "{}: {frames} frames", c.file);
        assert_eq!(clip.info().len_frames, Some(frames as u64), "{}", c.file);
    }
}

#[test]
fn damaged_files_never_panic() {
    for c in cases() {
        let bytes = fixture(c.file);
        let n = bytes.len();
        for at in [n / 2, n / 3, n - 10, 40, 100] {
            let mut damaged = bytes.to_vec();
            damaged[at] ^= 0x5a;
            if let Ok(clip) = prepare(damaged.into()) {
                let _ = clip.info();
                let mut s = clip.open().unwrap();
                let _ = s.seek(1234);
                drain_lenient(s);
            }
        }
        // A corrupted audio page (CRC mismatch) is skipped, the rest still decodes.
        let mut damaged = bytes.to_vec();
        damaged[n * 3 / 4] ^= 0xff;
        let frames = drain_lenient(prepare(damaged.into()).unwrap().open().unwrap());
        assert!((frames as u64) < c.len, "{}", c.file);
    }
}

#[test]
fn garbage_and_non_ogg_input_is_rejected() {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut noise = vec![0u8; 20_000];
    for b in &mut noise {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *b = (state >> 24) as u8;
    }
    let mut oggish = b"OggS\0\x02".to_vec();
    oggish.extend_from_slice(&noise);
    let inputs: Vec<Vec<u8>> = vec![
        vec![],
        noise,
        oggish,
        b"RIFF....WAVEfmt ".to_vec(),
        b"OggS".to_vec(),
        vec![0; 4096],
    ];
    for bytes in inputs {
        let bytes: Arc<[u8]> = bytes.into();
        for d in builtin_decoders() {
            assert!(!d.probe(&bytes), "{} probed garbage", d.name());
            assert!(d.prepare(bytes.clone()).is_err());
        }
    }
}

#[test]
fn memory_stream_reads_seeks_and_ends() {
    let samples: Arc<[f32]> = (0..10).map(|i| i as f32).collect::<Vec<_>>().into();
    let mut s = MemoryStream::new(samples.clone(), 8000, 2);
    assert_eq!(
        s.info(),
        ClipInfo {
            sample_rate: 8000,
            channels: 2,
            len_frames: Some(5)
        }
    );
    let mut buf = [0.0; 6];
    assert_eq!(s.read(&mut buf).unwrap(), ReadStatus::Frames(3));
    assert_eq!(buf, [0., 1., 2., 3., 4., 5.]);
    assert_eq!(s.read(&mut buf).unwrap(), ReadStatus::Frames(2));
    assert_eq!(&buf[..4], &[6., 7., 8., 9.]);
    assert_eq!(s.read(&mut buf).unwrap(), ReadStatus::End);
    s.seek(4).unwrap();
    assert_eq!(s.read(&mut buf).unwrap(), ReadStatus::Frames(1));
    assert_eq!(&buf[..2], &[8., 9.]);
    s.seek(99).unwrap();
    assert_eq!(s.read(&mut buf).unwrap(), ReadStatus::End);
    s.seek(0).unwrap();
    assert_eq!(decode_all(&mut s).unwrap(), samples.to_vec());
    assert!(
        decode_all(&mut MemoryStream::new(Vec::new().into(), 8000, 1))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn pcm_clip_opens_memory_streams() {
    let clip = PcmClip::new(vec![0.25; 8].into(), 48000, 2);
    assert_eq!(clip.info().len_frames, Some(4));
    assert_eq!(
        decode_all(clip.open().unwrap().as_mut()).unwrap(),
        vec![0.25; 8]
    );
}

#[test]
fn pending_is_an_error_for_decode_all() {
    struct Async;
    impl PcmStream for Async {
        fn info(&self) -> ClipInfo {
            ClipInfo {
                sample_rate: 48000,
                channels: 1,
                len_frames: None,
            }
        }
        fn read(&mut self, _: &mut [f32]) -> Result<ReadStatus, DecodeError> {
            Ok(ReadStatus::Pending)
        }
        fn seek(&mut self, _: u64) -> Result<(), DecodeError> {
            Ok(())
        }
    }
    assert_eq!(
        decode_all(&mut Async),
        Err(DecodeError::Codec("decoder is asynchronous".into()))
    );
}
