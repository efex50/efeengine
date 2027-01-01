//! Unit tests for the WebM / EBML demuxer.

use std::sync::Arc;

use super::demux::{Lacing, WebmFile, parse_vorbis_codec_private, unpack_laced_frames};
use super::ebml::parse_av1c_codec_string;
use super::types::{AudioCodec, ColorMatrix, ColorRange, TrackKind, WebmError};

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

    let video_body = [ebml_elem(&[0xB0], &160u16.to_be_bytes()), ebml_elem(&[0xBA], &90u16.to_be_bytes())].concat();
    let track1 =
        [ebml_elem(&[0xD7], &[1]), ebml_elem(&[0x83], &[1]), ebml_elem(&[0x86], b"V_AV1"), ebml_elem(&[0xE0], &video_body)].concat();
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

    let (ident, comment, setup) = parse_vorbis_codec_private(&audio.codec_private).expect("parse vorbis CodecPrivate");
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
        let mid_pkt = demux.next_packet().expect("packet after middle seek").expect("expected video packet at middle");
        assert!(mid_pkt.keyframe);
        assert!(mid_pkt.timestamp_ns <= 1_050_000_000);
        assert!(mid_pkt.timestamp_ns >= 800_000_000);

        // Seek back to 0
        demux.seek_ns(0).expect("seek 0");
        let first_pkt = demux.next_packet().expect("packet after seek 0").expect("expected first video packet");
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
                    Ok(Some(_)) => {}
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
    let video_body =
        [ebml_elem(&[0xB0], &320u16.to_be_bytes()), ebml_elem(&[0xBA], &180u16.to_be_bytes()), ebml_elem(&[0x55, 0xB0], &colour_body)]
            .concat();
    let track1 =
        [ebml_elem(&[0xD7], &[1]), ebml_elem(&[0x83], &[1]), ebml_elem(&[0x86], b"V_AV1"), ebml_elem(&[0xE0], &video_body)].concat();
    let tracks = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &ebml_elem(&[0xAE], &track1));

    // SimpleBlock @ ts 0, keyframe=true, laced 2 frames of size 2 each (fixed lacing)
    let sb0 = ebml_elem(&[0xA3], &[0x81, 0x00, 0x00, 0x84, 1, 1, 1, 2, 2]);
    // BlockGroup @ ts 40 with ReferenceBlock -> keyframe=false
    let bg1_body = [ebml_elem(&[0xA1], &[0x81, 0x00, 40, 0x00, 9, 9]), ebml_elem(&[0xFB], &(-40i8).to_be_bytes())].concat();
    let bg1 = ebml_elem(&[0xA0], &bg1_body);
    let cluster0 = ebml_elem(&[0x1F, 0x43, 0xB6, 0x75], &[ebml_elem(&[0xE7], &[0]), sb0, bg1].concat());

    let sb2 = ebml_elem(&[0xA3], &[0x81, 0x00, 0x00, 0x80, 7, 7]);
    let cluster1 = ebml_elem(&[0x1F, 0x43, 0xB6, 0x75], &[ebml_elem(&[0xE7], &1000u16.to_be_bytes()), sb2].concat());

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
    let track2_v =
        [ebml_elem(&[0xD7], &[2]), ebml_elem(&[0x83], &[1]), ebml_elem(&[0x86], b"V_AV1"), ebml_elem(&[0xE0], &video_body)].concat();
    let tracks_2v = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &[ebml_elem(&[0xAE], &track1), ebml_elem(&[0xAE], &track2_v)].concat());
    let seg_2v = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &[info.clone(), tracks_2v].concat());
    let err = WebmFile::parse(Arc::from([ebml.clone(), seg_2v].concat())).unwrap_err();
    assert!(matches!(err, WebmError::Unsupported(_)));

    // Reject unsupported audio codec ("A_AAC")
    let audio_aac = [ebml_elem(&[0xD7], &[2]), ebml_elem(&[0x83], &[2]), ebml_elem(&[0x86], b"A_AAC")].concat();
    let tracks_aac = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &[ebml_elem(&[0xAE], &track1), ebml_elem(&[0xAE], &audio_aac)].concat());
    let seg_aac = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &[info.clone(), tracks_aac].concat());
    let err = WebmFile::parse(Arc::from([ebml.clone(), seg_aac].concat())).unwrap_err();
    assert!(matches!(err, WebmError::Unsupported(_)));

    // Reject missing video track
    let seg_no_v = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &[info].concat());
    let err = WebmFile::parse(Arc::from([ebml, seg_no_v].concat())).unwrap_err();
    assert!(matches!(err, WebmError::Malformed(_)));
}
