//! The native backend: `<base>/efa/v{CACHE_FORMAT}/<xx>/<key>.{efvm,deps}`.

use super::super::*;
use efeengine_platform::fs::native;
use std::path::{Path, PathBuf};

fn format_dir(base: &Path) -> PathBuf {
    base.join("efa").join(format!("v{CACHE_FORMAT}"))
}

#[cfg(feature = "efa")]
pub(super) fn read(base: &Path, name: &str, limit: u64) -> efeengine_platform::Result<Option<Bytes>> {
    match native::read(&format_dir(base).join(name), limit) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind == efeengine_platform::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(feature = "efa")]
pub(super) fn write(base: &Path, name: &str, data: &[u8]) -> efeengine_platform::Result<()> {
    let path = format_dir(base).join(name);
    if let Some(parent) = path.parent() {
        native::create_dir_all(parent)?;
    }
    native::write_atomic(&path, data)
}

#[cfg(feature = "efa")]
pub(super) fn remove(base: &Path, name: &str) {
    let _ = native::remove_file(&format_dir(base).join(name));
}

/// Characters outside `[A-Za-z0-9_-]` become `_`.
pub(in crate::engine::scripting::cache) fn sanitize(game: &str) -> String {
    let s: String = game.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if s.is_empty() { "_".to_string() } else { s }
}

/// `(paths, size, mtime)` of the files in the format directory, grouped by key stem.
fn scan(dir: &Path) -> HashMap<String, (Vec<PathBuf>, u64, u64)> {
    let mut pairs: HashMap<String, (Vec<PathBuf>, u64, u64)> = HashMap::new();
    for sub in native::read_dir(dir).unwrap_or_default() {
        for path in native::read_dir(&sub).unwrap_or_default() {
            let Ok(meta) = native::metadata(&path) else { continue };
            if !meta.is_file {
                continue;
            }
            let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let mtime = meta.modified_ms.unwrap_or(0);
            let e = pairs.entry(stem).or_default();
            if path.extension().is_some_and(|x| x == "efvm") || e.2 == 0 {
                e.2 = mtime;
            }
            e.1 += meta.len;
            e.0.push(path);
        }
    }
    pairs
}

impl ScriptCache {
    pub(super) fn resolve_files(&mut self, game: Option<&str>) {
        if !matches!(self.disk, Disk::Unresolved) {
            return;
        }
        let base = match &self.config.disk {
            CacheDir::Off => None,
            CacheDir::Path(p) => Some(p.clone()),
            CacheDir::Platform => match game {
                Some(g) => native::cache_dir("efeengine").ok().map(|b| b.join(sanitize(g))),
                // Without a game name the platform directory cannot be chosen yet.
                None => return,
            },
        };
        if let Some(base) = &base {
            self.tidy(base);
        }
        self.disk = base.map_or(Disk::Off, Disk::Files);
    }

    fn tidy(&mut self, base: &Path) {
        let efa = base.join("efa");
        let current = format!("v{CACHE_FORMAT}");
        for path in native::read_dir(&efa).unwrap_or_default() {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if name.starts_with('v') && name != current {
                let _ = native::remove_dir_all(&path);
            }
        }
        let dir = format_dir(base);
        let pairs = scan(&dir);
        let mut total: u64 = pairs.values().map(|p| p.1).sum();
        if total <= self.config.max_disk_bytes {
            return;
        }
        let mut order: Vec<_> = pairs.into_values().collect();
        order.sort_by_key(|p| p.2);
        for (files, size, _) in order {
            if total <= self.config.max_disk_bytes {
                break;
            }
            for f in files {
                let _ = native::remove_file(&f);
            }
            total = total.saturating_sub(size);
            self.stats.disk_evicted += 1;
        }
    }
}
