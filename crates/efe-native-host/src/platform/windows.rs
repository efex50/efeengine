//! Windows symlink-safe single-read loading, owner-only protected-DACL staging, and restricted
//! `LoadLibraryExW` (`LOAD_LIBRARY_SEARCH_SYSTEM32`).
//!
//! # Remaining platform limitation
//! Windows has no `LoadLibrary`-from-handle API: `LoadLibraryExW` resolves a pathname. To close
//! the content-swap window on NTFS, the loader re-opens the staged file with `GENERIC_READ`,
//! `FILE_SHARE_READ` only (blocking concurrent writers, deletes, and renames), and
//! `FILE_FLAG_OPEN_REPARSE_POINT`, re-hashes from that locked handle, and holds it open while
//! calling `LoadLibraryExW`. A process running as the same OS user (or administrator) can still
//! tamper with process memory or files under its own identity, filesystems that ignore share
//! modes are not protected by sharing locks, and transitive system DLLs in `System32` /
//! KnownDLLs are trusted rather than hashed (S5).

use std::collections::hash_map::RandomState;
use std::ffi::OsStr;
use std::fs::File;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use efeengine_core::mods::ProviderError;
use efemod::native::{MAX_NATIVE_LIB_BYTES, blake3_hex};
use libloading::os::windows::{LOAD_LIBRARY_SEARCH_SYSTEM32, Library};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_TYPE_DISK, GetFileInformationByHandle, GetFileType,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn to_wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

struct OwnedLocalMem(*mut core::ffi::c_void);

impl Drop for OwnedLocalMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by a Win32 API documented to require `LocalFree`.
            unsafe { LocalFree(self.0) };
        }
    }
}

struct OwnedRawHandle(HANDLE);

impl Drop for OwnedRawHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is an owned Win32 kernel handle not yet moved into `std::fs::File`.
            unsafe { CloseHandle(self.0) };
        }
    }
}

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

fn wide_nul_to_string(ptr: *const u16) -> Result<String, ProviderError> {
    if ptr.is_null() {
        return Err(ProviderError::PrepareFailed("Win32 SID string pointer was null".to_string()));
    }
    let mut len = 0usize;
    // SAFETY: `ConvertSidToStringSidW` returns a NUL-terminated UTF-16 string.
    while unsafe { *ptr.add(len) } != 0 {
        len = len.saturating_add(1);
    }
    // SAFETY: `len` stops at the terminating NUL returned by `ConvertSidToStringSidW`.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16(slice).map_err(|e| ProviderError::PrepareFailed(format!("invalid UTF-16 SID string: {e}")))
}

fn owner_only_security_descriptor() -> Result<OwnedLocalMem, ProviderError> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `token` is a valid output slot.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 {
        return Err(ProviderError::PrepareFailed("OpenProcessToken failed for owner-only staging dir".to_string()));
    }
    let token_guard = OwnedRawHandle(token);

    let mut needed = 0u32;
    // SAFETY: First call queries required buffer size with null pointer and length 0.
    unsafe { GetTokenInformation(token_guard.0, TokenUser, ptr::null_mut(), 0, &mut needed) };
    if needed == 0 || needed > 4096 {
        return Err(ProviderError::PrepareFailed("GetTokenInformation(TokenUser) returned invalid size".to_string()));
    }
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: `buf` is 8-byte aligned and holds at least `needed` bytes.
    let ok = unsafe { GetTokenInformation(token_guard.0, TokenUser, buf.as_mut_ptr().cast(), needed, &mut needed) };
    if ok == 0 {
        return Err(ProviderError::PrepareFailed("GetTokenInformation(TokenUser) failed".to_string()));
    }
    // SAFETY: `GetTokenInformation(TokenUser)` populated a valid `TOKEN_USER` at the start of `buf`.
    let user_sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut sid_str_ptr: *mut u16 = ptr::null_mut();
    // SAFETY: `user_sid` points into `buf` which stays alive for this call.
    let ok = unsafe { ConvertSidToStringSidW(user_sid, &mut sid_str_ptr) };
    if ok == 0 {
        return Err(ProviderError::PrepareFailed("ConvertSidToStringSidW failed".to_string()));
    }
    let _sid_mem = OwnedLocalMem(sid_str_ptr.cast());
    let sid_str = wide_nul_to_string(sid_str_ptr)?;

    // Protected DACL granting full access only to the current user (inheritable by staged files).
    let sddl = format!("D:P(A;OICI;GA;;;{sid_str})");
    let sddl_w = to_wide(OsStr::new(&sddl));
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `sddl_w` is NUL-terminated UTF-16; `sd` is allocated by Windows and freed via `OwnedLocalMem`.
    let ok = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl_w.as_ptr(), SDDL_REVISION_1, &mut sd, ptr::null_mut()) };
    if ok == 0 || sd.is_null() {
        return Err(ProviderError::PrepareFailed("ConvertStringSecurityDescriptorToSecurityDescriptorW failed".to_string()));
    }
    Ok(OwnedLocalMem(sd))
}

