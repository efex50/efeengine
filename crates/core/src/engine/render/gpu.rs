//! The engine-owned GPU context: instance, adapter, device, queue, and the window's surface.

use wgpu::{Adapter, Device, Instance, Queue, Surface, SurfaceConfiguration};

use super::srgb_blit::SrgbBlit;
use super::surface_format::{main_formats, needs_srgb_bridge, view_formats_supported};
use super::{ExtraSurface, Gpu};
use crate::engine::input::WindowId;
use crate::engine::window::GameWindowManager;

/// Everything the engine needs to render to the main window. Declared in `Engine` BEFORE the
/// window so the surface drops before the window it was created from.
pub(crate) struct GpuContext {
    instance: Instance,
    adapter: Adapter,
    backend: wgpu::Backend,
    pub device: Device,
    pub queue: Queue,
    target: MainTarget,
    pub config: SurfaceConfiguration,
    /// The format rendered through: `config.format`, its sRGB view (`surface_format.rs`), or
    /// [`SrgbBlit::FORMAT`] when the surface offers neither.
    view_format: wgpu::TextureFormat,
    /// Present only when the surface offers no sRGB format or sRGB view (e.g. Android GLES).
    pub(super) srgb_blit: Option<SrgbBlit>,
    /// The window has a zero side (minimized): no texture is acquired and nothing is
    /// reconfigured until a non-zero size arrives.
    suspended: bool,
    /// Window scale factor (physical per logical pixel).
    pub scale_factor: f32,
    /// Surfaces of the secondary windows, on the same device (`docs/MULTI_WINDOW.md`).
    pub windows: std::collections::BTreeMap<u32, WindowSurface>,
    /// The main window, for `target`'s raw handles. Last field: dropped after everything above.
    #[cfg(not(target_arch = "wasm32"))]
    _window: Option<crate::engine::window::WindowKeepAlive>,
}

/// What the main window's frames are drawn into.
enum MainTarget {
    #[cfg(not(target_os = "android"))]
    Surface(Surface<'static>),
    /// On Android the surface is dropped while hidden / lost and owns its `ANativeWindow` ref.
    #[cfg(target_os = "android")]
    Surface(Option<super::android_surface::AndroidSurface>),
    /// No window (`EngineConfig::offscreen`): a texture that keeps the last frame.
    #[cfg(not(target_arch = "wasm32"))]
    Offscreen(wgpu::Texture),
}

/// Outcome of ensuring the Android main surface exists before acquiring a frame.
#[cfg(target_os = "android")]
pub(crate) enum EnsureSurface {
    Ready,
    /// A new surface was created and the drawable size changed (`renderer.resize` needed).
    Recreated,
    /// No native window is available right now: skip the frame quietly.
    Missing,
}

#[cfg(not(target_os = "android"))]
type MainSurface = Surface<'static>;
#[cfg(target_os = "android")]
type MainSurface = super::android_surface::AndroidSurface;

/// Base device limits for an adapter. WebGL2 and native GL without compute shaders (GLES 3.0)
/// cannot satisfy `downlevel_defaults()` and must use `downlevel_webgl2_defaults()`.
pub(crate) fn base_limits_for(backend: wgpu::Backend, downlevel_flags: wgpu::DownlevelFlags, is_wasm: bool) -> wgpu::Limits {
    if backend == wgpu::Backend::Gl {
        if is_wasm || !downlevel_flags.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS) {
            wgpu::Limits::downlevel_webgl2_defaults()
        } else {
            wgpu::Limits::downlevel_defaults()
        }
    } else {
        wgpu::Limits::default()
    }
}

