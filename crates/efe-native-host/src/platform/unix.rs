//! Shared Unix helpers for symlink-safe single-read external loading, owner-only private
//! staging directories, and restricted `dlopen` (`RTLD_NOW | RTLD_LOCAL`).

use std::collections::hash_map::RandomState;
use std::fs::File;
use std::hash::{BuildHasher, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use efeengine_core::mods::ProviderError;
use efemod::native::{MAX_NATIVE_LIB_BYTES, blake3_hex};
use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, fchmod, fstat, mkdir, openat, unlinkat};
use rustix::io::Errno;
use rustix::process::geteuid;

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unpredictable_suffix() -> String {
    let seq = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mut h1 = RandomState::new().build_hasher();
    h1.write_u32(pid);
    h1.write_u64(seq);
    h1.write_u128(nanos);
    let a = h1.finish();
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(a.rotate_left(17));
    h2.write_u64(seq.wrapping_add(0x9e37_79b9_7f4a_7c15));
    let b = h2.finish();
    format!("{a:016x}{b:016x}")
}

fn read_bounded(file: &mut File, label: &str) -> Result<Vec<u8>, ProviderError> {
    let max_plus_one = MAX_NATIVE_LIB_BYTES.saturating_add(1);
    let mut bytes = Vec::new();
    file.by_ref()
        .take(max_plus_one)
        .read_to_end(&mut bytes)
        .map_err(|e| ProviderError::PrepareFailed(format!("failed reading {label}: {e}")))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_NATIVE_LIB_BYTES {
        return Err(ProviderError::PrepareFailed(format!("{label} exceeds maximum native library size ({MAX_NATIVE_LIB_BYTES} bytes)")));
    }
    Ok(bytes)
}

/// Reads `file` directly from `dir` without following symlinks and verifying it is a regular file.
pub(super) fn read_external_nofollow(dir: &Path, file: &str) -> Result<Vec<u8>, ProviderError> {
    let dir_fd = openat(CWD, dir, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
        .map_err(|e| ProviderError::PrepareFailed(format!("cannot open package folder `{}`: {e}", dir.display())))?;
    let fd = openat(&dir_fd, file, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK, Mode::empty()).map_err(|e| {
        if e == Errno::LOOP {
            ProviderError::PrepareFailed(format!("external native library `{file}` must not be a symlink"))
        } else {
            ProviderError::PrepareFailed(format!("cannot open external native library `{file}` beside package: {e}"))
        }
    })?;
    let st = fstat(&fd).map_err(|e| ProviderError::PrepareFailed(format!("cannot stat external native library `{file}`: {e}")))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(ProviderError::PrepareFailed(format!("external native library `{file}` is not a regular file")));
    }
    let mut f = File::from(fd);
    read_bounded(&mut f, &format!("external native library `{file}`"))
}

fn verify_private_dir_fd(fd: &OwnedFd, path: &Path) -> Result<(), ProviderError> {
    let st = fstat(fd).map_err(|e| ProviderError::PrepareFailed(format!("cannot stat private staging dir `{}`: {e}", path.display())))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::Directory {
        return Err(ProviderError::PrepareFailed(format!("private staging path `{}` is not a directory", path.display())));
    }
    let me = geteuid().as_raw();
    if st.st_uid != me {
        return Err(ProviderError::PrepareFailed(format!(
            "private staging dir `{}` is owned by uid {}, expected {me}",
            path.display(),
            st.st_uid
        )));
    }
    let mode = st.st_mode as u32;
    if mode & 0o077 != 0 {
        return Err(ProviderError::PrepareFailed(format!(
            "private staging dir `{}` has overly broad permissions (0{:o}, expected owner-only 0700)",
            path.display(),
            mode & 0o777
        )));
    }
    if mode & 0o700 != 0o700 {
        return Err(ProviderError::PrepareFailed(format!(
            "private staging dir `{}` lacks owner rwx permissions (0{:o})",
            path.display(),
            mode & 0o777
        )));
    }
    Ok(())
}

