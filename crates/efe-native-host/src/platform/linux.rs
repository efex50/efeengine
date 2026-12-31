//! Linux staging and loading: sealed `memfd` opened via `/proc/self/fd/<fd>`, with fallback to
//! the owner-only private directory only when `memfd_create` itself is refused before opening.

use std::fs::File;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use efeengine_core::mods::ProviderError;
use libloading::os::unix::Library;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, fcntl_get_seals, fstat, memfd_create};
use rustix::io::Errno;

use super::unix;
use crate::loader::StagingMode;

enum MemfdAttempt {
    Opened(Library, File),
    Unavailable,
}

fn try_open_sealed_memfd(hash_hex: &str, bytes: &[u8]) -> Result<MemfdAttempt, ProviderError> {
    let label = format!("efe-native-{}", hash_hex.get(..16).unwrap_or(hash_hex));
    let fd = match memfd_create(label.as_str(), MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::EXEC) {
        Ok(fd) => fd,
        // Kernels before 6.3 reject `MFD_EXEC` with `EINVAL`.
        Err(Errno::INVAL) => match memfd_create(label.as_str(), MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING) {
            Ok(fd) => fd,
            Err(Errno::NOSYS | Errno::INVAL | Errno::PERM | Errno::ACCESS) => return Ok(MemfdAttempt::Unavailable),
            Err(e) => return Err(ProviderError::PrepareFailed(format!("memfd_create failed: {e}"))),
        },
        Err(Errno::NOSYS | Errno::PERM | Errno::ACCESS) => return Ok(MemfdAttempt::Unavailable),
        Err(e) => return Err(ProviderError::PrepareFailed(format!("memfd_create failed: {e}"))),
    };

    let mut file = File::from(fd);
    file.write_all(bytes).map_err(|e| ProviderError::PrepareFailed(format!("failed writing native image to memfd: {e}")))?;

    let required_seals = SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL;
    fcntl_add_seals(&file, required_seals).map_err(|e| ProviderError::PrepareFailed(format!("failed sealing native image memfd: {e}")))?;
    let active_seals = fcntl_get_seals(&file).map_err(|e| ProviderError::PrepareFailed(format!("failed checking memfd seals: {e}")))?;
    if !active_seals.contains(required_seals) {
        return Err(ProviderError::PrepareFailed("native image memfd did not retain all required write/resize seals".to_string()));
    }

    // If `vm.memfd_noexec = 2` stripped execute rights at creation time, fall back before calling `dlopen`.
    let st = fstat(&file).map_err(|e| ProviderError::PrepareFailed(format!("failed stating native image memfd: {e}")))?;
    if (st.st_mode as u32) & 0o100 == 0 {
        return Ok(MemfdAttempt::Unavailable);
    }

    let proc_path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
    let lib = unix::open_via_libloading(&proc_path)?;
    // Return `file` so the caller pins it forever alongside `lib`: glibc keys `dlopen` lookups by
    // the pathname `/proc/self/fd/<fd>`, so recycling the fd number would alias a later library.
    Ok(MemfdAttempt::Opened(lib, file))
}

pub(super) fn stage_and_open(
    mode: StagingMode,
    explicit_dir: Option<&Path>,
    cached_dir: &Mutex<Option<PathBuf>>,
    hash_hex: &str,
    bytes: &[u8],
) -> Result<(Library, File), ProviderError> {
    if mode == StagingMode::Auto {
        match try_open_sealed_memfd(hash_hex, bytes)? {
            MemfdAttempt::Opened(lib, file) => return Ok((lib, file)),
            MemfdAttempt::Unavailable => {}
        }
    }
    let (_full_path, ro_file) = unix::stage_in_private_dir(explicit_dir, cached_dir, hash_hex, ".so", bytes)?;
    // Open through `/proc/self/fd/<fd>` so the kernel loads the exact inode that was verified and
    // re-hashed above, rather than re-walking the directory pathname. Keep `ro_file` open forever
    // so its fd number cannot be recycled under glibc's `dlopen` path cache.
    let proc_path = PathBuf::from(format!("/proc/self/fd/{}", ro_file.as_raw_fd()));
    let lib = unix::open_via_libloading(&proc_path)?;
    Ok((lib, ro_file))
}
