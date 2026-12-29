//! [`Videos`] resource and [`VideoPlugin`] driving video backends inside the engine schedule.

use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

use efeengine_audio::Audio;
use efeengine_core::input::{GamepadState, InputState};
use efeengine_core::{
    engine::config::GraphicsMode,
    prelude::*,
    render::{Gpu, GpuAttachments, GpuPrepare, Textures},
};

use crate::{
    backend::{PlayVideo, PlaybackState, PlayerId, VideoBackend, VideoBackendCx, VideoError, VideoEvent, VideoHandle, VideoInfo},
    cutscene::{Cutscene, CutsceneState},
    headless::HeadlessVideoBackend,
    webm::WebmFile,
};

const TEXTURE_POOL_SIZE: usize = 32;

#[derive(Debug, Clone)]
struct RegisteredVideo {
    bytes: Arc<[u8]>,
    info: VideoInfo,
}

#[derive(Debug)]
pub(crate) enum VideoCmd {
    Play { player: PlayerId, bytes: Arc<[u8]>, texture: TextureHandle, params: PlayVideo },
    MissingClip { player: PlayerId, handle: VideoHandle },
    Pause(PlayerId),
    Resume(PlayerId),
    Seek(PlayerId, f64),
    Stop(PlayerId, TextureHandle),
    Skip(PlayerId, TextureHandle),
    SetLooping(PlayerId, bool),
    SetVolume(PlayerId, f32),
}

/// Engine resource for registering video clips and controlling active video players.
///
/// Commands issued on [`Videos`] are applied by [`VideoPlugin`] in `Stage::PostUpdate` before
/// `Stage::RenderExtract`.
#[derive(Debug)]
pub struct Videos {
    clips: HashMap<VideoHandle, RegisteredVideo>,
    next_handle: u32,
    next_player: u64,
    pending: Vec<VideoCmd>,
    player_textures: HashMap<PlayerId, TextureHandle>,
    player_states: HashMap<PlayerId, PlaybackState>,
    player_positions: HashMap<PlayerId, f64>,
    free_textures: Vec<TextureHandle>,
    cutscenes: HashMap<PlayerId, CutsceneState>,
}

impl Default for Videos {
    fn default() -> Self {
        Self::new()
    }
}

impl Videos {
    pub fn new() -> Self {
        Self {
            clips: HashMap::new(),
            next_handle: 1,
            next_player: 1,
            pending: Vec::new(),
            player_textures: HashMap::new(),
            player_states: HashMap::new(),
            player_positions: HashMap::new(),
            free_textures: Vec::new(),
            cutscenes: HashMap::new(),
        }
    }