fn open_verified_private_dir(path: &Path) -> Result<OwnedFd, ProviderError> {
    let fd = openat(CWD, path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).map_err(|e| {
        if e == Errno::LOOP {
            ProviderError::PrepareFailed(format!("private staging dir `{}` must not be a symlink", path.display()))
        } else {
            ProviderError::PrepareFailed(format!("cannot open private staging dir `{}`: {e}", path.display()))
        }
    })?;
    verify_private_dir_fd(&fd, path)?;
    Ok(fd)
}

fn choose_private_base_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR") {
        let p = PathBuf::from(xdg);
        if p.is_absolute() && open_verified_private_dir(&p).is_ok() {
            return p;
        }
    }
    std::env::temp_dir()
}

/// Opens or lazily creates the verified owner-only staging directory (`0o700`).
pub(super) fn ensure_private_dir(
    explicit_dir: Option<&Path>,
    cached_dir: &Mutex<Option<PathBuf>>,
) -> Result<(PathBuf, OwnedFd), ProviderError> {
    if let Some(dir) = explicit_dir {
        match mkdir(dir, Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => {
                return Err(ProviderError::PrepareFailed(format!("cannot create private staging dir `{}`: {e}", dir.display())));
            }
        }
        let fd = open_verified_private_dir(dir)?;
        return Ok((dir.to_path_buf(), fd));
    }

    let mut guard =
        cached_dir.lock().map_err(|_| ProviderError::PrepareFailed("private staging directory lock is poisoned".to_string()))?;
    if let Some(existing) = guard.as_deref() {
        let fd = open_verified_private_dir(existing)?;
        return Ok((existing.to_path_buf(), fd));
    }

    let base = choose_private_base_dir();
    let uid = geteuid().as_raw();
    let pid = std::process::id();
    for _ in 0..16 {
        let candidate = base.join(format!("efe-native-{uid}-{pid}-{}", unpredictable_suffix()));
        match mkdir(&candidate, Mode::from_raw_mode(0o700)) {
            Ok(()) => {
                let fd = open_verified_private_dir(&candidate)?;
                *guard = Some(candidate.clone());
                return Ok((candidate, fd));
            }
            Err(Errno::EXIST) => {}
            Err(e) => {
                return Err(ProviderError::PrepareFailed(format!("cannot create private staging dir under `{}`: {e}", base.display())));
            }
        }
    }
    Err(ProviderError::PrepareFailed(format!("could not allocate a unique private staging directory under `{}`", base.display())))
}

