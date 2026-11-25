//! Browser video backend backed by a detached `HTMLVideoElement` and WebGPU/WebGL2
//! `copy_external_image_to_texture` (step V.7).
//!
//! Pure-Rust codec MIME helpers are compiled on all targets so they are unit-tested on native.

use crate::backend::VideoInfo;

/// Builds the `video/webm; codecs="..."` MIME type string passed to `HTMLMediaElement.canPlayType`.
pub fn webm_mime_type(info: &VideoInfo) -> String {
    let video = info.video_codec.trim();
    match info
        .audio_codec
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(audio) => format!("video/webm; codecs=\"{video}, {audio}\""),
        None => format!("video/webm; codecs=\"{video}\""),
    }
}

/// Returns `true` when `HTMLMediaElement.canPlayType` indicates the browser can play the stream.
pub fn is_can_play_supported(reply: &str) -> bool {
    matches!(reply, "probably" | "maybe")
}

#[cfg(all(feature = "web", target_arch = "wasm32"))]
pub use web_impl::WebVideoBackend;

#[cfg(all(feature = "web", target_arch = "wasm32"))]
mod web_impl {
    use std::collections::HashMap;
    use std::sync::Arc;

    use efeengine_core::{
        prelude::TextureHandle,
        render::{Gpu, GpuAttachments, Textures},
    };
    use wasm_bindgen::{JsCast, JsValue};

    use super::{is_can_play_supported, webm_mime_type};
    use crate::backend::{
        PlayVideo, PlaybackState, PlayerId, VideoBackend, VideoBackendCx, VideoError, VideoEvent,
        VideoInfo,
    };
    use crate::webm::WebmFile;

    struct WebAudioHook {
        source: web_sys::MediaElementAudioSourceNode,
        gain: web_sys::GainNode,
    }

    struct WebPlayer {
        texture: TextureHandle,
        video: web_sys::HtmlVideoElement,
        object_url: String,
        looping: bool,
        muted: bool,
        volume: f32,
        state: PlaybackState,
        started_emitted: bool,
        finished_emitted: bool,
        error_emitted: bool,
        last_video_time: f64,
        last_uploaded_time: Option<f64>,
        uploads: u64,
        gpu_tex: Option<(u32, u32, wgpu::Texture)>,
        audio_hook: Option<WebAudioHook>,
        cleaned_up: bool,
    }

    impl WebPlayer {
        fn cleanup(&mut self) {
            if self.cleaned_up {
                return;
            }
            self.cleaned_up = true;
            let _ = self.video.pause();
            if let Some(hook) = self.audio_hook.take() {
                let _ = hook.source.disconnect();
                let _ = hook.gain.disconnect();
            }
            self.video.set_src("");
            let _ = self.video.remove_attribute("src");
            if !self.object_url.is_empty() {
                let _ = web_sys::Url::revoke_object_url(&self.object_url);
                self.object_url.clear();
            }
        }
    }

    impl Drop for WebPlayer {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    /// Browser video backend using detached `<video>` elements and `copy_external_image_to_texture`.
    pub struct WebVideoBackend {
        players: HashMap<PlayerId, WebPlayer>,
        audio_ctx: Option<web_sys::AudioContext>,
    }

    impl WebVideoBackend {
        pub fn new() -> Self {
            Self {
                players: HashMap::new(),
                audio_ctx: None,
            }
        }

        fn create_video_element() -> Result<web_sys::HtmlVideoElement, VideoError> {
            let window = web_sys::window()
                .ok_or_else(|| VideoError::Backend("no browser window".to_string()))?;
            let document = window
                .document()
                .ok_or_else(|| VideoError::Backend("no browser document".to_string()))?;
            let element = document.create_element("video").map_err(js_backend_err)?;
            element
                .dyn_into::<web_sys::HtmlVideoElement>()
                .map_err(|_| VideoError::Backend("created element is not HTMLVideoElement".into()))
        }