fn verify_disk_regular_no_reparse(handle: HANDLE, label: &str, require_single_link: bool) -> Result<u64, ProviderError> {
    // SAFETY: `handle` is an open Win32 file handle.
    if unsafe { GetFileType(handle) } != FILE_TYPE_DISK {
        return Err(ProviderError::PrepareFailed(format!("{label} is not a regular disk file")));
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `handle` is open and `info` is a valid output struct.
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(ProviderError::PrepareFailed(format!("cannot inspect {label}")));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(ProviderError::PrepareFailed(format!("{label} must not be a symlink or reparse point")));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Err(ProviderError::PrepareFailed(format!("{label} is a directory, not a file")));
    }
    if require_single_link && info.nNumberOfLinks != 1 {
        return Err(ProviderError::PrepareFailed(format!("{label} has unexpected link count {} (expected 1)", info.nNumberOfLinks)));
    }
    let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
    Ok(size)
}

fn read_bounded(file: &mut File, label: &str) -> Result<Vec<u8>, ProviderError> {
    let max_plus_one = MAX_NATIVE_LIB_BYTES.saturating_add(1);
    let mut bytes = Vec::new();
    Read::by_ref(file)
        .take(max_plus_one)
        .read_to_end(&mut bytes)
        .map_err(|e| ProviderError::PrepareFailed(format!("failed reading {label}: {e}")))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_NATIVE_LIB_BYTES {
        return Err(ProviderError::PrepareFailed(format!("{label} exceeds maximum native library size ({MAX_NATIVE_LIB_BYTES} bytes)")));
    }
    Ok(bytes)
}

fn open_readonly_locked_no_reparse(path: &Path, label: &str, require_single_link: bool) -> Result<File, ProviderError> {
    let wide = to_wide(path.as_os_str());
    // `FILE_SHARE_READ` only: blocks concurrent write, delete, and rename while held open.
    // SAFETY: `wide` is NUL-terminated UTF-16; returned handle is validated before wrapping.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ,
            ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return Err(ProviderError::PrepareFailed(format!("cannot open {label}: {}", std::io::Error::last_os_error())));
    }
    let guard = OwnedRawHandle(raw);
    let _ = verify_disk_regular_no_reparse(guard.0, label, require_single_link)?;
    let handle = guard.0;
    std::mem::forget(guard);
    // SAFETY: `handle` is a valid owned file handle whose ownership transfers to `File`.
    Ok(unsafe { File::from_raw_handle(handle) })
}

pub(super) fn read_external_nofollow(dir: &Path, file: &str) -> Result<Vec<u8>, ProviderError> {
    let path = dir.join(file);
    let mut f = open_readonly_locked_no_reparse(&path, &format!("external native library `{file}`"), false)?;
    read_bounded(&mut f, &format!("external native library `{file}`"))
}

fn choose_private_base_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let p = PathBuf::from(local);
        if p.is_absolute() {
            return p;
        }
    }
    std::env::temp_dir()
}

fn create_dir_with_owner_dacl(path: &Path, sa: &SECURITY_ATTRIBUTES) -> std::io::Result<()> {
    let wide = to_wide(path.as_os_str());
    // SAFETY: `wide` is NUL-terminated UTF-16 and `sa` points to a valid security descriptor.
    let ok = unsafe { CreateDirectoryW(wide.as_ptr(), sa) };
    if ok != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

fn verify_dir_not_reparse(path: &Path) -> Result<(), ProviderError> {
    let wide = to_wide(path.as_os_str());
    // SAFETY: `wide` is NUL-terminated UTF-16. `FILE_FLAG_BACKUP_SEMANTICS` is needed to open a directory handle.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ,
            ptr::null(),
            OPEN_EXISTING,
            0x0200_0000 | FILE_FLAG_OPEN_REPARSE_POINT, // FILE_FLAG_BACKUP_SEMANTICS
            ptr::null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return Err(ProviderError::PrepareFailed(format!("cannot open private staging dir `{}`", path.display())));
    }
    let _guard = OwnedRawHandle(raw);
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `raw` is open and `info` is a valid output struct.
    if unsafe { GetFileInformationByHandle(raw, &mut info) } == 0 {
        return Err(ProviderError::PrepareFailed(format!("cannot inspect private staging dir `{}`", path.display())));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(ProviderError::PrepareFailed(format!("private staging dir `{}` must not be a symlink or junction", path.display())));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(ProviderError::PrepareFailed(format!("private staging path `{}` is not a directory", path.display())));
    }
    Ok(())
}

