//! Native AV1 + WebM + YUV GPU/CPU + Audio A/V sync video backend.

use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use efeengine_audio::{Audio, DecodeError, PlayParams, VoiceId};
use efeengine_core::{
    prelude::TextureHandle,
    render::{Gpu, GpuAttachments, Image, Textures, YuvImage},
};

use crate::audio_stream::WebmAudioStream;
use crate::av1::Av1Decoder;
use crate::backend::{
    ColorMatrix, ColorRange, PlayVideo, PlaybackState, PlayerId, VideoBackend, VideoBackendCx,
    VideoError, VideoEvent, VideoInfo, YuvFrame,
};
use crate::webm::{WebmDemuxer, WebmFile};

const DEFAULT_DECODE_THREADS: u32 = 1;
const FRAME_QUEUE_CAPACITY: usize = 6;
const SEND_RETRY_TIMEOUT: Duration = Duration::from_millis(10);
const FRAME_LEAD_EPSILON_SECS: f64 = 0.002;
const SEEK_PTS_EPSILON_SECS: f64 = 1e-4;
const DEFAULT_FPS: f64 = 30.0;

// ---------------------------------------------------------------------------
// Worker Protocol
// ---------------------------------------------------------------------------

enum WorkerCmd {
    Seek { secs: f64, epoch: u64 },
    SetLooping(bool),
    Stop,
}

enum WorkerMsg {
    Frame { epoch: u64, frame: YuvFrame },
    Eof { epoch: u64 },
    Looped { epoch: u64 },
    Error { epoch: u64, err: VideoError },
}

enum ReadyItem {
    Frame(YuvFrame),
    Loop,
}

enum PendingCtrl {
    None,
    Seek { secs: f64, epoch: u64 },
    Stop,
}

enum SendOutcome {
    Sent,
    Seek { secs: f64, epoch: u64 },
    Stop,
}

// ---------------------------------------------------------------------------
// GPU YUV 4:2:0 -> RGBA8 Converter
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct YuvParams {
    matrix: u32,
    full_range: u32,
    /// Multiplies a plane sample into the raw integer sample value: 255 for `R8Unorm` planes,
    /// 1 for `R16Float` planes (which hold the raw 10-bit integers).
    raw_scale: f32,
    /// `1 << (bit_depth - 8)`: 1 for 8-bit, 4 for 10-bit.
    depth_k: f32,
}

/// Per-stream GPU resources holding planar `R8Unorm` (8-bit) or `R16Float` (10-bit) Y/U/V inputs and the `Rgba8UnormSrgb` output.
pub struct YuvGpuTarget {
    out_tex: wgpu::Texture,
    out_view: wgpu::TextureView,
    y_tex: wgpu::Texture,
    u_tex: wgpu::Texture,
    v_tex: wgpu::Texture,
    params_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    dims: (u32, u32, u32, u32),
    /// 10-bit planes (`R16Float`) instead of 8-bit (`R8Unorm`).
    wide: bool,
}

impl YuvGpuTarget {
    /// The converted `Rgba8UnormSrgb` output texture.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.out_tex
    }

    /// View of the converted `Rgba8UnormSrgb` output texture.
    pub fn view(&self) -> &wgpu::TextureView {
        &self.out_view
    }

    /// `(width, height, uv_width, uv_height)` the target was allocated for.
    pub fn dims(&self) -> (u32, u32, u32, u32) {
        self.dims
    }
}

