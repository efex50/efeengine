//! File operations confined to a user-storage root: no component below the root may be a symlink.
//! The root itself is trusted (it may be reached through links).

use std::{
    io,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use super::{Entry, Key, path::RESERVED_PREFIX};
use crate::{Bytes, Error, ErrorKind, Result};

fn temp_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{RESERVED_PREFIX}tmp-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

#[cfg(unix)]
fn split(key: &Key) -> (Vec<&str>, &str) {
    let mut dirs: Vec<&str> = key.segments().collect();
    let name = dirs.pop().unwrap_or_default();
    (dirs, name)
}

fn escape(operation: &'static str, key: &Key) -> Error {
    Error::new(ErrorKind::PermissionDenied, operation, format!("{key}: symbolic link inside user storage"))
}

/// Keys of the files below `root`, sorted. Symlinks and temporary files are skipped.
pub(crate) fn list(root: &Path, prefix: Option<&Key>) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    imp::walk(root, &mut out)?;
    out.retain(|e| prefix.is_none_or(|p| e.key.starts_with(p)));
    out.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(out)
}

#[cfg(unix)]
mod imp {
    use std::{fs::File, io::Read, io::Write, os::fd::OwnedFd};

    use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, mkdirat, openat, renameat, statat, unlinkat};

    use super::*;

    const DIR: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);

    fn os(operation: &'static str, e: rustix::io::Errno) -> Error {
        Error::io(operation, io::Error::from(e))
    }

    fn is_link(dir: &OwnedFd, name: &str) -> bool {
        statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|s| FileType::from_raw_mode(s.st_mode) == FileType::Symlink)
    }

    /// The directory holding `key`, opened one component at a time without following links.
    fn open_parents(operation: &'static str, root: &Path, key: &Key, dirs: &[&str], create: bool) -> Result<Vec<OwnedFd>> {
        if create {
            std::fs::create_dir_all(root).map_err(|e| Error::io(operation, e))?;
        }
        let mut open = vec![rustix::fs::open(root, DIR, Mode::empty()).map_err(|e| os(operation, e))?];
        for &dir in dirs {
            let parent = &open[open.len() - 1];
            if create {
                match mkdirat(parent, dir, Mode::from_raw_mode(0o700)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(e) => return Err(os(operation, e)),
                }
            }
            let next = openat(parent, dir, DIR | OFlags::NOFOLLOW, Mode::empty())
                .map_err(|e| if is_link(parent, dir) { escape(operation, key) } else { os(operation, e) })?;
            open.push(next);
        }
        Ok(open)
    }

    pub(crate) fn read(root: &Path, key: &Key) -> Result<Bytes> {
        const OP: &str = "fs.read";
        let (dirs, name) = split(key);
        let open = open_parents(OP, root, key, &dirs, false)?;
        let parent = &open[open.len() - 1];
        // NONBLOCK: never hang on a FIFO somebody put there.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = openat(parent, name, flags, Mode::empty()).map_err(|e| if is_link(parent, name) { escape(OP, key) } else { os(OP, e) })?;
        let mut file = File::from(fd);
        if !file.metadata().map_err(|e| Error::io(OP, e))?.is_file() {
            return Err(Error::new(ErrorKind::InvalidPath, OP, format!("{key} is not a file")));
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data).map_err(|e| Error::io(OP, e))?;
        Ok(data.into())
    }

    pub(crate) fn write(root: &Path, key: &Key, data: &[u8]) -> Result<()> {
        const OP: &str = "fs.write";
        let (dirs, name) = split(key);
        let open = open_parents(OP, root, key, &dirs, true)?;
        let parent = &open[open.len() - 1];
        if is_link(parent, name) {
            return Err(escape(OP, key));
        }
        let temp = temp_name();
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = openat(parent, &temp, flags, Mode::from_raw_mode(0o600)).map_err(|e| os(OP, e))?;
        let mut file = File::from(fd);
        let result = file
            .write_all(data)
            .and_then(|()| file.sync_all())
            .map_err(|e| Error::io(OP, e))
            .and_then(|()| renameat(parent, &temp, parent, name).map_err(|e| os(OP, e)));
        if result.is_err() {
            let _ = unlinkat(parent, &temp, AtFlags::empty());
        } else {
            // Makes the rename itself durable; not every filesystem allows it.
            let _ = rustix::fs::fsync(parent);
        }
        result
    }

    pub(crate) fn delete(root: &Path, key: &Key) -> Result<()> {
        const OP: &str = "fs.delete";
        let (dirs, name) = split(key);
        let open = match open_parents(OP, root, key, &dirs, false) {
            Ok(open) => open,
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        match unlinkat(&open[open.len() - 1], name, AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => {}
            Err(e) => return Err(os(OP, e)),
        }
        // Drop directories that became empty, so their names can be used as files again.
        for (depth, dir) in dirs.iter().enumerate().rev() {
            if unlinkat(&open[depth], *dir, AtFlags::REMOVEDIR).is_err() {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn walk(root: &Path, out: &mut Vec<Entry>) -> Result<()> {
        match rustix::fs::open(root, DIR, Mode::empty()) {
            Ok(fd) => walk_dir(&fd, "", out),
            Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(e) => Err(os("fs.list", e)),
        }
    }

    fn walk_dir(fd: &OwnedFd, prefix: &str, out: &mut Vec<Entry>) -> Result<()> {
        for entry in Dir::read_from(fd).map_err(|e| os("fs.list", e))? {
            let entry = entry.map_err(|e| os("fs.list", e))?;
            let Ok(name) = entry.file_name().to_str() else { continue };
            let Ok(key) = Key::parse(&format!("{prefix}{name}")) else { continue };
            let Ok(stat) = statat(fd, name, AtFlags::SYMLINK_NOFOLLOW) else { continue };
            match FileType::from_raw_mode(stat.st_mode) {
                FileType::Directory => {
                    let child = openat(fd, name, DIR | OFlags::NOFOLLOW, Mode::empty()).map_err(|e| os("fs.list", e))?;
                    walk_dir(&child, &format!("{key}/"), out)?;
                }
                FileType::RegularFile => out.push(Entry { key, size: Some(stat.st_size as u64) }),
                _ => {}
            }
        }
        Ok(())
    }
}

/// Without directory handles (Windows) each component is checked before use. A process that swaps a
/// directory for a link between the check and the use can get past this.
#[cfg(not(unix))]
mod imp {
    use std::{fs, io::Write, path::PathBuf};

    use super::*;

    fn resolve(operation: &'static str, root: &Path, key: &Key) -> Result<PathBuf> {
        let mut path = root.to_path_buf();
        for segment in key.segments() {
            path.push(segment);
            match fs::symlink_metadata(&path) {
                Ok(m) if m.file_type().is_symlink() => return Err(escape(operation, key)),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(Error::io(operation, e)),
            }
        }
        Ok(path)
    }

    pub(crate) fn read(root: &Path, key: &Key) -> Result<Bytes> {
        let path = resolve("fs.read", root, key)?;
        fs::read(path).map(Into::into).map_err(|e| Error::io("fs.read", e))
    }

    pub(crate) fn write(root: &Path, key: &Key, data: &[u8]) -> Result<()> {
        const OP: &str = "fs.write";
        let path = resolve(OP, root, key)?;
        let parent = path.parent().unwrap_or(root);
        fs::create_dir_all(parent).map_err(|e| Error::io(OP, e))?;
        let temp = parent.join(temp_name());
        let result = fs::File::create_new(&temp)
            .and_then(|mut f| f.write_all(data).and_then(|()| f.sync_all()))
            .and_then(|()| fs::rename(&temp, &path));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result.map_err(|e| Error::io(OP, e))
    }

    pub(crate) fn delete(root: &Path, key: &Key) -> Result<()> {
        let path = resolve("fs.delete", root, key)?;
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io("fs.delete", e)),
        }
        let mut dir = path.parent();
        while let Some(d) = dir.filter(|d| *d != root) {
            if fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
        Ok(())
    }

    pub(super) fn walk(root: &Path, out: &mut Vec<Entry>) -> Result<()> {
        walk_dir(root, "", out)
    }

    fn walk_dir(dir: &Path, prefix: &str, out: &mut Vec<Entry>) -> Result<()> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound && prefix.is_empty() => return Ok(()),
            Err(e) => return Err(Error::io("fs.list", e)),
        };
        for entry in entries {
            let entry = entry.map_err(|e| Error::io("fs.list", e))?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
            let Ok(key) = Key::parse(&format!("{prefix}{name}")) else { continue };
            let kind = entry.file_type().map_err(|e| Error::io("fs.list", e))?;
            if kind.is_dir() {
                walk_dir(&entry.path(), &format!("{key}/"), out)?;
            } else if kind.is_file() {
                out.push(Entry { key, size: entry.metadata().ok().map(|m| m.len()) });
            }
        }
        Ok(())
    }
}

pub(crate) use imp::{delete, read, write};