    fn alloc_handle(&mut self) -> VideoHandle {
        let id = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1).max(1);
        VideoHandle(id)
    }

    fn alloc_player(&mut self) -> PlayerId {
        let id = self.next_player;
        self.next_player = self.next_player.wrapping_add(1).max(1);
        PlayerId(id)
    }

    fn start_with_bytes(&mut self, bytes: Arc<[u8]>, params: PlayVideo) -> PlayerId {
        let player = self.alloc_player();
        let texture = self.free_textures.pop().unwrap_or(TextureHandle::NONE);
        let initial_pos = if params.start_secs.is_finite() && params.start_secs > 0.0 { params.start_secs } else { 0.0 };
        self.player_textures.insert(player, texture);
        self.player_states.insert(player, PlaybackState::Playing);
        self.player_positions.insert(player, initial_pos);
        self.pending.push(VideoCmd::Play { player, bytes, texture, params });
        player
    }

    /// Validates and registers a WebM video from in-memory bytes.
    pub fn add_bytes(&mut self, bytes: impl Into<Arc<[u8]>>) -> Result<VideoHandle, VideoError> {
        let bytes: Arc<[u8]> = bytes.into();
        let info: VideoInfo = WebmFile::parse(Arc::clone(&bytes))?.info().into();
        let handle = self.alloc_handle();
        self.clips.insert(handle, RegisteredVideo { bytes, info });
        Ok(handle)
    }

    /// Returns static metadata for a registered video handle, if present.
    pub fn info(&self, handle: VideoHandle) -> Option<&VideoInfo> {
        self.clips.get(&handle).map(|c| &c.info)
    }

    /// Unregisters a video handle. Already-started players keep playing.
    pub fn remove(&mut self, handle: VideoHandle) -> bool {
        self.clips.remove(&handle).is_some()
    }

    /// Starts playing a previously registered video clip and returns its [`PlayerId`].
    pub fn play(&mut self, handle: VideoHandle, params: PlayVideo) -> PlayerId {
        if let Some(clip) = self.clips.get(&handle) {
            let bytes = Arc::clone(&clip.bytes);
            self.start_with_bytes(bytes, params)
        } else {
            let player = self.alloc_player();
            self.player_states.insert(player, PlaybackState::Stopped);
            self.pending.push(VideoCmd::MissingClip { player, handle });
            player
        }
    }

    /// Validates raw WebM bytes and starts playing them immediately.
    pub fn play_bytes(&mut self, bytes: Arc<[u8]>, params: PlayVideo) -> Result<PlayerId, VideoError> {
        let _ = WebmFile::parse(Arc::clone(&bytes))?;
        Ok(self.start_with_bytes(bytes, params))
    }

    /// Returns the [`TextureHandle`] updated by `player`, or [`TextureHandle::NONE`] if unknown.
    pub fn texture(&self, player: PlayerId) -> TextureHandle {
        self.player_textures.get(&player).copied().unwrap_or(TextureHandle::NONE)
    }

    pub fn pause(&mut self, player: PlayerId) {
        if !self.player_textures.contains_key(&player) {
            return;
        }
        if self.player_states.get(&player) == Some(&PlaybackState::Playing) {
            self.player_states.insert(player, PlaybackState::Paused);
        }
        self.pending.push(VideoCmd::Pause(player));
    }

    pub fn resume(&mut self, player: PlayerId) {
        if !self.player_textures.contains_key(&player) {
            return;
        }
        if self.player_states.get(&player) == Some(&PlaybackState::Paused) {
            self.player_states.insert(player, PlaybackState::Playing);
        }
        self.pending.push(VideoCmd::Resume(player));
    }

    pub fn seek(&mut self, player: PlayerId, secs: f64) {
        if !self.player_textures.contains_key(&player) {
            return;
        }
        let target = if secs.is_finite() && secs > 0.0 { secs } else { 0.0 };
        if self.player_states.get(&player) == Some(&PlaybackState::Finished) {
            self.player_states.insert(player, PlaybackState::Playing);
        }
        self.player_positions.insert(player, target);
        self.pending.push(VideoCmd::Seek(player, target));
    }

    pub fn stop(&mut self, player: PlayerId) {
        let texture = self.remove_player_entry(player).unwrap_or(TextureHandle::NONE);
        self.pending.push(VideoCmd::Stop(player, texture));
    }

    /// Plays `handle` as a skippable cutscene: it never loops, and `rules` say which input
    /// skips it and after how long (see [`Cutscene`]). A skip stops the player and emits
    /// [`VideoEvent::Skipped`]; reaching the end emits [`VideoEvent::Finished`].
    pub fn play_cutscene(&mut self, handle: VideoHandle, params: PlayVideo, rules: Cutscene) -> PlayerId {
        let player = self.play(handle, params.looping(false));
        if self.player_textures.contains_key(&player) {
            self.cutscenes.insert(player, CutsceneState { rules, frames: 0 });
        }
        player
    }

    /// Skips `player`: stops it and emits [`VideoEvent::Skipped`] (not `Finished`) when the
    /// commands are applied this frame. Works on any player, not only cutscenes. Returns `false`
    /// (and does nothing) for an unknown, stopped or already finished player, so a player is
    /// skipped at most once.
    pub fn skip(&mut self, player: PlayerId) -> bool {
        if !self.player_textures.contains_key(&player)
            || matches!(self.player_states.get(&player), Some(PlaybackState::Finished | PlaybackState::Stopped))
        {
            return false;
        }
        let texture = self.remove_player_entry(player).unwrap_or(TextureHandle::NONE);
        self.pending.push(VideoCmd::Skip(player, texture));
        true
    }

    /// Checks the cutscenes' skip rules against this frame's input (the plugin calls it once
    /// per `Stage::Update`).
    pub(crate) fn update_cutscenes(&mut self, input: &InputState, pads: &GamepadState) {
        let mut to_skip = Vec::new();
        for (&player, state) in &mut self.cutscenes {
            let armed = state.frames > 0;
            state.frames = state.frames.saturating_add(1);
            let played = self.player_positions.get(&player).copied().unwrap_or(0.0);
            if armed && played >= state.rules.min_secs_value() && state.rules.triggered(input, pads) {
                to_skip.push(player);
            }
        }
        to_skip.sort();
        for player in to_skip {
            self.skip(player);
        }
    }

    pub fn set_looping(&mut self, player: PlayerId, looping: bool) {
        if !self.player_textures.contains_key(&player) {
            return;
        }
        self.pending.push(VideoCmd::SetLooping(player, looping));
    }

    pub fn set_volume(&mut self, player: PlayerId, volume: f32) {
        if !self.player_textures.contains_key(&player) {
            return;
        }
        self.pending.push(VideoCmd::SetVolume(player, volume));
    }

    /// Last known playback position in seconds for `player`.
    pub fn position(&self, player: PlayerId) -> Option<f64> {
        self.player_positions.get(&player).copied()
    }

    /// Last known [`PlaybackState`] for `player`.
    pub fn state(&self, player: PlayerId) -> Option<PlaybackState> {
        self.player_states.get(&player).copied()
    }

    pub(crate) fn replenish_textures(&mut self, textures: &mut Textures) {
        while self.free_textures.len() < TEXTURE_POOL_SIZE {
            self.free_textures.push(textures.add_gpu(1, 1));
        }
    }

    pub(crate) fn drain_cmds(&mut self) -> Vec<VideoCmd> {
        std::mem::take(&mut self.pending)
    }

    pub(crate) fn remove_player_entry(&mut self, player: PlayerId) -> Option<TextureHandle> {
        let texture = self.player_textures.remove(&player);
        self.player_states.remove(&player);
        self.player_positions.remove(&player);
        self.cutscenes.remove(&player);
        texture
    }

    pub(crate) fn sync_from_backend(&mut self, backend: &dyn VideoBackend) -> Vec<TextureHandle> {
        let players: Vec<PlayerId> = self.player_textures.keys().copied().collect();
        let mut removed_textures = Vec::new();
        for player in players {
            match backend.state(player) {
                Some(state) => {
                    self.player_states.insert(player, state);
                    if let Some(pos) = backend.position(player) {
                        self.player_positions.insert(player, pos);
                    }
                }
                None => {
                    if let Some(tex) = self.remove_player_entry(player) {
                        removed_textures.push(tex);
                    }
                }
            }
        }
        removed_textures
    }
}

