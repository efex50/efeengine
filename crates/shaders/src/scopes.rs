//! Non-blocking error-scoped shader module and pipeline compilation helpers for wgpu.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use efeengine_core::wgpu;

type ScopeFuture = Pin<Box<dyn Future<Output = Option<wgpu::Error>>>>;
type InfoFuture = Pin<Box<dyn Future<Output = wgpu::CompilationInfo>>>;

/// Nested wgpu error scopes (`Internal`, `OutOfMemory`, `Validation`) pushed together and ready to
/// pop in reverse order.
pub struct ErrorScopes {
    internal: wgpu::ErrorScopeGuard,
    oom: wgpu::ErrorScopeGuard,
    validation: wgpu::ErrorScopeGuard,
}

impl ErrorScopes {
    /// Push `Internal`, `OutOfMemory` and `Validation` error scopes on `device`.
    pub fn push(device: &wgpu::Device) -> Self {
        Self {
            internal: device.push_error_scope(wgpu::ErrorFilter::Internal),
            oom: device.push_error_scope(wgpu::ErrorFilter::OutOfMemory),
            validation: device.push_error_scope(wgpu::ErrorFilter::Validation),
        }
    }

    /// Pop the scopes in reverse order (`Validation`, `OutOfMemory`, `Internal`) and optionally
    /// capture compilation info from `info_module`.
    pub fn pop(self, info_module: Option<&wgpu::ShaderModule>) -> ScopedCompilation {
        let validation = self.validation.pop();
        let oom = self.oom.pop();
        let internal = self.internal.pop();
        let info = info_module.map(|m| Box::pin(m.get_compilation_info()) as InfoFuture);
        ScopedCompilation {
            validation: Some(Box::pin(validation)),
            oom: Some(Box::pin(oom)),
            internal: Some(Box::pin(internal)),
            info,
            errors: Vec::new(),
        }
    }
}

/// Polls popped error-scope and compilation-info futures without blocking the calling thread.
pub struct ScopedCompilation {
    validation: Option<ScopeFuture>,
    oom: Option<ScopeFuture>,
    internal: Option<ScopeFuture>,
    info: Option<InfoFuture>,
    errors: Vec<String>,
}

impl ScopedCompilation {
    /// Poll every remaining future once using a no-op waker.
    ///
    /// Returns `Some(errors)` once all futures have resolved (empty on success), or `None` while
    /// at least one future is still pending.
    pub fn poll(&mut self) -> Option<Vec<String>> {
        if let Some(ref mut f) = self.validation
            && let Poll::Ready(res) = poll_future(f)
        {
            if let Some(err) = res {
                self.errors.push(err.to_string());
            }
            self.validation = None;
        }
        if let Some(ref mut f) = self.oom
            && let Poll::Ready(res) = poll_future(f)
        {
            if let Some(err) = res {
                self.errors.push(err.to_string());
            }
            self.oom = None;
        }
        if let Some(ref mut f) = self.internal
            && let Poll::Ready(res) = poll_future(f)
        {
            if let Some(err) = res {
                self.errors.push(err.to_string());
            }
            self.internal = None;
        }
        if let Some(ref mut f) = self.info
            && let Poll::Ready(info) = poll_future(f)
        {
            for msg in info.messages {
                if msg.message_type == wgpu::CompilationMessageType::Error {
                    self.errors.push(msg.message);
                }
            }
            self.info = None;
        }

        if self.validation.is_none() && self.oom.is_none() && self.internal.is_none() && self.info.is_none() {
            Some(std::mem::take(&mut self.errors))
        } else {
            None
        }
    }
}

/// Create a WGSL shader module using the safe checked path (`Device::create_shader_module`).
pub fn create_shader_module(device: &wgpu::Device, label: &str, wgsl: &str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(wgsl.into()) })
}

/// Poll a boxed future once without blocking.
pub fn poll_future<T>(fut: &mut Pin<Box<dyn Future<Output = T>>>) -> Poll<T> {
    let mut cx = Context::from_waker(Waker::noop());
    fut.as_mut().poll(&mut cx)
}

/// Join error messages with `"; "` and truncate on a UTF-8 character boundary to `max_bytes`.
pub fn format_errors(errors: &[String], max_bytes: usize) -> String {
    truncate_utf8(&errors.join("; "), max_bytes)
}

/// Truncate `text` on a UTF-8 character boundary to at most `max_bytes`, appending `"..."` when
/// shortened and `max_bytes` can fit it.
pub fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    const ELLIPSIS: &str = "...";
    if max_bytes <= ELLIPSIS.len() {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_owned();
    }
    let mut end = max_bytes - ELLIPSIS.len();
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + ELLIPSIS.len());
    out.push_str(&text[..end]);
    out.push_str(ELLIPSIS);
    out
}
