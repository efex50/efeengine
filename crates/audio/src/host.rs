//! Drives a [`Mixer`] into a ring: the glue between the command queue and the output backend.

use crate::{commands::AudioCommand, mixer::Mixer, ring::RingWriter};

/// Frames per mixing block; gain ramps last one block.
pub const BLOCK_FRAMES: usize = 256;

const _: fn() = || {
    fn send<T: Send>() {}
    send::<MixerHost>();
};

pub struct MixerHost {
    mixer: Mixer,
    commands: flume::Receiver<AudioCommand>,
    ring: RingWriter,
    capacity_frames: usize,
    scratch: Vec<f32>,
}

impl MixerHost {
    /// The ring must be stereo, the mixer's output format.
    pub fn new(mixer: Mixer, commands: flume::Receiver<AudioCommand>, ring: RingWriter) -> Self {
        let stats = ring.stats();
        assert_eq!(stats.channels(), 2, "the mixer writes stereo");
        assert!(stats.capacity_frames() >= BLOCK_FRAMES, "the ring must hold at least one block ({BLOCK_FRAMES} frames)");
        Self { mixer, commands, ring, capacity_frames: stats.capacity_frames(), scratch: vec![0.0; BLOCK_FRAMES * 2] }
    }

    /// Applies all pending commands without blocking.
    /// Also advances the async preloads, so every drive progresses them.
    pub fn drain_commands(&mut self) {
        while let Ok(cmd) = self.commands.try_recv() {
            self.mixer.apply(cmd);
        }
        self.mixer.poll_preloads();
    }

    /// Drains commands, then mixes `frames` frames (blocks of at most [`BLOCK_FRAMES`]) and throws
    /// them away; the ring is not touched. For outputs that are not running yet (browser autoplay
    /// lock, suspended `AudioContext`): voices advance at real time and finish. Returns the frames mixed.
    pub fn render_discard(&mut self, frames: usize) -> usize {
        self.drain_commands();
        let mut done = 0;
        while done < frames {
            let chunk = BLOCK_FRAMES.min(frames - done);
            self.mixer.render(&mut self.scratch[..chunk * 2]);
            done += chunk;
        }
        done
    }

    /// Frames queued in the ring.
    pub fn buffered_frames(&self) -> usize {
        self.capacity_frames - self.ring.free_frames()
    }

    /// The mixer's sample rate (the output rate).
    pub fn sample_rate(&self) -> u32 {
        self.mixer.config().sample_rate
    }

    /// Drains commands, then renders blocks while the ring holds fewer than `ahead_frames` frames
    /// and has room for another block, at most `ahead_frames / BLOCK_FRAMES` (rounded up, at least
    /// one) blocks per call so it always returns in bounded time. Returns the frames rendered.
    pub fn pump(&mut self, ahead_frames: usize) -> usize {
        self.drain_commands();
        let max_blocks = ahead_frames.div_ceil(BLOCK_FRAMES).max(1);
        let mut rendered = 0;
        for _ in 0..max_blocks {
            if self.capacity_frames - self.ring.free_frames() >= ahead_frames || !self.render_chunk(BLOCK_FRAMES) {
                break;
            }
            rendered += BLOCK_FRAMES;
        }
        rendered
    }

    /// Drains commands, then renders exactly `frames` frames into the ring, stopping early when it
    /// has no room. For manual (headless) driving. Returns the frames rendered.
    pub fn render_frames(&mut self, frames: usize) -> usize {
        self.drain_commands();
        let mut rendered = 0;
        while rendered < frames {
            let chunk = BLOCK_FRAMES.min(frames - rendered);
            if !self.render_chunk(chunk) {
                break;
            }
            rendered += chunk;
        }
        rendered
    }

    /// Renders `frames` (at most one block) if the ring has room for all of them.
    fn render_chunk(&mut self, frames: usize) -> bool {
        if self.ring.free_frames() < frames {
            return false;
        }
        let buf = &mut self.scratch[..frames * 2];
        self.mixer.render(buf);
        self.ring.write(buf);
        true
    }

    pub fn mixer(&self) -> &Mixer {
        &self.mixer
    }

