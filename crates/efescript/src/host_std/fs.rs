//! Directory-handle-relative, race-resistant filesystem capability for `std.fs` (design §7.3).
//!
//! Paths are resolved by `cap-std` relative to an open handle of the root; nothing is checked by
//! name and opened afterwards. Links are followed only inside the root. The opened handle must be
//! a regular file before anything is truncated, written or read.

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use cap_std::ambient_authority;
use cap_std::fs::{Dir, File, OpenOptions};

/// `std.fs` status: the call is not allowed (no root, invalid/escaping path, special file, or cap exceeded).
pub(super) const DENIED: i32 = -2;
/// `std.fs` status: an I/O error.
pub(super) const IO_ERROR: i32 = -1;

/// Maximum bytes transferred by a single `std.fs` read or write.
pub const MAX_FS_OP_BYTES: usize = 1 << 20;
/// Maximum cumulative bytes transferred by `std.fs` across one host environment.
pub const MAX_FS_TOTAL_BYTES: u64 = 16 << 20;
/// Maximum path length accepted from guest memory before allocating.
pub const MAX_PATH_BYTES: usize = 4096;

/// Per-operation and cumulative byte caps for `std.fs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FsLimits {
    pub max_op_bytes: usize,
    pub max_total_bytes: u64,
}

impl Default for FsLimits {
    fn default() -> Self {
        Self { max_op_bytes: MAX_FS_OP_BYTES, max_total_bytes: MAX_FS_TOTAL_BYTES }
    }
}

/// Validates a relative path and returns its normal components.
///
/// Rejects empty paths, NUL bytes, backslashes, trailing slashes, absolute/prefix paths, `..`,
/// and paths that resolve to `.` (no normal file component).
pub(super) fn parse_rel_components(path: &str) -> Result<Vec<&str>, i32> {
    if path.is_empty() || path.contains('\0') || path.contains('\\') || (cfg!(windows) && path.contains(':')) || path.ends_with('/') {
        return Err(DENIED);
    }
    let p = Path::new(path);
    if p.is_absolute() {
        return Err(DENIED);
    }
    let mut parts = Vec::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::Normal(s) => {
                let seg = s.to_str().ok_or(DENIED)?;
                if seg.is_empty() || seg == "." || seg == ".." || seg.contains('/') {
                    return Err(DENIED);
                }
                parts.push(seg);
            }
            Component::Prefix(_) | Component::RootDir | Component::ParentDir => return Err(DENIED),
        }
    }
    if parts.is_empty() {
        return Err(DENIED);
    }
    Ok(parts)
}

/// `std.fs` root: an open directory handle. `cap-std` resolves every path below it without ever
/// leaving it, symbolic links included, whatever happens to the tree meanwhile.
#[derive(Clone, Debug)]
pub(crate) struct FsCap {
    root: Option<Arc<Dir>>,
}

impl FsCap {
    pub(crate) fn open(root: &Path) -> Self {
        Self { root: Dir::open_ambient_dir(root, ambient_authority()).ok().map(Arc::new) }
    }

    /// Opens `path` and returns it only if the opened handle is a regular file.
    fn open_regular(&self, path: &str, opts: &mut OpenOptions) -> Result<File, i32> {
        let root = self.root.as_ref().ok_or(IO_ERROR)?;
        let rel: PathBuf = parse_rel_components(path)?.iter().collect();
        // A FIFO without a peer must fail at once instead of stalling the runner.
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            opts.custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed());
        }
        let file = root.open_with(&rel, opts).map_err(|e| open_error(&e))?;
        let kind = file.metadata().map_err(|_| IO_ERROR)?.file_type();
        if kind.is_file() {
            Ok(file)
        } else if kind.is_dir() {
            Err(IO_ERROR)
        } else {
            Err(DENIED)
        }
    }

    pub(crate) fn read_file(&self, path: &str, want: usize) -> Result<Vec<u8>, i32> {
        let file = self.open_regular(path, OpenOptions::new().read(true))?;
        let mut data = Vec::new();
        file.take(u64::try_from(want).unwrap_or(u64::MAX)).read_to_end(&mut data).map_err(|_| IO_ERROR)?;
        Ok(data)
    }

    pub(crate) fn write_file(&self, path: &str, data: &[u8]) -> Result<(), i32> {
        // Truncated only once the handle is known to be a regular file.
        let mut file = self.open_regular(path, OpenOptions::new().write(true).create(true).truncate(false))?;
        file.set_len(0).map_err(|_| IO_ERROR)?;
        file.write_all(data).map_err(|_| IO_ERROR)
    }
}

/// `cap-std` reports an attempt to leave the root as `PermissionDenied` without an OS error code;
/// `ENXIO` is a FIFO without a reader or a socket.
fn open_error(e: &std::io::Error) -> i32 {
    let escape = e.kind() == std::io::ErrorKind::PermissionDenied && e.raw_os_error().is_none();
    #[cfg(unix)]
    let special = rustix::io::Errno::from_io_error(e) == Some(rustix::io::Errno::NXIO);
    #[cfg(not(unix))]
    let special = false;
    if escape || special {
        DENIED
    } else {
        IO_ERROR
    }
}
