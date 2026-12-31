//! Platform-specific single-read external loading, private staging, and dynamic library opening.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use efeengine_core::mods::ProviderError;
use efemod::native::NativePlatform;

use crate::loader::StagingMode;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(unix)]
mod unix;
#[cfg(target_os = "windows")]
mod windows;

/// Opaque pinned handle to an opened OS dynamic library.
///
/// The backing `libloading` handle is stored permanently in `image::global_registry()` so
/// `dlclose` / `FreeLibrary` is never called.
pub(crate) struct OpenedLibrary {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    inner: libloading::os::unix::Library,
    /// On Linux, keep the memfd or verified read-only file descriptor alive forever alongside the
    /// pinned library handle. If it were closed right after `dlopen("/proc/self/fd/<fd>")`, the
    /// kernel could recycle that fd number for a later library and glibc's `dlopen` path cache
    /// could mistakenly return the earlier image!
    #[cfg(target_os = "linux")]
    _backing_file: std::fs::File,
    #[cfg(target_os = "windows")]
    inner: libloading::os::windows::Library,
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    _unsupported: (),
}

impl OpenedLibrary {
    /// Looks up a C symbol by null-terminated UTF-8 name and copies it out.
    ///
    /// # Safety
    /// The caller must ensure `T` matches the exact C signature of `symbol` and that `self` stays
    /// mapped for as long as the copied symbol is used.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    pub(crate) unsafe fn get_symbol<T: Copy>(&self, symbol: &[u8]) -> Result<T, libloading::Error> {
        // SAFETY: Caller guarantees `T` matches the exported C symbol signature and `self` remains mapped.
        let sym = unsafe { self.inner.get::<T>(symbol)? };
        Ok(*sym)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    pub(crate) unsafe fn get_symbol<T: Copy>(&self, _symbol: &[u8]) -> Result<T, String> {
        Err("native mod loading is not supported on this platform".to_string())
    }
}

/// Reads an external native library once from directly beside its `.efmod`, without following
/// symlinks, and verifies its exact size and BLAKE3 hash against `entry` and `approved_hash`.
pub(crate) fn read_external_once(dir: &Path, entry: &NativePlatform, approved_hash: [u8; 32]) -> Result<Vec<u8>, ProviderError> {
    let file = match &entry.library {
        efemod::native::LibraryLocation::External { file } => file.as_str(),
        efemod::native::LibraryLocation::Embedded { path } => {
            return Err(ProviderError::InvalidRequest(format!("platform `{}` is embedded at `{path}`, not external", entry.target)));
        }
    };
    efemod::native::validate_library_filename(file)
        .map_err(|reason| ProviderError::InvalidRequest(format!("bad external native library filename `{file}`: {reason}")))?;
    let expected_hex = blake3::Hash::from_bytes(approved_hash).to_hex().to_string();
    if entry.hash != expected_hex {
        return Err(ProviderError::InvalidRequest(format!(
            "external library `{file}` hash mismatch: approved {expected_hex}, manifest {}",
            entry.hash
        )));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let bytes = unix::read_external_nofollow(dir, file)?;
    #[cfg(target_os = "windows")]
    let bytes = windows::read_external_nofollow(dir, file)?;
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let bytes: Vec<u8> = {
        let _ = dir;
        return Err(crate::target::host_target()
            .err()
            .unwrap_or_else(|| ProviderError::PrepareFailed("native mod loading is not supported on this platform".to_string())));
    };

    efemod::native::verify_external_library(entry, &bytes).map_err(|e| ProviderError::PrepareFailed(e.to_string()))?;
    Ok(bytes)
}

/// Stages already-verified `bytes` into an immutable private image and opens it with restricted
/// OS dynamic-loader flags (never by bare name or search path).
pub(crate) fn stage_and_open(
    mode: StagingMode,
    explicit_dir: Option<&Path>,
    cached_dir: &Mutex<Option<PathBuf>>,
    hash_hex: &str,
    bytes: &[u8],
) -> Result<OpenedLibrary, ProviderError> {
    #[cfg(target_os = "linux")]
    {
        let (lib, backing_file) = linux::stage_and_open(mode, explicit_dir, cached_dir, hash_hex, bytes)?;
        Ok(OpenedLibrary { inner: lib, _backing_file: backing_file })
    }
    #[cfg(target_os = "macos")]
    {
        let _ = mode;
        let lib = macos::stage_and_open(explicit_dir, cached_dir, hash_hex, bytes)?;
        Ok(OpenedLibrary { inner: lib })
    }
    #[cfg(target_os = "windows")]
    {
        let _ = mode;
        let lib = windows::stage_and_open(explicit_dir, cached_dir, hash_hex, bytes)?;
        Ok(OpenedLibrary { inner: lib })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (mode, explicit_dir, cached_dir, hash_hex, bytes);
        Err(crate::target::host_target()
            .err()
            .unwrap_or_else(|| ProviderError::PrepareFailed("native mod loading is not supported on this platform".to_string())))
    }
}