        fn hook_audio(
            &mut self,
            video: &web_sys::HtmlVideoElement,
            gain_value: f32,
        ) -> Option<WebAudioHook> {
            let ctx = match &self.audio_ctx {
                Some(ctx) => ctx.clone(),
                None => {
                    let ctx = web_sys::AudioContext::new().ok()?;
                    self.audio_ctx = Some(ctx.clone());
                    ctx
                }
            };
            let media: &web_sys::HtmlMediaElement = video;
            let source = ctx.create_media_element_source(media).ok()?;
            let gain = match ctx.create_gain() {
                Ok(g) => g,
                Err(_) => {
                    let _ = source.disconnect();
                    return None;
                }
            };
            gain.gain().set_value(gain_value);
            let destination = ctx.destination();
            if source.connect_with_audio_node(&gain).is_err()
                || gain.connect_with_audio_node(&destination).is_err()
            {
                let _ = source.disconnect();
                let _ = gain.disconnect();
                return None;
            }
            Some(WebAudioHook { source, gain })
        }
    }

    impl Default for WebVideoBackend {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for WebVideoBackend {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    impl VideoBackend for WebVideoBackend {
        fn name(&self) -> &str {
            "web"
        }

        fn prepare(&mut self, bytes: Arc<[u8]>) -> Result<VideoInfo, VideoError> {
            let file = WebmFile::parse(bytes)?;
            let info: VideoInfo = file.info().into();
            let mime = webm_mime_type(&info);
            let video = Self::create_video_element()?;
            let reply = video.can_play_type(&mime);
            if !is_can_play_supported(&reply) {
                return Err(VideoError::Unsupported(format!(
                    "browser cannot play {mime}"
                )));
            }
            Ok(info)
        }

        fn play(
            &mut self,
            player: PlayerId,
            bytes: Arc<[u8]>,
            params: PlayVideo,
            texture: TextureHandle,
            cx: &mut VideoBackendCx<'_>,
        ) -> Result<VideoInfo, VideoError> {
            if let Some(mut old) = self.players.remove(&player) {
                old.cleanup();
            }

            let file = WebmFile::parse(bytes.clone())?;
            let info: VideoInfo = file.info().into();
            let mime = webm_mime_type(&info);

            let video = Self::create_video_element()?;
            let reply = video.can_play_type(&mime);
            if !is_can_play_supported(&reply) {
                return Err(VideoError::Unsupported(format!(
                    "browser cannot play {mime}"
                )));
            }

            let volume = if params.volume.is_finite() {
                params.volume.clamp(0.0, 1.0)
            } else {
                1.0
            };
            let start_secs = if params.start_secs.is_finite() {
                params.start_secs.max(0.0)
            } else {
                0.0
            };

            video.set_muted(params.muted);
            video.set_loop(params.looping);
            let _ = video.set_attribute("playsinline", "");
            video.set_preload("auto");
            video.set_volume(volume as f64);

            let u8_array = js_sys::Uint8Array::from(&bytes[..]);
            let parts = js_sys::Array::of1(&u8_array);
            let bag = web_sys::BlobPropertyBag::new();
            bag.set_type("video/webm");
            let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag)
                .map_err(js_backend_err)?;
            let object_url =
                web_sys::Url::create_object_url_with_blob(&blob).map_err(js_backend_err)?;
            video.set_src(&object_url);

            let audio_hook = if info.has_audio {
                let gain_value = if params.muted { 0.0 } else { volume };
                self.hook_audio(&video, gain_value)
            } else {
                None
            };

            if start_secs > 0.0 {
                video.set_current_time(start_secs);
            }
            let _ = video.play();

            if info.width > 0 && info.height > 0 {
                let _ = cx.textures.resize_gpu(texture, info.width, info.height);
            }

            self.players.insert(
                player,
                WebPlayer {
                    texture,
                    video,
                    object_url,
                    looping: params.looping,
                    muted: params.muted,
                    volume,
                    state: PlaybackState::Playing,
                    started_emitted: false,
                    finished_emitted: false,
                    error_emitted: false,
                    last_video_time: start_secs,
                    last_uploaded_time: None,
                    uploads: 0,
                    gpu_tex: None,
                    audio_hook,
                    cleaned_up: false,
                },
            );

            Ok(info)
        }

        fn pause(&mut self, player: PlayerId, _cx: &mut VideoBackendCx<'_>) {
            let Some(p) = self.players.get_mut(&player) else {
                return;
            };
            let _ = p.video.pause();
            if p.state == PlaybackState::Playing {
                p.state = PlaybackState::Paused;
            }
        }

