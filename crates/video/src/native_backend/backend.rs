//! `NativeVideoBackend` implementation of [`VideoBackend`].

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::thread::JoinHandle;

use efeengine_audio::{Audio, PlayParams, VoiceId};
use efeengine_core::{
    prelude::TextureHandle,
    render::{Gpu, GpuAttachments, Image, Textures},
};
use efeengine_platform::thread;

use super::gpu::{YuvGpuConverter, YuvGpuTarget, black_yuv_image};
use super::worker::{
    DEFAULT_DECODE_THREADS, DEFAULT_FPS, FRAME_LEAD_EPSILON_SECS, FRAME_QUEUE_CAPACITY, ReadyItem, WorkerCmd, WorkerMsg,
    decode_err_to_video, decode_worker, sanitize_secs, sanitize_volume,
};
use crate::audio_stream::WebmAudioStream;
use crate::backend::{
    ColorMatrix, ColorRange, PlayVideo, PlaybackState, PlayerId, VideoBackend, VideoBackendCx, VideoError, VideoEvent, VideoInfo, YuvFrame,
};
use crate::webm::WebmFile;

// ---------------------------------------------------------------------------
// Native Video Backend
// ---------------------------------------------------------------------------

pub(super) struct PlayerState {
    #[allow(dead_code)]
    id: PlayerId,
    texture: TextureHandle,
    info: VideoInfo,
    state: PlaybackState,
    looping: bool,
    pending_audio_looping: Option<bool>,
    volume: f32,
    clock_secs: f64,
    last_pts_secs: f64,
    has_shown_frame: bool,
    started_emitted: bool,
    finished_emitted: bool,
    eof_reached: bool,
    seen_audio_pos: bool,
    pending_audio_wrap: bool,
    epoch: u64,
    ready_frames: VecDeque<ReadyItem>,
    pub(super) pending_gpu_frame: Option<YuvFrame>,
    voice: Option<VoiceId>,
    ctrl_tx: flume::Sender<WorkerCmd>,
    frame_rx: flume::Receiver<WorkerMsg>,
    worker: Option<JoinHandle<()>>,
    gpu: Option<YuvGpuTarget>,
    /// `gpu`'s texture was handed to the renderer (cleared whenever `gpu` is reset).
    attached: bool,
}

impl PlayerState {
    fn stop_worker_and_audio(&mut self, audio: Option<&Audio>) {
        if let (Some(audio), Some(voice)) = (audio, self.voice.take()) {
            audio.stop(voice);
        }
        let _ = self.ctrl_tx.send(WorkerCmd::Stop);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        self.ready_frames.clear();
        self.pending_gpu_frame = None;
        self.gpu = None;
        self.attached = false;
        self.state = PlaybackState::Stopped;
    }
}

/// Native video playback backend: background AV1 decode, `WebmAudioStream` A/V sync, and GPU/CPU YUV upload.
pub struct NativeVideoBackend {
    pub(super) players: HashMap<PlayerId, PlayerState>,
    cpu_mode: bool,
    /// SDL mode: send frames as planar YUV (`Textures::replace_yuv`) instead of converted RGBA.
    sdl_yuv: bool,
    decode_threads: u32,
    yuv_gpu: Option<YuvGpuConverter>,
}

impl Default for NativeVideoBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeVideoBackend {
    /// Creates a native backend using 2 AV1 tile-decode worker threads per active player.
    pub fn new() -> Self {
        Self::with_decode_threads(DEFAULT_DECODE_THREADS)
    }

    /// Creates a native backend configuring the per-player AV1 thread count (`threads.max(1)`).
    pub fn with_decode_threads(decode_threads: u32) -> Self {
        Self { players: HashMap::new(), cpu_mode: false, sdl_yuv: false, decode_threads: decode_threads.max(1), yuv_gpu: None }
    }
}

impl Drop for NativeVideoBackend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl VideoBackend for NativeVideoBackend {
    fn name(&self) -> &str {
        "native"
    }

