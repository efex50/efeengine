//! What the native file watchers remember about the files they watch.

use std::path::{Path, PathBuf};

use efeengine_platform::{fs::native, time};
use efemod::ReadLimits;

/// Files modified at most this long ago are also compared by content: a second write can keep
/// the modification time (coarse file system clocks) and the length.
const RECENT_MS: u64 = 2000;

/// Symlinked directories are followed for sources, so a cycle must end somewhere.
const MAX_DEPTH: u32 = 32;

#[derive(Clone, Debug)]
pub(crate) struct FileStamp {
    path: PathBuf,
    modified_ms: Option<u64>,
    len: u64,
    digest: Option<blake3::Hash>,
}

impl PartialEq for FileStamp {
    /// A digest taken on one side only says nothing.
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
            && self.modified_ms == other.modified_ms
            && self.len == other.len
            && self.digest.zip(other.digest).is_none_or(|(a, b)| a == b)
    }
}

/// The stamps of a set of files, sorted by path. Empty when nothing is readable.
pub(crate) type Stamp = Vec<FileStamp>;

/// `seen` is the previous stamp: a file it has a digest of is hashed once more after it stops
/// being recent, so a write late in that window is not lost.
fn push(path: PathBuf, meta: native::Metadata, seen: &[FileStamp], out: &mut Stamp) {
    let recent = match (meta.modified_ms, time::unix_millis()) {
        (Some(modified), Ok(now)) => now.saturating_sub(modified) <= RECENT_MS,
        _ => true,
    };
    let previous = seen.binary_search_by(|f| f.path.cmp(&path)).ok().map(|i| &seen[i]);
    let unchanged = previous.is_some_and(|p| p.modified_ms == meta.modified_ms && p.len == meta.len);
    let verify = unchanged && previous.is_some_and(|p| p.digest.is_some());
    let digest = if recent || verify { native::read(&path, ReadLimits::default().file_size).ok().map(|b| blake3::hash(&b)) } else { None };
    out.push(FileStamp { path, modified_ms: meta.modified_ms, len: meta.len, digest });
}

/// Compares `now` with the `seen` it was taken against, and drops the digests that are no longer
/// needed by replacing `seen`.
pub(crate) fn update(seen: &mut Stamp, mut now: Stamp) -> bool {
    let changed = *seen != now;
    if !changed {
        let cutoff = time::unix_millis().unwrap_or(0).saturating_sub(RECENT_MS);
        for f in &mut now {
            if f.modified_ms.is_some_and(|m| m < cutoff) {
                f.digest = None;
            }
        }
    }
    *seen = now;
    changed
}

pub(crate) fn file(path: &Path, seen: &[FileStamp]) -> Stamp {
    let mut out = Vec::new();
    if let Ok(meta) = native::metadata(path) {
        push(path.to_path_buf(), meta, seen, &mut out);
    }
    out
}

/// Every file below `dir` that `wanted` accepts.
pub(crate) fn tree(dir: &Path, follow_links: bool, wanted: &dyn Fn(&Path) -> bool, seen: &[FileStamp]) -> Stamp {
    fn walk(dir: &Path, depth: u32, follow_links: bool, wanted: &dyn Fn(&Path) -> bool, seen: &[FileStamp], out: &mut Stamp) {
        let Ok(entries) = native::read_dir(dir) else { return };
        for path in entries {
            // `fs::native::metadata` follows links.
            #[expect(clippy::disallowed_methods, reason = "`fs::native` has no query that does not follow links")]
            let skipped_link = !follow_links && path.is_symlink();
            if skipped_link {
                continue;
            }
            let Ok(meta) = native::metadata(&path) else { continue };
            if meta.is_dir {
                if depth < MAX_DEPTH {
                    walk(&path, depth + 1, follow_links, wanted, seen, out);
                }
            } else if meta.is_file && wanted(&path) {
                push(path, meta, seen, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 0, follow_links, wanted, seen, &mut out);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::time::{Duration, SystemTime};

    use super::*;

    fn write(path: &Path, data: &[u8], modified: SystemTime) {
        std::fs::write(path, data).unwrap();
        File::options().write(true).open(path).unwrap().set_modified(modified).unwrap();
    }

    #[test]
    fn same_mtime_and_length_is_still_a_change_while_recent() {
        let dir = std::env::temp_dir().join(format!("efe-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.efa");
        let now = SystemTime::now();
        write(&path, b"one", now);
        let mut seen = file(&path, &[]);
        let again = file(&path, &seen);
        assert!(!update(&mut seen, again));
        write(&path, b"two", now);
        let next = file(&path, &seen);
        assert!(update(&mut seen, next));
        // The same write seen only after the window: the kept digest still catches it.
        let old = now - Duration::from_secs(60);
        write(&path, b"two", old);
        let mut seen = file(&path, &[]);
        seen[0].digest = Some(blake3::hash(b"one"));
        let next = file(&path, &seen);
        assert!(update(&mut seen, next));
        // An unchanged old file is verified once and then no longer read.
        let next = file(&path, &seen);
        assert!(!update(&mut seen, next));
        assert!(seen[0].digest.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