/// Engine plugin wiring [`Videos`], `Events<VideoEvent>`, and the selected [`VideoBackend`].
pub struct VideoPlugin {
    backend: RefCell<Option<Box<dyn VideoBackend>>>,
    headless: bool,
    require_audio: bool,
}

impl Default for VideoPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoPlugin {
    /// Auto-selects the platform backend (headless when `engine.config().headless` is true).
    ///
    /// Requires `AudioPlugin` (`"efeengine-audio"`) to be added first unless
    /// [`without_audio_dependency`](Self::without_audio_dependency) is called.
    pub fn new() -> Self {
        Self { backend: RefCell::new(None), headless: false, require_audio: true }
    }

    /// Always uses [`HeadlessVideoBackend`] and does not require `AudioPlugin`.
    pub fn headless() -> Self {
        Self { backend: RefCell::new(None), headless: true, require_audio: false }
    }

    /// Uses a custom or test [`VideoBackend`]. Does not require `AudioPlugin` by default.
    pub fn with_backend(backend: impl VideoBackend) -> Self {
        Self { backend: RefCell::new(Some(Box::new(backend))), headless: false, require_audio: false }
    }

    /// Drops the `"efeengine-audio"` plugin dependency requirement.
    pub fn without_audio_dependency(mut self) -> Self {
        self.require_audio = false;
        self
    }

