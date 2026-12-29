//! Mixer behaviour tests (pure: no threads, no device).

use std::sync::Arc;

use efeengine_audio::{
    AudioCommand, AudioEvent, BackgroundAction, BackgroundPolicy, Bus, ClipHandle, Mixer, MixerConfig, PlayParams, Tag, VoiceId,
    decode::{ClipInfo, DecodeError, MemoryStream, PcmClip, PcmStream, PreparedClip, ReadStatus},
};

use efeengine_core::ecs::WindowActivity::{self, Focused, Hidden, Unfocused};

const H: ClipHandle = ClipHandle(1);

struct Rig {
    mixer: Mixer,
    rx: flume::Receiver<AudioEvent>,
}

fn rig_with(cfg: MixerConfig) -> Rig {
    let (tx, rx) = flume::unbounded();
    Rig { mixer: Mixer::new(cfg, tx), rx }
}

fn rig() -> Rig {
    rig_with(MixerConfig::default())
}

impl Rig {
    fn add(&mut self, handle: ClipHandle, samples: Vec<f32>, rate: u32, ch: u16) {
        self.add_clip(handle, Arc::new(PcmClip::new(samples.into(), rate, ch)));
    }
    fn add_clip(&mut self, handle: ClipHandle, clip: Arc<dyn PreparedClip>) {
        self.mixer.apply(AudioCommand::AddClip { handle, clip });
    }
    fn play(&mut self, voice: u64, clip: ClipHandle, params: PlayParams) {
        self.mixer.apply(AudioCommand::Play { voice: VoiceId(voice), clip, params });
    }
    fn cmd(&mut self, c: AudioCommand) {
        self.mixer.apply(c);
    }
    fn render(&mut self, frames: usize) -> Vec<f32> {
        let mut out = vec![9.0; frames * 2];
        self.mixer.render(&mut out);
        out
    }
    fn events(&self) -> Vec<AudioEvent> {
        self.rx.try_iter().collect()
    }
}

fn left(out: &[f32]) -> Vec<f32> {
    out.as_chunks::<2>().0.iter().map(|f| f[0]).collect()
}
fn finished(events: &[AudioEvent], v: u64) -> usize {
    events.iter().filter(|e| **e == AudioEvent::Finished(VoiceId(v))).count()
}
fn errors(events: &[AudioEvent]) -> usize {
    events.iter().filter(|e| matches!(e, AudioEvent::Error(..))).count()
}
fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-5
}
fn counting(n: usize) -> Vec<f32> {
    (0..n).map(|i| i as f32 * 1e-4).collect()
}