fn ensure_private_dir(explicit_dir: Option<&Path>, cached_dir: &Mutex<Option<PathBuf>>) -> Result<PathBuf, ProviderError> {
    let sd = owner_only_security_descriptor()?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(core::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };

    if let Some(dir) = explicit_dir {
        match create_dir_with_owner_dacl(dir, &sa) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) => {}
            Err(e) => return Err(ProviderError::PrepareFailed(format!("cannot create private staging dir `{}`: {e}", dir.display()))),
        }
        verify_dir_not_reparse(dir)?;
        return Ok(dir.to_path_buf());
    }

    let mut guard =
        cached_dir.lock().map_err(|_| ProviderError::PrepareFailed("private staging directory lock is poisoned".to_string()))?;
    if let Some(existing) = guard.as_deref() {
        verify_dir_not_reparse(existing)?;
        return Ok(existing.to_path_buf());
    }

    let base = choose_private_base_dir();
    let pid = std::process::id();
    for _ in 0..16 {
        let candidate = base.join(format!("efe-native-{pid}-{}", unpredictable_suffix()));
        match create_dir_with_owner_dacl(&candidate, &sa) {
            Ok(()) => {
                verify_dir_not_reparse(&candidate)?;
                *guard = Some(candidate.clone());
                return Ok(candidate);
            }
            Err(e) if e.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) => continue,
            Err(e) => {
                return Err(ProviderError::PrepareFailed(format!("cannot create private staging dir under `{}`: {e}", base.display())));
            }
        }
    }
    Err(ProviderError::PrepareFailed(format!("could not allocate a unique private staging directory under `{}`", base.display())))
}

pub(super) fn stage_and_open(
    explicit_dir: Option<&Path>,
    cached_dir: &Mutex<Option<PathBuf>>,
    hash_hex: &str,
    bytes: &[u8],
) -> Result<Library, ProviderError> {
    let dir = ensure_private_dir(explicit_dir, cached_dir)?;
    let full_path = dir.join(format!("{hash_hex}.dll"));
    let wide = to_wide(full_path.as_os_str());
    let sd = owner_only_security_descriptor()?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(core::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };

    // Create exclusively with `share_mode = 0` so no other handle can observe or modify it while writing.
    // SAFETY: `wide` is NUL-terminated UTF-16 and `sa` points to a valid security descriptor.
    let raw = unsafe {
        CreateFileW(wide.as_ptr(), GENERIC_WRITE, 0, &sa, CREATE_NEW, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, ptr::null_mut())
    };
    if raw != INVALID_HANDLE_VALUE && !raw.is_null() {
        // SAFETY: `raw` is a newly created exclusive handle whose ownership transfers to `File`.
        let mut writer = unsafe { File::from_raw_handle(raw) };
        let res = writer
            .write_all(bytes)
            .map_err(|e| ProviderError::PrepareFailed(format!("failed writing staged native image `{}`: {e}", full_path.display())))
            .and_then(|()| {
                writer
                    .sync_all()
                    .map_err(|e| ProviderError::PrepareFailed(format!("failed syncing staged native image `{}`: {e}", full_path.display())))
            });
        drop(writer);
        if let Err(err) = res {
            let _ = std::fs::remove_file(&full_path);
            return Err(err);
        }
    } else {
        // SAFETY: Called immediately after `CreateFileW` returned `INVALID_HANDLE_VALUE`.
        let err = unsafe { GetLastError() };
        if err != ERROR_ALREADY_EXISTS {
            return Err(ProviderError::PrepareFailed(format!(
                "cannot create staged native image `{}`: win32 error {err}",
                full_path.display()
            )));
        }
    }

    // Re-open with `FILE_SHARE_READ` only (blocking writes/deletes/renames) and re-hash from this handle.
    let mut ro_file = open_readonly_locked_no_reparse(&full_path, &format!("staged native image `{}`", full_path.display()), true)?;
    let readback = read_bounded(&mut ro_file, &format!("staged native image `{}`", full_path.display()))?;
    let found_hex = blake3_hex(&readback);
    if found_hex != hash_hex {
        return Err(ProviderError::PrepareFailed(format!(
            "staged native image `{}` hash mismatch: expected {hash_hex}, found {found_hex}",
            full_path.display()
        )));
    }

    // Restrict transitive DLL resolution strictly to `%SystemRoot%\System32` (never CWD, PATH,
    // app dir, or the staging directory itself). `ro_file` stays locked open during loading.
    // SAFETY: Caller verified target, PE header, content hash, and exclusive read-only lock.
    let lib = unsafe { Library::load_with_flags(&full_path, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|e| ProviderError::PrepareFailed(format!("failed to load native library `{}`: {e}", full_path.display())))?;
    drop(ro_file);
    Ok(lib)
}