    // Exactly one cfg'd block below is the tail of the function; the others `return`.
    #[allow(clippy::needless_return)]
    fn select_backend(&self, engine_headless: bool) -> Box<dyn VideoBackend> {
        if let Some(custom) = self.backend.borrow_mut().take() {
            return custom;
        }
        if self.headless || engine_headless {
            return Box::new(HeadlessVideoBackend::new());
        }
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        {
            return Box::new(crate::native_backend::NativeVideoBackend::new());
        }
        #[cfg(all(feature = "web", target_arch = "wasm32"))]
        {
            return Box::new(crate::web_backend::WebVideoBackend::new());
        }
        #[cfg(not(any(all(feature = "native", not(target_arch = "wasm32")), all(feature = "web", target_arch = "wasm32"))))]
        {
            Box::new(HeadlessVideoBackend::new())
        }
    }
}

struct VideoGpuPrepare {
    backend: Rc<RefCell<Box<dyn VideoBackend>>>,
}

impl GpuPrepare for VideoGpuPrepare {
    fn prepare(&mut self, gpu: &Gpu, textures: &mut Textures, attach: &mut GpuAttachments) {
        self.backend.borrow_mut().gpu_prepare(gpu, textures, attach);
    }
}

fn remove_texture(textures: &mut Textures, texture: TextureHandle) {
    if texture != TextureHandle::NONE {
        textures.remove(texture);
    }
}

fn video_update(backend: &Rc<RefCell<Box<dyn VideoBackend>>>, scripts: Option<&crate::scripting::VideoScripts>, cx: &mut Ctx<'_>) {
    let Some(mut videos) = cx.resources.remove::<Videos>() else {
        return;
    };
    let mut textures = cx.resources.remove::<Textures>().unwrap_or_default();
    videos.replenish_textures(&mut textures);

    let cmds = videos.drain_cmds();
    let mut events = Vec::new();

    {
        let audio_res = cx.resources.get::<Audio>();
        let mut bcx =
            VideoBackendCx { dt: cx.time.delta_f64(), elapsed: cx.time.elapsed(), textures: &mut textures, audio: audio_res.as_deref() };
        let mut backend_guard = backend.borrow_mut();

        for cmd in cmds {
            match cmd {
                VideoCmd::Play { player, bytes, texture, params } => {
                    if let Err(err) = backend_guard.play(player, bytes, params, texture, &mut bcx) {
                        remove_texture(bcx.textures, texture);
                        videos.remove_player_entry(player);
                        events.push(VideoEvent::Error(player, err));
                    }
                }
                VideoCmd::MissingClip { player, handle } => {
                    videos.remove_player_entry(player);
                    events.push(VideoEvent::Error(player, VideoError::Backend(format!("unknown video handle {}", handle.0))));
                }
                VideoCmd::Pause(player) => backend_guard.pause(player, &mut bcx),
                VideoCmd::Resume(player) => backend_guard.resume(player, &mut bcx),
                VideoCmd::Seek(player, secs) => backend_guard.seek(player, secs, &mut bcx),
                VideoCmd::Stop(player, texture) => {
                    backend_guard.stop(player, &mut bcx);
                    remove_texture(bcx.textures, texture);
                    videos.remove_player_entry(player);
                }
                VideoCmd::Skip(player, texture) => {
                    backend_guard.stop(player, &mut bcx);
                    remove_texture(bcx.textures, texture);
                    videos.remove_player_entry(player);
                    events.push(VideoEvent::Skipped(player));
                }
                VideoCmd::SetLooping(player, looping) => {
                    backend_guard.set_looping(player, looping);
                }
                VideoCmd::SetVolume(player, volume) => {
                    backend_guard.set_volume(player, volume, &mut bcx);
                }
            }
        }

        backend_guard.update(&mut bcx, &mut events);
        for tex in videos.sync_from_backend(&**backend_guard) {
            remove_texture(bcx.textures, tex);
        }
    }

    cx.resources.insert(textures);

    if let Some(s) = scripts {
        crate::scripting::pump(s, &mut videos, cx, &events);
    }

    cx.resources.insert(videos);

    for ev in events {
        cx.send(ev);
    }
}

impl Plugin for VideoPlugin {
    fn name(&self) -> &str {
        "efeengine-video"
    }

    fn dependencies(&self) -> &[&'static str] {
        if self.require_audio { &["efeengine-audio"] } else { &[] }
    }