    fn prepare(&mut self, bytes: Arc<[u8]>) -> Result<VideoInfo, VideoError> {
        let file = WebmFile::parse(bytes)?;
        Ok(file.info().into())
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
        let start_secs = sanitize_secs(params.start_secs);
        let volume = if params.muted { 0.0 } else { sanitize_volume(params.volume) };

        let mut voice = None;
        if file.audio_track().is_some()
            && let Some(audio) = cx.audio
            && let Some(stream) = WebmAudioStream::open(&file).map_err(decode_err_to_video)?
        {
            let play_params = PlayParams::new().bus(params.bus).volume(volume).start(start_secs).looping(params.looping);
            voice = Some(audio.play_stream(Box::new(stream), play_params));
        }

        let (ctrl_tx, ctrl_rx) = flume::unbounded::<WorkerCmd>();
        let (frame_tx, frame_rx) = flume::bounded::<WorkerMsg>(FRAME_QUEUE_CAPACITY);

        let demuxer = file.video_demuxer();
        let track = file.video_track();
        let default_range: ColorRange = track.color_range.into();
        let default_matrix: ColorMatrix = track.color_matrix.into();
        let decode_threads = self.decode_threads;
        let initial_looping = params.looping;

        let worker = thread::spawn_named("efe-video-decode", move || {
            decode_worker(demuxer, decode_threads, default_range, default_matrix, start_secs, initial_looping, ctrl_rx, frame_tx);
        })
        .map_err(|e| {
            if let (Some(audio), Some(v)) = (cx.audio, voice.take()) {
                audio.stop(v);
            }
            VideoError::Backend(format!("failed to spawn video decode thread: {e}"))
        })?;

        if let Some(mut prev) = self.players.remove(&player) {
            prev.stop_worker_and_audio(cx.audio);
        }

        if self.cpu_mode && self.sdl_yuv {
            let _ = cx.textures.replace_yuv(texture, black_yuv_image(info.width.max(1), info.height.max(1)));
        } else if self.cpu_mode {
            let initial = Image::solid(info.width.max(1), info.height.max(1), [0, 0, 0, 255]);
            let _ = cx.textures.replace(texture, initial);
        } else {
            let _ = cx.textures.resize_gpu(texture, info.width.max(1), info.height.max(1));
        }

        self.players.insert(
            player,
            PlayerState {
                id: player,
                texture,
                info: info.clone(),
                state: PlaybackState::Playing,
                looping: params.looping,
                pending_audio_looping: None,
                volume,
                clock_secs: start_secs,
                last_pts_secs: start_secs,
                has_shown_frame: false,
                started_emitted: false,
                finished_emitted: false,
                eof_reached: false,
                seen_audio_pos: false,
                pending_audio_wrap: false,
                epoch: 0,
                ready_frames: VecDeque::with_capacity(FRAME_QUEUE_CAPACITY),
                pending_gpu_frame: None,
                voice,
                ctrl_tx,
                frame_rx,
                worker: Some(worker),
                gpu: None,
                attached: false,
            },
        );

        Ok(info)
    }

    fn pause(&mut self, player: PlayerId, cx: &mut VideoBackendCx<'_>) {
        let Some(p) = self.players.get_mut(&player) else {
            return;
        };
        if p.state != PlaybackState::Playing {
            return;
        }
        p.state = PlaybackState::Paused;
        if let (Some(audio), Some(voice)) = (cx.audio, p.voice) {
            audio.pause(voice);
        }
    }

    fn resume(&mut self, player: PlayerId, cx: &mut VideoBackendCx<'_>) {
        let Some(p) = self.players.get_mut(&player) else {
            return;
        };
        if p.state != PlaybackState::Paused {
            return;
        }
        p.state = PlaybackState::Playing;
        if let (Some(audio), Some(voice)) = (cx.audio, p.voice) {
            audio.resume(voice);
        }
    }

    fn seek(&mut self, player: PlayerId, secs: f64, cx: &mut VideoBackendCx<'_>) {
        let Some(p) = self.players.get_mut(&player) else {
            return;
        };
        if p.state == PlaybackState::Stopped {
            return;
        }
        let target = sanitize_secs(secs);
        p.epoch = p.epoch.wrapping_add(1);
        p.ready_frames.clear();
        p.pending_gpu_frame = None;
        p.eof_reached = false;
        p.pending_audio_wrap = false;
        p.clock_secs = target;
        p.last_pts_secs = target;
        p.has_shown_frame = false;
        if p.state == PlaybackState::Finished {
            p.state = PlaybackState::Playing;
            p.finished_emitted = false;
        }
        let _ = p.ctrl_tx.send(WorkerCmd::Seek { secs: target, epoch: p.epoch });
        if let (Some(audio), Some(voice)) = (cx.audio, p.voice) {
            audio.seek(voice, target);
        }
    }

    fn stop(&mut self, player: PlayerId, cx: &mut VideoBackendCx<'_>) {
        if let Some(mut p) = self.players.remove(&player) {
            p.stop_worker_and_audio(cx.audio);
        }
    }

