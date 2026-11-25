//! WebM Opus/Vorbis audio track adapter implementing [`PcmStream`].

#[cfg(not(target_arch = "wasm32"))]
use efeengine_audio::OpusPacketDecoder;
use efeengine_audio::{
    ClipInfo, DecodeError, PacketCodec, PcmStream, ReadStatus, VorbisPacketDecoder,
};

use crate::webm::{AudioCodec, WebmDemuxer, WebmFile, parse_vorbis_codec_private};

const NS_PER_SEC: u128 = 1_000_000_000;

struct AudioPacket {
    timestamp_ns: i64,
    discard_padding_ns: i64,
    data: Vec<u8>,
}

enum Demuxer {
    Webm(WebmDemuxer),
    #[cfg(test)]
    Mock(tests::MockDemuxer),
}

impl Demuxer {
    fn next_packet(&mut self) -> Result<Option<AudioPacket>, DecodeError> {
        match self {
            Self::Webm(d) => match d
                .next_packet()
                .map_err(|e| DecodeError::Malformed(e.to_string()))?
            {
                Some(pkt) => Ok(Some(AudioPacket {
                    timestamp_ns: pkt.timestamp_ns,
                    discard_padding_ns: pkt.discard_padding_ns,
                    data: pkt.data,
                })),
                None => Ok(None),
            },
            #[cfg(test)]
            Self::Mock(d) => d.next_packet(),
        }
    }

    fn seek_ns(&mut self, target_ns: u64) -> Result<(), DecodeError> {
        match self {
            Self::Webm(d) => d
                .seek_ns(target_ns)
                .map_err(|e| DecodeError::Malformed(e.to_string())),
            #[cfg(test)]
            Self::Mock(d) => d.seek_ns(target_ns),
        }
    }
}

/// Decodes the Opus or Vorbis audio track of a [`WebmFile`] as an interleaved `f32` [`PcmStream`].
pub struct WebmAudioStream {
    demuxer: Demuxer,
    codec: Box<dyn PacketCodec>,
    info: ClipInfo,
    pre_skip: u64,
    seek_preroll_ns: u64,
    skip_frames: u64,
    pcm: Vec<f32>,
    pcm_pos: usize,
    scratch: Vec<f32>,
    eof: bool,
    error: Option<DecodeError>,
}