    fn build(&self, engine: &mut Engine) {
        engine.add_event::<VideoEvent>();

        let mut videos = Videos::new();
        if let Some(textures) = engine.resources_mut().get_mut::<Textures>() {
            videos.replenish_textures(textures);
        }
        engine.insert_resource(videos);

        let backend = self.select_backend(engine.config().headless);
        let shared: Rc<RefCell<Box<dyn VideoBackend>>> = Rc::new(RefCell::new(backend));

        let gfx_backend = shared.clone();
        engine.on_graphics_ready(move |engine, mode| match mode {
            GraphicsMode::Wgpu => {
                engine.add_gpu_prepare(VideoGpuPrepare { backend: gfx_backend });
            }
            GraphicsMode::Sdl => {
                let mut backend = gfx_backend.borrow_mut();
                backend.set_cpu_mode(true);
                // frames go to SDL as planar YUV (`SDL_UpdateYUVTexture`), no CPU colour conversion
                backend.set_sdl_yuv(true);
            }
        });

        let scripts = crate::scripting::register(engine);

        engine
            .add_system(Stage::Update, |cx: &mut Ctx<'_>| {
                let (input, pads) = (cx.input, cx.gamepads);
                if let Some(videos) = cx.resources.get_mut::<Videos>() {
                    videos.update_cutscenes(input, pads);
                }
            })
            .name("video_cutscene_skip");

