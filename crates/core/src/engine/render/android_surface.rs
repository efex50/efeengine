//! Android native window lifetime for wgpu surfaces.
//!
//! The Java UI thread may release SDL's `ANativeWindow` at any time before the engine hears about
//! the pause. Each surface acquires its own `ANativeWindow` reference while holding SDL's property
//! lock and drops the `wgpu::Surface` before releasing that reference.

use std::ffi::c_void;
use std::ptr::NonNull;

use raw_window_handle::{AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle};
use sdl3_sys::properties::{SDL_GetPointerProperty, SDL_LockProperties, SDL_UnlockProperties};
use sdl3_sys::video::{SDL_GetWindowProperties, SDL_PROP_WINDOW_ANDROID_WINDOW_POINTER, SDL_Window};
use wgpu::{Device, ErrorFilter, Instance, Surface, SurfaceConfiguration, SurfaceTargetUnsafe};

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_acquire(window: *mut c_void);
    fn ANativeWindow_release(window: *mut c_void);
}

struct NativeWindow(NonNull<c_void>);

impl NativeWindow {
    fn acquire(window: *mut SDL_Window) -> Option<Self> {
        if window.is_null() {
            return None;
        }
        // SAFETY: `window` is a live non-null `SDL_Window*` on the main thread. SDL locks the same
        // properties before clearing `SDL_PROP_WINDOW_ANDROID_WINDOW_POINTER` and releasing its
        // reference, so a non-null pointer remains alive until `ANativeWindow_acquire` completes.
        unsafe {
            let props = SDL_GetWindowProperties(window);
            if props == 0 || !SDL_LockProperties(props) {
                return None;
            }
            let ptr = NonNull::new(SDL_GetPointerProperty(props, SDL_PROP_WINDOW_ANDROID_WINDOW_POINTER, std::ptr::null_mut()));
            if let Some(p) = ptr {
                ANativeWindow_acquire(p.as_ptr());
            }
            SDL_UnlockProperties(props);
            ptr.map(Self)
        }
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        // SAFETY: paired with `ANativeWindow_acquire` in `NativeWindow::acquire`.
        unsafe { ANativeWindow_release(self.0.as_ptr()) };
    }
}

/// A wgpu surface paired with its own `ANativeWindow` reference.
/// Field order matters: `surface` must drop before `_window`.
pub(crate) struct AndroidSurface {
    pub(crate) surface: Surface<'static>,
    _window: NativeWindow,
}

impl AndroidSurface {
    /// Create a surface on `instance` from `window`'s current `ANativeWindow`, or `Ok(None)`
    /// when the window currently has no native surface.
    pub(crate) fn create(instance: &Instance, window: *mut SDL_Window) -> Result<Option<Self>, String> {
        let Some(native) = NativeWindow::acquire(window) else {
            return Ok(None);
        };
        let target = SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Android(AndroidDisplayHandle::new())),
            raw_window_handle: RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(native.0)),
        };
        // SAFETY: `native` owns a live `ANativeWindow` reference and is stored after `surface`,
        // so it outlives `surface`.
        let surface = unsafe { instance.create_surface_unsafe(target) }.map_err(|e| format!("could not create surface: {e}"))?;
        Ok(Some(Self { surface, _window: native }))
    }

    /// Configure for `config`; an error means the native window went away meanwhile.
    pub(crate) fn configure(&self, device: &Device, config: &SurfaceConfiguration) -> Result<(), String> {
        guarded(device, || self.surface.configure(device, config))
    }
}

/// Run a surface operation. The UI thread can abandon the native window in the middle of it; wgpu
/// reports that as an uncaptured error, which panics. Here it is an `Err`: drop the surface.
pub(crate) fn guarded<T>(device: &Device, op: impl FnOnce() -> T) -> Result<T, String> {
    let internal = device.push_error_scope(ErrorFilter::Internal);
    let validation = device.push_error_scope(ErrorFilter::Validation);
    let out = op();
    let error = pollster::block_on(validation.pop());
    let error = pollster::block_on(internal.pop()).or(error);
    error.map_or(Ok(out), |e| Err(e.to_string()))
}