    pub fn mixer_mut(&mut self) -> &mut Mixer {
        &mut self.mixer
    }
}

/// A thread that keeps the ring `ahead_frames` full. The wasm build has no such thread (the
/// mixer runs on a worker or the main thread there, step A.6).
#[cfg(not(target_arch = "wasm32"))]
pub struct MixerThread {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl MixerThread {
    /// Spawns "efe-audio-mixer": wait up to ~2 ms for a command, apply it, refill the ring. It
    /// also exits when the command channel is disconnected.
    pub fn spawn(mut host: MixerHost, ahead_frames: usize) -> std::io::Result<MixerThread> {
        use std::sync::atomic::Ordering;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let handle = efeengine_platform::thread::spawn_named("efe-audio-mixer", move || {
            host.pump(ahead_frames);
            while !flag.load(Ordering::Acquire) {
                match host.commands.recv_timeout(std::time::Duration::from_millis(2)) {
                    Ok(cmd) => host.mixer.apply(cmd),
                    Err(flume::RecvTimeoutError::Timeout) => {}
                    Err(flume::RecvTimeoutError::Disconnected) => break,
                }
                if flag.load(Ordering::Acquire) {
                    break;
                }
                host.pump(ahead_frames);
            }
        })
        .map_err(std::io::Error::other)?;
        Ok(MixerThread { stop, handle: Some(handle) })
    }