        fn resume(&mut self, player: PlayerId, _cx: &mut VideoBackendCx<'_>) {
            let Some(p) = self.players.get_mut(&player) else {
                return;
            };
            let _ = p.video.play();
            if matches!(p.state, PlaybackState::Paused | PlaybackState::Finished) {
                p.state = PlaybackState::Playing;
                p.finished_emitted = false;
            }
        }

        fn seek(&mut self, player: PlayerId, secs: f64, _cx: &mut VideoBackendCx<'_>) {
            let Some(p) = self.players.get_mut(&player) else {
                return;
            };
            let target = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
            p.video.set_current_time(target);
            p.last_video_time = target;
            p.last_uploaded_time = None;
            p.finished_emitted = false;
            if p.state == PlaybackState::Finished {
                p.state = PlaybackState::Paused;
            }
        }

        fn stop(&mut self, player: PlayerId, _cx: &mut VideoBackendCx<'_>) {
            if let Some(mut p) = self.players.remove(&player) {
                p.cleanup();
            }
        }

        fn set_looping(&mut self, player: PlayerId, looping: bool) {
            let Some(p) = self.players.get_mut(&player) else {
                return;
            };
            p.looping = looping;
            p.video.set_loop(looping);
        }

        fn set_volume(&mut self, player: PlayerId, volume: f32, _cx: &mut VideoBackendCx<'_>) {
            let Some(p) = self.players.get_mut(&player) else {
                return;
            };
            let vol = if volume.is_finite() {
                volume.clamp(0.0, 1.0)
            } else {
                1.0
            };
            p.volume = vol;
            p.video.set_volume(vol as f64);
            if let Some(hook) = &p.audio_hook {
                hook.gain.gain().set_value(if p.muted { 0.0 } else { vol });
            }
        }

        fn position(&self, player: PlayerId) -> Option<f64> {
            self.players.get(&player).map(|p| {
                let t = p.video.current_time();
                if t.is_finite() && t >= 0.0 {
                    t
                } else {
                    p.last_video_time
                }
            })
        }

        fn state(&self, player: PlayerId) -> Option<PlaybackState> {
            self.players.get(&player).map(|p| p.state)
        }

        fn update(&mut self, _cx: &mut VideoBackendCx<'_>, events: &mut Vec<VideoEvent>) {
            for (&id, p) in &mut self.players {
                if let Some(msg) = media_error_message(&p.video) {
                    if !p.error_emitted {
                        p.error_emitted = true;
                        p.state = PlaybackState::Stopped;
                        events.push(VideoEvent::Error(id, VideoError::Decode(msg)));
                    }
                    continue;
                }

                let ready = p.video.ready_state();
                if !p.started_emitted && ready >= 2 {
                    p.started_emitted = true;
                    web_sys::console::log_1(&JsValue::from_str(&format!(
                        "[efeengine-video] web: started {id:?} ({}x{})",
                        p.video.video_width(),
                        p.video.video_height()
                    )));
                    events.push(VideoEvent::Started(id));
                }

                let t = p.video.current_time();
                if t.is_finite() && t >= 0.0 {
                    p.last_video_time = t;
                }

                if !p.looping && !p.finished_emitted && p.video.ended() {
                    p.finished_emitted = true;
                    p.state = PlaybackState::Finished;
                    events.push(VideoEvent::Finished(id));
                }
            }
        }