    fn set_looping(&mut self, player: PlayerId, looping: bool) {
        let Some(p) = self.players.get_mut(&player) else {
            return;
        };
        if p.state == PlaybackState::Stopped {
            return;
        }
        p.looping = looping;
        p.pending_audio_looping = Some(looping);
        if p.state != PlaybackState::Finished {
            let _ = p.ctrl_tx.send(WorkerCmd::SetLooping(looping));
        }
    }

    fn set_volume(&mut self, player: PlayerId, volume: f32, cx: &mut VideoBackendCx<'_>) {
        let Some(p) = self.players.get_mut(&player) else {
            return;
        };
        if p.state == PlaybackState::Stopped {
            return;
        }
        let vol = sanitize_volume(volume);
        p.volume = vol;
        if let (Some(audio), Some(voice)) = (cx.audio, p.voice) {
            audio.set_volume(voice, vol);
        }
    }

    fn position(&self, player: PlayerId) -> Option<f64> {
        let p = self.players.get(&player)?;
        if p.state == PlaybackState::Stopped { None } else { Some(p.clock_secs) }
    }

    fn state(&self, player: PlayerId) -> Option<PlaybackState> {
        self.players.get(&player).map(|p| p.state)
    }

    fn update(&mut self, cx: &mut VideoBackendCx<'_>, events: &mut Vec<VideoEvent>) {
        let mut ids: Vec<PlayerId> = self.players.keys().copied().collect();
        ids.sort_unstable();

        for id in ids {
            let Some(p) = self.players.get_mut(&id) else {
                continue;
            };
            if p.state == PlaybackState::Stopped {
                continue;
            }

            if !p.started_emitted {
                p.started_emitted = true;
                events.push(VideoEvent::Started(id));
            }

            if let (Some(looping), Some(audio), Some(voice)) = (p.pending_audio_looping.take(), cx.audio, p.voice) {
                audio.set_looping(voice, looping);
            }

            let mut fatal_err = None;
            while let Ok(msg) = p.frame_rx.try_recv() {
                match msg {
                    WorkerMsg::Frame { epoch, frame } => {
                        if epoch == p.epoch {
                            p.ready_frames.push_back(ReadyItem::Frame(frame));
                        }
                    }
                    WorkerMsg::Looped { epoch } => {
                        if epoch == p.epoch {
                            p.ready_frames.push_back(ReadyItem::Loop);
                        }
                    }
                    WorkerMsg::Eof { epoch } => {
                        if epoch == p.epoch {
                            p.eof_reached = true;
                        }
                    }
                    WorkerMsg::Error { epoch, err } => {
                        if epoch == p.epoch {
                            fatal_err = Some(err);
                            break;
                        }
                    }
                }
            }

            if let Some(err) = fatal_err {
                events.push(VideoEvent::Error(id, err));
                p.stop_worker_and_audio(cx.audio);
                continue;
            }

            if p.state == PlaybackState::Finished {
                continue;
            }

            let dt = if cx.dt.is_finite() && cx.dt > 0.0 { cx.dt } else { 0.0 };

            let mut audio_wrapped = false;
            let mut audio_finished = false;
            if p.state == PlaybackState::Playing {
                if let (Some(audio), Some(voice)) = (cx.audio, p.voice) {
                    if let Some(apos) = audio.position(voice) {
                        p.seen_audio_pos = true;
                        let wrap_thresh = (p.info.duration_secs.unwrap_or(1.0) * 0.5).clamp(0.05, 0.5);
                        if apos + wrap_thresh < p.clock_secs {
                            audio_wrapped = true;
                        }
                        p.clock_secs = apos;
                    } else if p.seen_audio_pos {
                        audio_finished = true;
                        p.clock_secs += dt;
                    } else {
                        p.clock_secs += dt;
                    }
                } else {
                    p.clock_secs += dt;
                }
            }

            if audio_wrapped {
                p.pending_audio_wrap = true;
            }

            if p.pending_audio_wrap {
                while let Some(front) = p.ready_frames.front() {
                    match front {
                        ReadyItem::Frame(_) => {
                            p.ready_frames.pop_front();
                        }
                        ReadyItem::Loop => {
                            p.ready_frames.pop_front();
                            p.pending_audio_wrap = false;
                            p.last_pts_secs = 0.0;
                            break;
                        }
                    }
                }
            }

            let frame_dur = if p.info.fps.is_finite() && p.info.fps > 0.0 { 1.0 / p.info.fps } else { 1.0 / DEFAULT_FPS };

            let mut picked: Option<YuvFrame> = None;
            if !p.pending_audio_wrap {
                loop {
                    match p.ready_frames.front() {
                        Some(ReadyItem::Frame(f)) => {
                            let can_show = if !p.has_shown_frame {
                                true
                            } else if p.state == PlaybackState::Playing {
                                f.pts_secs <= p.clock_secs + FRAME_LEAD_EPSILON_SECS
                            } else {
                                false
                            };
                            if can_show {
                                let Some(ReadyItem::Frame(frame)) = p.ready_frames.pop_front() else {
                                    unreachable!();
                                };
                                p.last_pts_secs = frame.pts_secs;
                                p.has_shown_frame = true;
                                picked = Some(frame);
                            } else {
                                break;
                            }
                        }
                        Some(ReadyItem::Loop) => {
                            if p.state != PlaybackState::Playing {
                                break;
                            }
                            if p.voice.is_some() && !audio_finished {
                                // Audio is master clock: hold loop boundary until audio position wraps.
                                break;
                            }
                            let loop_end = (p.last_pts_secs + frame_dur).max(frame_dur.max(1e-3));
                            if p.clock_secs >= loop_end {
                                p.ready_frames.pop_front();
                                p.clock_secs = (p.clock_secs - loop_end).max(0.0);
                                p.last_pts_secs = 0.0;
                            } else {
                                break;
                            }
                        }
                        None => break,
                    }
                }
            }

            if let Some(frame) = picked {
                if self.cpu_mode {
                    if self.sdl_yuv {
                        // a frame whose planes do not fit `IYUV` (never from the decoder) is skipped
                        if let Some(img) = frame.into_yuv_image() {
                            let _ = cx.textures.replace_yuv(p.texture, img);
                        }
                    } else {
                        let rgba = frame.to_rgba8();
                        if !rgba.is_empty()
                            && let Ok(img) = Image::new(frame.width, frame.height, rgba)
                        {
                            let _ = cx.textures.replace(p.texture, img);
                        }
                    }
                } else {
                    p.pending_gpu_frame = Some(frame);
                }
            }

            if p.eof_reached && p.ready_frames.is_empty() && !p.looping {
                let video_done = if p.has_shown_frame { p.clock_secs >= p.last_pts_secs + frame_dur } else { true };
                if video_done || audio_finished {
                    p.state = PlaybackState::Finished;
                    if !p.finished_emitted {
                        p.finished_emitted = true;
                        events.push(VideoEvent::Finished(id));
                    }
                }
            }
        }
    }