/// The main target's texture for one frame; give it back with [`GpuContext::present`].
pub(crate) enum MainFrame {
    Surface {
        texture: wgpu::SurfaceTexture,
        suboptimal: bool,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Offscreen(wgpu::Texture),
}

impl MainFrame {
    fn view(&self, format: wgpu::TextureFormat) -> wgpu::TextureView {
        let t = match self {
            Self::Surface { texture, .. } => &texture.texture,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Offscreen(t) => t,
        };
        t.create_view(&wgpu::TextureViewDescriptor { format: Some(format), ..Default::default() })
    }
}

/// The outcome of [`GpuContext::acquire`].
pub(crate) enum Acquired {
    Frame(MainFrame),
    /// The surface no longer matched the window and was reconfigured: the next frame renders.
    Reconfigured,
    /// Nothing to draw into this frame (timeout, or the window is occluded / minimized).
    Skip,
    Invalid,
}

/// A secondary window's surface and the size / scale the engine last gave it.
pub(crate) struct WindowSurface {
    pub surface: ExtraSurface,
    pub size: (u32, u32),
    pub scale_factor: f32,
    /// The window `surface` was made from; declared after it, so dropped after it.
    #[cfg(not(target_arch = "wasm32"))]
    _window: Option<crate::engine::window::WindowKeepAlive>,
}

/// What a resize event asks of the surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResizePlan {
    /// The new suspended state.
    pub suspended: bool,
    /// Configure the surface with the new size.
    pub reconfigure: bool,
}

/// Pure resize logic: a zero side suspends rendering (the old size is kept, nothing is
/// reconfigured); the next non-zero size resumes and always reconfigures, even at the old
/// size, because the surface may have been invalidated while minimized.
pub(crate) fn plan_resize(size: (u32, u32)) -> ResizePlan {
    let zero = size.0 == 0 || size.1 == 0;
    ResizePlan { suspended: zero, reconfigure: !zero }
}

/// Pick the surface present mode. An explicit `EFE_PRESENT_MODE` (native only,
/// case-insensitive) wins when the surface supports it; otherwise `Fifo` (vsync) is preferred
/// over whatever mode the driver lists first, so vsync paces native frames by default.
pub(crate) fn pick_present_mode(caps: &wgpu::SurfaceCapabilities) -> wgpu::PresentMode {
    #[cfg(not(target_family = "wasm"))]
    if let Some(mode) =
        efeengine_platform::env::var("EFE_PRESENT_MODE").ok().flatten().as_deref().map(str::trim).and_then(parse_present_mode)
        && caps.present_modes.contains(&mode)
    {
        return mode;
    }
    if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
        return wgpu::PresentMode::Fifo;
    }
    caps.present_modes.first().copied().unwrap_or(wgpu::PresentMode::Fifo)
}

/// The `EFE_PRESENT_MODE` values, case-insensitive.
#[cfg(not(target_family = "wasm"))]
fn parse_present_mode(s: &str) -> Option<wgpu::PresentMode> {
    match s.to_ascii_lowercase().as_str() {
        "immediate" => Some(wgpu::PresentMode::Immediate),
        "mailbox" => Some(wgpu::PresentMode::Mailbox),
        "fifo" => Some(wgpu::PresentMode::Fifo),
        "fiforelaxed" => Some(wgpu::PresentMode::FifoRelaxed),
        _ => None,
    }
}

impl GpuContext {
    /// The graphics API the adapter was created on (on the web: WebGPU or GL / WebGL2).
    pub fn backend(&self) -> wgpu::Backend {
        self.backend
    }