/// GPU render pipeline converting 8-bit or 10-bit planar YUV 4:2:0 frames into `Rgba8UnormSrgb` via `yuv.wgsl`.
pub struct YuvGpuConverter {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl YuvGpuConverter {
    /// Creates the `yuv.wgsl` pipeline, bind group layout, and linear sampler on `device`.
    pub fn new(device: &wgpu::Device) -> Self {
        let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("video yuv bind group layout"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(std::mem::size_of::<YuvParams>() as u64),
                    },
                    count: None,
                },
            ],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("video yuv sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("yuv.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("yuv.wgsl").into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("video yuv pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("video yuv pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Self {
            pipeline,
            bind_group_layout,
            sampler,
        }
    }

    /// Allocates plane textures, uniform buffer, output render target, and bind group for the given dimensions.
    pub fn create_target(
        &self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
        uv_width: u32,
        uv_height: u32,
        wide: bool,
    ) -> YuvGpuTarget {
        // 10-bit samples go up as half floats holding the raw integer (exact up to 2048): R16Float
        // is filterable and sampled-only usable without any wgpu feature on Vulkan, Metal, DX12,
        // GL and WebGPU, unlike R16Unorm (needs TEXTURE_FORMAT_16BIT_NORM) or R16Uint (not filterable).
        let plane_format = if wide { wgpu::TextureFormat::R16Float } else { wgpu::TextureFormat::R8Unorm };
        let create_plane = |label: &str, w: u32, h: u32| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w.max(1),
                    height: h.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: plane_format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };

        let out_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("video rgba output"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let out_view = out_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let y_tex = create_plane("video y plane", width, height);
        let u_tex = create_plane("video u plane", uv_width, uv_height);
        let v_tex = create_plane("video v plane", uv_width, uv_height);

        let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let u_view = u_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let v_view = v_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("video yuv params"),
            size: std::mem::size_of::<YuvParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video yuv bind group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&u_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&v_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: params_buf.as_entire_binding(),
                },
            ],
        });

        YuvGpuTarget {
            out_tex,
            out_view,
            y_tex,
            u_tex,
            v_tex,
            params_buf,
            bind_group,
            dims: (width, height, uv_width, uv_height),
            wide,
        }
    }

    /// Uploads `frame` planes and draws into `target`, creating or reallocating `target` on dimension changes.
    ///
    /// Returns `None` when the frame was rejected, else `Some(recreated)`: `recreated` is `true` when
    /// `target` was newly created or reallocated (so callers must re-attach `target.texture()`).
    pub fn render_frame(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &mut Option<YuvGpuTarget>,
        frame: &YuvFrame,
    ) -> Option<bool> {
        let (y_len, uv_len) = validated_plane_sizes(frame, device.limits().max_texture_dimension_2d)?;

        let dims = (frame.width, frame.height, frame.uv_width, frame.uv_height);
        let wide = frame.bytes_per_sample() == 2;
        let recreated = target.as_ref().is_none_or(|t| t.dims != dims || t.wide != wide);
        if recreated {
            *target = Some(self.create_target(device, dims.0, dims.1, dims.2, dims.3, wide));
        }

        let pg = target.as_ref()?;

        upload_plane(queue, &pg.y_tex, &frame.y[..y_len], frame.width, frame.height, wide);
        upload_plane(queue, &pg.u_tex, &frame.u[..uv_len], frame.uv_width, frame.uv_height, wide);
        upload_plane(queue, &pg.v_tex, &frame.v[..uv_len], frame.uv_width, frame.uv_height, wide);

        let params = YuvParams {
            matrix: match frame.matrix {
                ColorMatrix::Bt709 => 0,
                ColorMatrix::Bt601 => 1,
            },
            full_range: match frame.range {
                ColorRange::Limited => 0,
                ColorRange::Full => 1,
            },
            raw_scale: if wide { 1.0 } else { 255.0 },
            depth_k: (1u32 << (frame.bit_depth.clamp(8, 10) - 8)) as f32,
        };
        queue.write_buffer(&pg.params_buf, 0, bytemuck::bytes_of(&params));

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("video yuv encode"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("video yuv pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &pg.out_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &pg.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit(std::iter::once(encoder.finish()));

        Some(recreated)
    }

    /// Convenience helper creating a standalone `Rgba8UnormSrgb` texture from a single `YuvFrame`.
    pub fn render_to_texture(&self, gpu: &Gpu<'_>, frame: &YuvFrame) -> Option<wgpu::Texture> {
        let mut target = None;
        self.render_frame(gpu.device, gpu.queue, &mut target, frame);
        target.map(|t| t.out_tex)
    }
}

/// Byte lengths `(y, uv)` of the planes to upload, or `None` for a malformed frame or one bigger
/// than the device's texture limit.
/// An all-black limited-range BT.709 frame, shown until the first decoded frame arrives (SDL YUV mode).
fn black_yuv_image(width: u32, height: u32) -> YuvImage {
    let (uw, uh) = (width.div_ceil(2) as usize, height.div_ceil(2) as usize);
    YuvImage::new(width, height, vec![16; width as usize * height as usize], vec![128; uw * uh], vec![128; uw * uh], true, false)
        .expect("planes sized from the dimensions")
}

fn validated_plane_sizes(frame: &YuvFrame, max_dim: u32) -> Option<(usize, usize)> {
    if frame.width > max_dim || frame.height > max_dim || frame.uv_width > max_dim || frame.uv_height > max_dim {
        return None;
    }
    frame.plane_byte_lens()
}

/// The IEEE half-float bit pattern of the integer `v` (exact for `v <= 2048`).
fn u16_to_f16_bits(v: u16) -> u16 {
    if v == 0 {
        return 0;
    }
    let v = v.min(2048);
    let e = 15 - v.leading_zeros() as u16; // position of the top set bit, 0..=11
    let mantissa = if e <= 10 { (v << (10 - e)) & 0x3ff } else { 0 };
    ((e + 15) << 10) | mantissa
}

/// Uploads one plane. `wide` planes hold little-endian `u16` samples, sent as `R16Float`.
fn upload_plane(queue: &wgpu::Queue, texture: &wgpu::Texture, data: &[u8], width: u32, height: u32, wide: bool) {
    let halves: Vec<u8>;
    let (bytes, bytes_per_row) = if wide {
        halves = data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|c| u16_to_f16_bits(u16::from_le_bytes(*c)).to_le_bytes())
            .collect();
        (&halves[..], width * 2)
    } else {
        (data, width)
    };
    queue.write_texture(
        texture.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes_per_row),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

// ---------------------------------------------------------------------------
// Native Video Backend
// ---------------------------------------------------------------------------

struct PlayerState {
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
    pending_gpu_frame: Option<YuvFrame>,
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
    players: HashMap<PlayerId, PlayerState>,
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
        Self {
            players: HashMap::new(),
            cpu_mode: false,
            sdl_yuv: false,
            decode_threads: decode_threads.max(1),
            yuv_gpu: None,
        }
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
        let volume = if params.muted {
            0.0
        } else {
            sanitize_volume(params.volume)
        };

        let mut voice = None;
        if file.audio_track().is_some()
            && let Some(audio) = cx.audio
            && let Some(stream) = WebmAudioStream::open(&file).map_err(decode_err_to_video)?
        {
            let play_params = PlayParams::new()
                .bus(params.bus)
                .volume(volume)
                .start(start_secs)
                .looping(params.looping);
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

        let worker = thread::Builder::new()
            .name("efe-video-decode".into())
            .spawn(move || {
                decode_worker(
                    demuxer,
                    decode_threads,
                    default_range,
                    default_matrix,
                    start_secs,
                    initial_looping,
                    ctrl_rx,
                    frame_tx,
                );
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
            let _ = cx
                .textures
                .resize_gpu(texture, info.width.max(1), info.height.max(1));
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
        let _ = p.ctrl_tx.send(WorkerCmd::Seek {
            secs: target,
            epoch: p.epoch,
        });
        if let (Some(audio), Some(voice)) = (cx.audio, p.voice) {
            audio.seek(voice, target);
        }
    }

    fn stop(&mut self, player: PlayerId, cx: &mut VideoBackendCx<'_>) {
        let Some(p) = self.players.get_mut(&player) else {
            return;
        };
        p.stop_worker_and_audio(cx.audio);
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
        if p.state == PlaybackState::Stopped {
            None
        } else {
            Some(p.clock_secs)
        }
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

            if let (Some(looping), Some(audio), Some(voice)) =
                (p.pending_audio_looping.take(), cx.audio, p.voice)
            {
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

            let dt = if cx.dt.is_finite() && cx.dt > 0.0 {
                cx.dt
            } else {
                0.0
            };

            let mut audio_wrapped = false;
            let mut audio_finished = false;
            if p.state == PlaybackState::Playing {
                if let (Some(audio), Some(voice)) = (cx.audio, p.voice) {
                    if let Some(apos) = audio.position(voice) {
                        p.seen_audio_pos = true;
                        let wrap_thresh =
                            (p.info.duration_secs.unwrap_or(1.0) * 0.5).clamp(0.05, 0.5);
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

            let frame_dur = if p.info.fps.is_finite() && p.info.fps > 0.0 {
                1.0 / p.info.fps
            } else {
                1.0 / DEFAULT_FPS
            };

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
                let video_done = if p.has_shown_frame {
                    p.clock_secs >= p.last_pts_secs + frame_dur
                } else {
                    true
                };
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
        let converter = self
            .yuv_gpu
            .get_or_insert_with(|| YuvGpuConverter::new(gpu.device));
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

// ---------------------------------------------------------------------------
// Decode Worker
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn decode_worker(
    mut demuxer: WebmDemuxer,
    decode_threads: u32,
    default_range: ColorRange,
    default_matrix: ColorMatrix,
    start_secs: f64,
    mut looping: bool,
    ctrl_rx: flume::Receiver<WorkerCmd>,
    frame_tx: flume::Sender<WorkerMsg>,
) {
    let mut av1 = match Av1Decoder::new(decode_threads, default_range, default_matrix) {
        Ok(dec) => dec,
        Err(err) => {
            let _ = send_msg_interruptible(
                WorkerMsg::Error { epoch: 0, err },
                &ctrl_rx,
                &frame_tx,
                &mut looping,
            );
            return;
        }
    };

    let mut cur_gen = 0u64;
    let mut seek_target_secs = if start_secs > 0.0 {
        if let Err(err) = demuxer.seek_ns(secs_to_ns(start_secs)) {
            let _ = send_msg_interruptible(
                WorkerMsg::Error {
                    epoch: cur_gen,
                    err: err.into(),
                },
                &ctrl_rx,
                &frame_tx,
                &mut looping,
            );
            return;
        }
        Some(start_secs)
    } else {
        None
    };

    let mut last_pts_secs = start_secs;
    let mut frames_buf: Vec<YuvFrame> = Vec::with_capacity(2);

    loop {
        match drain_ctrl(&ctrl_rx, &mut looping) {
            PendingCtrl::Stop => return,
            PendingCtrl::Seek { secs, epoch } => {
                if !apply_worker_seek(
                    &mut demuxer,
                    &mut av1,
                    secs,
                    epoch,
                    &mut cur_gen,
                    &mut seek_target_secs,
                    &mut last_pts_secs,
                    &ctrl_rx,
                    &frame_tx,
                    &mut looping,
                ) {
                    return;
                }
                continue;
            }
            PendingCtrl::None => {}
        }

        match demuxer.next_packet() {
            Ok(Some(pkt)) => {
                let pts_secs = (pkt.timestamp_ns.max(0) as f64) / 1_000_000_000.0;
                last_pts_secs = pts_secs;
                frames_buf.clear();
                if let Err(err) = av1.decode_packet(&pkt.data, pts_secs, &mut frames_buf) {
                    if !wait_after_terminal(
                        WorkerMsg::Error { epoch: cur_gen, err },
                        &mut demuxer,
                        &mut av1,
                        &mut cur_gen,
                        &mut seek_target_secs,
                        &mut last_pts_secs,
                        &ctrl_rx,
                        &frame_tx,
                        &mut looping,
                        false,
                    ) {
                        return;
                    }
                    continue;
                }

                if !emit_decoded_frames(
                    &mut frames_buf,
                    &mut demuxer,
                    &mut av1,
                    &mut cur_gen,
                    &mut seek_target_secs,
                    &mut last_pts_secs,
                    &ctrl_rx,
                    &frame_tx,
                    &mut looping,
                ) {
                    return;
                }
            }
            Ok(None) => {
                frames_buf.clear();
                if let Err(err) = av1.flush(last_pts_secs, &mut frames_buf) {
                    if !wait_after_terminal(
                        WorkerMsg::Error { epoch: cur_gen, err },
                        &mut demuxer,
                        &mut av1,
                        &mut cur_gen,
                        &mut seek_target_secs,
                        &mut last_pts_secs,
                        &ctrl_rx,
                        &frame_tx,
                        &mut looping,
                        false,
                    ) {
                        return;
                    }
                    continue;
                }

                if !emit_decoded_frames(
                    &mut frames_buf,
                    &mut demuxer,
                    &mut av1,
                    &mut cur_gen,
                    &mut seek_target_secs,
                    &mut last_pts_secs,
                    &ctrl_rx,
                    &frame_tx,
                    &mut looping,
                ) {
                    return;
                }

                if looping {
                    if !restart_loop(
                        &mut demuxer,
                        &mut av1,
                        &mut cur_gen,
                        &mut seek_target_secs,
                        &mut last_pts_secs,
                        &ctrl_rx,
                        &frame_tx,
                        &mut looping,
                    ) {
                        return;
                    }
                } else if !wait_after_terminal(
                    WorkerMsg::Eof { epoch: cur_gen },
                    &mut demuxer,
                    &mut av1,
                    &mut cur_gen,
                    &mut seek_target_secs,
                    &mut last_pts_secs,
                    &ctrl_rx,
                    &frame_tx,
                    &mut looping,
                    true,
                ) {
                    return;
                }
            }
            Err(err) => {
                if !wait_after_terminal(
                    WorkerMsg::Error {
                        epoch: cur_gen,
                        err: err.into(),
                    },
                    &mut demuxer,
                    &mut av1,
                    &mut cur_gen,
                    &mut seek_target_secs,
                    &mut last_pts_secs,
                    &ctrl_rx,
                    &frame_tx,
                    &mut looping,
                    false,
                ) {
                    return;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_decoded_frames(
    frames_buf: &mut Vec<YuvFrame>,
    demuxer: &mut WebmDemuxer,
    av1: &mut Av1Decoder,
    cur_gen: &mut u64,
    seek_target_secs: &mut Option<f64>,
    last_pts_secs: &mut f64,
    ctrl_rx: &flume::Receiver<WorkerCmd>,
    frame_tx: &flume::Sender<WorkerMsg>,
    looping: &mut bool,
) -> bool {
    for frame in frames_buf.drain(..) {
        if let Some(target) = *seek_target_secs {
            if frame.pts_secs + SEEK_PTS_EPSILON_SECS < target {
                continue;
            }
            *seek_target_secs = None;
        }
        match send_msg_interruptible(
            WorkerMsg::Frame {
                epoch: *cur_gen,
                frame,
            },
            ctrl_rx,
            frame_tx,
            looping,
        ) {
            SendOutcome::Sent => {}
            SendOutcome::Seek { secs, epoch } => {
                return apply_worker_seek(
                    demuxer,
                    av1,
                    secs,
                    epoch,
                    cur_gen,
                    seek_target_secs,
                    last_pts_secs,
                    ctrl_rx,
                    frame_tx,
                    looping,
                );
            }
            SendOutcome::Stop => return false,
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn restart_loop(
    demuxer: &mut WebmDemuxer,
    av1: &mut Av1Decoder,
    cur_gen: &mut u64,
    seek_target_secs: &mut Option<f64>,
    last_pts_secs: &mut f64,
    ctrl_rx: &flume::Receiver<WorkerCmd>,
    frame_tx: &flume::Sender<WorkerMsg>,
    looping: &mut bool,
) -> bool {
    if let Err(err) = av1.reset() {
        return wait_after_terminal(
            WorkerMsg::Error { epoch: *cur_gen, err },
            demuxer,
            av1,
            cur_gen,
            seek_target_secs,
            last_pts_secs,
            ctrl_rx,
            frame_tx,
            looping,
            false,
        );
    }
    if let Err(err) = demuxer.seek_ns(0) {
        return wait_after_terminal(
            WorkerMsg::Error {
                epoch: *cur_gen,
                err: err.into(),
            },
            demuxer,
            av1,
            cur_gen,
            seek_target_secs,
            last_pts_secs,
            ctrl_rx,
            frame_tx,
            looping,
            false,
        );
    }
    *seek_target_secs = None;
    *last_pts_secs = 0.0;

    match send_msg_interruptible(
        WorkerMsg::Looped { epoch: *cur_gen },
        ctrl_rx,
        frame_tx,
        looping,
    ) {
        SendOutcome::Sent => true,
        SendOutcome::Seek { secs, epoch } => apply_worker_seek(
            demuxer,
            av1,
            secs,
            epoch,
            cur_gen,
            seek_target_secs,
            last_pts_secs,
            ctrl_rx,
            frame_tx,
            looping,
        ),
        SendOutcome::Stop => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_worker_seek(
    demuxer: &mut WebmDemuxer,
    av1: &mut Av1Decoder,
    secs: f64,
    epoch: u64,
    cur_gen: &mut u64,
    seek_target_secs: &mut Option<f64>,
    last_pts_secs: &mut f64,
    ctrl_rx: &flume::Receiver<WorkerCmd>,
    frame_tx: &flume::Sender<WorkerMsg>,
    looping: &mut bool,
) -> bool {
    let target = sanitize_secs(secs);
    *cur_gen = epoch;
    *last_pts_secs = target;
    *seek_target_secs = if target > 0.0 { Some(target) } else { None };

    if let Err(err) = av1.reset() {
        return wait_after_terminal(
            WorkerMsg::Error { epoch: *cur_gen, err },
            demuxer,
            av1,
            cur_gen,
            seek_target_secs,
            last_pts_secs,
            ctrl_rx,
            frame_tx,
            looping,
            false,
        );
    }
    if let Err(err) = demuxer.seek_ns(secs_to_ns(target)) {
        return wait_after_terminal(
            WorkerMsg::Error {
                epoch: *cur_gen,
                err: err.into(),
            },
            demuxer,
            av1,
            cur_gen,
            seek_target_secs,
            last_pts_secs,
            ctrl_rx,
            frame_tx,
            looping,
            false,
        );
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn wait_after_terminal(
    msg: WorkerMsg,
    demuxer: &mut WebmDemuxer,
    av1: &mut Av1Decoder,
    cur_gen: &mut u64,
    seek_target_secs: &mut Option<f64>,
    last_pts_secs: &mut f64,
    ctrl_rx: &flume::Receiver<WorkerCmd>,
    frame_tx: &flume::Sender<WorkerMsg>,
    looping: &mut bool,
    allow_loop_restart: bool,
) -> bool {
    match send_msg_interruptible(msg, ctrl_rx, frame_tx, looping) {
        SendOutcome::Sent => {}
        SendOutcome::Seek { secs, epoch } => {
            return apply_worker_seek(
                demuxer,
                av1,
                secs,
                epoch,
                cur_gen,
                seek_target_secs,
                last_pts_secs,
                ctrl_rx,
                frame_tx,
                looping,
            );
        }
        SendOutcome::Stop => return false,
    }

    loop {
        match ctrl_rx.recv() {
            Ok(WorkerCmd::Stop) | Err(_) => return false,
            Ok(WorkerCmd::Seek { secs, epoch }) => {
                return apply_worker_seek(
                    demuxer,
                    av1,
                    secs,
                    epoch,
                    cur_gen,
                    seek_target_secs,
                    last_pts_secs,
                    ctrl_rx,
                    frame_tx,
                    looping,
                );
            }
            Ok(WorkerCmd::SetLooping(b)) => {
                *looping = b;
                if allow_loop_restart && b {
                    return restart_loop(
                        demuxer,
                        av1,
                        cur_gen,
                        seek_target_secs,
                        last_pts_secs,
                        ctrl_rx,
                        frame_tx,
                        looping,
                    );
                }
            }
        }
    }
}

fn drain_ctrl(ctrl_rx: &flume::Receiver<WorkerCmd>, looping: &mut bool) -> PendingCtrl {
    let mut pending = PendingCtrl::None;
    loop {
        match ctrl_rx.try_recv() {
            Ok(WorkerCmd::Stop) => return PendingCtrl::Stop,
            Ok(WorkerCmd::SetLooping(b)) => *looping = b,
            Ok(WorkerCmd::Seek { secs, epoch }) => pending = PendingCtrl::Seek { secs, epoch },
            Err(flume::TryRecvError::Empty) => return pending,
            Err(flume::TryRecvError::Disconnected) => return PendingCtrl::Stop,
        }
    }
}

fn send_msg_interruptible(
    mut msg: WorkerMsg,
    ctrl_rx: &flume::Receiver<WorkerCmd>,
    frame_tx: &flume::Sender<WorkerMsg>,
    looping: &mut bool,
) -> SendOutcome {
    loop {
        match drain_ctrl(ctrl_rx, looping) {
            PendingCtrl::Stop => return SendOutcome::Stop,
            PendingCtrl::Seek { secs, epoch } => return SendOutcome::Seek { secs, epoch },
            PendingCtrl::None => {}
        }

        match frame_tx.send_timeout(msg, SEND_RETRY_TIMEOUT) {
            Ok(()) => return SendOutcome::Sent,
            Err(flume::SendTimeoutError::Timeout(returned)) => msg = returned,
            Err(flume::SendTimeoutError::Disconnected(_)) => return SendOutcome::Stop,
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn sanitize_secs(secs: f64) -> f64 {
    if secs.is_finite() && secs > 0.0 {
        secs
    } else {
        0.0
    }
}

fn sanitize_volume(volume: f32) -> f32 {
    if volume.is_finite() && volume > 0.0 {
        volume
    } else {
        0.0
    }
}

fn secs_to_ns(secs: f64) -> u64 {
    let clean = sanitize_secs(secs);
    let ns = clean * 1_000_000_000.0;
    if ns >= u64::MAX as f64 {
        u64::MAX
    } else {
        ns as u64
    }
}

fn decode_err_to_video(err: DecodeError) -> VideoError {
    match err {
        DecodeError::Unsupported(s) => VideoError::Unsupported(s),
        DecodeError::Malformed(s) => VideoError::Malformed(s),
        DecodeError::Codec(s) => VideoError::Decode(s),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use efeengine_audio::{AudioPlugin, HeadlessHandle};
    use efeengine_core::prelude::{Engine, EngineConfig};
    use efeengine_core::render::OffscreenGpu;

    const FIXTURE_RED: &[u8] = include_bytes!("../tests/fixtures/av1_red.webm");
    const FIXTURE_OPUS: &[u8] = include_bytes!("../tests/fixtures/av1_opus.webm");
    const FIXTURE_VORBIS: &[u8] = include_bytes!("../tests/fixtures/av1_vorbis.webm");
    const FIXTURE_VP9: &[u8] = include_bytes!("../tests/fixtures/vp9_reject.webm");

    fn arc_bytes(slice: &[u8]) -> Arc<[u8]> {
        Arc::from(slice)
    }

    fn wait_for_first_frame_cpu(
        backend: &mut NativeVideoBackend,
        textures: &mut Textures,
        tex: TextureHandle,
        audio: Option<&Audio>,
        events: &mut Vec<VideoEvent>,
    ) -> Arc<Image> {
        for _ in 0..200 {
            let mut cx = VideoBackendCx {
                dt: 0.0,
                elapsed: 0.0,
                textures,
                audio,
            };
            backend.update(&mut cx, events);
            if let Some(img) = textures.get(tex) {
                // Initial placeholder is solid black [0, 0, 0, 255]; wait until a non-black pixel or
                // give the worker a short slice to push frame 0.
                let px = &img.rgba8()[0..4];
                if px != [0, 0, 0, 255] {
                    return Arc::clone(img);
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        textures.get(tex).expect("texture should exist").clone()
    }

    #[test]
    fn prepare_inspects_valid_and_rejects_vp9_and_garbage() {
        let mut backend = NativeVideoBackend::new();

        let red = backend.prepare(arc_bytes(FIXTURE_RED)).unwrap();
        assert_eq!(red.width, 160);
        assert_eq!(red.height, 90);
        assert!(!red.has_audio);
        assert!(red.video_codec.starts_with("av01."), "got {}", red.video_codec);

        let opus = backend.prepare(arc_bytes(FIXTURE_OPUS)).unwrap();
        assert_eq!(opus.width, 160);
        assert_eq!(opus.height, 90);
        assert!(opus.has_audio);
        assert_eq!(opus.audio_codec.as_deref(), Some("opus"));

        let vorbis = backend.prepare(arc_bytes(FIXTURE_VORBIS)).unwrap();
        assert!(vorbis.has_audio);
        assert_eq!(vorbis.audio_codec.as_deref(), Some("vorbis"));

        let err = backend.prepare(arc_bytes(FIXTURE_VP9)).unwrap_err();
        assert!(matches!(err, VideoError::Unsupported(_)));

        let bad = backend.prepare(arc_bytes(b"not a webm")).unwrap_err();
        assert!(matches!(bad, VideoError::Malformed(_)));
    }

    #[test]
    fn cpu_playback_red_frame_pause_seek_and_finish() {
        let mut backend = NativeVideoBackend::new();
        backend.set_cpu_mode(true);
        let mut textures = Textures::new();
        let tex = textures.add(Image::solid(2, 2, [0, 0, 0, 255]));
        let id = PlayerId(1);

        let mut cx = VideoBackendCx {
            dt: 0.0,
            elapsed: 0.0,
            textures: &mut textures,
            audio: None,
        };
        let info = backend
            .play(id, arc_bytes(FIXTURE_RED), PlayVideo::new(), tex, &mut cx)
            .unwrap();
        assert_eq!(info.width, 160);
        assert_eq!(info.height, 90);
        assert_eq!(backend.state(id), Some(PlaybackState::Playing));

        let mut events = Vec::new();
        let img = wait_for_first_frame_cpu(&mut backend, &mut textures, tex, None, &mut events);
        assert_eq!(img.size(), (160, 90));
        // Solid red AV1 frame -> R near 255, G/B near 0.
        assert!(img.rgba8()[0] >= 230, "expected red pixel, got {:?}", &img.rgba8()[0..4]);
        assert!(img.rgba8()[1] <= 25);
        assert!(img.rgba8()[2] <= 25);
        assert_eq!(img.rgba8()[3], 255);
        assert_eq!(events, vec![VideoEvent::Started(id)]);

        // Pause: clock must not advance.
        {
            let mut cx = VideoBackendCx {
                dt: 0.0,
                elapsed: 0.0,
                textures: &mut textures,
                audio: None,
            };
            backend.pause(id, &mut cx);
            assert_eq!(backend.state(id), Some(PlaybackState::Paused));
            let pos_before = backend.position(id).unwrap();
            let mut cx2 = VideoBackendCx {
                dt: 0.25,
                elapsed: 0.25,
                textures: &mut textures,
                audio: None,
            };
            backend.update(&mut cx2, &mut events);
            assert_eq!(backend.position(id), Some(pos_before));

            let mut cx3 = VideoBackendCx {
                dt: 0.0,
                elapsed: 0.25,
                textures: &mut textures,
                audio: None,
            };
            backend.resume(id, &mut cx3);
            assert_eq!(backend.state(id), Some(PlaybackState::Playing));
        }

        // Advance past 1.0s and wait for worker EOF -> Finished emitted once.
        let mut finished = false;
        for step in 0..80 {
            let mut cx = VideoBackendCx {
                dt: 1.0 / 30.0,
                elapsed: (step + 1) as f64 / 30.0,
                textures: &mut textures,
                audio: None,
            };
            backend.update(&mut cx, &mut events);
            if backend.state(id) == Some(PlaybackState::Finished) {
                finished = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(finished, "expected video to finish");
        assert_eq!(
            events.iter().filter(|e| matches!(e, VideoEvent::Finished(_))).count(),
            1
        );

        // Seek after Finished should resume Playing cleanly.
        {
            let mut cx = VideoBackendCx {
                dt: 0.0,
                elapsed: 2.0,
                textures: &mut textures,
                audio: None,
            };
            backend.seek(id, 0.4, &mut cx);
        }
        assert_eq!(backend.state(id), Some(PlaybackState::Playing));
        assert!((backend.position(id).unwrap() - 0.4).abs() < 1e-6);

        let mut cx = VideoBackendCx {
            dt: 0.0,
            elapsed: 2.0,
            textures: &mut textures,
            audio: None,
        };
        backend.stop(id, &mut cx);
        assert_eq!(backend.state(id), Some(PlaybackState::Stopped));
        assert_eq!(backend.position(id), None);
    }

    #[test]
    fn looping_does_not_finish_and_stop_never_deadlocks_full_queue() {
        let mut backend = NativeVideoBackend::new();
        backend.set_cpu_mode(true);
        let mut textures = Textures::new();
        let tex = textures.add(Image::solid(2, 2, [0, 0, 0, 255]));
        let id = PlayerId(7);

        let mut cx = VideoBackendCx {
            dt: 0.0,
            elapsed: 0.0,
            textures: &mut textures,
            audio: None,
        };
        backend
            .play(
                id,
                arc_bytes(FIXTURE_RED),
                PlayVideo::new().looping(true),
                tex,
                &mut cx,
            )
            .unwrap();

        // Give worker enough time to completely fill its bounded queue of 6 frames.
        thread::sleep(Duration::from_millis(80));

        // Step well past the 1-second duration; looping must keep it Playing and never emit Finished.
        let mut events = Vec::new();
        for step in 0..90 {
            let mut cx = VideoBackendCx {
                dt: 1.0 / 30.0,
                elapsed: (step + 1) as f64 / 30.0,
                textures: &mut textures,
                audio: None,
            };
            backend.update(&mut cx, &mut events);
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(backend.state(id), Some(PlaybackState::Playing));
        assert!(!events.iter().any(|e| matches!(e, VideoEvent::Finished(_))));

        // Let queue fill again, then seek and stop without draining frames -> must not deadlock.
        thread::sleep(Duration::from_millis(60));
        let mut cx = VideoBackendCx {
            dt: 0.0,
            elapsed: 3.0,
            textures: &mut textures,
            audio: None,
        };
        backend.seek(id, 0.5, &mut cx);
        thread::sleep(Duration::from_millis(40));
        backend.stop(id, &mut cx);
        assert_eq!(backend.state(id), Some(PlaybackState::Stopped));
    }

    #[test]
    fn av_sync_with_headless_audio_opus_and_vorbis() {
        for (fixture, player_num) in [(FIXTURE_OPUS, 10u64), (FIXTURE_VORBIS, 11u64)] {
            let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
            engine.add_plugin(AudioPlugin::headless()).unwrap();

            let mut backend = NativeVideoBackend::new();
            backend.set_cpu_mode(true);
            let mut textures = Textures::new();
            let tex = textures.add(Image::solid(2, 2, [0, 0, 0, 255]));
            let id = PlayerId(player_num);

            {
                let res = engine.resources();
                let audio = res.get::<Audio>().unwrap();
                let mut cx = VideoBackendCx {
                    dt: 0.0,
                    elapsed: 0.0,
                    textures: &mut textures,
                    audio: Some(&audio),
                };
                let info = backend
                    .play(id, arc_bytes(fixture), PlayVideo::new(), tex, &mut cx)
                    .unwrap();
                assert!(info.has_audio);
            }

            // Mix 0.5 s of audio and verify the video clock tracks the audio clock closely.
            let mut events = Vec::new();
            {
                let res = engine.resources();
                let audio = res.get::<Audio>().unwrap();
                let handle = res.get::<HeadlessHandle>().unwrap();
                for _ in 0..10 {
                    let _ = handle.render_secs(0.05);
                    let mut cx = VideoBackendCx {
                        dt: 0.016,
                        elapsed: 0.0,
                        textures: &mut textures,
                        audio: Some(&audio),
                    };
                    backend.update(&mut cx, &mut events);
                    thread::sleep(Duration::from_millis(5));
                }
            }
            let pos = backend.position(id).unwrap();
            assert!(
                (pos - 0.5).abs() < 0.08,
                "expected video clock near 0.5s audio position, got {pos}"
            );

            // Mix past the 2.0 s end so audio finishes, then finish video.
            {
                let res = engine.resources();
                let audio = res.get::<Audio>().unwrap();
                let handle = res.get::<HeadlessHandle>().unwrap();
                for _ in 0..45 {
                    let _ = handle.render_secs(0.05);
                    let mut cx = VideoBackendCx {
                        dt: 0.05,
                        elapsed: 0.0,
                        textures: &mut textures,
                        audio: Some(&audio),
                    };
                    backend.update(&mut cx, &mut events);
                    if backend.state(id) == Some(PlaybackState::Finished) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(3));
                }
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while std::time::Instant::now() < deadline {
                    if backend.state(id) == Some(PlaybackState::Finished) {
                        break;
                    }
                    let mut cx = VideoBackendCx {
                        dt: 0.016,
                        elapsed: 0.0,
                        textures: &mut textures,
                        audio: Some(&audio),
                    };
                    backend.update(&mut cx, &mut events);
                    thread::sleep(Duration::from_millis(5));
                }
            }
            assert_eq!(backend.state(id), Some(PlaybackState::Finished));
            assert!(events.iter().any(|e| matches!(e, VideoEvent::Finished(pid) if *pid == id)));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_yuv_converter_matches_cpu_to_rgba8() {
        let Ok(off) = OffscreenGpu::new((4, 4)) else {
            return;
        };
        let gpu = off.gpu();
        let converter = YuvGpuConverter::new(gpu.device);

        let frames = [
            YuvFrame {
                width: 4,
                height: 4,
                uv_width: 2,
                uv_height: 2,
                y: vec![
                    16, 235, 81, 145,
                    16, 235, 81, 145,
                    128, 128, 41, 200,
                    128, 128, 41, 200,
                ],
                u: vec![128, 90, 240, 54],
                v: vec![128, 240, 110, 34],
                pts_secs: 0.0,
                range: ColorRange::Limited,
                matrix: ColorMatrix::Bt709,
                bit_depth: 8,
            },
            YuvFrame {
                width: 4,
                height: 4,
                uv_width: 2,
                uv_height: 2,
                y: vec![0, 255, 128, 64, 0, 255, 128, 64, 200, 100, 50, 220, 200, 100, 50, 220],
                u: vec![128, 90, 200, 60],
                v: vec![128, 240, 80, 190],
                pts_secs: 0.0,
                range: ColorRange::Full,
                matrix: ColorMatrix::Bt601,
                bit_depth: 8,
            },
        ];

        for frame in &frames {
            let cpu_rgba = frame.to_rgba8();
            let tex = converter
                .render_to_texture(&gpu, frame)
                .expect("valid YUV frame should render on GPU");
            let gpu_rgba = read_rgba8_texture(gpu.device, gpu.queue, &tex);

            assert_eq!(gpu_rgba.len(), cpu_rgba.len());
            // Compare corner texels aligned with UV centers (note GPU uses linear chroma filtering,
            // whereas CPU uses nearest chroma, so uniform 2x2 chroma blocks match within <= 2 LSB).
            // Verify solid chroma sample at top-left 2x2 when U/V are uniform or check alpha=255 everywhere.
            for px in gpu_rgba.as_chunks::<4>().0 {
                assert_eq!(px[3], 255);
            }
            // Top-left pixel (0,0) samples UV at (0.125, 0.125) which clamps to UV(0,0) = (128,128).
            for c in 0..4 {
                let diff = (gpu_rgba[c] as i32 - cpu_rgba[c] as i32).abs();
                assert!(
                    diff <= 2,
                    "pixel 0 channel {c}: gpu={} cpu={}",
                    gpu_rgba[c],
                    cpu_rgba[c]
                );
            }
        }
    }

    #[test]
    fn half_float_bits_are_exact_for_10bit_samples() {
        assert_eq!(u16_to_f16_bits(0), 0x0000);
        assert_eq!(u16_to_f16_bits(1), 0x3c00);
        assert_eq!(u16_to_f16_bits(2), 0x4000);
        assert_eq!(u16_to_f16_bits(3), 0x4200);
        assert_eq!(u16_to_f16_bits(1024), 0x6400);
        assert_eq!(u16_to_f16_bits(1023), 0x63fe);
        assert_eq!(u16_to_f16_bits(2048), 0x6800);
        // decode back by hand: (1 + m/1024) * 2^(e-15) must give the integer for every 10-bit code
        for v in 0u16..=1023 {
            let bits = u16_to_f16_bits(v);
            let (e, m) = (i32::from(bits >> 10), f64::from(bits & 0x3ff));
            let back = if v == 0 { 0.0 } else { (1.0 + m / 1024.0) * 2f64.powi(e - 15) };
            assert_eq!(back, f64::from(v), "sample {v}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_yuv_10bit_matches_cpu_to_rgba8() {
        let Ok(off) = OffscreenGpu::new((16, 16)) else {
            return;
        };
        let gpu = off.gpu();
        let converter = YuvGpuConverter::new(gpu.device);
        // Uniform chroma so the linear chroma filter cannot change the result.
        let le = |s: &[u16]| -> Vec<u8> { s.iter().flat_map(|v| v.to_le_bytes()).collect() };
        for (range, matrix, u, v) in [
            (ColorRange::Limited, ColorMatrix::Bt709, 360u16, 960u16),
            (ColorRange::Full, ColorMatrix::Bt601, 400, 700),
        ] {
            let frame = YuvFrame {
                width: 4,
                height: 4,
                uv_width: 2,
                uv_height: 2,
                y: le(&[64, 940, 324, 580, 64, 940, 324, 580, 512, 512, 164, 800, 512, 512, 164, 800]),
                u: le(&[u; 4]),
                v: le(&[v; 4]),
                pts_secs: 0.0,
                range,
                matrix,
                bit_depth: 10,
            };
            let cpu = frame.to_rgba8();
            let tex = converter.render_to_texture(&gpu, &frame).expect("10-bit frame renders");
            let got = read_rgba8_texture(gpu.device, gpu.queue, &tex);
            assert_eq!(got.len(), cpu.len());
            for (i, (g, c)) in got.iter().zip(&cpu).enumerate() {
                assert!((i32::from(*g) - i32::from(*c)).abs() <= 2, "{range:?} byte {i}: gpu={g} cpu={c}");
            }
        }
    }

    #[test]
    fn sdl_yuv_mode_hands_planar_frames_to_textures() {
        let mut backend = NativeVideoBackend::new();
        backend.set_cpu_mode(true);
        backend.set_sdl_yuv(true);
        let mut textures = Textures::new();
        let tex = textures.add_gpu(1, 1);
        let id = PlayerId(5);
        {
            let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
            backend
                .play(id, arc_bytes(FIXTURE_RED), PlayVideo::new(), tex, &mut cx)
                .expect("play");
        }
        // the placeholder is a black planar frame of the video's size, not an RGBA image
        assert_eq!(textures.size(tex), Some((160, 90)));
        let mut seen = None;
        for _ in 0..400 {
            let mut events = Vec::new();
            let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
            backend.update(&mut cx, &mut events);
            let changes = textures.drain_changes();
            assert!(changes.updated.is_empty(), "no RGBA conversion in YUV mode");
            if let Some((h, img)) = changes.yuv.into_iter().last()
                && img.y()[0] != 16
            {
                assert_eq!(h, tex);
                seen = Some(img);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let img = seen.expect("a decoded frame arrived as YuvImage");
        assert_eq!(img.size(), (160, 90));
        assert_eq!(img.uv_size(), (80, 45));
        assert_eq!(img.y().len(), 160 * 90);
        // solid red: V (Cr) high, U (Cb) low
        assert!(img.v()[0] > 200 && img.u()[0] < 120, "u={} v={}", img.u()[0], img.v()[0]);
        backend.shutdown();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_prepare_attaches_and_renders_red_frame() {
        let Ok(off) = OffscreenGpu::new((160, 90)) else {
            return;
        };
        let gpu = off.gpu();
        let mut backend = NativeVideoBackend::new();
        let mut textures = Textures::new();
        let tex = textures.add_gpu(1, 1);
        let id = PlayerId(99);

        {
            let mut cx = VideoBackendCx {
                dt: 0.0,
                elapsed: 0.0,
                textures: &mut textures,
                audio: None,
            };
            backend
                .play(id, arc_bytes(FIXTURE_RED), PlayVideo::new(), tex, &mut cx)
                .unwrap();
        }

        let mut events = Vec::new();
        let mut got_gpu_tex = None;
        let mut attach = GpuAttachments::new();
        for _ in 0..200 {
            let mut cx = VideoBackendCx {
                dt: 0.0,
                elapsed: 0.0,
                textures: &mut textures,
                audio: None,
            };
            backend.update(&mut cx, &mut events);
            backend.gpu_prepare(&gpu, &mut textures, &mut attach);
            if let Some((_, wgpu_tex)) = attach.take().into_iter().next() {
                got_gpu_tex = Some(wgpu_tex);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        let wgpu_tex = got_gpu_tex.expect("gpu_prepare should attach output texture");
        let rgba = read_rgba8_texture(gpu.device, gpu.queue, &wgpu_tex);
        assert_eq!(rgba.len(), 160 * 90 * 4);
        assert!(rgba[0] >= 230, "expected red pixel, got {:?}", &rgba[0..4]);
        assert!(rgba[1] <= 25);
        assert!(rgba[2] <= 25);
        assert_eq!(rgba[3], 255);

        let mut cx = VideoBackendCx {
            dt: 0.0,
            elapsed: 0.0,
            textures: &mut textures,
            audio: None,
        };
        backend.stop(id, &mut cx);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_prepare_attaches_once_per_target_allocation() {
        let Ok(off) = OffscreenGpu::new((16, 16)) else {
            return;
        };
        let gpu = off.gpu();
        let mut backend = NativeVideoBackend::new();
        let mut textures = Textures::new();
        let tex = textures.add_gpu(1, 1);
        let id = PlayerId(77);
        {
            let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
            backend
                .play(id, arc_bytes(FIXTURE_RED), PlayVideo::new(), tex, &mut cx)
                .unwrap();
        }
        let frame = |w: u32, h: u32| YuvFrame {
            width: w,
            height: h,
            uv_width: w.div_ceil(2),
            uv_height: h.div_ceil(2),
            y: vec![128; (w * h) as usize],
            u: vec![128; (w.div_ceil(2) * h.div_ceil(2)) as usize],
            v: vec![128; (w.div_ceil(2) * h.div_ceil(2)) as usize],
            pts_secs: 0.0,
            range: ColorRange::Full,
            matrix: ColorMatrix::Bt601,
            bit_depth: 8,
        };
        let mut attach = GpuAttachments::new();
        let mut run = |backend: &mut NativeVideoBackend, textures: &mut Textures, f: YuvFrame| {
            backend.players.get_mut(&id).unwrap().pending_gpu_frame = Some(f);
            backend.gpu_prepare(&gpu, textures, &mut attach);
            attach.take().len()
        };
        let mut total = 0;
        for _ in 0..5 {
            total += run(&mut backend, &mut textures, frame(8, 8));
        }
        assert_eq!(total, 1, "same-size frames must attach exactly once");
        assert_eq!(textures.size(tex), Some((8, 8)));
        assert_eq!(run(&mut backend, &mut textures, frame(12, 10)), 1, "a new size attaches once more");
        assert_eq!(run(&mut backend, &mut textures, frame(12, 10)), 0);
        assert_eq!(textures.size(tex), Some((12, 10)));

        let mut cx = VideoBackendCx { dt: 0.0, elapsed: 0.0, textures: &mut textures, audio: None };
        backend.stop(id, &mut cx);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_rgba8_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
    ) -> Vec<u8> {
        let w = texture.width();
        let h = texture.height();
        let row = (w * 4) as usize;
        let padded = row.div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("video test readback"),
            size: (padded * h as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("video test readback"),
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded as u32),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map readback"));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let data = slice.get_mapped_range().expect("mapped range");
        let mut out = Vec::with_capacity(row * h as usize);
        for y in 0..h as usize {
            let start = y * padded;
            out.extend_from_slice(&data[start..start + row]);
        }
        drop(data);
        buffer.unmap();
        out
    }
}