#[test]
fn two_voices_on_one_bus_add() {
    let mut r = rig();
    r.add(H, vec![0.25; 1000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.play(2, H, PlayParams::new());
    let out = r.render(100);
    assert!(out.iter().all(|&x| x == 0.5));
}

#[test]
fn exact_passthrough_at_step_one() {
    let mut r = rig();
    let src: Vec<f32> = (0..2000).map(|i| (i as f32 * 0.37).sin() * 0.9).collect();
    r.add(H, src.clone(), 48_000, 2);
    r.play(1, H, PlayParams::new());
    let out = r.render(1000);
    assert_eq!(out, src);
    assert_eq!(finished(&r.events(), 1), 0, "finishes only on the advance after the last frame");
    r.render(256);
    assert_eq!(finished(&r.events(), 1), 1);
}

#[test]
fn render_length_does_not_change_the_result() {
    let src = counting(1000);
    let mut a = rig();
    a.add(H, src.clone(), 48_000, 1);
    a.play(1, H, PlayParams::new().speed(0.7));
    let whole = a.render(900);
    let mut b = rig();
    b.add(H, src, 48_000, 1);
    b.play(1, H, PlayParams::new().speed(0.7));
    let mut parts = b.render(100);
    parts.extend(b.render(300));
    parts.extend(b.render(500));
    assert_eq!(whole, parts);
}

#[test]
fn mono_is_duplicated() {
    let mut r = rig();
    r.add(H, vec![0.1, 0.2, 0.3], 48_000, 1);
    r.play(1, H, PlayParams::new());
    let out = r.render(3);
    assert_eq!(out, vec![0.1, 0.1, 0.2, 0.2, 0.3, 0.3]);
}

#[test]
fn more_than_two_channels_use_the_first_two() {
    let mut r = rig();
    r.add(H, vec![0.1, 0.2, 0.9, 0.9, 0.3, 0.4, 0.9, 0.9], 48_000, 4);
    r.play(1, H, PlayParams::new());
    assert_eq!(r.render(2), vec![0.1, 0.2, 0.3, 0.4]);
}

#[test]
fn pan_law() {
    for (pan, l, rr) in
        [(-1.0, 1.0, 0.0), (0.0, 1.0, 1.0), (1.0, 0.0, 1.0), (0.5, 0.5_f32.sqrt(), 1.0), (-0.5, 1.0, 0.5_f32.sqrt()), (7.0, 0.0, 1.0)]
    {
        let mut r = rig();
        r.add(H, vec![1.0; 100], 48_000, 1);
        r.play(1, H, PlayParams::new().pan(pan));
        let out = r.render(10);
        assert!(near(out[0], l) && near(out[1], rr), "pan {pan}: {} {}", out[0], out[1]);
    }
    // Stereo sources get the same law.
    let mut r = rig();
    r.add(H, vec![1.0; 200], 48_000, 2);
    r.play(1, H, PlayParams::new().pan(1.0));
    let out = r.render(10);
    assert!(near(out[0], 0.0) && near(out[1], 1.0));
}

#[test]
fn set_volume_is_a_linear_block_ramp() {
    let mut r = rig();
    r.add(H, vec![1.0; 2000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.render(256);
    r.cmd(AudioCommand::SetVolume { voice: VoiceId(1), volume: 0.5 });
    let l = left(&r.render(256));
    for (i, x) in l.iter().enumerate() {
        assert!(near(*x, 1.0 - 0.5 * (i + 1) as f32 / 256.0), "frame {i}: {x}");
    }
    assert!(left(&r.render(256)).iter().all(|&x| near(x, 0.5)));
}

#[test]
fn fade_in_starts_at_zero() {
    let mut r = rig();
    r.add(H, vec![1.0; 20_000], 48_000, 1);
    r.play(1, H, PlayParams::new().fade_in(0.1));
    let l = left(&r.render(5300));
    assert!(l[0] < 0.01);
    assert!((l[2400] - 0.5).abs() < 0.02, "{}", l[2400]);
    assert!(l[4799] > 0.98 && near(l[5200], 1.0));
    // Without a fade-in there is no attack loss.
    let mut r = rig();
    r.add(H, vec![1.0; 100], 48_000, 1);
    r.play(1, H, PlayParams::new());
    assert_eq!(r.render(1)[0], 1.0);
}

#[test]
fn fade_to_with_stop_at_end_finishes_on_time() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.cmd(AudioCommand::FadeTo { voice: VoiceId(1), volume: 0.0, secs: 0.05, stop_at_end: true });
    let mut frames = 0;
    let mut all = Vec::new();
    while finished(&all, 1) == 0 && frames < 10_000 {
        r.render(256);
        frames += 256;
        all.extend(r.events());
    }
    assert!((2400..=2400 + 256).contains(&frames), "finished after {frames}");
    assert_eq!(finished(&all, 1), 1);
    assert_eq!(r.mixer.voice_count(), 0);
}

#[test]
fn stop_ramps_out_in_one_block_and_finishes_once() {
    let mut r = rig();
    r.add(H, vec![1.0; 10_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.render(256);
    r.cmd(AudioCommand::Stop(VoiceId(1)));
    r.cmd(AudioCommand::Stop(VoiceId(1)));
    assert_eq!(r.mixer.voice_count(), 1, "still ramping out");
    let l = left(&r.render(256));
    assert!(l[0] > 0.99 && l[255].abs() < 1e-6);
    assert!(l.windows(2).all(|w| w[1] <= w[0]));
    assert!(left(&r.render(256)).iter().all(|&x| x == 0.0));
    assert_eq!(finished(&r.events(), 1), 1);
    assert_eq!(r.mixer.voice_count(), 0);
}

#[test]
fn stop_all_stops_every_voice() {
    let mut r = rig();
    r.add(H, vec![1.0; 10_000], 48_000, 1);
    for v in 1..=3 {
        r.play(v, H, PlayParams::new());
    }
    r.render(256);
    r.cmd(AudioCommand::StopAll);
    r.render(256);
    let ev = r.events();
    assert!((1..=3).all(|v| finished(&ev, v) == 1));
    assert_eq!(r.mixer.voice_count(), 0);
}

#[test]
fn pause_holds_the_position_and_resume_continues() {
    let mut r = rig();
    let src = counting(5000);
    r.add(H, src.clone(), 48_000, 1);
    r.play(1, H, PlayParams::new());
    let pos = r.mixer.positions();
    r.render(512);
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    let ramp = left(&r.render(256));
    assert!(ramp[255].abs() < 1e-6);
    let at_pause = pos.get(VoiceId(1)).unwrap();
    assert!(left(&r.render(512)).iter().all(|&x| x == 0.0));
    assert_eq!(pos.get(VoiceId(1)), Some(at_pause));
    r.cmd(AudioCommand::Resume(VoiceId(1)));
    let l = left(&r.render(512));
    assert!(l[0] < 0.01);
    // 768 source frames were consumed before the pause took hold.
    for i in 256..512 {
        assert_eq!(l[i], src[768 + i], "frame {i}");
    }
}

#[test]
fn seek_jumps_and_resets_the_resampler() {
    let mut r = rig();
    let src = counting(3000);
    r.add(H, src.clone(), 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.render(100);
    r.cmd(AudioCommand::Seek { voice: VoiceId(1), secs: 500.0 / 48_000.0 });
    let l = left(&r.render(10));
    assert_eq!(&l[..], &src[500..510]);
    // start_secs is a seek at start.
    let mut r = rig();
    r.add(H, src.clone(), 48_000, 1);
    r.play(1, H, PlayParams::new().start(100.0 / 48_000.0));
    assert_eq!(&left(&r.render(5))[..], &src[100..105]);
}

#[test]
fn loop_is_gapless_at_step_one() {
    let mut r = rig();
    let src = [0.1, 0.2, 0.3, 0.4, 0.5];
    r.add(H, src.to_vec(), 48_000, 1);
    r.play(1, H, PlayParams::new().looping(true));
    let l = left(&r.render(1000));
    for (i, x) in l.iter().enumerate() {
        assert_eq!(*x, src[i % 5], "frame {i}");
    }
    assert!(r.events().is_empty());
    // SetLooping off lets it end.
    r.cmd(AudioCommand::SetLooping { voice: VoiceId(1), looping: false });
    r.render(256);
    assert_eq!(finished(&r.events(), 1), 1);
}

#[test]
fn loop_seam_is_interpolated_at_other_steps() {
    let mut r = rig();
    let src: Vec<f32> = (0..10).map(|i| i as f32 * 0.1).collect();
    r.add(H, src.clone(), 48_000, 1);
    r.play(1, H, PlayParams::new().looping(true).speed(0.5));
    let l = left(&r.render(100));
    for (i, x) in l.iter().enumerate() {
        let p = i as f32 * 0.5;
        let k = p.floor() as usize;
        let want = src[k % 10] + (src[(k + 1) % 10] - src[k % 10]) * (p - k as f32);
        assert!(near(*x, want), "frame {i}: {x} vs {want}");
    }
}

/// A stream that produces nothing.
struct Empty;
impl PcmStream for Empty {
    fn info(&self) -> ClipInfo {
        ClipInfo { sample_rate: 48_000, channels: 1, len_frames: Some(0) }
    }
    fn read(&mut self, _: &mut [f32]) -> Result<ReadStatus, DecodeError> {
        Ok(ReadStatus::End)
    }
    fn seek(&mut self, _: u64) -> Result<(), DecodeError> {
        Ok(())
    }
}

#[test]
fn empty_streams_finish_even_when_looping() {
    for looping in [false, true] {
        let mut r = rig();
        r.cmd(AudioCommand::PlayStream { voice: VoiceId(1), stream: Box::new(Empty), params: PlayParams::new().looping(looping) });
        r.render(256);
        let ev = r.events();
        assert_eq!(finished(&ev, 1), 1);
        assert_eq!(errors(&ev), 0);
    }
}

/// Wraps a stream and answers `Pending` for the first reads.
struct Slow {
    inner: MemoryStream,
    pending: usize,
}
impl PcmStream for Slow {
    fn info(&self) -> ClipInfo {
        self.inner.info()
    }
    fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
        if self.pending > 0 {
            self.pending -= 1;
            return Ok(ReadStatus::Pending);
        }
        self.inner.read(out)
    }
    fn seek(&mut self, f: u64) -> Result<(), DecodeError> {
        self.inner.seek(f)
    }
}

#[test]
fn pending_is_silence_that_keeps_the_position() {
    let mut r = rig();
    let src = counting(2000);
    let stream = Slow { inner: MemoryStream::new(src.clone().into(), 48_000, 1), pending: 2 };
    r.cmd(AudioCommand::PlayStream { voice: VoiceId(1), stream: Box::new(stream), params: PlayParams::new() });
    assert!(r.render(256).iter().all(|&x| x == 0.0));
    assert!(r.render(256).iter().all(|&x| x == 0.0));
    assert_eq!(r.mixer.voice_count(), 1);
    assert_eq!(r.mixer.positions().get(VoiceId(1)), Some(0.0));
    assert_eq!(&left(&r.render(10))[..], &src[..10]);
    assert!(r.events().is_empty());
}

struct Failing {
    inner: MemoryStream,
    reads_ok: usize,
    seek_fails: bool,
}
impl PcmStream for Failing {
    fn info(&self) -> ClipInfo {
        self.inner.info()
    }
    fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
        if self.reads_ok == 0 {
            return Err(DecodeError::Codec("boom".into()));
        }
        self.reads_ok -= 1;
        self.inner.read(out)
    }
    fn seek(&mut self, f: u64) -> Result<(), DecodeError> {
        if self.seek_fails { Err(DecodeError::Codec("no seek".into())) } else { self.inner.seek(f) }
    }
}

struct BadClip;
impl PreparedClip for BadClip {
    fn info(&self) -> ClipInfo {
        ClipInfo { sample_rate: 48_000, channels: 1, len_frames: None }
    }
    fn open(&self) -> Result<Box<dyn PcmStream>, DecodeError> {
        Err(DecodeError::Malformed("bad".into()))
    }
}

fn failing(reads_ok: usize, seek_fails: bool) -> Box<dyn PcmStream> {
    Box::new(Failing { inner: MemoryStream::new(counting(5000).into(), 48_000, 1), reads_ok, seek_fails })
}

#[test]
fn error_paths_send_error_then_finished() {
    let mut r = rig();
    // Unknown clip.
    r.play(1, ClipHandle(99), PlayParams::new());
    let ev = r.events();
    assert!(matches!(&ev[0], AudioEvent::Error(Some(ClipHandle(99)), _)));
    assert_eq!(ev[1], AudioEvent::Finished(VoiceId(1)));
    // open() fails.
    r.add_clip(H, Arc::new(BadClip));
    r.play(2, H, PlayParams::new());
    let ev = r.events();
    assert!(matches!(&ev[0], AudioEvent::Error(Some(ClipHandle(1)), _)));
    assert_eq!(finished(&ev, 2), 1);
    // A read error while playing.
    r.cmd(AudioCommand::PlayStream { voice: VoiceId(3), stream: failing(1, false), params: PlayParams::new() });
    r.render(5000);
    let ev = r.events();
    assert!(matches!(&ev[0], AudioEvent::Error(None, m) if m.contains("boom")));
    assert_eq!(finished(&ev, 3), 1);
    // A seek error, at start and while playing.
    r.cmd(AudioCommand::PlayStream { voice: VoiceId(4), stream: failing(9, true), params: PlayParams::new().start(0.5) });
    let ev = r.events();
    assert_eq!((errors(&ev), finished(&ev, 4)), (1, 1));
    r.cmd(AudioCommand::PlayStream { voice: VoiceId(5), stream: failing(9, true), params: PlayParams::new() });
    r.cmd(AudioCommand::Seek { voice: VoiceId(5), secs: 0.1 });
    let ev = r.events();
    assert_eq!((errors(&ev), finished(&ev, 5)), (1, 1));
    assert_eq!(r.mixer.voice_count(), 0);
}

#[test]
fn commands_for_unknown_voices_are_ignored() {
    let mut r = rig();
    let v = VoiceId(42);
    for c in [
        AudioCommand::Stop(v),
        AudioCommand::Pause(v),
        AudioCommand::Resume(v),
        AudioCommand::SetVolume { voice: v, volume: 1.0 },
        AudioCommand::SetPan { voice: v, pan: 0.0 },
        AudioCommand::SetSpeed { voice: v, speed: 1.0 },
        AudioCommand::Seek { voice: v, secs: 1.0 },
        AudioCommand::FadeTo { voice: v, volume: 0.0, secs: 1.0, stop_at_end: true },
        AudioCommand::SetLooping { voice: v, looping: true },
    ] {
        r.cmd(c);
    }
    r.render(256);
    assert!(r.events().is_empty());
    // Voice 0 and duplicate ids are not accepted.
    r.add(H, vec![0.1; 5000], 48_000, 1);
    r.play(0, H, PlayParams::new());
    r.play(1, H, PlayParams::new());
    r.play(1, H, PlayParams::new());
    assert_eq!(r.mixer.voice_count(), 1);
    assert_eq!(errors(&r.events()), 1);
}

#[test]
fn remove_clip_keeps_playing_voices() {
    let mut r = rig();
    r.add(H, vec![0.5; 5000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.cmd(AudioCommand::RemoveClip(H));
    assert_eq!(r.render(10)[0], 0.5);
    r.play(2, H, PlayParams::new());
    assert_eq!(finished(&r.events(), 2), 1);
}

#[test]
fn bus_mute_ramps_to_silence_and_back() {
    let mut r = rig();
    r.add(H, vec![1.0; 10_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.render(256);
    r.cmd(AudioCommand::SetBusMute { bus: Bus::SFX, muted: true });
    let l = left(&r.render(256));
    assert!(l[0] > 0.99 && l[255].abs() < 1e-6);
    assert!(left(&r.render(256)).iter().all(|&x| x == 0.0));
    r.cmd(AudioCommand::SetBusMute { bus: Bus::SFX, muted: false });
    let l = left(&r.render(256));
    assert!(l[0] < 0.01 && near(l[255], 1.0));
}

#[test]
fn bus_and_master_volume_apply_once() {
    let mut r = rig();
    r.add(H, vec![1.0; 10_000], 48_000, 1);
    r.cmd(AudioCommand::SetBusVolume { bus: Bus::MUSIC, volume: 0.5 });
    r.play(1, H, PlayParams::new().bus(Bus::MUSIC));
    r.render(256);
    assert!(left(&r.render(10)).iter().all(|&x| near(x, 0.5)));

    // MASTER at 0.5 halves a MASTER voice once, not twice, and an SFX voice once.
    let mut r = rig();
    r.add(H, vec![1.0; 10_000], 48_000, 1);
    r.play(1, H, PlayParams::new().bus(Bus::MASTER));
    r.cmd(AudioCommand::SetBusVolume { bus: Bus::MASTER, volume: 0.5 });
    r.render(256);
    assert!(left(&r.render(10)).iter().all(|&x| near(x, 0.5)));
    r.play(2, H, PlayParams::new().volume(0.0));
    r.cmd(AudioCommand::SetVolume { voice: VoiceId(2), volume: 1.0 });
    r.cmd(AudioCommand::Stop(VoiceId(1)));
    r.render(512);
    assert!(left(&r.render(10)).iter().all(|&x| near(x, 0.5)));
}

#[test]
fn too_many_buses_route_to_master_and_report_once() {
    let mut r = rig_with(MixerConfig { max_buses: 3, ..MixerConfig::default() });
    r.add(H, vec![0.25; 10_000], 48_000, 1);
    let (a, b, c) = (Bus::new("a"), Bus::new("b"), Bus::new("c"));
    r.play(1, H, PlayParams::new().bus(a));
    r.play(2, H, PlayParams::new().bus(b));
    assert!(r.events().is_empty());
    r.play(3, H, PlayParams::new().bus(c));
    r.play(4, H, PlayParams::new().bus(c));
    r.cmd(AudioCommand::SetBusVolume { bus: c, volume: 0.0 });
    r.cmd(AudioCommand::SetBusMute { bus: c, muted: true });
    let ev = r.events();
    assert_eq!(errors(&ev), 1);
    assert!(matches!(&ev[0], AudioEvent::Error(None, m) if m.contains("too many buses")));
    // The routed voices still play, unaffected by the ignored bus commands.
    r.render(256);
    assert!(left(&r.render(10)).iter().all(|&x| near(x, 1.0)));
}

#[test]
fn voice_limit_steals_by_priority_then_age_or_rejects() {
    let mut r = rig_with(MixerConfig { max_voices: 2, ..MixerConfig::default() });
    r.add(H, vec![0.1; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new().priority(1));
    r.play(2, H, PlayParams::new().priority(2));
    // Equal priority to the lowest: the oldest of the lowest is stolen.
    r.play(3, H, PlayParams::new().priority(1));
    assert_eq!(r.mixer.voice_count(), 3, "voice 1 is ramping out");
    r.render(256);
    let ev = r.events();
    assert_eq!(finished(&ev, 1), 1);
    assert_eq!(r.mixer.voice_count(), 2);
    // Lower than everything (0, the lowest level): rejected at once, with no error.
    r.play(4, H, PlayParams::new().priority(0));
    let ev = r.events();
    assert_eq!((finished(&ev, 4), errors(&ev)), (1, 0));
    assert_eq!(r.mixer.voice_count(), 2);
    // Higher priority steals voice 3 (priority 1), not voice 2.
    r.play(5, H, PlayParams::new().priority(5));
    r.render(256);
    let ev = r.events();
    assert_eq!((finished(&ev, 3), finished(&ev, 2)), (1, 0));
}

fn sine(rate: u32, hz: f32, frames: usize) -> Vec<f32> {
    (0..frames).map(|i| (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin() * 0.8).collect()
}

/// Frames of non-silence from a constant clip until it finishes.
fn played_frames(src_rate: u32, frames: usize, params: PlayParams) -> usize {
    let mut r = rig();
    r.add(H, vec![0.5; frames], src_rate, 1);
    r.play(1, H, params);
    let mut total = 0;
    for _ in 0..2000 {
        let out = r.render(256);
        total += left(&out).iter().filter(|&&x| x != 0.0).count();
        if r.mixer.voice_count() == 0 {
            return total;
        }
    }
    panic!("never finished");
}

#[test]
fn resampling_44k1_to_48k() {
    let got = played_frames(44_100, 44_100, PlayParams::new());
    assert!((got as i64 - 48_000).abs() <= 2, "{got}");

    // Pitch: 441 Hz at 44.1 kHz stays 441 Hz at 48 kHz.
    let mut r = rig();
    r.add(H, sine(44_100, 441.0, 44_100), 44_100, 1);
    r.play(1, H, PlayParams::new());
    let l = left(&r.render(48_000));
    let rising = l.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    assert!((440..=442).contains(&rising), "{rising}");
}

#[test]
fn speed_scales_the_duration() {
    let got = played_frames(48_000, 48_000, PlayParams::new().speed(2.0));
    assert!((got as i64 - 24_000).abs() <= 2, "{got}");
    let got = played_frames(48_000, 4800, PlayParams::new().speed(0.5));
    assert!((got as i64 - 9600).abs() <= 2, "{got}");
    // Extremes: 192 kHz at 16x (step 64) and 8 kHz at 1/64 still work.
    let got = played_frames(192_000, 19_200, PlayParams::new().speed(16.0));
    assert!((got as i64 - 300).abs() <= 2, "{got}");
    let got = played_frames(8000, 8, PlayParams::new().speed(1.0 / 64.0));
    assert!((got as i64 - 3072).abs() <= 2, "{got}");
    // Out of range speeds are clamped.
    let got = played_frames(48_000, 4800, PlayParams::new().speed(1000.0));
    assert!((got as i64 - 300).abs() <= 2, "{got}");
}

#[test]
fn set_speed_changes_the_rate_mid_play() {
    let mut r = rig();
    r.add(H, counting(5000), 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.render(100);
    r.cmd(AudioCommand::SetSpeed { voice: VoiceId(1), speed: 2.0 });
    let l = left(&r.render(10));
    assert!(near(l[1] - l[0], 2e-4));
}

#[test]
fn non_finite_input_is_ignored() {
    let mut r = rig();
    r.add(H, vec![1.0; 10_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    let v = VoiceId(1);
    for c in [
        AudioCommand::SetVolume { voice: v, volume: f32::NAN },
        AudioCommand::SetPan { voice: v, pan: f32::INFINITY },
        AudioCommand::SetSpeed { voice: v, speed: f32::NAN },
        AudioCommand::Seek { voice: v, secs: f64::NAN },
        AudioCommand::FadeTo { voice: v, volume: f32::NAN, secs: 1.0, stop_at_end: true },
        AudioCommand::FadeTo { voice: v, volume: 0.0, secs: f32::NAN, stop_at_end: true },
        AudioCommand::SetBusVolume { bus: Bus::SFX, volume: f32::NAN },
    ] {
        r.cmd(c);
    }
    assert!(r.render(512).iter().all(|&x| x == 1.0));
    // A NaN in the source never reaches the output.
    r.add(ClipHandle(2), vec![f32::NAN, 0.5, f32::INFINITY, 0.25], 48_000, 1);
    r.play(2, ClipHandle(2), PlayParams::new().bus(Bus::UI));
    r.cmd(AudioCommand::Stop(v));
    r.render(256);
    assert!(r.render(256).iter().all(|x| x.is_finite()));
    // A non-finite play parameter is rejected.
    r.play(3, H, PlayParams::new().volume(f32::NAN));
    let ev = r.events();
    assert_eq!(finished(&ev, 3), 1);
    assert_eq!(finished(&ev, 1), 1);
}

#[test]
fn parameters_are_clamped() {
    let mut r = rig();
    r.add(H, vec![0.01; 10_000], 48_000, 1);
    r.play(1, H, PlayParams::new().volume(1000.0));
    // 0.01 * 16 = 0.16
    assert!(near(r.render(1)[0], 0.16));
    r.cmd(AudioCommand::SetVolume { voice: VoiceId(1), volume: -5.0 });
    r.render(256);
    assert_eq!(r.render(1)[0], 0.0);
}

#[test]
fn output_is_clamped_to_unity() {
    let mut r = rig();
    r.add(H, vec![0.9, -0.9], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.play(2, H, PlayParams::new());
    assert_eq!(r.render(2), vec![1.0, 1.0, -1.0, -1.0]);
}

#[test]
fn positions_progress_and_clear_after_finish() {
    let mut r = rig();
    r.add(H, vec![0.1; 48_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    let pos = r.mixer.positions();
    assert_eq!(pos.get(VoiceId(1)), None, "not rendered yet");
    r.render(4800);
    let a = pos.get(VoiceId(1)).unwrap();
    assert!((a - 0.1).abs() < 0.01, "{a}");
    r.render(4800);
    let b = pos.get(VoiceId(1)).unwrap();
    assert!(b > a + 0.09);
    assert_eq!(pos.get(VoiceId(2)), None);
    r.render(48_000);
    assert_eq!(pos.get(VoiceId(1)), None);
    assert_eq!(finished(&r.events(), 1), 1);
}

#[test]
fn looping_position_wraps() {
    let mut r = rig();
    r.add(H, vec![0.1; 4800], 48_000, 1);
    r.play(1, H, PlayParams::new().looping(true));
    let pos = r.mixer.positions();
    r.render(7200);
    let p = pos.get(VoiceId(1)).unwrap();
    assert!((p - 0.05).abs() < 0.01, "{p}");
}

// ---- review fixes ----

fn count_stolen(ev: &[AudioEvent]) -> usize {
    ev.iter().filter(|e| matches!(e, AudioEvent::Finished(_))).count()
}

#[test]
fn a_failed_play_never_steals_a_live_voice() {
    let mut r = rig_with(MixerConfig { max_voices: 2, ..MixerConfig::default() });
    r.add(H, vec![0.1; 100_000], 48_000, 1);
    r.add_clip(ClipHandle(2), Arc::new(BadClip));
    r.add(ClipHandle(3), vec![0.1; 100], 0, 1);
    r.add(ClipHandle(4), vec![0.1; 100], 48_000, 256);
    r.play(1, H, PlayParams::new());
    r.play(2, H, PlayParams::new());
    r.render(256);
    r.events();
    r.play(10, ClipHandle(99), PlayParams::new().priority(5));
    r.play(11, ClipHandle(2), PlayParams::new().priority(5));
    r.play(12, ClipHandle(3), PlayParams::new().priority(5));
    r.play(13, ClipHandle(4), PlayParams::new().priority(5));
    r.cmd(AudioCommand::PlayStream { voice: VoiceId(14), stream: failing(9, true), params: PlayParams::new().priority(5).start(0.5) });
    let ev = r.events();
    for v in 10..=14 {
        assert_eq!(finished(&ev, v), 1, "voice {v}");
    }
    assert_eq!(count_stolen(&ev), 5, "{ev:?}");
    assert_eq!(r.mixer.voice_count(), 2);
    r.render(512);
    assert_eq!(count_stolen(&r.events()), 0);
    assert_eq!(r.mixer.voice_count(), 2);
}

#[test]
fn a_burst_of_plays_stays_bounded_and_finishes_each_voice_once() {
    let mut r = rig_with(MixerConfig { max_voices: 4, ..MixerConfig::default() });
    r.add(H, vec![0.1; 100_000], 48_000, 1);
    for v in 1..=12 {
        r.play(v, H, PlayParams::new());
        assert!(r.mixer.voice_count() <= 8, "voice {v}: {}", r.mixer.voice_count());
    }
    r.render(256);
    r.render(256);
    let ev = r.events();
    for v in 1..=8 {
        assert_eq!(finished(&ev, v), 1, "stolen voice {v}");
    }
    for v in 9..=12 {
        assert_eq!(finished(&ev, v), 0, "live voice {v}");
    }
    assert_eq!(r.mixer.voice_count(), 4);
    let pos = r.mixer.positions();
    for v in 9..=12 {
        assert!(pos.get(VoiceId(v)).is_some(), "voice {v} not visible");
    }
    for v in 1..=8 {
        assert!(pos.get(VoiceId(v)).is_none(), "voice {v} still visible");
    }
}

#[test]
fn positions_clear_at_once_when_a_voice_is_removed_in_apply() {
    let mut r = rig();
    r.add(H, vec![0.1; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.render(256);
    let pos = r.mixer.positions();
    assert!(pos.get(VoiceId(1)).is_some());
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    r.render(512);
    r.cmd(AudioCommand::Stop(VoiceId(1)));
    assert_eq!(pos.get(VoiceId(1)), None);
}

#[test]
fn positions_never_lose_or_mix_up_a_live_voice() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut r = rig_with(MixerConfig { max_voices: 8, ..MixerConfig::default() });
    r.add(H, vec![0.0; 48_000 * 60], 48_000, 1);
    r.add(ClipHandle(2), vec![0.0; 300], 48_000, 1);
    // A short voice first, so the long one is not at index 0 and shifts when it ends.
    r.play(2, ClipHandle(2), PlayParams::new());
    r.play(1, H, PlayParams::new().start(10.0));
    r.render(256);
    let pos = r.mixer.positions();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let reader = std::thread::spawn(move || {
        let mut polls = 0_u64;
        while !flag.load(Ordering::Relaxed) {
            let p = pos.get(VoiceId(1)).expect("live voice vanished");
            assert!((10.0..61.0).contains(&p), "foreign position {p}");
            polls += 1;
        }
        polls
    });
    for i in 0..2000_u64 {
        r.play(100 + i, ClipHandle(2), PlayParams::new());
        r.render(256);
        r.render(256);
        r.events();
    }
    stop.store(true, Ordering::Relaxed);
    assert!(reader.join().unwrap() > 0);
}

/// `Pending` after every seek, `End` otherwise: an async decoder with nothing to say.
struct AsyncEmpty {
    pending: bool,
}
impl PcmStream for AsyncEmpty {
    fn info(&self) -> ClipInfo {
        ClipInfo { sample_rate: 48_000, channels: 1, len_frames: None }
    }
    fn read(&mut self, _out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
        if std::mem::take(&mut self.pending) { Ok(ReadStatus::Pending) } else { Ok(ReadStatus::End) }
    }
    fn seek(&mut self, _f: u64) -> Result<(), DecodeError> {
        self.pending = true;
        Ok(())
    }
}

#[test]
fn an_empty_async_looping_stream_finishes() {
    let mut r = rig();
    r.cmd(AudioCommand::PlayStream {
        voice: VoiceId(1),
        stream: Box::new(AsyncEmpty { pending: true }),
        params: PlayParams::new().looping(true),
    });
    for _ in 0..6 {
        r.render(256);
    }
    let ev = r.events();
    assert_eq!((finished(&ev, 1), errors(&ev)), (1, 0));
    assert_eq!(r.mixer.voice_count(), 0);
}

/// Returns at most `max_read` frames per read and answers `Pending` once after `pend_at` frames.
struct Choppy {
    inner: MemoryStream,
    max_read: usize,
    pend_at: Option<u64>,
    delivered: u64,
}
impl Choppy {
    fn new(src: Vec<f32>, max_read: usize, pend_at: Option<u64>) -> Self {
        Self { inner: MemoryStream::new(src.into(), 48_000, 1), max_read, pend_at, delivered: 0 }
    }
}
impl PcmStream for Choppy {
    fn info(&self) -> ClipInfo {
        self.inner.info()
    }
    fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
        let mut limit = self.max_read as u64;
        if let Some(p) = self.pend_at {
            if self.delivered == p {
                self.pend_at = None;
                return Ok(ReadStatus::Pending);
            }
            limit = limit.min(p - self.delivered);
        }
        let n = out.len().min(limit.min(usize::MAX as u64) as usize);
        let status = self.inner.read(&mut out[..n])?;
        if let ReadStatus::Frames(k) = status {
            self.delivered += k as u64;
        }
        Ok(status)
    }
    fn seek(&mut self, f: u64) -> Result<(), DecodeError> {
        self.delivered = f;
        self.inner.seek(f)
    }
}

#[test]
fn a_mid_block_pending_neither_drops_nor_repeats_samples() {
    let mut r = rig();
    let src = counting(2000);
    r.cmd(AudioCommand::PlayStream {
        voice: VoiceId(1),
        stream: Box::new(Choppy::new(src.clone(), usize::MAX, Some(50))),
        params: PlayParams::new(),
    });
    let a = left(&r.render(256));
    // Outputting frame 49 needs frame 50 (the interpolation pair), so the block stops there.
    assert_eq!(&a[..49], &src[..49]);
    assert!(a[49..].iter().all(|&x| x == 0.0));
    let b = left(&r.render(256));
    assert_eq!(&b[..], &src[49..305]);
    assert!(r.events().is_empty());
}

#[test]
fn tiny_stream_reads_give_the_same_output_at_any_step() {
    let src = counting(900);
    for speed in [0.5, 1.0, 2.0, 2.7] {
        let mut want = rig();
        want.add(H, src.clone(), 48_000, 1);
        want.play(1, H, PlayParams::new().speed(speed));
        let want = want.render(600);
        for chunk in 1..=3 {
            let mut r = rig();
            r.cmd(AudioCommand::PlayStream {
                voice: VoiceId(1),
                stream: Box::new(Choppy::new(src.clone(), chunk, None)),
                params: PlayParams::new().speed(speed),
            });
            assert_eq!(r.render(600), want, "speed {speed}, reads of {chunk}");
        }
    }
}

#[test]
fn one_and_two_frame_clips_behave_at_any_speed() {
    for src in [vec![0.5_f32], vec![0.2, 0.8]] {
        let (lo, hi) = (src.iter().copied().fold(f32::MAX, f32::min), src.iter().copied().fold(f32::MIN, f32::max));
        for speed in [0.5, 1.0, 2.0] {
            // Looping: bounded by the source, never finishes.
            let mut r = rig();
            r.add(H, src.clone(), 48_000, 1);
            r.play(1, H, PlayParams::new().looping(true).speed(speed));
            let out = r.render(1024);
            assert!(out.iter().all(|&x| x >= lo - 1e-5 && x <= hi + 1e-5), "loop {src:?} x{speed}");
            assert_eq!(r.mixer.voice_count(), 1);
            let ev = r.events();
            assert_eq!((count_stolen(&ev), errors(&ev)), (0, 0));
            // Not looping: finishes once, without an error.
            let mut r = rig();
            r.add(H, src.clone(), 48_000, 1);
            r.play(1, H, PlayParams::new().speed(speed));
            let out = r.render(768);
            assert!(out.iter().all(|&x| x.is_finite() && x >= 0.0 && x <= hi + 1e-5), "once {src:?} x{speed}");
            let ev = r.events();
            assert_eq!((finished(&ev, 1), errors(&ev)), (1, 0), "{src:?} x{speed}");
        }
    }
}

#[test]
fn render_length_is_irrelevant_across_loop_seams_at_a_fractional_step() {
    for (rate, speed) in [(48_000, 0.7), (44_100, 1.0), (32_000, 1.3)] {
        let src = counting(37);
        let play = |parts: &[usize]| {
            let mut r = rig();
            r.add(H, src.clone(), rate, 1);
            r.play(1, H, PlayParams::new().looping(true).speed(speed));
            parts.iter().flat_map(|&n| r.render(n)).collect::<Vec<f32>>()
        };
        assert_eq!(play(&[2000]), play(&[100, 333, 777, 790]), "{rate} Hz x{speed}");
        assert_eq!(play(&[2000]), play(&[1, 1, 255, 257, 1486]), "{rate} Hz x{speed}");
    }
}

#[test]
fn a_new_bus_starts_at_its_target_gain() {
    let mut r = rig();
    r.add(H, vec![1.0; 2000], 48_000, 1);
    r.cmd(AudioCommand::SetBusMute { bus: Bus::MUSIC, muted: true });
    r.play(1, H, PlayParams::new().bus(Bus::MUSIC));
    assert!(r.render(256).iter().all(|&x| x == 0.0));
    r.cmd(AudioCommand::SetBusVolume { bus: Bus::UI, volume: 0.1 });
    r.play(2, H, PlayParams::new().bus(Bus::UI));
    let l = left(&r.render(256));
    assert!(l.iter().all(|&x| near(x, 0.1)), "{} {}", l[0], l[255]);
}

#[test]
fn fade_to_a_non_zero_level_then_stop_does_not_click() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.cmd(AudioCommand::FadeTo { voice: VoiceId(1), volume: 0.5, secs: 0.01, stop_at_end: true });
    let mut all = Vec::new();
    for _ in 0..8 {
        all.extend(left(&r.render(256)));
    }
    let max_jump = all.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(max_jump < 0.01, "jump {max_jump}");
    assert!(all.last().unwrap().abs() < 1e-6);
    assert_eq!(finished(&r.events(), 1), 1);
    assert_eq!(r.mixer.voice_count(), 0);
}

#[test]
fn fade_to_the_current_volume_still_lasts_its_duration() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.cmd(AudioCommand::FadeTo { voice: VoiceId(1), volume: 1.0, secs: 0.05, stop_at_end: true });
    let (mut frames, mut all) = (0, Vec::new());
    while finished(&all, 1) == 0 && frames < 10_000 {
        assert!(left(&r.render(256)).iter().take(1).all(|&x| near(x, 1.0)) || frames >= 2400);
        frames += 256;
        all.extend(r.events());
    }
    assert!((2400..=2400 + 3 * 256).contains(&frames), "finished after {frames}");
}

#[test]
fn pause_freezes_fade_in() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new().fade_in(0.1));
    r.render(256);
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    r.render(256);
    r.render(256 * 25);
    r.cmd(AudioCommand::Resume(VoiceId(1)));
    let l = left(&r.render(512));
    // About 768 of 4800 fade frames have run: well below full volume.
    assert!(l.iter().all(|&x| x < 0.35), "{}", l[511]);
    assert_eq!(r.mixer.voice_count(), 1);
}

#[test]
fn pause_does_not_let_a_stopping_fade_finish() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.cmd(AudioCommand::FadeTo { voice: VoiceId(1), volume: 0.0, secs: 0.05, stop_at_end: true });
    r.render(256);
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    r.render(256);
    r.render(256 * 25);
    assert_eq!(r.mixer.voice_count(), 1);
    assert_eq!(count_stolen(&r.events()), 0);
    r.cmd(AudioCommand::Resume(VoiceId(1)));
    for _ in 0..12 {
        r.render(256);
    }
    assert_eq!(finished(&r.events(), 1), 1);
}

#[test]
fn resume_does_not_resurrect_a_stopping_voice() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.render(256);
    r.cmd(AudioCommand::Stop(VoiceId(1)));
    r.cmd(AudioCommand::Resume(VoiceId(1)));
    let l = left(&r.render(256));
    assert!(l[255].abs() < 1e-6);
    assert!(left(&r.render(256)).iter().all(|&x| x == 0.0));
    assert_eq!(finished(&r.events(), 1), 1);
    assert_eq!(r.mixer.voice_count(), 0);
}

#[test]
fn huge_finite_samples_never_produce_nan() {
    for (pan, mute) in [(0.0, false), (1.0, false), (-1.0, false), (0.0, true)] {
        let mut r = rig();
        r.add(H, vec![f32::MAX, -f32::MAX], 48_000, 1);
        if mute {
            r.cmd(AudioCommand::SetBusMute { bus: Bus::SFX, muted: true });
        }
        r.play(1, H, PlayParams::new().looping(true).speed(0.5).pan(pan).volume(16.0));
        r.play(2, H, PlayParams::new().looping(true).speed(0.5).pan(-pan).volume(16.0));
        let out = r.render(2048);
        assert!(out.iter().all(|x| x.is_finite() && x.abs() <= 1.0), "pan {pan} mute {mute}");
    }
}

#[test]
fn odd_length_output_is_fully_overwritten() {
    let mut r = rig();
    r.add(H, vec![0.5; 5000], 48_000, 1);
    for len in [1_usize, 3, 5, 513, 1025] {
        let mut out = vec![f32::NAN; len];
        r.mixer.render(&mut out);
        assert!(out.iter().all(|x| x.is_finite()), "idle, len {len}");
    }
    r.play(1, H, PlayParams::new());
    for len in [3_usize, 5, 513, 1025] {
        let mut out = vec![f32::NAN; len];
        r.mixer.render(&mut out);
        assert!(out.iter().all(|x| x.is_finite()), "playing, len {len}");
    }
}

// ---- background policy and tags ----

use BackgroundAction::{Duck, Keep, Mute, Pause, Stop};

fn policy(unfocused: BackgroundAction, hidden: BackgroundAction) -> BackgroundPolicy {
    BackgroundPolicy::new(unfocused, hidden)
}

impl Rig {
    fn act(&mut self, a: WindowActivity) {
        self.cmd(AudioCommand::SetActivity(a));
    }
    fn bus_bg(&mut self, bus: Bus, p: BackgroundPolicy) {
        self.cmd(AudioCommand::SetBusBackground { bus, policy: p });
    }
    fn tag_bg(&mut self, tag: &str, p: BackgroundPolicy) {
        self.cmd(AudioCommand::SetTagBackground { tag: Tag::new(tag), policy: p });
    }
    fn settled(&mut self) -> f32 {
        self.render(4800 + 512);
        left(&self.render(256))[255]
    }
}

fn max_step(l: &[f32]) -> f32 {
    l.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

#[test]
fn defaults_mute_when_unfocused_and_hidden() {
    for bus in [Bus::MUSIC, Bus::SFX, Bus::VOICE, Bus::UI, Bus::new("custom")] {
        let mut r = rig();
        r.add(H, vec![1.0; 200_000], 48_000, 1);
        r.play(1, H, PlayParams::new().bus(bus));
        r.render(256);
        assert!(near(r.settled(), 1.0));
        r.act(Unfocused);
        assert_eq!(r.settled(), 0.0);
        r.act(Hidden);
        assert_eq!(r.settled(), 0.0);
        r.act(Focused);
        assert!(near(r.settled(), 1.0));
    }
    // NOTIFY keeps in every state.
    let mut r = rig();
    r.add(H, vec![1.0; 200_000], 48_000, 1);
    r.play(1, H, PlayParams::new().bus(Bus::NOTIFY));
    r.render(256);
    r.act(Unfocused);
    assert!(near(r.settled(), 1.0));
    r.act(Hidden);
    assert!(near(r.settled(), 1.0));
}

#[test]
fn duck_settles_at_the_gain_after_a_smooth_ramp() {
    let mut r = rig();
    r.add(H, vec![1.0; 200_000], 48_000, 1);
    r.play(1, H, PlayParams::new().bus(Bus::MUSIC));
    r.bus_bg(Bus::MUSIC, policy(Duck(0.3), Mute));
    let mut l = left(&r.render(256));
    r.act(Unfocused);
    l.extend(left(&r.render(4800 + 256)));
    assert!(max_step(&l) < 2e-4, "{}", max_step(&l));
    assert!(near(*l.last().unwrap(), 0.3));
    assert!(near(r.settled(), 0.3));
    r.act(Focused);
    let l = left(&r.render(4800 + 256));
    assert!(max_step(&l) < 2e-4);
    assert!(near(r.settled(), 1.0));
}

#[test]
fn mute_keeps_advancing() {
    let mut r = rig();
    r.add(H, (0..200_000).map(|i| i as f32 * 1e-5).collect(), 48_000, 1);
    r.play(1, H, PlayParams::new().bus(Bus::MUSIC));
    let pos = r.mixer.positions();
    r.render(256);
    r.act(Hidden);
    r.render(9600);
    assert!(left(&r.render(256)).iter().all(|&x| x == 0.0));
    let total = 256 + 9600 + 256;
    let p = pos.get(VoiceId(1)).unwrap();
    assert!((p - total as f64 / 48_000.0).abs() < 1e-4, "{p}");
    r.act(Focused);
    r.render(256 + 4800);
    // Back in sync: the output is the source at the elapsed position.
    let l = left(&r.render(4));
    let idx = (total + 256 + 4800) as f32 * 1e-5;
    assert!((l[0] - idx).abs() < 1.5e-5, "{} vs {idx}", l[0]);
}

#[test]
fn pause_resumes_exactly_where_it_was() {
    let mut r = rig();
    let src = counting(5000);
    r.add(H, src.clone(), 48_000, 1);
    r.bus_bg(Bus::SFX, policy(Keep, Pause));
    r.play(1, H, PlayParams::new());
    let pos = r.mixer.positions();
    r.render(512);
    r.act(Hidden);
    let ramp = left(&r.render(256));
    assert!(ramp[255].abs() < 1e-6);
    let held = pos.get(VoiceId(1)).unwrap();
    assert!(left(&r.render(1024)).iter().all(|&x| x == 0.0));
    assert_eq!(pos.get(VoiceId(1)), Some(held));
    r.act(Focused);
    let l = left(&r.render(512));
    assert!(l[0] < 0.01);
    for i in 256..512 {
        assert_eq!(l[i], src[768 + i], "frame {i}");
    }
}

#[test]
fn stop_finishes_once_and_does_not_come_back() {
    let mut r = rig();
    r.add(H, vec![1.0; 200_000], 48_000, 1);
    r.bus_bg(Bus::SFX, policy(Keep, Stop));
    r.play(1, H, PlayParams::new());
    r.render(256);
    r.act(Hidden);
    r.render(512);
    assert_eq!(finished(&r.events(), 1), 1);
    assert_eq!(r.mixer.voice_count(), 0);
    r.act(Focused);
    assert!(r.render(1024).iter().all(|&x| x == 0.0));
    assert_eq!(finished(&r.events(), 1), 0, "no second Finished");
}

#[test]
fn notify_stays_at_full_level_when_hidden() {
    let mut r = rig();
    r.add(H, vec![0.5; 200_000], 48_000, 1);
    r.add(ClipHandle(2), vec![0.25; 200_000], 48_000, 1);
    r.play(1, H, PlayParams::new().bus(Bus::NOTIFY));
    r.play(2, ClipHandle(2), PlayParams::new().bus(Bus::MUSIC));
    r.render(256);
    r.act(Hidden);
    assert!(near(r.settled(), 0.5));
    r.act(Unfocused);
    // The default mutes MUSIC unfocused too: only the notification is left.
    assert!(near(r.settled(), 0.5));
}

#[test]
fn tag_policy_beats_bus_and_voice_beats_tag() {
    let mut r = rig();
    r.add(H, vec![0.1; 400_000], 48_000, 1);
    // Bus SFX is DEFAULT (mute unfocused and hidden); tag "alert" keeps; tag "quiet" mutes.
    r.tag_bg("alert", BackgroundPolicy::KEEP);
    r.tag_bg("quiet", policy(Mute, Mute));
    r.play(1, H, PlayParams::new().tag("alert")); // tag keeps
    r.play(2, H, PlayParams::new().tag("quiet")); // tag mutes (even unfocused)
    r.play(3, H, PlayParams::new().tag("quiet").background(BackgroundPolicy::KEEP)); // voice beats tag
    r.play(4, H, PlayParams::new().tag("alert").background(policy(Mute, Mute))); // voice beats tag
    r.play(5, H, PlayParams::new()); // bus default
    r.render(256);
    r.act(Hidden);
    // Keepers: voices 1 and 3 -> 0.2.
    assert!(near(r.settled(), 0.2));
    r.act(Unfocused);
    // Unfocused: 1 and 3 keep, 2 and 4 muted by tag/override, 5 muted by the bus default.
    assert!(near(r.settled(), 0.2));
}

#[test]
fn the_most_permissive_tag_wins() {
    let mut r = rig();
    r.add(H, vec![1.0; 400_000], 48_000, 1);
    r.tag_bg("a", policy(Mute, Mute));
    r.tag_bg("b", policy(Duck(0.5), Duck(0.5)));
    r.tag_bg("c", policy(Pause, Pause));
    r.play(1, H, PlayParams::new().tag("a").tag("b"));
    r.render(256);
    r.act(Hidden);
    assert!(near(r.settled(), 0.5));
    // Duck beats Mute beats Pause: with only a and c the voice is muted but still advancing.
    let mut r = rig();
    r.add(H, counting(400_000), 48_000, 1);
    r.tag_bg("a", policy(Mute, Mute));
    r.tag_bg("c", policy(Pause, Pause));
    r.play(1, H, PlayParams::new().tag("c").tag("a"));
    let pos = r.mixer.positions();
    r.render(256);
    r.act(Hidden);
    assert_eq!(r.settled(), 0.0);
    assert!(pos.get(VoiceId(1)).unwrap() > 0.1);
}

#[test]
fn a_voice_started_in_the_background_gets_its_action_at_once() {
    // Duck.
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.bus_bg(Bus::MUSIC, policy(Duck(0.3), Mute));
    r.act(Unfocused);
    r.play(1, H, PlayParams::new().bus(Bus::MUSIC));
    assert!(near(r.render(1)[0], 0.3));
    // Mute: silent from the first sample, position advances.
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.act(Hidden);
    r.play(2, H, PlayParams::new().bus(Bus::SFX));
    let pos = r.mixer.positions();
    assert!(r.render(2000).iter().all(|&x| x == 0.0));
    assert!(pos.get(VoiceId(2)).unwrap() > 0.03);
    // Stop: Finished at once, never plays.
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.bus_bg(Bus::SFX, policy(Keep, Stop));
    r.act(Hidden);
    r.play(1, H, PlayParams::new());
    assert_eq!(finished(&r.events(), 1), 1);
    assert_eq!(errors(&r.events()), 0);
    assert!(r.render(512).iter().all(|&x| x == 0.0));
    assert_eq!(r.mixer.voice_count(), 0);
    // Pause: created held at its start position, plays on return.
    let mut r = rig();
    let src = counting(5000);
    r.add(H, src.clone(), 48_000, 1);
    r.bus_bg(Bus::SFX, policy(Keep, Pause));
    r.act(Hidden);
    r.play(1, H, PlayParams::new());
    let pos = r.mixer.positions();
    assert!(r.render(1024).iter().all(|&x| x == 0.0));
    assert_eq!(pos.get(VoiceId(1)), Some(0.0));
    r.act(Focused);
    let l = left(&r.render(512));
    for i in 256..512 {
        assert_eq!(l[i], src[i], "frame {i}");
    }
}

#[test]
fn user_commands_work_with_a_background_hold() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.bus_bg(Bus::SFX, policy(Keep, Pause));
    r.play(1, H, PlayParams::new());
    r.render(256);
    r.act(Hidden);
    r.render(512);
    // A user Resume does not un-hold a background-paused voice.
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    r.cmd(AudioCommand::Resume(VoiceId(1)));
    assert!(r.render(1024).iter().all(|&x| x == 0.0));
    // A user Pause survives the return of the game.
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    r.act(Focused);
    assert!(r.render(1024).iter().all(|&x| x == 0.0));
    r.cmd(AudioCommand::Resume(VoiceId(1)));
    r.render(256);
    assert!(near(left(&r.render(256))[255], 1.0));
    // A user Stop on a held voice finishes it at once.
    r.act(Hidden);
    r.render(512);
    r.events();
    r.cmd(AudioCommand::Stop(VoiceId(1)));
    assert_eq!(finished(&r.events(), 1), 1);
    assert_eq!(r.mixer.voice_count(), 0);
}

#[test]
fn fades_multiply_with_the_background_gain() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.bus_bg(Bus::SFX, policy(Duck(0.5), Mute));
    r.play(1, H, PlayParams::new());
    r.act(Unfocused);
    r.cmd(AudioCommand::SetVolume { voice: VoiceId(1), volume: 0.5 });
    assert!(near(r.settled(), 0.25));
}

#[test]
fn activity_flapping_is_smooth_and_finishes_once() {
    for (hidden, bound) in [(Mute, 0.01), (Duck(0.1), 0.01), (Pause, 0.01), (Stop, 0.01)] {
        let mut r = rig();
        r.add(H, vec![1.0; 400_000], 48_000, 1);
        r.bus_bg(Bus::SFX, policy(Keep, hidden));
        r.play(1, H, PlayParams::new());
        let mut all = Vec::new();
        for i in 0..200 {
            r.act(if i % 2 == 0 { Hidden } else { Focused });
            all.extend(left(&r.render(256)));
        }
        assert!(all.iter().all(|x| x.is_finite() && (0.0..=1.0).contains(x)));
        assert!(max_step(&all) < bound, "{hidden:?}: {}", max_step(&all));
        assert!(finished(&r.events(), 1) <= 1);
        r.act(Focused);
        r.render(2048);
        assert!(finished(&r.events(), 1) <= 1);
        assert_eq!(errors(&r.events()), 0);
    }
}

#[test]
fn tag_commands_stop_pause_resume() {
    let mut r = rig();
    r.add(H, vec![0.25; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new().tag("a"));
    r.play(2, H, PlayParams::new().tag("b"));
    r.play(3, H, PlayParams::new().tag("a").tag("b"));
    r.render(256);
    r.cmd(AudioCommand::PauseTag(Tag::new("a")));
    r.render(256);
    assert!(near(left(&r.render(256))[0], 0.25), "only voice 2 plays");
    r.cmd(AudioCommand::ResumeTag(Tag::new("a")));
    r.render(256);
    assert!(near(left(&r.render(256))[0], 0.75));
    r.cmd(AudioCommand::StopTag(Tag::new("b")));
    r.render(512);
    let ev = r.events();
    assert_eq!((finished(&ev, 1), finished(&ev, 2), finished(&ev, 3)), (0, 1, 1));
    assert!(near(left(&r.render(256))[0], 0.25));
}

#[test]
fn tag_volume_is_the_product_of_the_tags() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.cmd(AudioCommand::SetTagVolume { tag: Tag::new("x"), volume: 0.5 });
    // A new voice starts at its tag gain at once.
    r.play(1, H, PlayParams::new().tag("x"));
    assert!(near(r.render(1)[0], 0.5));
    r.cmd(AudioCommand::SetTagVolume { tag: Tag::new("y"), volume: 0.5 });
    r.play(2, H, PlayParams::new().tag("x").tag("y"));
    r.render(256);
    // voice 1 at 0.5 plus voice 2 at 0.25
    assert!(near(left(&r.render(256))[0], 0.75));
    r.cmd(AudioCommand::SetTagVolume { tag: Tag::new("x"), volume: f32::NAN });
    r.cmd(AudioCommand::SetTagVolume { tag: Tag::new("x"), volume: 0.6 });
    r.render(256);
    // voice 1 at 0.6 plus voice 2 at 0.6 * 0.5
    assert!(near(left(&r.render(256))[0], 0.9));
}

#[test]
fn a_fifth_tag_is_ignored() {
    let p = PlayParams::new().tag("a").tag("b").tag("c").tag("d").tag("e");
    assert_eq!(p.tags.len(), 4);
    assert!(!p.tags.contains(Tag::new("e")));
}

#[test]
fn the_tag_table_is_capped_and_reports_once_per_tag() {
    let mut r = rig();
    for i in 0..64 {
        r.cmd(AudioCommand::SetTagVolume { tag: Tag(1000 + i), volume: 0.5 });
    }
    assert_eq!(errors(&r.events()), 0);
    for _ in 0..3 {
        r.cmd(AudioCommand::SetTagVolume { tag: Tag(5000), volume: 0.5 });
        r.cmd(AudioCommand::SetTagBackground { tag: Tag(5000), policy: BackgroundPolicy::KEEP });
    }
    assert_eq!(errors(&r.events()), 1);
    r.cmd(AudioCommand::SetTagVolume { tag: Tag(5001), volume: 0.5 });
    assert_eq!(errors(&r.events()), 1);
    // Known tags still work.
    r.cmd(AudioCommand::SetTagVolume { tag: Tag(1000), volume: 0.25 });
    assert_eq!(errors(&r.events()), 0);
}

#[test]
fn background_commands_sanitise_and_count_buses() {
    let mut r = rig_with(MixerConfig { max_buses: 2, ..MixerConfig::default() });
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.bus_bg(Bus::SFX, policy(Duck(f32::NAN), Mute));
    r.act(Hidden);
    assert_eq!(r.settled(), 0.0, "the non-finite policy was ignored; the default mutes");
    r.act(Focused);
    // MASTER + SFX fill the two buses; a policy for a third reports like SetBusVolume.
    r.bus_bg(Bus::MUSIC, BackgroundPolicy::KEEP);
    assert_eq!(errors(&r.events()), 1);
    r.play(2, H, PlayParams::new().background(policy(Duck(f32::INFINITY), Mute)));
    assert_eq!(finished(&r.events(), 2), 1);
}

#[test]
fn a_background_policy_for_a_new_bus_does_not_ramp_its_gain() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.bus_bg(Bus::new("ambience"), BackgroundPolicy::KEEP);
    r.play(1, H, PlayParams::new().bus(Bus::new("ambience")));
    assert!(near(r.render(1)[0], 1.0));
}

#[test]
fn priority_does_not_affect_the_background_policy() {
    let mut r = rig();
    r.add(H, vec![1.0; 100_000], 48_000, 1);
    r.play(1, H, PlayParams::new().priority(u8::MAX));
    r.render(256);
    r.act(Hidden);
    assert_eq!(r.settled(), 0.0);
}

#[test]
fn hidden_pause_to_unfocused_mute_or_duck_never_bursts() {
    for (act, g) in [(Mute, 0.0f32), (Duck(0.3), 0.3)] {
        let mut r = rig();
        r.add(H, vec![1.0; 400_000], 48_000, 1);
        r.play(1, H, PlayParams::new().bus(Bus::MUSIC));
        r.bus_bg(Bus::MUSIC, policy(act, Pause));
        r.render(256);
        r.act(Hidden);
        r.render(1024);
        r.act(Unfocused);
        let l = left(&r.render(9600));
        let peak = l.iter().copied().fold(0.0, f32::max);
        assert!(peak <= g + 1e-5, "peak {peak} for gain {g}");
    }
}

#[test]
fn user_paused_hidden_mute_resume_does_not_leak() {
    let mut r = rig();
    r.add(H, vec![1.0; 400_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.render(256);
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    r.render(1024);
    r.act(Hidden);
    r.render(1024);
    r.cmd(AudioCommand::Resume(VoiceId(1)));
    let l = left(&r.render(9600));
    assert!(l.iter().all(|x| x.abs() < 1e-5), "leaked while hidden+muted");
}

#[test]
fn repeated_same_target_commands_do_not_stretch_ramps() {
    // run ramp: Pause, then repeated Pause/PauseTag mid-ramp; silent after one block.
    let mut r = rig();
    r.add(H, vec![1.0; 400_000], 48_000, 1);
    r.play(1, H, PlayParams::new().tag("a"));
    r.render(256);
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    r.render(100);
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    r.cmd(AudioCommand::PauseTag(Tag::new("a")));
    r.render(100);
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    let l = left(&r.render(1024));
    assert!(l[512..].iter().all(|x| x.abs() < 1e-6), "run ramp was stretched");
    // bg ramp: Keep <-> Duck(1.0) flapping mid-ramp.
    let mut r = rig();
    r.add(H, vec![1.0; 400_000], 48_000, 1);
    r.play(1, H, PlayParams::new().bus(Bus::MUSIC));
    r.bus_bg(Bus::MUSIC, policy(Duck(0.0), Mute));
    r.render(256);
    r.act(Unfocused);
    r.render(2000);
    r.bus_bg(Bus::MUSIC, policy(Mute, Mute));
    r.bus_bg(Bus::MUSIC, policy(Duck(0.0), Mute));
    r.render(2800 + 600);
    let l = left(&r.render(256));
    assert!(l.iter().all(|x| x.abs() < 1e-5), "bg ramp was restarted");
    // Keep <-> Duck(1.0) mid ramp up.
    r.act(Focused);
    r.render(2000);
    r.bus_bg(Bus::MUSIC, policy(Keep, Mute));
    r.bus_bg(Bus::MUSIC, policy(Duck(1.0), Mute));
    r.act(Unfocused);
    r.act(Focused);
    r.render(2800 + 600);
    assert!(near(left(&r.render(64))[63], 1.0), "bg ramp up was restarted");
}

#[test]
fn resume_then_stop_in_one_batch_finishes_in_apply() {
    let mut r = rig();
    r.add(H, vec![1.0; 400_000], 48_000, 1);
    r.play(1, H, PlayParams::new());
    r.render(256);
    r.cmd(AudioCommand::Pause(VoiceId(1)));
    r.render(1024);
    r.cmd(AudioCommand::Resume(VoiceId(1)));
    r.cmd(AudioCommand::Stop(VoiceId(1)));
    assert_eq!(finished(&r.events(), 1), 1, "finished in apply, before any render");
    assert!(left(&r.render(512)).iter().all(|x| *x == 0.0));
    assert_eq!(finished(&r.events(), 1), 0);
}

// Async preload: a clip whose streams return `Pending` first, like WebCodecs on the web.

struct AsyncClip {
    pcm: Arc<[f32]>,
    channels: u16,
    pending: usize,
    /// Fail with a codec error once the pending reads are over.
    fail: bool,
}

struct AsyncStream {
    clip_pcm: Arc<[f32]>,
    channels: u16,
    pending: usize,
    fail: bool,
    pos: usize,
}

impl PreparedClip for AsyncClip {
    fn info(&self) -> ClipInfo {
        ClipInfo { sample_rate: 48_000, channels: self.channels, len_frames: Some((self.pcm.len() / self.channels as usize) as u64) }
    }
    fn open(&self) -> Result<Box<dyn PcmStream>, DecodeError> {
        Ok(Box::new(AsyncStream { clip_pcm: self.pcm.clone(), channels: self.channels, pending: self.pending, fail: self.fail, pos: 0 }))
    }
    fn decodes_async(&self) -> bool {
        true
    }
}

impl PcmStream for AsyncStream {
    fn info(&self) -> ClipInfo {
        ClipInfo { sample_rate: 48_000, channels: self.channels, len_frames: Some((self.clip_pcm.len() / self.channels as usize) as u64) }
    }
    fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
        if self.pending > 0 {
            self.pending -= 1;
            return Ok(ReadStatus::Pending);
        }
        if self.fail {
            return Err(DecodeError::Codec("mock failure".into()));
        }
        let left = self.clip_pcm.len() - self.pos;
        if left == 0 {
            return Ok(ReadStatus::End);
        }
        // Small reads, so the data arrives in several pieces.
        let n = left.min(out.len()).min(300 * self.channels as usize) / self.channels as usize * self.channels as usize;
        out[..n].copy_from_slice(&self.clip_pcm[self.pos..self.pos + n]);
        self.pos += n;
        Ok(ReadStatus::Frames(n / self.channels as usize))
    }
    fn seek(&mut self, frame: u64) -> Result<(), DecodeError> {
        self.pos = (frame as usize * self.channels as usize).min(self.clip_pcm.len());
        Ok(())
    }
}

fn async_clip(pcm: &[f32], pending: usize, fail: bool) -> Arc<AsyncClip> {
    Arc::new(AsyncClip { pcm: pcm.into(), channels: 2, pending, fail })
}

fn readies(events: &[AudioEvent]) -> usize {
    events.iter().filter(|e| matches!(e, AudioEvent::Ready(_))).count()
}

#[test]
fn preload_emits_ready_once_and_only_when_complete() {
    let mut r = rig();
    let src: Vec<f32> = (0..2000).map(|i| (i as f32 * 0.37).sin() * 0.9).collect();
    r.cmd(AudioCommand::Preload { handle: H, clip: async_clip(&src, 3, false) });
    let mut ready_at = None;
    for poll in 0..20 {
        r.mixer.poll_preloads();
        let ev = r.events();
        assert!(ready_at.is_none() || readies(&ev) == 0, "Ready emitted twice");
        if readies(&ev) == 1 {
            assert_eq!(ev, vec![AudioEvent::Ready(H)]);
            ready_at = Some(poll);
        }
    }
    // Three pending polls, then data and the end: not ready before the fourth poll.
    assert!(ready_at.unwrap() >= 3, "Ready came before the data was complete: {ready_at:?}");
    r.play(1, H, PlayParams::new());
    assert_eq!(r.render(1000), src, "bit-exact PCM after Ready");
}

#[test]
fn play_before_ready_streams_the_encoded_clip() {
    let mut r = rig();
    let src = vec![0.5_f32; 2000];
    r.cmd(AudioCommand::Preload { handle: H, clip: async_clip(&src, 2, false) });
    r.play(1, H, PlayParams::new());
    let mut peak = 0.0_f32;
    for _ in 0..4 {
        peak = r.render(256).iter().fold(peak, |m, x| m.max(x.abs()));
    }
    assert!(peak > 0.4, "a voice started before Ready is heard");
    assert_eq!(errors(&r.events()), 0);
}

#[test]
fn remove_clip_cancels_a_preload() {
    let mut r = rig();
    r.cmd(AudioCommand::Preload { handle: H, clip: async_clip(&[0.5; 400], 2, false) });
    r.mixer.poll_preloads();
    r.cmd(AudioCommand::RemoveClip(H));
    for _ in 0..10 {
        r.mixer.poll_preloads();
    }
    assert_eq!(readies(&r.events()), 0);
    r.play(1, H, PlayParams::new());
    assert_eq!(errors(&r.events()), 1, "the clip is gone");
}

#[test]
fn a_second_add_for_the_handle_replaces_the_job() {
    let mut r = rig();
    r.cmd(AudioCommand::Preload { handle: H, clip: async_clip(&[0.5; 400], 5, false) });
    r.add(H, vec![0.25; 400], 48_000, 2);
    for _ in 0..10 {
        r.mixer.poll_preloads();
    }
    assert_eq!(readies(&r.events()), 0);
    r.play(1, H, PlayParams::new());
    assert!(r.render(100).iter().all(|&x| x == 0.25));
}

#[test]
fn failed_preload_reports_an_error_and_keeps_the_encoded_clip() {
    let mut r = rig();
    r.cmd(AudioCommand::Preload { handle: H, clip: async_clip(&[0.5; 400], 1, true) });
    for _ in 0..5 {
        r.mixer.poll_preloads();
    }
    let ev = r.events();
    assert_eq!(readies(&ev), 0);
    assert_eq!(ev.iter().filter(|e| matches!(e, AudioEvent::Error(Some(h), _) if *h == H)).count(), 1);
    // The clip entry is still registered: a Play finds it (the failing stream then reports its own error).
    r.play(1, H, PlayParams::new());
    r.render(256);
    assert!(!r.events().iter().any(|e| matches!(e, AudioEvent::Error(_, m) if m.contains("unknown clip"))));
}

// ---- bus effects (A.9) ----

use efeengine_audio::{BusEffect, EffectState, LowPass, Reverb};

const RATE: u32 = 48_000;

fn fx(effect: impl Into<BusEffect>) -> AudioCommand {
    fx_on(Bus::SFX, effect)
}
fn fx_on(bus: Bus, effect: impl Into<BusEffect>) -> AudioCommand {
    AudioCommand::SetBusEffect { bus, effect: Some(Box::new(EffectState::new(&effect.into(), RATE))) }
}
/// One second of a sine at `hz` (a whole number of cycles, so it loops seamlessly).
fn sine_clip(hz: f32, amp: f32) -> Vec<f32> {
    (0..RATE).map(|i| amp * (2.0 * std::f32::consts::PI * hz * i as f32 / RATE as f32).sin()).collect()
}
fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// RMS of the left channel after the effect has settled.
fn settled_rms(hz: f32, effect: Option<LowPass>) -> f32 {
    let mut r = rig();
    r.add(H, sine_clip(hz, 0.5), RATE, 1);
    r.play(1, H, PlayParams::new().looping(true));
    if let Some(e) = effect {
        r.cmd(fx(e));
    }
    r.render(RATE as usize / 4); // fade-in (50 ms) and filter settling
    rms(&left(&r.render(RATE as usize / 4)))
}

#[test]
fn low_pass_attenuates_highs_and_passes_lows() {
    let lp = LowPass::new(1000.0);
    let (dry_hi, dry_lo) = (settled_rms(8000.0, None), settled_rms(200.0, None));
    let (hi, lo) = (settled_rms(8000.0, Some(lp)), settled_rms(200.0, Some(lp)));
    assert!(hi < dry_hi * 0.05, "8 kHz through a 1 kHz low-pass: {hi} vs {dry_hi}");
    assert!(lo > dry_lo * 0.95 && lo < dry_lo * 1.05, "200 Hz passes: {lo} vs {dry_lo}");
    // At the cutoff a Butterworth is -3 dB.
    let at = settled_rms(1000.0, Some(lp)) / settled_rms(1000.0, None);
    assert!((at - 0.707).abs() < 0.05, "gain at the cutoff {at}");
}

#[test]
fn low_pass_mix_blends_dry_and_wet() {
    let wet = settled_rms(8000.0, Some(LowPass::new(1000.0).mix(0.5)));
    let dry = settled_rms(8000.0, None);
    assert!((wet / dry - 0.5).abs() < 0.05, "half wet leaves about half of the highs: {}", wet / dry);
}

#[test]
fn effect_changes_do_not_step() {
    let mut r = rig();
    r.add(H, sine_clip(1000.0, 0.5), RATE, 1);
    r.play(1, H, PlayParams::new().looping(true));
    let base = max_step(&left(&r.render(4800)));
    let bound = base * 1.3;
    // Enable: the wet amount crossfades in.
    r.cmd(fx(LowPass::new(300.0)));
    let enable = left(&r.render(9600));
    assert!(max_step(&enable) < bound, "enable step {} vs sine {base}", max_step(&enable));
    // A cutoff jump from 300 Hz to 8 kHz glides.
    r.cmd(AudioCommand::SetBusEffectParams { bus: Bus::SFX, params: LowPass::new(8000.0).q(4.0).into() });
    let params = left(&r.render(9600));
    assert!(max_step(&params) < bound * 1.6, "param step {} vs sine {base}", max_step(&params));
    // Disable: crossfades out and ends bit-exact dry (the sine has whole cycles per second).
    r.cmd(AudioCommand::SetBusEffect { bus: Bus::SFX, effect: None });
    let off = left(&r.render(9600));
    assert!(max_step(&off) < bound * 1.6, "disable step {}", max_step(&off));
    let tail = left(&r.render(4800));
    assert!((rms(&tail) - 0.5 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
}

#[test]
fn reverb_makes_a_finite_decaying_tail() {
    let mut r = rig();
    let mut impulse = vec![0.0; 64];
    impulse[0] = 1.0;
    r.add(H, impulse, RATE, 1);
    r.cmd(fx(Reverb::new().room_size(0.8).mix(1.0)));
    r.render(RATE as usize / 4); // let the wet amount reach 1
    r.play(1, H, PlayParams::new());
    let out = r.render(RATE as usize * 6);
    assert!(out.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
    let l = left(&out);
    let sec = |from: f32, to: f32| rms(&l[(from * RATE as f32) as usize..(to * RATE as f32) as usize]);
    // The dry impulse is gone (mix 1): silence for the first comb delay, then a tail.
    assert!(sec(0.1, 0.5) > 1e-3, "tail energy {}", sec(0.1, 0.5));
    assert!(sec(0.1, 0.5) > sec(2.0, 3.0) * 2.0, "decays: {} vs {}", sec(0.1, 0.5), sec(2.0, 3.0));
    assert!(sec(5.0, 6.0) < sec(0.1, 0.5) * 0.2);
    // Left and right banks differ (stereo spread).
    let rch: Vec<f32> = out.as_chunks::<2>().0.iter().map(|f| f[1]).collect();
    assert!(l.iter().zip(&rch).any(|(a, b)| (a - b).abs() > 1e-4));
}

#[test]
fn reverb_at_the_longest_setting_stays_stable() {
    let mut r = rig();
    // Loud, constant-ish input for a while, then silence.
    r.add(H, sine_clip(220.0, 1.0), RATE, 1);
    r.cmd(fx(Reverb::new().room_size(1.0).damping(0.0).mix(1.0)));
    r.play(1, H, PlayParams::new().volume(4.0));
    r.render(RATE as usize * 2);
    r.cmd(AudioCommand::StopAll);
    let out = r.render(RATE as usize * 40);
    assert!(out.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
    let l = left(&out);
    let early = rms(&l[RATE as usize..RATE as usize * 2]);
    let late = rms(&l[RATE as usize * 30..]);
    assert!(late < early * 0.5, "no runaway feedback: {late} vs {early}");
}

#[test]
fn replacing_the_kind_crossfades_and_the_old_one_is_dropped() {
    let mut r = rig();
    r.add(H, sine_clip(1000.0, 0.5), RATE, 1);
    r.play(1, H, PlayParams::new().looping(true));
    r.cmd(fx(LowPass::new(200.0)));
    r.render(RATE as usize / 2);
    let heavy = rms(&left(&r.render(4800)));
    r.cmd(fx(Reverb::new().mix(0.0)));
    let out = left(&r.render(RATE as usize));
    assert!(max_step(&out) < 0.1 * 1.3 * 1.6, "{}", max_step(&out));
    let after = rms(&out[out.len() - 4800..]);
    assert!(heavy < 0.05 && after > 0.3, "filter {heavy}, then plain {after}");
    assert!(r.events().iter().all(|e| !matches!(e, AudioEvent::Error(..))));
}

#[test]
fn an_effect_for_another_sample_rate_is_refused() {
    let mut r = rig();
    r.cmd(AudioCommand::SetBusEffect { bus: Bus::SFX, effect: Some(Box::new(EffectState::new(&LowPass::new(100.0).into(), 44_100))) });
    assert_eq!(errors(&r.events()), 1);
}

#[test]
fn an_idle_bus_keeps_its_reverb_tail_then_goes_quiet() {
    let mut r = rig();
    r.add(H, vec![1.0; 480], RATE, 1);
    r.cmd(fx(Reverb::new().mix(1.0)));
    r.render(RATE as usize / 4);
    r.play(1, H, PlayParams::new());
    let out = r.render(RATE as usize / 2);
    // 0.25 s after the 10 ms clip ended, the tail still sounds.
    assert!(rms(&left(&out[RATE as usize / 2..])) > 1e-3);
}

#[test]
fn master_effect_and_params_for_a_missing_effect() {
    let mut r = rig();
    r.add(H, sine_clip(8000.0, 0.5), RATE, 1);
    r.play(1, H, PlayParams::new().looping(true));
    r.cmd(fx_on(Bus::MASTER, LowPass::new(500.0)));
    r.render(RATE as usize / 4);
    assert!(rms(&left(&r.render(4800))) < 0.02);
    // Params for a bus without an effect, and a wrong kind, are ignored.
    r.cmd(AudioCommand::SetBusEffectParams { bus: Bus::MUSIC, params: Reverb::new().into() });
    r.cmd(AudioCommand::SetBusEffectParams { bus: Bus::MASTER, params: Reverb::new().into() });
    assert!(rms(&left(&r.render(4800))) < 0.02);
}

// ---- positional mix ----

#[test]
fn spatial_pan_and_gain_stack_on_the_user_values() {
    let mut r = rig();
    r.add(H, vec![1.0; RATE as usize], RATE, 1);
    r.play(1, H, PlayParams::new());
    r.cmd(AudioCommand::SetSpatial { voice: VoiceId(1), pan: 1.0, gain: 0.5 });
    let out = r.render(2400);
    let (l, rr) = (out[out.len() - 2], out[out.len() - 1]);
    assert!(l.abs() < 1e-6 && (rr - 0.5).abs() < 1e-5, "hard right at half gain: {l} {rr}");
    // The user's volume multiplies, the user's pan adds (clamped).
    r.cmd(AudioCommand::SetVolume { voice: VoiceId(1), volume: 0.5 });
    r.cmd(AudioCommand::SetPan { voice: VoiceId(1), pan: -1.0 });
    let out = r.render(2400);
    let (l, rr) = (out[out.len() - 2], out[out.len() - 1]);
    assert!((l - 0.25).abs() < 1e-5 && (rr - 0.25).abs() < 1e-5, "pan -1 + 1 = centre: {l} {rr}");
    // Back to the defaults: untouched voices stay bit-exact.
    r.cmd(AudioCommand::SetSpatial { voice: VoiceId(1), pan: 0.0, gain: 1.0 });
    r.cmd(AudioCommand::SetPan { voice: VoiceId(1), pan: 0.0 });
    r.cmd(AudioCommand::SetVolume { voice: VoiceId(1), volume: 1.0 });
    let out = r.render(4800);
    assert_eq!(&out[out.len() - 2..], &[1.0, 1.0]);
}

#[test]
fn spatial_changes_are_ramped() {
    let mut r = rig();
    r.add(H, vec![1.0; RATE as usize], RATE, 1);
    r.play(1, H, PlayParams::new());
    r.render(512);
    r.cmd(AudioCommand::SetSpatial { voice: VoiceId(1), pan: 1.0, gain: 0.0 });
    let l = left(&r.render(2400));
    assert!(max_step(&l) < 0.01, "no click: {}", max_step(&l));
    assert!(l.last().unwrap().abs() < 1e-6);
}

#[test]
fn a_voice_can_start_with_its_spatial_mix() {
    let mut r = rig();
    r.add(H, vec![1.0; 4800], RATE, 1);
    r.play(1, H, PlayParams::new().spatial_mix(-1.0, 0.25));
    let out = r.render(256);
    assert!((out[0] - 0.25).abs() < 1e-6 && out[1].abs() < 1e-6, "{:?}", &out[..2]);
}

#[test]
fn spatial_occlusion_lowpasses_and_ramps_without_clicks() {
    let mut r = rig();
    let hi: Vec<f32> = (0..RATE as usize).map(|i| 0.5 * (2.0 * std::f32::consts::PI * 8000.0 * i as f32 / RATE as f32).sin()).collect();
    r.add(H, hi, RATE, 1);
    // Bypassed at occlusion 0.0: dry level unchanged.
    r.play(1, H, PlayParams::new().looping(true));
    let dry = r.render(4800);
    let dry_rms = rms(&left(&dry[dry.len() - 4800..]));
    assert!((dry_rms - 0.5 * std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01, "dry: {dry_rms}");
    // Ramping occlusion to 1.0 attenuates 8 kHz strongly without a click.
    r.cmd(AudioCommand::SetSpatialOcclusion { voice: VoiceId(1), occlusion: 1.0 });
    let ramp = r.render(4800);
    assert!(ramp.iter().all(|s| s.is_finite()));
    let wet = r.render(4800);
    let wet_rms = rms(&left(&wet));
    assert!(wet_rms < 0.02, "8 kHz occluded: {wet_rms}");
    // Starting occluded applies the low-pass from frame 0.
    r.cmd(AudioCommand::Stop(VoiceId(1)));
    r.render(2400);
    r.play(2, H, PlayParams::new().looping(true).spatial_occlusion(1.0));
    let start = r.render(4800);
    let start_rms = rms(&left(&start));
    assert!(start_rms < 0.02, "started occluded: {start_rms}");
    // DC ramp test: toggling occlusion on/off does not introduce a step click.
    r.cmd(AudioCommand::Stop(VoiceId(2)));
    r.render(2400);
    r.add(ClipHandle(H.0 + 1), vec![0.5; RATE as usize], RATE, 1);
    r.play(3, ClipHandle(H.0 + 1), PlayParams::new().looping(true));
    r.render(512);
    r.cmd(AudioCommand::SetSpatialOcclusion { voice: VoiceId(3), occlusion: 1.0 });
    let dc_on = left(&r.render(4800));
    assert!(max_step(&dc_on) < 0.01, "occlusion on click: {}", max_step(&dc_on));
    r.cmd(AudioCommand::SetSpatialOcclusion { voice: VoiceId(3), occlusion: 0.0 });
    let dc_off = left(&r.render(4800));
    assert!(max_step(&dc_off) < 0.01, "occlusion off click: {}", max_step(&dc_off));
}