    /// Create the GPU context and configure the window's surface.
    ///
    /// On the web this prefers WebGPU and falls back to WebGL2 when the browser
    /// has no working WebGPU adapter. The surface is created before the adapter
    /// because WebGL can only hand out an adapter for a given canvas.
    ///
    /// `offscreen` (native only) renders into a texture instead of a surface.
    pub async fn new(window: &GameWindowManager, offscreen: bool) -> Result<Self, String> {
        #[cfg(not(target_arch = "wasm32"))]
        let (instance, surface, adapter) = if offscreen {
            let (instance, adapter) = offscreen_adapter().await?;
            (instance, None, adapter)
        } else {
            let (instance, surface, adapter) = native_adapter(window).await?;
            (instance, Some(surface), adapter)
        };
        #[cfg(target_arch = "wasm32")]
        let (instance, surface, adapter) = {
            let instance = web_instance().await;
            let surface = create_surface(&instance, window)?;
            let adapter = request_adapter(&instance, &surface).await?;
            let _ = offscreen;
            (instance, Some(surface), adapter)
        };

        let info = adapter.get_info();
        crate::global_info(&format!("graphics backend: {:?} ({})", info.backend, info.name));

        // WebGL2 and native GL without compute (GLES 3.0) cannot meet wgpu's default or downlevel
        // limits. Take the max texture size from the adapter so large / HiDPI displays are not capped.
        let base_limits = base_limits_for(info.backend, adapter.get_downlevel_capabilities().flags, cfg!(target_arch = "wasm32"));
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("efeengine device"),
                required_features: wgpu::Features::empty(),
                required_limits: base_limits.using_resolution(adapter.limits()),
                ..Default::default()
            })
            .await
            .map_err(|e| format!("could not create device: {e}"))?;

        let size = window.size(WindowId::MAIN);
        // Test hook (native offscreen only): simulate a GLES / Android surface with no sRGB
        // format and no `SURFACE_VIEW_FORMATS` support.
        let forced_non_srgb = {
            #[cfg(not(target_arch = "wasm32"))]
            {
                surface.is_none().then(forced_non_srgb_format).flatten()
            }
            #[cfg(target_arch = "wasm32")]
            {
                None::<wgpu::TextureFormat>
            }
        };
        // Without a surface: what a typical window has, so colours match.
        let caps = match (&surface, forced_non_srgb) {
            #[cfg(not(target_os = "android"))]
            (Some(s), _) => s.get_capabilities(&adapter),
            #[cfg(target_os = "android")]
            (Some(s), _) => s.surface.get_capabilities(&adapter),
            (None, Some(fmt)) => wgpu::SurfaceCapabilities { formats: vec![fmt], ..Default::default() },
            (None, None) => wgpu::SurfaceCapabilities { formats: vec![wgpu::TextureFormat::Rgba8UnormSrgb], ..Default::default() },
        };
        let can_view = forced_non_srgb.is_none() && view_formats_supported(&adapter);
        let formats = main_formats(&caps.formats, can_view).ok_or_else(|| "the surface supports no texture format".to_string())?;
        let (view_format, srgb_blit) = if needs_srgb_bridge(formats.view) {
            crate::global_info(&format!(
                "surface format {:?} has no sRGB view: rendering through {:?} and encoding sRGB on present",
                formats.storage,
                SrgbBlit::FORMAT
            ));
            (SrgbBlit::FORMAT, Some(SrgbBlit::new(&device, formats.storage, (size.0.max(1), size.1.max(1)))))
        } else {
            (formats.view, None)
        };
        crate::global_info(&format!("surface format: {:?}, rendered as {:?}", formats.storage, view_format));
        let config = SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: formats.storage,
            width: size.0.max(1),
            height: size.1.max(1),
            present_mode: pick_present_mode(&caps),
            alpha_mode: caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: formats.view_formats(),
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        let target = match surface {
            #[cfg(not(target_os = "android"))]
            Some(s) => {
                s.configure(&device, &config);
                MainTarget::Surface(s)
            }
            #[cfg(target_os = "android")]
            Some(s) => {
                // on an error `ensure_main_surface` makes a new one
                MainTarget::Surface(s.configure(&device, &config).is_ok().then_some(s))
            }
            #[cfg(not(target_arch = "wasm32"))]
            None => MainTarget::Offscreen(offscreen_texture(&device, &config)),
            #[cfg(target_arch = "wasm32")]
            None => return Err("no surface".to_string()),
        };
        let backend = info.backend;
        Ok(Self {
            instance,
            adapter,
            backend,
            device,
            queue,
            target,
            config,
            view_format,
            srgb_blit,
            suspended: false,
            scale_factor: sanitize_scale(window.scale_factor(WindowId::MAIN)),
            windows: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            _window: window.keepalive(WindowId::MAIN),
        })
    }

    /// The view of `frame` every pass draws into, in the format [`Self::gpu`] reports.
    pub fn view(&self, frame: &MainFrame) -> wgpu::TextureView {
        match &self.srgb_blit {
            Some(blit) => blit.view(),
            None => frame.view(self.view_format),
        }
    }

    /// The borrowed view handed to the renderer.
    pub fn gpu(&self) -> Gpu<'_> {
        Gpu {
            adapter: &self.adapter,
            instance: &self.instance,
            backend: self.backend,
            device: &self.device,
            queue: &self.queue,
            surface_format: self.view_format,
            size: (self.config.width, self.config.height),
            scale_factor: self.scale_factor,
            window: 0,
        }
    }

    /// The handles for drawing into secondary window `id`: its size and scale, the format of
    /// its surface. `None` if it has no surface.
    pub fn gpu_for(&self, id: u32) -> Option<Gpu<'_>> {
        if id == 0 {
            return Some(self.gpu());
        }
        let w = self.windows.get(&id)?;
        Some(Gpu { surface_format: w.surface.format(), size: w.size, scale_factor: w.scale_factor, window: id, ..self.gpu() })
    }

    /// Give secondary window `id` a surface (native: from its raw handles; web: its canvas).
    /// `size` / `scale` are what the engine knows now.
    pub fn add_window(&mut self, windows: &GameWindowManager, id: WindowId, size: (u32, u32), scale: f64) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        let surface = {
            let (rw, rd) = windows.raw_handles(id).ok_or_else(|| format!("window {} has no native handles", id.0))?;
            let target = wgpu::SurfaceTargetUnsafe::RawHandle { raw_display_handle: Some(rd), raw_window_handle: rw };
            // SAFETY: the handles are of a live window, and the surface is stored next to a
            // keep-alive of that window (`WindowSurface::_window`), so the window outlives it.
            let s = unsafe { self.instance.create_surface_unsafe(target) }.map_err(|e| format!("could not create surface: {e}"))?;
            let mut es = ExtraSurface::from_surface(&self.gpu(), s)?;
            es.resize(&self.gpu(), size);
            es
        };
        #[cfg(target_arch = "wasm32")]
        let surface = {
            let mut es = if let Some(canvas) = windows.canvas(id) {
                ExtraSurface::for_canvas(&self.gpu(), canvas)?
            } else if let Some(offscreen) = windows.offscreen_canvas(id) {
                ExtraSurface::for_offscreen(&self.gpu(), offscreen)?
            } else {
                return Err(format!("window {} has no canvas", id.0));
            };
            es.resize(&self.gpu(), size);
            es
        };
        self.windows.insert(
            id.0,
            WindowSurface {
                surface,
                size,
                scale_factor: sanitize_scale(scale),
                #[cfg(not(target_arch = "wasm32"))]
                _window: windows.keepalive(id),
            },
        );
        Ok(())
    }

    /// Drop the surface of a closed window (before the window itself goes away).
    pub fn remove_window(&mut self, id: WindowId) {
        self.windows.remove(&id.0);
    }

    /// A secondary window's size changed.
    pub fn resize_window(&mut self, id: WindowId, size: (u32, u32)) -> bool {
        let Some(mut w) = self.windows.remove(&id.0) else { return false };
        w.size = size;
        w.surface.resize(&self.gpu(), size);
        self.windows.insert(id.0, w);
        true
    }

    /// Reconfigure the surface for `size`. A zero side (minimized) suspends the context
    /// instead; the next non-zero size resumes it. Returns whether it was reconfigured.
    pub fn resize(&mut self, size: (u32, u32)) -> bool {
        let plan = plan_resize(size);
        self.suspended = plan.suspended;
        if !plan.reconfigure {
            return false;
        }
        self.config.width = size.0;
        self.config.height = size.1;
        if let Some(blit) = &mut self.srgb_blit {
            blit.resize(&self.device, size);
        }
        self.configure();
        true
    }

    /// `true` while the window has a zero size: nothing may be acquired or reconfigured.
    pub fn is_suspended(&self) -> bool {
        self.suspended
    }

    /// Reconfigure with the current size (after Lost / Outdated). No-op while suspended.
    pub fn reconfigure(&mut self) {
        if self.suspended {
            return;
        }
        self.configure();
    }

    /// Drop the Android main surface (keeping instance, device, pipelines and buffers alive).
    #[cfg(target_os = "android")]
    pub fn drop_surface(&mut self) {
        if let MainTarget::Surface(slot) = &mut self.target {
            *slot = None;
        }
    }

    /// Recreate the Android main surface on the same `Instance` when absent.
    #[cfg(target_os = "android")]
    pub fn ensure_main_surface(&mut self, windows: &GameWindowManager) -> EnsureSurface {
        let MainTarget::Surface(slot) = &mut self.target else {
            return EnsureSurface::Ready;
        };
        if slot.is_some() {
            return EnsureSurface::Ready;
        }
        let (w, h) = windows.size(WindowId::MAIN);
        let mut resized = false;
        if w > 0 && h > 0 {
            if self.config.width != w || self.config.height != h {
                self.config.width = w;
                self.config.height = h;
                if let Some(blit) = &mut self.srgb_blit {
                    blit.resize(&self.device, (w, h));
                }
                resized = true;
            }
            self.suspended = false;
        }
        if self.suspended || self.config.width == 0 || self.config.height == 0 {
            return EnsureSurface::Missing;
        }
        match super::android_surface::AndroidSurface::create(&self.instance, windows.sdl_window_ptr(WindowId::MAIN)) {
            Ok(Some(s)) => {
                if let Err(e) = s.configure(&self.device, &self.config) {
                    crate::global_info(&format!("the Android surface went away: {e}"));
                    return EnsureSurface::Missing;
                }
                *slot = Some(s);
                if resized { EnsureSurface::Recreated } else { EnsureSurface::Ready }
            }
            Ok(None) => EnsureSurface::Missing,
            Err(e) => {
                crate::global_warn(&format!("could not recreate Android surface: {e}"));
                EnsureSurface::Missing
            }
        }
    }

    fn configure(&mut self) {
        match &mut self.target {
            #[cfg(not(target_os = "android"))]
            MainTarget::Surface(s) => s.configure(&self.device, &self.config),
            #[cfg(target_os = "android")]
            MainTarget::Surface(slot) => {
                if let Some(Err(e)) = slot.as_ref().map(|s| s.configure(&self.device, &self.config)) {
                    crate::global_info(&format!("the Android surface went away: {e}"));
                    *slot = None;
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            MainTarget::Offscreen(t) => {
                if (t.width(), t.height()) != (self.config.width, self.config.height) {
                    *t = offscreen_texture(&self.device, &self.config);
                }
            }
        }
    }

    /// The main target's texture for this frame.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::infallible_destructuring_match))] // native has a second arm
    pub fn acquire(&mut self) -> Acquired {
        use wgpu::CurrentSurfaceTexture as Cst;
        let surface = match &self.target {
            #[cfg(not(target_os = "android"))]
            MainTarget::Surface(s) => s,
            #[cfg(target_os = "android")]
            MainTarget::Surface(Some(s)) => &s.surface,
            #[cfg(target_os = "android")]
            MainTarget::Surface(None) => return Acquired::Skip,
            #[cfg(not(target_arch = "wasm32"))]
            MainTarget::Offscreen(t) => return Acquired::Frame(MainFrame::Offscreen(t.clone())),
        };
        #[cfg(not(target_os = "android"))]
        let current = surface.get_current_texture();
        #[cfg(target_os = "android")]
        let current = match super::android_surface::guarded(&self.device, || surface.get_current_texture()) {
            Ok(t) => t,
            Err(e) => {
                crate::global_info(&format!("the Android surface went away: {e}"));
                self.drop_surface();
                return Acquired::Skip;
            }
        };
        match current {
            Cst::Success(texture) => Acquired::Frame(MainFrame::Surface { texture, suboptimal: false }),
            Cst::Suboptimal(texture) => Acquired::Frame(MainFrame::Surface { texture, suboptimal: true }),
            Cst::Outdated => {
                self.reconfigure();
                Acquired::Reconfigured
            }
            Cst::Lost => {
                #[cfg(target_os = "android")]
                {
                    self.drop_surface();
                    Acquired::Skip
                }
                #[cfg(not(target_os = "android"))]
                {
                    self.reconfigure();
                    Acquired::Reconfigured
                }
            }
            Cst::Timeout | Cst::Occluded => Acquired::Skip,
            Cst::Validation => Acquired::Invalid,
        }
    }

    pub fn present(&mut self, frame: MainFrame) {
        if let Some(blit) = &self.srgb_blit {
            let dst = frame.view(self.config.format);
            blit.encode_and_submit(&self.device, &self.queue, &dst);
        }
        match frame {
            MainFrame::Surface { texture, suboptimal } => {
                #[cfg(not(target_os = "android"))]
                self.queue.present(texture);
                #[cfg(target_os = "android")]
                if let Err(e) = super::android_surface::guarded(&self.device, || self.queue.present(texture)) {
                    crate::global_info(&format!("the Android surface went away: {e}"));
                    self.drop_surface();
                    return;
                }
                if suboptimal {
                    self.reconfigure();
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            MainFrame::Offscreen(_) => {}
        }
    }

    /// The texture an offscreen context draws into (it holds the last frame).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn offscreen_texture(&self) -> Option<&wgpu::Texture> {
        match &self.target {
            MainTarget::Offscreen(t) => Some(t),
            MainTarget::Surface(_) => None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn adapter_name(&self) -> String {
        let i = self.adapter.get_info();
        format!("{} ({:?})", i.name, i.backend)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn offscreen_texture(device: &Device, config: &SurfaceConfiguration) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("offscreen main target"),
        size: wgpu::Extent3d { width: config.width, height: config.height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: config.format,
        usage: config.usage | wgpu::TextureUsages::COPY_SRC,
        view_formats: &config.view_formats,
    })
}

/// `EFE_TEST_NON_SRGB_SURFACE` values for native offscreen tests (`1` / `rgba8` or `bgra8`).
#[cfg(not(target_arch = "wasm32"))]
fn forced_non_srgb_format() -> Option<wgpu::TextureFormat> {
    match efeengine_platform::env::var("EFE_TEST_NON_SRGB_SURFACE").ok().flatten().as_deref().map(str::trim) {
        Some("1" | "rgba8") => Some(wgpu::TextureFormat::Rgba8Unorm),
        Some("bgra8") => Some(wgpu::TextureFormat::Bgra8Unorm),
        _ => None,
    }
}

/// An adapter without a window or display (`WGPU_BACKEND` picks the backend, like
/// [`super::OffscreenGpu`]). `EFE_CAPTURE_SOFTWARE=1` takes the software one
/// (llvmpipe, WARP), which draws the same picture on every machine.
#[cfg(not(target_arch = "wasm32"))]
async fn offscreen_adapter() -> Result<(Instance, Adapter), String> {
    let instance = Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            compatible_surface: None,
            force_fallback_adapter: efeengine_platform::env::var_os("EFE_CAPTURE_SOFTWARE")
                .ok()
                .flatten()
                .is_some_and(|v| !v.is_empty() && v != "0"),
            apply_limit_buckets: false,
        })
        .await
        .map_err(|e| format!("no graphics adapter for offscreen rendering: {e}"))?;
    Ok((instance, adapter))
}

async fn request_adapter(instance: &Instance, surface: &Surface<'static>) -> Result<Adapter, String> {
    instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            compatible_surface: Some(surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
        .map_err(|e| format!("no suitable graphics adapter: {e}"))
}

/// The window system's display connection as an owned value for `InstanceDescriptor::display`.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct DisplayOwner(raw_window_handle::RawDisplayHandle);

// SAFETY: the value is an opaque pointer (wl_display / X11 Display) that no Rust code here
// dereferences; it only reaches wgpu's EGL setup. Both libwayland and libX11 (thread support is
// on by default since libX11 1.8) accept it from any thread, and it stays valid while the SDL
// video subsystem is up, which the `GpuContext`'s window keep-alive ensures.
#[cfg(not(target_arch = "wasm32"))]
unsafe impl Send for DisplayOwner {}
// SAFETY: as for `Send`; `&DisplayOwner` only allows copying the handle.
#[cfg(not(target_arch = "wasm32"))]
unsafe impl Sync for DisplayOwner {}

#[cfg(not(target_arch = "wasm32"))]
impl raw_window_handle::HasDisplayHandle for DisplayOwner {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        // SAFETY: the handle came from the live SDL video subsystem, still up while the instance
        // that holds this value is used by the engine (see the `Send` impl above).
        Ok(unsafe { raw_window_handle::DisplayHandle::borrow_raw(self.0) })
    }
}

/// Native instance, surface and adapter for the GPU mode. The backend sets are tried in order
/// and each gets its own instance (wgpu picks among every adapter of one instance by device
/// type, not by backend, so one `PRIMARY | GL` instance could not guarantee GL comes last):
/// `PRIMARY` (Vulkan / Metal / DX12), then `GL`. `wgpu-gl` tries only `GL`.
#[cfg(not(target_arch = "wasm32"))]
async fn native_adapter(window: &GameWindowManager) -> Result<(Instance, MainSurface, Adapter), String> {
    use crate::config::GpuMode;
    // Test hook: pretend no adapter exists (this is how the `auto` -> SDL fallback is tested on
    // a machine that has a GPU). `wgpu` / `wgpu-gl` then fail, `auto` falls back to SDL mode.
    if efeengine_platform::env::var_os("EFE_TEST_NO_WGPU").ok().flatten().is_some_and(|v| !v.is_empty() && v != "0") {
        return Err("no wgpu adapter (forced by EFE_TEST_NO_WGPU)".to_string());
    }
    let sets: &[(wgpu::Backends, &str)] = match GpuMode::effective() {
        GpuMode::Auto | GpuMode::Wgpu => &[(wgpu::Backends::PRIMARY, "Vulkan/Metal/DX12"), (wgpu::Backends::GL, "GL")],
        GpuMode::WgpuGl => &[(wgpu::Backends::GL, "GL")],
        GpuMode::Sdl => return Err("gpu mode \"sdl\" has no wgpu context".to_string()),
    };
    let mut errors = Vec::new();
    for &(backends, name) in sets {
        // The GL backend needs the platform display (Wayland / X11) when the instance is
        // created, to make its EGL display; the others do not use it.
        let desc = if backends.contains(wgpu::Backends::GL) {
            use raw_window_handle::HasDisplayHandle;
            match window.display_handle() {
                Ok(h) => wgpu::InstanceDescriptor::new_with_display_handle(Box::new(DisplayOwner(h.as_raw()))),
                Err(e) => return Err(format!("no display handle for GL: {e}")),
            }
        } else {
            wgpu::InstanceDescriptor::new_without_display_handle()
        };
        let instance = Instance::new(wgpu::InstanceDescriptor { backends, ..desc });
        let attempt = match create_surface(&instance, window) {
            Ok(surface) => {
                #[cfg(not(target_os = "android"))]
                let raw = &surface;
                #[cfg(target_os = "android")]
                let raw = &surface.surface;
                request_adapter(&instance, raw).await.map(|a| (surface, a))
            }
            Err(e) => Err(e),
        };
        match attempt {
            Ok((surface, adapter)) => return Ok((instance, surface, adapter)),
            Err(e) => {
                crate::global_warn(&format!("graphics backend set {name} unavailable: {e}"));
                errors.push(format!("{name}: {e}"));
            }
        }
    }
    Err(format!("no usable graphics backend ({})", errors.join("; ")))
}

/// Pick WebGPU or WebGL2 per the startup config's `graphicsBackend`.
/// This must be decided before the canvas gets a context: a canvas that has a
/// WebGPU context can never get a WebGL one, so a fallback after the fact is impossible.
#[cfg(target_arch = "wasm32")]
async fn web_instance() -> Instance {
    use crate::config::{GraphicsBackend, startup_config};

    let gl_only = || {
        Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::GL, ..wgpu::InstanceDescriptor::new_without_display_handle() })
    };
    let choice = startup_config().graphics_backend;
    if choice == GraphicsBackend::Webgl || (choice == GraphicsBackend::Auto && is_desktop_linux_browser()) {
        return gl_only();
    }
    // Drops BROWSER_WEBGPU when `navigator.gpu` is missing or gives no adapter.
    wgpu::util::new_instance_with_webgpu_detection(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    })
    .await
}