    fn shutdown(&mut self) {
        for p in self.players.values_mut() {
            let _ = p.ctrl_tx.send(WorkerCmd::Stop);
        }
        for p in self.players.values_mut() {
            if let Some(handle) = p.worker.take() {
                let _ = handle.join();
            }
            p.ready_frames.clear();
            p.pending_gpu_frame = None;
            p.gpu = None;
            p.attached = false;
            p.state = PlaybackState::Stopped;
        }
        self.players.clear();
        self.yuv_gpu = None;
    }

    fn set_sdl_yuv(&mut self, yuv: bool) {
        self.sdl_yuv = yuv;
    }

    fn set_cpu_mode(&mut self, cpu: bool) {
        self.cpu_mode = cpu;
        if cpu {
            self.yuv_gpu = None;
            for p in self.players.values_mut() {
                p.gpu = None;
                p.attached = false;
                p.pending_gpu_frame = None;
            }
        }
    }

    fn gpu_prepare(&mut self, gpu: &Gpu<'_>, textures: &mut Textures, attach: &mut GpuAttachments) {
        if self.cpu_mode {
            return;
        }
        let converter = self.yuv_gpu.get_or_insert_with(|| YuvGpuConverter::new(gpu.device));
        for player in self.players.values_mut() {
            let Some(frame) = player.pending_gpu_frame.take() else {
                continue;
            };
            let Some(recreated) = converter.render_frame(gpu.device, gpu.queue, &mut player.gpu, &frame) else {
                continue;
            };
            // Same target texture: the renderer already has its view and bind groups. Attach only
            // when it was (re)allocated, or a previous attach did not succeed.
            if (recreated || !player.attached)
                && let Some(target) = player.gpu.as_ref()
            {
                player.attached = attach.attach(textures, player.texture, target.texture().clone()).is_ok();
            }
        }
    }
}
