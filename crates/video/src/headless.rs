//! Headless video backend: demuxes WebM video packet timestamps without decoding or GPU upload.

use std::collections::HashMap;
use std::sync::Arc;

use efeengine_core::{prelude::TextureHandle, render::Image};

use crate::backend::{
    PlayVideo, PlaybackState, PlayerId, VideoBackend, VideoBackendCx, VideoError, VideoEvent,
    VideoInfo,
};
use crate::webm::{WebmDemuxer, WebmFile};

const DEFAULT_FPS: f64 = 30.0;
const PLACEHOLDER_RGBA: [u8; 4] = [64, 64, 64, 255];

#[derive(Debug)]
struct HeadlessPlayer {
    #[allow(dead_code)]
    file: WebmFile,
    demuxer: WebmDemuxer,
    info: VideoInfo,
    texture: TextureHandle,
    state: PlaybackState,
    looping: bool,
    volume: f32,
    clock_secs: f64,
    next_frame_pts: Option<f64>,
    last_frame_pts: Option<f64>,
    frame_count: u64,
    started_emitted: bool,
    eof: bool,
    pending_error: Option<VideoError>,
}

/// Demux-only [`VideoBackend`] for headless runs and deterministic timing tests.
#[derive(Debug, Default)]
pub struct HeadlessVideoBackend {
    players: HashMap<PlayerId, HeadlessPlayer>,
}

impl HeadlessVideoBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of video packets whose presentation timestamp has been reached for `player`.
    pub fn frame_count(&self, player: PlayerId) -> Option<u64> {
        self.players.get(&player).map(|p| p.frame_count)
    }

    /// Presentation timestamp in seconds of the most recently reached video packet for `player`.
    pub fn last_pts(&self, player: PlayerId) -> Option<f64> {
        self.players.get(&player).and_then(|p| p.last_frame_pts)
    }
}

fn sanitize_secs(secs: f64) -> f64 {
    if secs.is_finite() && secs > 0.0 {
        secs
    } else {
        0.0
    }
}

fn secs_to_ns(secs: f64) -> u64 {
    let ns = sanitize_secs(secs) * 1_000_000_000.0;
    if ns >= u64::MAX as f64 {
        u64::MAX
    } else {
        ns as u64
    }
}

fn drain_due_packets(player: &mut HeadlessPlayer) -> Result<(), VideoError> {
    loop {
        if let Some(pts) = player.next_frame_pts {
            if pts <= player.clock_secs {
                player.last_frame_pts = Some(pts);
                player.frame_count += 1;
                player.next_frame_pts = None;
            } else {
                break;
            }
        } else if !player.eof {
            match player.demuxer.next_packet() {
                Ok(Some(pkt)) => {
                    let pts = pkt.timestamp_ns as f64 * 1e-9;
                    if pts <= player.clock_secs {
                        player.last_frame_pts = Some(pts);
                        player.frame_count += 1;
                    } else {
                        player.next_frame_pts = Some(pts);
                        break;
                    }
                }
                Ok(None) => {
                    player.eof = true;
                    break;
                }
                Err(err) => return Err(err.into()),
            }
        } else {
            break;
        }
    }
    Ok(())
}

impl VideoBackend for HeadlessVideoBackend {
    fn name(&self) -> &str {
        "headless"
    }

    fn prepare(&mut self, bytes: Arc<[u8]>) -> Result<VideoInfo, VideoError> {
        Ok(WebmFile::parse(bytes)?.info().into())
    }