/// Desktop Linux (not Android / ChromeOS), from the user agent.
#[cfg(target_arch = "wasm32")]
fn is_desktop_linux_browser() -> bool {
    let Some(ua) = web_sys::window().and_then(|w| w.navigator().user_agent().ok()) else {
        return false;
    };
    ua.contains("Linux") && !ua.contains("Android") && !ua.contains("CrOS")
}

fn create_surface(instance: &Instance, window: &GameWindowManager) -> Result<MainSurface, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let canvas = window
            .canvas(WindowId::MAIN)
            .ok_or_else(|| format!("canvas element with id \"{}\" not found (or not a <canvas>)", window.canvas_id()))?;
        instance.create_surface(wgpu::SurfaceTarget::Canvas(canvas)).map_err(|e| format!("could not create surface: {e}"))
    }
    #[cfg(target_os = "android")]
    {
        super::android_surface::AndroidSurface::create(instance, window.sdl_window_ptr(WindowId::MAIN))?
            .ok_or_else(|| "no native window".to_string())
    }
    // SAFETY: both handles are of the live main window. The surface is returned to
    // `GpuContext::new`, which stores it with a keep-alive of that window, declared after it.
    #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
    unsafe {
        // wgpu 30 wants the display handle either on the instance or on the surface target
        // (`SurfaceTargetUnsafe::from_window` leaves it empty, which fails on Wayland / X11).
        // The SDL display is not `Send + Sync + 'static`, so it is passed per surface.
        use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
        let raw_window_handle = window.window_handle().map_err(|e| format!("no window handle: {e}"))?.as_raw();
        let raw_display_handle = window.display_handle().map_err(|e| format!("no display handle: {e}"))?.as_raw();
        let target = wgpu::SurfaceTargetUnsafe::RawHandle { raw_display_handle: Some(raw_display_handle), raw_window_handle };
        instance.create_surface_unsafe(target).map_err(|e| format!("could not create surface: {e}"))
    }
}