        engine
            .add_system(Stage::PreUpdate, |cx: &mut Ctx<'_>| {
                let needs = cx.resources.get::<Videos>().is_some_and(|v| v.free_textures.len() < TEXTURE_POOL_SIZE);
                if needs && let Some(mut videos) = cx.resources.remove::<Videos>() {
                    if let Some(textures) = cx.resources.get_mut::<Textures>() {
                        videos.replenish_textures(textures);
                    }
                    cx.resources.insert(videos);
                }
            })
            .order(order::INPUT + 25)
            .name("video_replenish_textures");

        let update_backend = shared.clone();
        engine
            .add_system(Stage::PostUpdate, move |cx: &mut Ctx<'_>| {
                video_update(&update_backend, scripts.as_ref(), cx);
            })
            .order(order::LATE)
            .name("video_update");

        engine
            .add_system(Stage::Shutdown, move |_: &mut Ctx<'_>| {
                shared.borrow_mut().shutdown();
            })
            .name("video_shutdown");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc as StdArc, Mutex};

    use efeengine_core::{ecs::PluginError, engine::config::EngineConfig};

    fn fixture(name: &str) -> Arc<[u8]> {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        Arc::from(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}")))
    }

    #[test]
    fn videos_add_bytes_rejects_vp9_synchronously() {
        let mut videos = Videos::new();
        let err = videos.add_bytes(fixture("vp9_reject.webm")).expect_err("vp9 should fail synchronously");
        assert!(matches!(err, VideoError::Unsupported(_)));

        let handle = videos.add_bytes(fixture("av1_opus.webm")).expect("av1_opus should succeed");
        let info = videos.info(handle).expect("info present");
        assert_eq!(info.width, 160);
        assert_eq!(info.height, 90);
        assert!(videos.remove(handle));
        assert!(videos.info(handle).is_none());
    }

    #[test]
    fn video_plugin_new_requires_audio_dependency_unless_opted_out() {
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        let Err(err) = engine.add_plugin(VideoPlugin::new()) else { panic!("VideoPlugin::new should require efeengine-audio") };
        assert!(matches!(
            err,
            PluginError::MissingDependency { ref missing, .. } if missing == "efeengine-audio"
        ));

        engine.add_plugin(VideoPlugin::new().without_audio_dependency()).expect("without_audio_dependency succeeds");
    }

    #[test]
    fn headless_plugin_full_playback_lifecycle() {
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        engine.add_plugin(VideoPlugin::headless()).expect("VideoPlugin::headless");

        let clip =
            engine.resources_mut().get_mut::<Videos>().expect("Videos resource").add_bytes(fixture("av1_opus.webm")).expect("add_bytes");

        let player = engine.resources_mut().get_mut::<Videos>().expect("Videos resource").play(clip, PlayVideo::new());

        let tex = engine.resources().get::<Videos>().expect("Videos").texture(player);
        assert_ne!(tex, TextureHandle::NONE);

        let collected: StdArc<Mutex<Vec<VideoEvent>>> = StdArc::new(Mutex::new(Vec::new()));
        let collected_sys = StdArc::clone(&collected);
        engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
            let mut guard = collected_sys.lock().expect("lock");
            guard.extend(cx.events::<VideoEvent>().iter().cloned());
        });

        // First frame has dt = 0; subsequent frames advance by 0.1s.
        engine.run_frames(10, 0.1);

        {
            let videos = engine.resources().get::<Videos>().expect("Videos");
            assert_eq!(videos.state(player), Some(PlaybackState::Playing));
            assert!(videos.position(player).unwrap_or(0.0) > 0.5);
        }

        // Pause for several frames.
        engine.resources_mut().get_mut::<Videos>().expect("Videos").pause(player);
        engine.run_frames(5, 0.1);
        let paused_pos = engine.resources().get::<Videos>().expect("Videos").position(player).expect("position");
        assert_eq!(engine.resources().get::<Videos>().expect("Videos").state(player), Some(PlaybackState::Paused));

        engine.run_frames(5, 0.1);
        let paused_pos_later = engine.resources().get::<Videos>().expect("Videos").position(player).expect("position");
        assert!((paused_pos - paused_pos_later).abs() < 1e-6);

        // Resume and run to completion.
        engine.resources_mut().get_mut::<Videos>().expect("Videos").resume(player);
        engine.run_frames(25, 0.1);

        assert_eq!(engine.resources().get::<Videos>().expect("Videos").state(player), Some(PlaybackState::Finished));

        let events = collected.lock().expect("lock");
        assert_eq!(events.iter().filter(|e| matches!(e, VideoEvent::Started(id) if *id == player)).count(), 1);
        assert_eq!(events.iter().filter(|e| matches!(e, VideoEvent::Finished(id) if *id == player)).count(), 1);
        drop(events);

        // Stop cleans up player.
        engine.resources_mut().get_mut::<Videos>().expect("Videos").stop(player);
        engine.run_frames(1, 0.1);
        let videos = engine.resources().get::<Videos>().expect("Videos");
        assert_eq!(videos.state(player), None);
        assert_eq!(videos.texture(player), TextureHandle::NONE);
        assert_eq!(engine.resources().get::<Textures>().expect("Textures").size(tex), None);
    }

    /// Minimal backend that mirrors native/web: `stop` removes its own state and never touches `cx.textures`.
    struct NoTexRemoveBackend {
        states: StdArc<Mutex<HashMap<PlayerId, PlaybackState>>>,
        fail_next: bool,
        drop_in_update: Option<PlayerId>,
    }

    impl VideoBackend for NoTexRemoveBackend {
        fn name(&self) -> &str {
            "no-tex-remove"
        }
        fn prepare(&mut self, bytes: Arc<[u8]>) -> Result<VideoInfo, VideoError> {
            Ok(WebmFile::parse(bytes)?.info().into())
        }
        fn play(
            &mut self,
            player: PlayerId,
            bytes: Arc<[u8]>,
            _params: PlayVideo,
            _texture: TextureHandle,
            _cx: &mut VideoBackendCx<'_>,
        ) -> Result<VideoInfo, VideoError> {
            if self.fail_next {
                self.fail_next = false;
                return Err(VideoError::Backend("boom".into()));
            }
            let info = WebmFile::parse(bytes)?.info().into();
            self.states.lock().expect("lock").insert(player, PlaybackState::Playing);
            Ok(info)
        }
        fn pause(&mut self, _player: PlayerId, _cx: &mut VideoBackendCx<'_>) {}
        fn resume(&mut self, _player: PlayerId, _cx: &mut VideoBackendCx<'_>) {}
        fn seek(&mut self, _player: PlayerId, _secs: f64, _cx: &mut VideoBackendCx<'_>) {}
        fn stop(&mut self, player: PlayerId, _cx: &mut VideoBackendCx<'_>) {
            self.states.lock().expect("lock").remove(&player);
        }
        fn set_looping(&mut self, _player: PlayerId, _looping: bool) {}
        fn set_volume(&mut self, _player: PlayerId, _volume: f32, _cx: &mut VideoBackendCx<'_>) {}
        fn position(&self, player: PlayerId) -> Option<f64> {
            self.states.lock().expect("lock").contains_key(&player).then_some(0.0)
        }
        fn state(&self, player: PlayerId) -> Option<PlaybackState> {
            self.states.lock().expect("lock").get(&player).copied()
        }
        fn update(&mut self, _cx: &mut VideoBackendCx<'_>, _events: &mut Vec<VideoEvent>) {
            if let Some(id) = self.drop_in_update.take() {
                self.states.lock().expect("lock").remove(&id);
            }
        }
    }

    #[test]
    fn shared_cleanup_removes_textures_for_stop_skip_double_ops_and_spontaneous_drop() {
        let states = StdArc::new(Mutex::new(HashMap::new()));
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        engine
            .add_plugin(VideoPlugin::with_backend(NoTexRemoveBackend {
                states: StdArc::clone(&states),
                fail_next: false,
                drop_in_update: None,
            }))
            .expect("VideoPlugin");

        let events: StdArc<Mutex<Vec<VideoEvent>>> = StdArc::new(Mutex::new(Vec::new()));
        let sink = StdArc::clone(&events);
        engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
            sink.lock().expect("lock").extend(cx.events::<VideoEvent>().iter().cloned());
        });

        let baseline = engine.resources().get::<Textures>().expect("Textures").len();
        let clip = engine.resources_mut().get_mut::<Videos>().expect("Videos").add_bytes(fixture("av1_red.webm")).expect("add_bytes");

        // Same-frame play + double stop.
        let (p1, t1) = {
            let v = engine.resources_mut().get_mut::<Videos>().expect("Videos");
            let p = v.play(clip, PlayVideo::new());
            let t = v.texture(p);
            v.stop(p);
            v.stop(p);
            (p, t)
        };
        engine.run_frames(1, 0.016);
        assert_eq!(engine.resources().get::<Textures>().expect("Textures").size(t1), None);
        assert_eq!(engine.resources().get::<Textures>().expect("Textures").len(), baseline);
        assert!(states.lock().expect("lock").is_empty());

        // Same-frame play + double skip + trailing stop; handle must not be reused.
        let (p2, t2) = {
            let v = engine.resources_mut().get_mut::<Videos>().expect("Videos");
            let p = v.play(clip, PlayVideo::new());
            let t = v.texture(p);
            assert!(v.skip(p));
            assert!(!v.skip(p));
            v.stop(p);
            (p, t)
        };
        assert_ne!(p1, p2);
        assert_ne!(t1, t2);
        engine.run_frames(2, 0.016);
        assert_eq!(engine.resources().get::<Textures>().expect("Textures").size(t2), None);
        assert_eq!(engine.resources().get::<Textures>().expect("Textures").len(), baseline);
        assert!(states.lock().expect("lock").is_empty());
        assert_eq!(events.lock().expect("lock").iter().filter(|e| matches!(e, VideoEvent::Skipped(id) if *id == p2)).count(), 1);

        // Stop then skip across frames.
        let (p3, t3) = {
            let v = engine.resources_mut().get_mut::<Videos>().expect("Videos");
            let p = v.play(clip, PlayVideo::new());
            (p, v.texture(p))
        };
        engine.run_frames(1, 0.016);
        {
            let v = engine.resources_mut().get_mut::<Videos>().expect("Videos");
            v.stop(p3);
            assert!(!v.skip(p3));
        }
        engine.run_frames(2, 0.016);
        assert_eq!(engine.resources().get::<Textures>().expect("Textures").size(t3), None);
        assert_eq!(engine.resources().get::<Textures>().expect("Textures").len(), baseline);
        assert!(states.lock().expect("lock").is_empty());
        assert!(!events.lock().expect("lock").iter().any(|e| matches!(e, VideoEvent::Skipped(id) if *id == p3)));

        // Direct sync_from_backend returns textures of spontaneously removed backend players.
        let mut videos = Videos::new();
        let mut textures = Textures::new();
        videos.replenish_textures(&mut textures);
        let clip4 = videos.add_bytes(fixture("av1_red.webm")).expect("add");
        let p4 = videos.play(clip4, PlayVideo::new());
        let t4 = videos.texture(p4);
        let mut empty_backend =
            NoTexRemoveBackend { states: StdArc::new(Mutex::new(HashMap::new())), fail_next: false, drop_in_update: None };
        let dropped = videos.sync_from_backend(&empty_backend);
        assert_eq!(dropped, vec![t4]);
        assert_eq!(videos.state(p4), None);
        assert_eq!(videos.texture(p4), TextureHandle::NONE);
        empty_backend.shutdown();
    }
}