    /// Signals the thread to stop and joins it. Also done on drop.
    pub fn stop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for MixerThread {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::{
        decode::{ClipInfo, DecodeError, PcmClip, PcmStream, ReadStatus},
        mixer::MixerConfig,
        ring,
        types::{AudioEvent, ClipHandle, PlayParams, VoiceId},
    };

    #[test]
    fn render_discard_advances_voices_without_touching_the_ring() {
        let (tx, rx) = flume::unbounded();
        let (ctx, crx) = flume::unbounded();
        let (w, r) = ring::channel(512, 2);
        let mut host = MixerHost::new(Mixer::new(MixerConfig::default(), tx), crx, w);
        ctx.send(AudioCommand::AddClip { handle: ClipHandle(1), clip: Arc::new(PcmClip::new(vec![0.5; 1000].into(), 48_000, 1)) }).unwrap();
        ctx.send(AudioCommand::Play { voice: VoiceId(1), clip: ClipHandle(1), params: PlayParams::new() }).unwrap();
        assert_eq!(host.render_discard(300), 300);
        assert_eq!(host.mixer().voice_count(), 1);
        assert_eq!(host.render_discard(1000), 1000);
        assert!(rx.try_iter().any(|e| e == AudioEvent::Finished(VoiceId(1))));
        assert_eq!(host.buffered_frames(), 0);
        assert_eq!(r.available_frames(), 0);
        assert_eq!(host.sample_rate(), 48_000);
    }

    #[test]
    fn buffered_frames_counts_the_queued_frames() {
        let (tx, _rx) = flume::unbounded();
        let (_ctx, crx) = flume::unbounded();
        let (w, mut r) = ring::channel(512, 2);
        let mut host = MixerHost::new(Mixer::new(MixerConfig::default(), tx), crx, w);
        assert_eq!(host.buffered_frames(), 0);
        host.render_frames(300);
        assert_eq!(host.buffered_frames(), 300);
        let mut out = vec![0.0; 200];
        r.read(&mut out);
        assert_eq!(host.buffered_frames(), 200);
    }

    #[test]
    fn render_frames_fills_the_ring_and_stops_when_full() {
        let (tx, _rx) = flume::unbounded();
        let (ctx, crx) = flume::unbounded();
        let (w, mut r) = ring::channel(512, 2);
        let mut host = MixerHost::new(Mixer::new(MixerConfig::default(), tx), crx, w);
        ctx.send(AudioCommand::AddClip { handle: ClipHandle(1), clip: Arc::new(PcmClip::new(vec![0.5; 2000].into(), 48_000, 1)) }).unwrap();
        ctx.send(AudioCommand::Play { voice: VoiceId(1), clip: ClipHandle(1), params: PlayParams::new() }).unwrap();
        assert_eq!(host.render_frames(300), 300);
        // Only whole chunks are rendered: 212 frames of room is not enough for a block.
        assert_eq!(host.render_frames(1000), 0);
        assert_eq!(host.render_frames(212), 212);
        let mut out = vec![0.0; 1024];
        assert_eq!(r.read(&mut out), 1024);
        assert!(out.iter().all(|&x| x == 0.5));
        assert_eq!(host.pump(100), 256);
        assert_eq!(host.pump(100), 0, "already ahead");
    }

    /// An endless stream that takes a few milliseconds per read.
    struct SlowSource;
    impl PcmStream for SlowSource {
        fn info(&self) -> ClipInfo {
            ClipInfo { sample_rate: 48_000, channels: 1, len_frames: None }
        }
        fn read(&mut self, out: &mut [f32]) -> Result<ReadStatus, DecodeError> {
            std::thread::sleep(Duration::from_millis(3));
            out.fill(0.25);
            Ok(ReadStatus::Frames(out.len()))
        }
        fn seek(&mut self, _frame: u64) -> Result<(), DecodeError> {
            Ok(())
        }
    }

    #[test]
    #[should_panic(expected = "at least one block")]
    fn a_ring_smaller_than_a_block_is_rejected() {
        let (tx, _rx) = flume::unbounded();
        let (_ctx, crx) = flume::unbounded();
        let (w, _r) = ring::channel(128, 2);
        let _ = MixerHost::new(Mixer::new(MixerConfig::default(), tx), crx, w);
    }

    #[test]
    fn stop_returns_promptly_with_a_slow_stream_and_a_fast_consumer() {
        let (tx, _rx) = flume::unbounded();
        let (ctx, crx) = flume::unbounded();
        let (w, mut r) = ring::channel(8192, 2);
        let host = MixerHost::new(Mixer::new(MixerConfig::default(), tx), crx, w);
        let mut thread = MixerThread::spawn(host, 4096).unwrap();
        ctx.send(AudioCommand::PlayStream { voice: VoiceId(1), stream: Box::new(SlowSource), params: PlayParams::new() }).unwrap();
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = done.clone();
        let consumer = std::thread::spawn(move || {
            let mut buf = vec![0.0_f32; 4096];
            while !flag.load(std::sync::atomic::Ordering::Relaxed) {
                r.read_or_silence(&mut buf);
                std::thread::yield_now();
            }
        });
        std::thread::sleep(Duration::from_millis(100));
        let t = Instant::now();
        thread.stop();
        let took = t.elapsed();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        consumer.join().unwrap();
        assert!(took < Duration::from_millis(500), "stop took {took:?}");
    }

    #[test]
    fn mixer_thread_plays_a_clip_and_stops_promptly() {
        let (tx, rx) = flume::unbounded();
        let (ctx, crx) = flume::unbounded();
        let (w, mut r) = ring::channel(8192, 2);
        let host = MixerHost::new(Mixer::new(MixerConfig::default(), tx), crx, w);
        let mut thread = MixerThread::spawn(host, 2048).unwrap();
        ctx.send(AudioCommand::AddClip { handle: ClipHandle(1), clip: Arc::new(PcmClip::new(vec![0.5; 4800].into(), 48_000, 1)) }).unwrap();
        ctx.send(AudioCommand::Play { voice: VoiceId(1), clip: ClipHandle(1), params: PlayParams::new() }).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let (mut finished, mut peak) = (false, 0.0_f32);
        let mut buf = [0.0_f32; 480];
        while !(finished && peak > 0.0) && Instant::now() < deadline {
            // About 240 frames every 5 ms is real time at 48 kHz.
            std::thread::sleep(Duration::from_millis(5));
            r.read_or_silence(&mut buf);
            peak = buf.iter().fold(peak, |m, x| m.max(x.abs()));
            finished |= rx.try_iter().any(|e| e == AudioEvent::Finished(VoiceId(1)));
        }
        assert!(finished, "no Finished event");
        assert!(peak > 0.4, "no audio reached the ring");
        let t = Instant::now();
        thread.stop();
        assert!(t.elapsed() < Duration::from_millis(500));
    }
}