    fn play(
        &mut self,
        player: PlayerId,
        bytes: Arc<[u8]>,
        params: PlayVideo,
        texture: TextureHandle,
        cx: &mut VideoBackendCx<'_>,
    ) -> Result<VideoInfo, VideoError> {
        let file = WebmFile::parse(bytes)?;
        let info: VideoInfo = file.info().into();
        let mut demuxer = file.video_demuxer();

        let start_secs = sanitize_secs(params.start_secs);
        if start_secs > 0.0 {
            demuxer.seek_ns(secs_to_ns(start_secs))?;
        }

        if texture != TextureHandle::NONE {
            let w = info.width.max(1);
            let h = info.height.max(1);
            let img = Image::solid(w, h, PLACEHOLDER_RGBA);
            if cx.textures.replace(texture, img).is_err() {
                let _ = cx.textures.resize_gpu(texture, w, h);
            }
        }

        let volume = if params.muted {
            0.0
        } else if params.volume.is_finite() {
            params.volume.max(0.0)
        } else {
            1.0
        };

        self.players.insert(
            player,
            HeadlessPlayer {
                file,
                demuxer,
                info: info.clone(),
                texture,
                state: PlaybackState::Playing,
                looping: params.looping,
                volume,
                clock_secs: start_secs,
                next_frame_pts: None,
                last_frame_pts: None,
                frame_count: 0,
                started_emitted: false,
                eof: false,
                pending_error: None,
            },
        );

        Ok(info)
    }

    fn pause(&mut self, player: PlayerId, _cx: &mut VideoBackendCx<'_>) {
        if let Some(p) = self.players.get_mut(&player)
            && p.state == PlaybackState::Playing
        {
            p.state = PlaybackState::Paused;
        }
    }

    fn resume(&mut self, player: PlayerId, _cx: &mut VideoBackendCx<'_>) {
        if let Some(p) = self.players.get_mut(&player)
            && p.state == PlaybackState::Paused
        {
            p.state = PlaybackState::Playing;
        }
    }

    fn seek(&mut self, player: PlayerId, secs: f64, _cx: &mut VideoBackendCx<'_>) {
        let Some(p) = self.players.get_mut(&player) else {
            return;
        };
        if p.state == PlaybackState::Stopped {
            return;
        }

        let target_secs = sanitize_secs(secs);
        if let Err(err) = p.demuxer.seek_ns(secs_to_ns(target_secs)) {
            p.pending_error = Some(err.into());
            return;
        }

        p.clock_secs = target_secs;
        p.next_frame_pts = None;
        p.last_frame_pts = None;
        p.eof = false;
        p.pending_error = None;
        if p.state == PlaybackState::Finished {
            p.state = PlaybackState::Playing;
        }
    }

    fn stop(&mut self, player: PlayerId, cx: &mut VideoBackendCx<'_>) {
        if let Some(p) = self.players.remove(&player)
            && p.texture != TextureHandle::NONE
        {
            cx.textures.remove(p.texture);
        }
    }

    fn set_looping(&mut self, player: PlayerId, looping: bool) {
        if let Some(p) = self.players.get_mut(&player) {
            p.looping = looping;
        }
    }

    fn set_volume(&mut self, player: PlayerId, volume: f32, _cx: &mut VideoBackendCx<'_>) {
        if let Some(p) = self.players.get_mut(&player)
            && volume.is_finite()
        {
            p.volume = volume.max(0.0);
        }
    }

    fn position(&self, player: PlayerId) -> Option<f64> {
        self.players.get(&player).map(|p| p.clock_secs)
    }

    fn state(&self, player: PlayerId) -> Option<PlaybackState> {
        self.players.get(&player).map(|p| p.state)
    }