        fn gpu_prepare(&mut self, gpu: &Gpu<'_>, textures: &mut Textures, attach: &mut GpuAttachments) {
            for p in self.players.values_mut() {
                if p.video.ready_state() < 2 {
                    continue;
                }
                let width = p.video.video_width();
                let height = p.video.video_height();
                if width == 0 || height == 0 {
                    continue;
                }

                let now = p.video.current_time();
                let tex_ready = p
                    .gpu_tex
                    .as_ref()
                    .is_some_and(|(tw, th, _)| *tw == width && *th == height);
                let time_changed = p
                    .last_uploaded_time
                    .is_none_or(|prev| !now.is_finite() || (now - prev).abs() > f64::EPSILON);

                if !tex_ready || time_changed {
                    if !tex_ready {
                        let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
                            label: Some("efe_video_web_rgba"),
                            size: wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba8UnormSrgb,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING
                                | wgpu::TextureUsages::COPY_DST
                                | wgpu::TextureUsages::RENDER_ATTACHMENT,
                            view_formats: &[],
                        });
                        let _ = attach.attach(textures, p.texture, tex.clone());
                        p.gpu_tex = Some((width, height, tex));
                    }

                    if let Some((_, _, tex)) = &p.gpu_tex {
                        gpu.queue.copy_external_image_to_texture(
                            &wgpu::CopyExternalImageSourceInfo {
                                source: wgpu::ExternalImageSource::HTMLVideoElement(
                                    p.video.clone(),
                                ),
                                origin: wgpu::Origin2d::ZERO,
                                flip_y: false,
                            },
                            wgpu::CopyExternalImageDestInfo {
                                texture: tex,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                                color_space: wgpu::PredefinedColorSpace::Srgb,
                                premultiplied_alpha: false,
                            },
                            wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                        );
                        p.last_uploaded_time = Some(if now.is_finite() { now } else { 0.0 });
                        p.uploads += 1;
                        if p.uploads == 1 || p.uploads % 300 == 0 {
                            web_sys::console::log_1(&JsValue::from_str(&format!(
                                "[efeengine-video] web: texture copies={} t={:.2}s {width}x{height}",
                                p.uploads, now
                            )));
                        }
                    }
                }
            }
        }

        fn shutdown(&mut self) {
            for (_, mut p) in self.players.drain() {
                p.cleanup();
            }
            if let Some(ctx) = self.audio_ctx.take() {
                let _ = ctx.close();
            }
        }
    }

    fn js_backend_err(val: JsValue) -> VideoError {
        let msg = val
            .as_string()
            .or_else(|| {
                js_sys::Reflect::get(&val, &JsValue::from_str("message"))
                    .ok()
                    .and_then(|v| v.as_string())
            })
            .unwrap_or_else(|| format!("{val:?}"));
        VideoError::Backend(msg)
    }

    fn media_error_message(video: &web_sys::HtmlVideoElement) -> Option<String> {
        let err = js_sys::Reflect::get(video.as_ref(), &JsValue::from_str("error")).ok()?;
        if err.is_null() || err.is_undefined() {
            return None;
        }
        let code = js_sys::Reflect::get(&err, &JsValue::from_str("code"))
            .ok()
            .and_then(|v| v.as_f64())
            .map(|n| n as i32);
        let msg = js_sys::Reflect::get(&err, &JsValue::from_str("message"))
            .ok()
            .and_then(|v| v.as_string())
            .filter(|s| !s.is_empty());
        Some(match (code, msg) {
            (Some(c), Some(m)) => format!("HTMLVideoElement error {c}: {m}"),
            (Some(c), None) => format!("HTMLVideoElement error code {c}"),
            (None, Some(m)) => format!("HTMLVideoElement error: {m}"),
            (None, None) => "HTMLVideoElement playback error".to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info_with(video_codec: &str, audio_codec: Option<&str>) -> VideoInfo {
        VideoInfo {
            width: 160,
            height: 90,
            duration_secs: Some(2.0),
            fps: 30.0,
            has_audio: audio_codec.is_some(),
            video_codec: video_codec.to_string(),
            audio_codec: audio_codec.map(str::to_string),
        }
    }

    #[test]
    fn webm_mime_type_formats_video_and_audio_codecs() {
        let opus = info_with("av01.0.04M.08", Some("opus"));
        assert_eq!(
            webm_mime_type(&opus),
            "video/webm; codecs=\"av01.0.04M.08, opus\""
        );

        let vorbis = info_with("av01.0.08M.08", Some("vorbis"));
        assert_eq!(
            webm_mime_type(&vorbis),
            "video/webm; codecs=\"av01.0.08M.08, vorbis\""
        );

        let video_only = info_with("av01.0.04M.08", None);
        assert_eq!(
            webm_mime_type(&video_only),
            "video/webm; codecs=\"av01.0.04M.08\""
        );

        let blank_audio = info_with(" av01.0.04M.08 ", Some("  "));
        assert_eq!(
            webm_mime_type(&blank_audio),
            "video/webm; codecs=\"av01.0.04M.08\""
        );
    }

    #[test]
    fn is_can_play_supported_matches_browser_replies() {
        assert!(is_can_play_supported("probably"));
        assert!(is_can_play_supported("maybe"));
        assert!(!is_can_play_supported(""));
        assert!(!is_can_play_supported("no"));
        assert!(!is_can_play_supported("PROBABLY"));
    }
}