/// Writes `bytes` into an owner-only content-addressed file (`0o500`) inside a verified `0o700`
/// staging directory, then re-opens it read-only with `O_NOFOLLOW`, validates metadata (`uid`,
/// `nlink == 1`, no group/other write bits, exact size), and re-hashes the opened file descriptor.
///
/// Returns `(full_path, read_only_fd)` so callers can either load `/proc/self/fd/<fd>` (Linux) or
/// pass `full_path` while holding `read_only_fd` (macOS).
pub(super) fn stage_in_private_dir(
    explicit_dir: Option<&Path>,
    cached_dir: &Mutex<Option<PathBuf>>,
    hash_hex: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<(PathBuf, File), ProviderError> {
    use std::io::Write;

    let (dir_path, dir_fd) = ensure_private_dir(explicit_dir, cached_dir)?;
    let file_name = format!("{hash_hex}{ext}");
    let full_path = dir_path.join(&file_name);

    match openat(
        &dir_fd,
        file_name.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    ) {
        Ok(writer_fd) => {
            let mut writer = File::from(writer_fd);
            let res = writer
                .write_all(bytes)
                .map_err(|e| ProviderError::PrepareFailed(format!("failed writing staged native image `{}`: {e}", full_path.display())))
                .and_then(|()| {
                    writer.sync_all().map_err(|e| {
                        ProviderError::PrepareFailed(format!("failed syncing staged native image `{}`: {e}", full_path.display()))
                    })
                })
                .and_then(|()| {
                    fchmod(&writer, Mode::from_raw_mode(0o500)).map_err(|e| {
                        ProviderError::PrepareFailed(format!(
                            "failed restricting permissions on staged image `{}`: {e}",
                            full_path.display()
                        ))
                    })
                });
            if let Err(err) = res {
                drop(writer);
                let _ = unlinkat(&dir_fd, file_name.as_str(), AtFlags::empty());
                return Err(err);
            }
        }
        Err(Errno::EXIST) => {
            // Never trust an already-present file blindly: the read-only verification below checks
            // symlink, ownership, hard-link count, permissions, size, and BLAKE3 digest.
        }
        Err(e) => {
            return Err(ProviderError::PrepareFailed(format!("cannot create staged native image `{}`: {e}", full_path.display())));
        }
    }

    let ro_fd = openat(&dir_fd, file_name.as_str(), OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).map_err(|e| {
        if e == Errno::LOOP {
            ProviderError::PrepareFailed(format!("staged native image `{}` must not be a symlink", full_path.display()))
        } else {
            ProviderError::PrepareFailed(format!("cannot reopen staged native image `{}`: {e}", full_path.display()))
        }
    })?;
    let st = fstat(&ro_fd)
        .map_err(|e| ProviderError::PrepareFailed(format!("cannot stat staged native image `{}`: {e}", full_path.display())))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(ProviderError::PrepareFailed(format!("staged native image `{}` is not a regular file", full_path.display())));
    }
    let me = geteuid().as_raw();
    if st.st_uid != me {
        return Err(ProviderError::PrepareFailed(format!(
            "staged native image `{}` is owned by uid {}, expected {me}",
            full_path.display(),
            st.st_uid
        )));
    }
    if st.st_nlink != 1 {
        return Err(ProviderError::PrepareFailed(format!(
            "staged native image `{}` has unexpected link count {} (expected 1)",
            full_path.display(),
            st.st_nlink
        )));
    }
    let mode = st.st_mode as u32;
    if mode & 0o7277 != 0 {
        return Err(ProviderError::PrepareFailed(format!(
            "staged native image `{}` has writable, special, or shared permissions (0{:o}, expected 0500)",
            full_path.display(),
            mode & 0o7777
        )));
    }
    let expected_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let actual_len = u64::try_from(st.st_size).unwrap_or(u64::MAX);
    if actual_len != expected_len {
        return Err(ProviderError::PrepareFailed(format!(
            "staged native image `{}` size mismatch: expected {expected_len}, found {actual_len}",
            full_path.display()
        )));
    }

    let mut ro_file = File::from(ro_fd);
    let readback = read_bounded(&mut ro_file, &format!("staged native image `{}`", full_path.display()))?;
    let found_hex = blake3_hex(&readback);
    if found_hex != hash_hex {
        return Err(ProviderError::PrepareFailed(format!(
            "staged native image `{}` hash mismatch: expected {hash_hex}, found {found_hex}",
            full_path.display()
        )));
    }
    Ok((full_path, ro_file))
}

/// Opens a dynamic library using an explicit absolute path (never a bare name or search path)
/// with `RTLD_NOW | RTLD_LOCAL`.
pub(super) fn open_via_libloading(abs_path: &Path) -> Result<Library, ProviderError> {
    if !abs_path.is_absolute() {
        return Err(ProviderError::InvalidRequest(format!("refusing to load non-absolute library path `{}`", abs_path.display())));
    }
    // SAFETY: Caller has verified the target, binary header, content hash, and staging invariants;
    // the path is absolute and `RTLD_NOW | RTLD_LOCAL` avoids lazy binding and global symbol export.
    // Library constructors can still run once opened (accepted under explicit `NativeMode::InProcess` consent).
    unsafe { Library::open(Some(abs_path), RTLD_NOW | RTLD_LOCAL) }
        .map_err(|e| ProviderError::PrepareFailed(format!("failed to load native library `{}`: {e}", abs_path.display())))
}