impl WebmAudioStream {
    /// Opens the audio track of `file`, or returns `Ok(None)` if the file has no audio track.
    pub fn open(file: &WebmFile) -> Result<Option<Self>, DecodeError> {
        let Some(track) = file.audio_track() else {
            return Ok(None);
        };

        let (codec, pre_skip): (Box<dyn PacketCodec>, u64) = match track.codec {
            AudioCodec::Opus => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let opus = OpusPacketDecoder::new(&track.codec_private)?;
                    let pre_skip = if track.codec_delay_ns > 0 {
                        ns_to_frames_u64(track.codec_delay_ns, 48_000)
                    } else {
                        opus.pre_skip()
                    };
                    (Box::new(opus), pre_skip)
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = track;
                    return Err(DecodeError::Unsupported(
                        "native Opus decoder unavailable on wasm32".into(),
                    ));
                }
            }
            AudioCodec::Vorbis => {
                let (ident, comment, setup) = parse_vorbis_codec_private(&track.codec_private)
                    .map_err(|e| DecodeError::Malformed(e.to_string()))?;
                let vorbis = VorbisPacketDecoder::new(&ident, &comment, &setup)?;
                let pre_skip = if track.codec_delay_ns > 0 {
                    ns_to_frames_u64(track.codec_delay_ns, vorbis.sample_rate())
                } else {
                    vorbis.pre_skip()
                };
                (Box::new(vorbis), pre_skip)
            }
        };

        let sample_rate = codec.sample_rate();
        let channels = codec.channels();
        if sample_rate == 0 || channels == 0 {
            return Err(DecodeError::Unsupported(
                "zero channels or sample rate".into(),
            ));
        }

        let len_frames = duration_to_frames(file.info().duration_secs, sample_rate);
        let info = ClipInfo {
            sample_rate,
            channels,
            len_frames,
        };

        Ok(Some(Self::from_parts(
            Demuxer::Webm(file.audio_demuxer()),
            codec,
            info,
            pre_skip,
            track.seek_preroll_ns,
        )))
    }

    fn from_parts(
        demuxer: Demuxer,
        codec: Box<dyn PacketCodec>,
        info: ClipInfo,
        pre_skip: u64,
        seek_preroll_ns: u64,
    ) -> Self {
        Self {
            demuxer,
            codec,
            info,
            pre_skip,
            seek_preroll_ns,
            skip_frames: pre_skip,
            pcm: Vec::new(),
            pcm_pos: 0,
            scratch: Vec::new(),
            eof: false,
            error: None,
        }
    }

    fn decode_packet(
        &mut self,
        data: &[u8],
        discard_padding_ns: i64,
    ) -> Result<usize, DecodeError> {
        self.scratch.clear();
        if !data.is_empty() {
            self.codec.decode(data, &mut self.scratch)?;
        }
        let ch = usize::from(self.info.channels);
        let mut frames = self.scratch.len() / ch;
        if discard_padding_ns > 0 && frames > 0 {
            let discard =
                ((u128::from(discard_padding_ns as u64) * u128::from(self.info.sample_rate))
                    / NS_PER_SEC)
                    .min(frames as u128) as usize;
            let keep = frames - discard;
            self.scratch.truncate(keep * ch);
            frames = keep;
        }
        Ok(frames)
    }

    fn refill(&mut self) -> Result<bool, DecodeError> {
        let ch = usize::from(self.info.channels);
        loop {
            let Some(pkt) = self.demuxer.next_packet()? else {
                self.eof = true;
                return Ok(false);
            };
            let frames = self.decode_packet(&pkt.data, pkt.discard_padding_ns)?;
            if frames == 0 {
                continue;
            }
            let skip = if self.skip_frames > 0 {
                let s = u128::from(self.skip_frames).min(frames as u128) as usize;
                self.skip_frames -= s as u64;
                s
            } else {
                0
            };
            if skip < frames {
                self.pcm
                    .extend_from_slice(&self.scratch[skip * ch..frames * ch]);
                return Ok(true);
            }
        }
    }
}

impl PcmStream for WebmAudioStream {
    fn info(&self) -> ClipInfo {
        self.info
    }

    fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
        let ch = usize::from(self.info.channels);
        let want = out.len() / ch;
        if want == 0 {
            return Ok(ReadStatus::Frames(0));
        }
        if let Some(err) = self.error.take() {
            return Err(err);
        }

        let mut done = 0;
        while done < want {
            if self.pcm_pos == self.pcm.len() {
                self.pcm.clear();
                self.pcm_pos = 0;
                if self.eof {
                    break;
                }
                match self.refill() {
                    Ok(true) => continue,
                    Ok(false) => break,
                    Err(e) => {
                        if done == 0 {
                            return Err(e);
                        }
                        self.error = Some(e);
                        break;
                    }
                }
            }

            let available = (self.pcm.len() - self.pcm_pos) / ch;
            let n = available.min(want - done);
            let src_end = self.pcm_pos + n * ch;
            out[done * ch..(done + n) * ch].copy_from_slice(&self.pcm[self.pcm_pos..src_end]);
            self.pcm_pos = src_end;
            done += n;
        }