    fn update(&mut self, cx: &mut VideoBackendCx<'_>, events: &mut Vec<VideoEvent>) {
        let mut ids: Vec<PlayerId> = self.players.keys().copied().collect();
        ids.sort_unstable();
        let dt = sanitize_secs(cx.dt);

        for id in ids {
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };

            if let Some(err) = player.pending_error.take() {
                player.state = PlaybackState::Stopped;
                events.push(VideoEvent::Error(id, err));
                continue;
            }

            if !player.started_emitted {
                player.started_emitted = true;
                events.push(VideoEvent::Started(id));
            }

            if player.state != PlaybackState::Playing {
                continue;
            }

            player.clock_secs += dt;

            if let Err(err) = drain_due_packets(player) {
                player.state = PlaybackState::Stopped;
                events.push(VideoEvent::Error(id, err));
                continue;
            }

            if player.eof && player.next_frame_pts.is_none() {
                let frame_dur = if player.info.fps > 0.0 && player.info.fps.is_finite() {
                    1.0 / player.info.fps
                } else {
                    1.0 / DEFAULT_FPS
                };
                let end_secs = player
                    .info
                    .duration_secs
                    .unwrap_or_else(|| player.last_frame_pts.map_or(0.0, |p| p + frame_dur));

                if player.clock_secs >= end_secs {
                    if player.looping {
                        match player.demuxer.seek_ns(0) {
                            Ok(()) => {
                                player.clock_secs = 0.0;
                                player.next_frame_pts = None;
                                player.eof = false;
                                if let Err(err) = drain_due_packets(player) {
                                    player.state = PlaybackState::Stopped;
                                    events.push(VideoEvent::Error(id, err));
                                }
                            }
                            Err(err) => {
                                player.state = PlaybackState::Stopped;
                                events.push(VideoEvent::Error(id, err.into()));
                            }
                        }
                    } else {
                        player.clock_secs = end_secs;
                        player.state = PlaybackState::Finished;
                        events.push(VideoEvent::Finished(id));
                    }
                }
            }
        }
    }

    fn shutdown(&mut self) {
        self.players.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use efeengine_core::render::Textures;

    fn fixture(name: &str) -> Arc<[u8]> {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        Arc::from(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}")))
    }

    fn cx<'a>(dt: f64, elapsed: f64, textures: &'a mut Textures) -> VideoBackendCx<'a> {
        VideoBackendCx {
            dt,
            elapsed,
            textures,
            audio: None,
        }
    }

    #[test]
    fn prepare_validates_and_rejects_vp9() {
        let mut backend = HeadlessVideoBackend::new();
        let info = backend
            .prepare(fixture("av1_opus.webm"))
            .expect("av1_opus should validate");
        assert_eq!(info.width, 160);
        assert_eq!(info.height, 90);
        assert!(info.has_audio);

        let err = backend
            .prepare(fixture("vp9_reject.webm"))
            .expect_err("vp9 should fail");
        assert!(matches!(err, VideoError::Unsupported(_)));
    }

    #[test]
    fn play_uploads_placeholder_for_cpu_and_gpu_textures() {
        let mut backend = HeadlessVideoBackend::new();
        let mut textures = Textures::new();
        let cpu_tex = textures.add(Image::solid(1, 1, [0, 0, 0, 0]));
        let gpu_tex = textures.add_gpu(1, 1);

        let p1 = PlayerId(1);
        let p2 = PlayerId(2);
        let bytes = fixture("av1_red.webm");

        {
            let mut c = cx(0.0, 0.0, &mut textures);
            backend
                .play(p1, Arc::clone(&bytes), PlayVideo::new(), cpu_tex, &mut c)
                .expect("play cpu tex");
            backend
                .play(p2, bytes, PlayVideo::new(), gpu_tex, &mut c)
                .expect("play gpu tex");
        }

        let img = textures.get(cpu_tex).expect("cpu image present");
        assert_eq!(img.size(), (160, 90));
        assert_eq!(&img.rgba8()[..4], &[64, 64, 64, 255]);
        assert_eq!(textures.size(gpu_tex), Some((160, 90)));
    }

    #[test]
    fn started_pause_resume_and_finished_once() {
        let mut backend = HeadlessVideoBackend::new();
        let mut textures = Textures::new();
        let tex = textures.add_gpu(1, 1);
        let p = PlayerId(1);

        {
            let mut c = cx(0.0, 0.0, &mut textures);
            backend
                .play(p, fixture("av1_opus.webm"), PlayVideo::new(), tex, &mut c)
                .expect("play");
        }

        let mut events = Vec::new();
        {
            let mut c = cx(0.5, 0.5, &mut textures);
            backend.update(&mut c, &mut events);
        }
        assert_eq!(events, vec![VideoEvent::Started(p)]);
        assert_eq!(backend.state(p), Some(PlaybackState::Playing));
        let frames_at_half = backend.frame_count(p).expect("frame_count");
        assert!(frames_at_half >= 15);
        assert!(backend.last_pts(p).unwrap_or(-1.0) >= 0.45);

        // Pause freezes position and frame count.
        {
            let mut c = cx(0.0, 0.5, &mut textures);
            backend.pause(p, &mut c);
        }
        assert_eq!(backend.state(p), Some(PlaybackState::Paused));
        events.clear();
        {
            let mut c = cx(1.0, 1.5, &mut textures);
            backend.update(&mut c, &mut events);
        }
        assert!(events.is_empty());
        assert_eq!(backend.frame_count(p), Some(frames_at_half));
        assert!((backend.position(p).unwrap() - 0.5).abs() < 1e-6);

        // Resume and advance past end.
        {
            let mut c = cx(0.0, 1.5, &mut textures);
            backend.resume(p, &mut c);
        }
        assert_eq!(backend.state(p), Some(PlaybackState::Playing));

        for step in 0..30 {
            let mut c = cx(0.1, 1.6 + step as f64 * 0.1, &mut textures);
            backend.update(&mut c, &mut events);
        }
        assert_eq!(backend.state(p), Some(PlaybackState::Finished));
        assert_eq!(backend.frame_count(p), Some(60));
        let finished_count = events
            .iter()
            .filter(|e| matches!(e, VideoEvent::Finished(id) if *id == p))
            .count();
        assert_eq!(finished_count, 1);

        // Subsequent updates do not re-emit Finished.
        events.clear();
        {
            let mut c = cx(0.5, 5.0, &mut textures);
            backend.update(&mut c, &mut events);
        }
        assert!(events.is_empty());
    }

    #[test]
    fn looping_seeks_back_to_zero_without_finishing() {
        let mut backend = HeadlessVideoBackend::new();
        let mut textures = Textures::new();
        let tex = textures.add_gpu(1, 1);
        let p = PlayerId(1);

        {
            let mut c = cx(0.0, 0.0, &mut textures);
            backend
                .play(
                    p,
                    fixture("av1_opus.webm"),
                    PlayVideo::new().looping(true),
                    tex,
                    &mut c,
                )
                .expect("play");
        }

        let mut events = Vec::new();
        for step in 0..45 {
            let mut c = cx(0.1, (step + 1) as f64 * 0.1, &mut textures);
            backend.update(&mut c, &mut events);
        }

        assert_eq!(backend.state(p), Some(PlaybackState::Playing));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, VideoEvent::Finished(_))),
            "looping player must not emit Finished"
        );
        assert!(backend.frame_count(p).unwrap() > 60);
        assert!(backend.position(p).unwrap() < 2.0);
    }

    #[test]
    fn seek_and_stop_behavior() {
        let mut backend = HeadlessVideoBackend::new();
        let mut textures = Textures::new();
        let tex = textures.add_gpu(1, 1);
        let p = PlayerId(7);

        {
            let mut c = cx(0.0, 0.0, &mut textures);
            backend
                .play(p, fixture("av1_opus.webm"), PlayVideo::new(), tex, &mut c)
                .expect("play");
        }

        let mut events = Vec::new();
        // Advance to finish.
        {
            let mut c = cx(3.0, 3.0, &mut textures);
            backend.update(&mut c, &mut events);
        }
        assert_eq!(backend.state(p), Some(PlaybackState::Finished));

        // Seeking while Finished resumes Playing from the target position.
        {
            let mut c = cx(0.0, 3.0, &mut textures);
            backend.seek(p, 0.5, &mut c);
        }
        assert_eq!(backend.state(p), Some(PlaybackState::Playing));
        assert!((backend.position(p).unwrap() - 0.5).abs() < 1e-6);

        // Seeking while Paused stays Paused.
        {
            let mut c = cx(0.0, 3.0, &mut textures);
            backend.pause(p, &mut c);
            backend.seek(p, 1.0, &mut c);
        }
        assert_eq!(backend.state(p), Some(PlaybackState::Paused));
        assert!((backend.position(p).unwrap() - 1.0).abs() < 1e-6);

        // Stop removes player and texture.
        {
            let mut c = cx(0.0, 3.0, &mut textures);
            backend.stop(p, &mut c);
        }
        assert_eq!(backend.state(p), None);
        assert_eq!(backend.position(p), None);
        assert_eq!(textures.size(tex), None);
    }
}