/// Scale factors that are not finite and positive count as 1.0.
pub(crate) fn sanitize_scale(s: f64) -> f32 {
    if s.is_finite() && s > 0.0 { s as f32 } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_side_suspends_and_non_zero_resumes_with_reconfigure() {
        assert_eq!(plan_resize((0, 0)), ResizePlan { suspended: true, reconfigure: false });
        assert_eq!(plan_resize((0, 600)), ResizePlan { suspended: true, reconfigure: false });
        assert_eq!(plan_resize((800, 0)), ResizePlan { suspended: true, reconfigure: false });
        assert_eq!(plan_resize((800, 600)), ResizePlan { suspended: false, reconfigure: true });
    }

    fn caps(modes: &[wgpu::PresentMode]) -> wgpu::SurfaceCapabilities {
        wgpu::SurfaceCapabilities {
            formats: vec![wgpu::TextureFormat::Bgra8Unorm],
            format_capabilities: Vec::new(),
            present_modes: modes.to_vec(),
            alpha_modes: vec![wgpu::CompositeAlphaMode::Opaque],
            usages: wgpu::TextureUsages::RENDER_ATTACHMENT,
        }
    }

    #[test]
    fn pick_present_mode_prefers_fifo() {
        use wgpu::PresentMode::*;
        // Fifo wins even though faster modes are listed first.
        assert_eq!(pick_present_mode(&caps(&[Immediate, Mailbox, Fifo])), Fifo);
        assert_eq!(pick_present_mode(&caps(&[Mailbox, Fifo, FifoRelaxed])), Fifo);
        assert_eq!(pick_present_mode(&caps(&[FifoRelaxed, Immediate, Fifo])), Fifo);
    }

    #[test]
    fn pick_present_mode_falls_back_to_first_without_fifo() {
        use wgpu::PresentMode::*;
        assert_eq!(pick_present_mode(&caps(&[Immediate, Mailbox])), Immediate);
        assert_eq!(pick_present_mode(&caps(&[FifoRelaxed])), FifoRelaxed);
    }

    #[test]
    fn pick_present_mode_empty_falls_back_to_fifo() {
        assert_eq!(pick_present_mode(&caps(&[])), wgpu::PresentMode::Fifo);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn parse_present_mode_is_case_insensitive() {
        use wgpu::PresentMode::*;
        assert_eq!(parse_present_mode("immediate"), Some(Immediate));
        assert_eq!(parse_present_mode("MAILBOX"), Some(Mailbox));
        assert_eq!(parse_present_mode("Fifo"), Some(Fifo));
        assert_eq!(parse_present_mode("fifoRelaxed"), Some(FifoRelaxed));
        assert_eq!(parse_present_mode("bogus"), None);
        assert_eq!(parse_present_mode(""), None);
    }

    #[test]
    fn base_limits_picks_webgl2_for_gl_without_compute_or_wasm() {
        use wgpu::{Backend, DownlevelFlags, Limits};
        assert_eq!(base_limits_for(Backend::Gl, DownlevelFlags::empty(), false), Limits::downlevel_webgl2_defaults());
        assert_eq!(base_limits_for(Backend::Gl, DownlevelFlags::COMPUTE_SHADERS, false), Limits::downlevel_defaults());
        assert_eq!(base_limits_for(Backend::Gl, DownlevelFlags::COMPUTE_SHADERS, true), Limits::downlevel_webgl2_defaults());
        assert_eq!(base_limits_for(Backend::Vulkan, DownlevelFlags::empty(), false), Limits::default());
        assert_eq!(base_limits_for(Backend::Metal, DownlevelFlags::COMPUTE_SHADERS, false), Limits::default());
    }
}