        if done > 0 {
            Ok(ReadStatus::Frames(done))
        } else {
            Ok(ReadStatus::End)
        }
    }

    fn seek(&mut self, target_frame: u64) -> Result<(), DecodeError> {
        self.pcm.clear();
        self.pcm_pos = 0;
        self.error = None;
        self.eof = false;
        self.codec.reset();

        if target_frame == 0 {
            self.demuxer.seek_ns(0)?;
            self.skip_frames = self.pre_skip;
            return Ok(());
        }

        self.skip_frames = 0;
        let sr = u128::from(self.info.sample_rate);
        // Round to nearest ns/frame so non-integer ns-per-frame rates (48 kHz, 44.1 kHz) do not
        // suffer double-truncation off-by-one errors across the round-trip.
        let target_ns = frame_to_ns_rounded(target_frame, self.info.sample_rate);
        let codec_preroll_ns = (u128::from(self.codec.seek_preroll()) * NS_PER_SEC) / sr;
        let mut preroll_ns = u128::from(self.seek_preroll_ns).max(codec_preroll_ns);
        if preroll_ns == 0 && self.codec.first_packet_is_primer() {
            // Land strictly before target_ns so Vorbis's primer packet does not swallow target audio.
            preroll_ns = 1;
        }
        let seek_to_ns = u64::try_from(target_ns.saturating_sub(preroll_ns)).unwrap_or(u64::MAX);
        self.demuxer.seek_ns(seek_to_ns)?;

        let ch = usize::from(self.info.channels);
        let target_i128 = i128::try_from(target_ns).unwrap_or(i128::MAX);

        loop {
            let Some(pkt) = self.demuxer.next_packet()? else {
                self.eof = true;
                break;
            };

            let frames = self.decode_packet(&pkt.data, pkt.discard_padding_ns)?;
            if frames == 0 {
                continue;
            }

            let pkt_start_ns = i128::from(pkt.timestamp_ns);
            let pkt_dur_ns = (frames as i128 * NS_PER_SEC as i128) / sr as i128;
            let pkt_end_ns = pkt_start_ns + pkt_dur_ns;

            if pkt_end_ns <= target_i128 {
                continue;
            }

            let skip = if pkt_start_ns < target_i128 {
                let elapsed_ns = (target_i128 - pkt_start_ns) as u128;
                elapsed_ns_to_frames_rounded(elapsed_ns, self.info.sample_rate).min(frames)
            } else {
                0
            };

            if skip < frames {
                self.pcm
                    .extend_from_slice(&self.scratch[skip * ch..frames * ch]);
                break;
            }
        }

        Ok(())
    }
}

fn ns_to_frames_u64(ns: u64, sample_rate: u32) -> u64 {
    ((u128::from(ns) * u128::from(sample_rate)) / NS_PER_SEC) as u64
}

fn frame_to_ns_rounded(frame: u64, sample_rate: u32) -> u128 {
    let sr = u128::from(sample_rate);
    (u128::from(frame) * NS_PER_SEC + sr / 2) / sr
}

fn elapsed_ns_to_frames_rounded(elapsed_ns: u128, sample_rate: u32) -> usize {
    let frames = (elapsed_ns * u128::from(sample_rate) + NS_PER_SEC / 2) / NS_PER_SEC;
    usize::try_from(frames).unwrap_or(usize::MAX)
}

fn duration_to_frames(duration_secs: Option<f64>, sample_rate: u32) -> Option<u64> {
    duration_secs.and_then(|secs| {
        if secs.is_finite() && secs >= 0.0 {
            let frames = (secs * f64::from(sample_rate)).round();
            if frames.is_finite() && frames >= 0.0 && frames <= u64::MAX as f64 {
                Some(frames as u64)
            } else {
                None
            }
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use efeengine_audio::decode_all;

    pub(super) struct MockDemuxer {
        packets: Vec<AudioPacket>,
        cursor: usize,
    }

    impl MockDemuxer {
        fn new(packets: Vec<AudioPacket>) -> Self {
            Self {
                packets,
                cursor: 0,
            }
        }

        pub(super) fn next_packet(&mut self) -> Result<Option<AudioPacket>, DecodeError> {
            let Some(pkt) = self.packets.get(self.cursor) else {
                return Ok(None);
            };
            self.cursor += 1;
            Ok(Some(AudioPacket {
                timestamp_ns: pkt.timestamp_ns,
                discard_padding_ns: pkt.discard_padding_ns,
                data: pkt.data.clone(),
            }))
        }

        pub(super) fn seek_ns(&mut self, target_ns: u64) -> Result<(), DecodeError> {
            let target = i64::try_from(target_ns).unwrap_or(i64::MAX);
            // Position at the latest packet whose timestamp is <= target, or 0.
            let idx = self
                .packets
                .iter()
                .rposition(|p| p.timestamp_ns <= target)
                .unwrap_or(0);
            self.cursor = idx;
            Ok(())
        }
    }

    /// Mock codec where each packet payload encodes `(start_sample: u32, frame_count: u16)` in
    /// little-endian bytes, outputting deterministic sample values `start_sample + i`.
    struct MockCodec {
        sample_rate: u32,
        channels: u16,
        pre_skip: u64,
        seek_preroll: u64,
        primer: bool,
        need_primer: bool,
        fail_on_empty: bool,
    }

    impl MockCodec {
        fn new(sample_rate: u32, channels: u16) -> Self {
            Self {
                sample_rate,
                channels,
                pre_skip: 0,
                seek_preroll: 0,
                primer: false,
                need_primer: false,
                fail_on_empty: false,
            }
        }
    }

    impl PacketCodec for MockCodec {
        fn sample_rate(&self) -> u32 {
            self.sample_rate
        }

        fn channels(&self) -> u16 {
            self.channels
        }

        fn pre_skip(&self) -> u64 {
            self.pre_skip
        }

        fn seek_preroll(&self) -> u64 {
            self.seek_preroll
        }

        fn first_packet_is_primer(&self) -> bool {
            self.primer
        }

        fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<usize, DecodeError> {
            if self.need_primer {
                self.need_primer = false;
                return Ok(0);
            }
            if packet.len() < 6 {
                if self.fail_on_empty {
                    return Err(DecodeError::Codec("bad packet".into()));
                }
                return Ok(0);
            }
            let start = u32::from_le_bytes([packet[0], packet[1], packet[2], packet[3]]);
            let frames = u16::from_le_bytes([packet[4], packet[5]]) as usize;
            for f in 0..frames {
                let val = (start + f as u32) as f32;
                for _ in 0..self.channels {
                    out.push(val);
                }
            }
            Ok(frames)
        }

        fn reset(&mut self) {
            self.need_primer = self.primer;
        }
    }

    fn pkt(timestamp_ns: i64, start: u32, frames: u16, discard_padding_ns: i64) -> AudioPacket {
        let mut data = Vec::with_capacity(6);
        data.extend_from_slice(&start.to_le_bytes());
        data.extend_from_slice(&frames.to_le_bytes());
        AudioPacket {
            timestamp_ns,
            discard_padding_ns,
            data,
        }
    }

    #[test]
    fn preskip_and_discard_padding_are_applied() {
        // 48 kHz mono, pre_skip = 12 frames (spans across packet 0 of 8 frames + 4 of packet 1),
        // packet 2 has 5 ms discard padding (= 240 frames -> truncated to 0 or partial).
        let packets = vec![
            pkt(0, 0, 8, 0),
            pkt(166_667, 8, 10, 0),
            // 10 frames @ 48 kHz = 208_333 ns; discard 62_500 ns = 3 frames -> keep 7 frames (18..25).
            pkt(375_000, 18, 10, 62_500),
        ];
        let mut codec = MockCodec::new(48_000, 1);
        codec.pre_skip = 12;
        let info = ClipInfo {
            sample_rate: 48_000,
            channels: 1,
            len_frames: Some(13),
        };
        let mut stream = WebmAudioStream::from_parts(
            Demuxer::Mock(MockDemuxer::new(packets)),
            Box::new(codec),
            info,
            12,
            0,
        );

        let all = decode_all(&mut stream).unwrap();
        let expected: Vec<f32> = (12..25).map(|i| i as f32).collect();
        assert_eq!(all, expected);
    }

    #[test]
    fn seek_subpacket_is_sample_accurate_at_48khz() {
        // Three 960-frame (20 ms) packets starting at 0, 20ms, 40ms.
        let packets = vec![
            pkt(0, 0, 960, 0),
            pkt(20_000_000, 960, 960, 0),
            pkt(40_000_000, 1920, 960, 0),
        ];
        let mut codec = MockCodec::new(48_000, 2);
        codec.seek_preroll = 960; // 20 ms
        let info = ClipInfo {
            sample_rate: 48_000,
            channels: 2,
            len_frames: Some(2880),
        };
        let mut stream = WebmAudioStream::from_parts(
            Demuxer::Mock(MockDemuxer::new(packets)),
            Box::new(codec),
            info,
            0,
            0,
        );

        // Seek to frame 1500 (inside packet 1, offset 540) and read 5 frames.
        stream.seek(1500).unwrap();
        let mut buf = [0.0f32; 10];
        let status = stream.read(&mut buf).unwrap();
        assert_eq!(status, ReadStatus::Frames(5));
        for i in 0..5 {
            assert_eq!(buf[i * 2], (1500 + i) as f32);
            assert_eq!(buf[i * 2 + 1], (1500 + i) as f32);
        }

        // Verify rounding accuracy for every single frame offset in a 960-frame packet.
        for target in [1u64, 2, 959, 960, 961, 1919] {
            stream.seek(target).unwrap();
            let mut one = [0.0f32; 2];
            assert_eq!(stream.read(&mut one).unwrap(), ReadStatus::Frames(1));
            assert_eq!(one[0], target as f32, "mismatch at target frame {target}");
        }

        // Seek back to 0 re-arms pre_skip.
        stream.seek(0).unwrap();
        let mut one = [0.0f32; 2];
        assert_eq!(stream.read(&mut one).unwrap(), ReadStatus::Frames(1));
        assert_eq!(one[0], 0.0);
    }

    #[test]
    fn seek_with_vorbis_primer_does_not_lose_target_frame() {
        let packets = vec![
            pkt(0, 0, 100, 0),
            pkt(10_000_000, 100, 100, 0),
            pkt(20_000_000, 200, 100, 0),
        ];
        let mut codec = MockCodec::new(10_000, 1);
        codec.primer = true;
        let info = ClipInfo {
            sample_rate: 10_000,
            channels: 1,
            len_frames: Some(200),
        };
        let mut stream = WebmAudioStream::from_parts(
            Demuxer::Mock(MockDemuxer::new(packets)),
            Box::new(codec),
            info,
            0,
            0,
        );

        // Seek exactly to packet 2 boundary (20 ms = frame 200); preroll=1 lands on packet 1 so
        // packet 1 acts as the Vorbis primer and packet 2 delivers frame 200 intact.
        stream.seek(200).unwrap();
        let mut out = [0.0f32; 1];
        assert_eq!(stream.read(&mut out).unwrap(), ReadStatus::Frames(1));
        assert_eq!(out[0], 200.0);
    }

    #[test]
    fn seek_past_end_returns_end_and_empty_out_returns_zero() {
        let packets = vec![pkt(0, 0, 10, 0)];
        let codec = MockCodec::new(10_000, 2);
        let info = ClipInfo {
            sample_rate: 10_000,
            channels: 2,
            len_frames: Some(10),
        };
        let mut stream = WebmAudioStream::from_parts(
            Demuxer::Mock(MockDemuxer::new(packets)),
            Box::new(codec),
            info,
            0,
            0,
        );

        let mut empty = [];
        assert_eq!(stream.read(&mut empty).unwrap(), ReadStatus::Frames(0));

        stream.seek(500).unwrap();
        let mut out = [0.0f32; 4];
        assert_eq!(stream.read(&mut out).unwrap(), ReadStatus::End);
    }

    #[test]
    fn mid_read_codec_error_yields_prior_frames_first() {
        let bad = AudioPacket {
            timestamp_ns: 10_000_000,
            discard_padding_ns: 0,
            data: vec![1, 2],
        };
        let packets = vec![pkt(0, 0, 4, 0), bad];
        let mut codec = MockCodec::new(10_000, 1);
        codec.fail_on_empty = true;
        let info = ClipInfo {
            sample_rate: 10_000,
            channels: 1,
            len_frames: Some(8),
        };
        let mut stream = WebmAudioStream::from_parts(
            Demuxer::Mock(MockDemuxer::new(packets)),
            Box::new(codec),
            info,
            0,
            0,
        );

        let mut out = [0.0f32; 8];
        assert_eq!(stream.read(&mut out).unwrap(), ReadStatus::Frames(4));
        assert_eq!(&out[..4], &[0.0, 1.0, 2.0, 3.0]);
        assert!(matches!(stream.read(&mut out), Err(DecodeError::Codec(_))));
    }

    #[test]
    fn duration_to_frames_handles_invalid_values() {
        assert_eq!(duration_to_frames(None, 48_000), None);
        assert_eq!(duration_to_frames(Some(-1.0), 48_000), None);
        assert_eq!(duration_to_frames(Some(f64::NAN), 48_000), None);
        assert_eq!(duration_to_frames(Some(f64::INFINITY), 48_000), None);
        assert_eq!(duration_to_frames(Some(0.02), 48_000), Some(960));
    }
}
