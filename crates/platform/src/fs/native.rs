//! The native backend, and file access to trusted host paths (developer workflows, tools).
//! Never pass a path taken from a game package or a guest script to the free functions.

use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    thread::JoinHandle,
    time::UNIX_EPOCH,
};

use super::{
    AssetStore, Backend, ByteStream, Capabilities, Entry, Estimate, Key, Mounts, Persistence, UserStorage, check_game_id, confine,
    memory::utf8,
};
#[cfg(not(target_os = "android"))]
use crate::env;
use crate::{Bytes, Error, ErrorKind, Request, Result};

#[derive(Clone, Copy, Debug)]
pub struct Metadata {
    pub len: u64,
    pub modified_ms: Option<u64>,
    pub is_file: bool,
    pub is_dir: bool,
}

/// Reads a file of at most `limit` bytes (`TooLarge` beyond that).
pub fn read(path: &Path, limit: u64) -> Result<Bytes> {
    const OP: &str = "fs.native.read";
    let file = File::open(path).map_err(|e| Error::io(OP, e))?;
    let size = file.metadata().map_err(|e| Error::io(OP, e))?.len();
    let too_large = || Error::new(ErrorKind::TooLarge, OP, format!("{}: larger than {limit} bytes", path.display()));
    if size > limit {
        return Err(too_large());
    }
    let mut data = Vec::with_capacity(size as usize);
    // The file may grow while being read.
    file.take(limit.saturating_add(1)).read_to_end(&mut data).map_err(|e| Error::io(OP, e))?;
    if data.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(data.into())
}

/// Replaces `path` atomically: a temporary file in the same directory is written, synced and renamed
/// over it. The parent directory must exist.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    const OP: &str = "fs.native.write_atomic";
    let name = path.file_name().ok_or_else(|| Error::new(ErrorKind::InvalidPath, OP, format!("{}: no file name", path.display())))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(name);
    temp_name.push(format!(".{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let temp = parent.join(temp_name);
    let result = File::create_new(&temp).and_then(|mut file| {
        // Keep the permissions of the file being replaced.
        if let Ok(old) = fs::metadata(path) {
            file.set_permissions(old.permissions())?;
        }
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    });
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    #[cfg(unix)]
    if result.is_ok() {
        let _ = File::open(parent).and_then(|d| d.sync_all());
    }
    result.map_err(|e| Error::io(OP, e))
}

pub fn metadata(path: &Path) -> Result<Metadata> {
    let m = fs::metadata(path).map_err(|e| Error::io("fs.native.metadata", e))?;
    let modified_ms = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64);
    Ok(Metadata { len: m.len(), modified_ms, is_file: m.is_file(), is_dir: m.is_dir() })
}

/// Whether `path` itself is a symbolic link ([`metadata`] follows links). `false` when it cannot
/// be read.
pub fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// The entries of a directory, sorted.
pub fn read_dir(path: &Path) -> Result<Vec<PathBuf>> {
    let err = |e| Error::io("fs.native.read_dir", e);
    let mut out = fs::read_dir(path).map_err(err)?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<Vec<_>>>().map_err(err)?;
    out.sort();
    Ok(out)
}

pub fn create_dir_all(path: &Path) -> Result<()> {
    fs::create_dir_all(path).map_err(|e| Error::io("fs.native.create_dir_all", e))
}

pub fn remove_file(path: &Path) -> Result<()> {
    fs::remove_file(path).map_err(|e| Error::io("fs.native.remove_file", e))
}

pub fn remove_dir_all(path: &Path) -> Result<()> {
    fs::remove_dir_all(path).map_err(|e| Error::io("fs.native.remove_dir_all", e))
}

pub fn rename(from: &Path, to: &Path) -> Result<()> {
    fs::rename(from, to).map_err(|e| Error::io("fs.native.rename", e))
}

#[cfg(not(target_os = "android"))]
fn base_dir(operation: &'static str, variable: &str, home_suffix: &str) -> Result<PathBuf> {
    let non_empty = |v: &str| env::var_os(v).map(|x| x.filter(|x| !x.is_empty()).map(PathBuf::from));
    if let Some(dir) = non_empty(variable)?.filter(|d| d.is_absolute()) {
        return Ok(dir);
    }
    match non_empty("HOME")? {
        Some(home) => Ok(home.join(home_suffix)),
        None => Err(Error::new(ErrorKind::NotFound, operation, format!("neither {variable} nor HOME is set"))),
    }
}

/// Where the game's saves and settings belong on this OS. Not created.
pub fn data_dir(game_id: &str) -> Result<PathBuf> {
    check_game_id(game_id)?;
    const OP: &str = "fs.native.data_dir";
    #[cfg(target_os = "android")]
    {
        let base = crate::android::data_root().ok_or_else(|| Error::new(ErrorKind::NotReady, OP, "android::init was not called"))?;
        Ok(base.join(game_id))
    }
    #[cfg(not(target_os = "android"))]
    {
        let base = if cfg!(windows) {
            base_dir(OP, "APPDATA", "AppData/Roaming")?
        } else if cfg!(target_os = "macos") {
            base_dir(OP, "XDG_DATA_HOME", "Library/Application Support")?
        } else {
            base_dir(OP, "XDG_DATA_HOME", ".local/share")?
        };
        Ok(base.join(game_id))
    }
}

/// Where the game's disposable files belong on this OS. Not created.
pub fn cache_dir(game_id: &str) -> Result<PathBuf> {
    check_game_id(game_id)?;
    const OP: &str = "fs.native.cache_dir";
    #[cfg(target_os = "android")]
    {
        let base = crate::android::cache_root().ok_or_else(|| Error::new(ErrorKind::NotReady, OP, "android::init was not called"))?;
        Ok(base.join(game_id))
    }
    #[cfg(not(target_os = "android"))]
    {
        if cfg!(windows) {
            return Ok(base_dir(OP, "LOCALAPPDATA", "AppData/Local")?.join(game_id).join("cache"));
        }
        let suffix = if cfg!(target_os = "macos") { "Library/Caches" } else { ".cache" };
        Ok(base_dir(OP, "XDG_CACHE_HOME", suffix)?.join(game_id))
    }
}

pub(super) fn mount(game_id: &str, root: Option<&Path>) -> Result<Mounts> {
    check_game_id(game_id)?;
    #[cfg(target_os = "android")]
    let assets: Arc<dyn AssetStore> = match root {
        Some(root) => Arc::new(DirAssets::new(root.to_path_buf())),
        None => {
            let apk =
                crate::android::apk_path().ok_or_else(|| Error::new(ErrorKind::NotReady, "fs.mount", "android::init was not called"))?;
            Arc::new(ApkAssets::open(apk)?)
        }
    };
    #[cfg(not(target_os = "android"))]
    let assets: Arc<dyn AssetStore> = Arc::new(DirAssets::new(match root {
        Some(root) => root.to_path_buf(),
        None => env::current_dir()?,
    }));
    Ok(Mounts {
        assets,
        user: Arc::new(DirStorage::new(data_dir(game_id)?.join("user"))?),
        cache: Arc::new(DirStorage::new(cache_dir(game_id)?)?),
        capabilities: Capabilities {
            backend: Backend::Native,
            persistence: Persistence::NativeDisk,
            offline_bundle: true,
            eviction_protected: true,
        },
    })
}

/// A thread that runs file jobs in the order they arrive. Dropping it finishes the queued ones.
struct IoThread {
    jobs: Option<flume::Sender<Box<dyn FnOnce() + Send>>>,
    thread: Option<JoinHandle<()>>,
}

impl IoThread {
    fn new(name: &str) -> Result<Self> {
        let (jobs, rx) = flume::unbounded::<Box<dyn FnOnce() + Send>>();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || rx.iter().for_each(|job| job()))
            .map_err(|e| Error::io("fs.io_thread", e))?;
        Ok(Self { jobs: Some(jobs), thread: Some(thread) })
    }

    fn run<T: Send + 'static>(&self, f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<Request<T>> {
        let (done, request) = Request::pending();
        let job = Box::new(move || done.complete(f()));
        let stopped = || Error::new(ErrorKind::Disconnected, "fs.io_thread", "I/O thread stopped");
        self.jobs.as_ref().ok_or_else(stopped)?.send(job).map_err(|_| stopped())?;
        Ok(request)
    }
}

impl Drop for IoThread {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Assets below a directory. The content is trusted installed data: links are followed.
pub struct DirAssets {
    root: PathBuf,
    io: OnceLock<Result<IoThread>>,
}

impl DirAssets {
    pub fn new(root: PathBuf) -> Self {
        Self { root, io: OnceLock::new() }
    }

    fn path(&self, key: &Key) -> PathBuf {
        let mut path = self.root.clone();
        path.extend(key.segments());
        path
    }

    fn walk(&self, dir: &Path, prefix: &str, out: &mut Vec<Entry>) -> Result<()> {
        for path in read_dir(dir)? {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            // The segment limit also ends symlink cycles.
            let Ok(key) = Key::parse(&format!("{prefix}{name}")) else { continue };
            let Ok(meta) = metadata(&path) else { continue };
            if meta.is_dir {
                self.walk(&path, &format!("{key}/"), out)?;
            } else if meta.is_file {
                out.push(Entry { key, size: Some(meta.len) });
            }
        }
        Ok(())
    }
}

impl AssetStore for DirAssets {
    fn get_bytes(&self, key: &Key) -> Result<Bytes> {
        read(&self.path(key), u64::MAX)
    }
    fn get_str(&self, key: &Key) -> Result<Arc<str>> {
        utf8(key, self.get_bytes(key)?)
    }
    fn list(&self, prefix: Option<&Key>) -> Result<Vec<Entry>> {
        let (dir, start) = match prefix {
            Some(p) => (self.path(p), format!("{p}/")),
            None => (self.root.clone(), String::new()),
        };
        let mut out = Vec::new();
        match metadata(&dir) {
            Ok(m) if m.is_dir => self.walk(&dir, &start, &mut out)?,
            Ok(m) => out.extend(prefix.map(|p| Entry { key: p.clone(), size: Some(m.len) })),
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }
    fn fetch(&self, key: &Key) -> Result<Request<Bytes>> {
        let io = self.io.get_or_init(|| IoThread::new("efe-assets")).as_ref().map_err(Clone::clone)?;
        let path = self.path(key);
        io.run(move || read(&path, u64::MAX))
    }
    fn stream(&self, key: &Key) -> Result<Box<dyn ByteStream>> {
        let file = File::open(self.path(key)).map_err(|e| Error::io("fs.stream", e))?;
        Ok(Box::new(FileStream(Some(file))))
    }
}

struct FileStream(Option<File>);

impl ByteStream for FileStream {
    fn try_next(&mut self) -> Result<Option<Bytes>> {
        let Some(file) = &mut self.0 else { return Ok(None) };
        let mut chunk = vec![0; 64 * 1024];
        let n = file.read(&mut chunk).map_err(|e| Error::io("fs.stream", e))?;
        if n == 0 {
            self.0 = None;
            return Ok(None);
        }
        chunk.truncate(n);
        Ok(Some(chunk.into()))
    }
    fn cancel(&mut self) {
        self.0 = None;
    }
}

/// Read-only `STORED` assets under `assets/` inside an Android APK.
#[cfg(any(target_os = "android", all(test, unix)))]
pub struct ApkAssets {
    zip: Arc<super::apk_zip::ApkZip>,
    io: OnceLock<Result<IoThread>>,
}

#[cfg(any(target_os = "android", all(test, unix)))]
impl ApkAssets {
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self { zip: Arc::new(super::apk_zip::ApkZip::open(path)?), io: OnceLock::new() })
    }
}

#[cfg(any(target_os = "android", all(test, unix)))]
impl AssetStore for ApkAssets {
    fn get_bytes(&self, key: &Key) -> Result<Bytes> {
        self.zip.read_entry(key, self.zip.lookup(key)?)
    }
    fn get_str(&self, key: &Key) -> Result<Arc<str>> {
        utf8(key, self.get_bytes(key)?)
    }
    fn list(&self, prefix: Option<&Key>) -> Result<Vec<Entry>> {
        Ok(self.zip.list(prefix))
    }
    fn fetch(&self, key: &Key) -> Result<Request<Bytes>> {
        let io = self.io.get_or_init(|| IoThread::new("efe-apk-assets")).as_ref().map_err(Clone::clone)?;
        let entry = self.zip.lookup(key)?;
        let zip = self.zip.clone();
        let key = key.clone();
        io.run(move || zip.read_entry(&key, entry))
    }
    fn stream(&self, key: &Key) -> Result<Box<dyn ByteStream>> {
        let (data_offset, size) = match self.zip.lookup(key)? {
            super::apk_zip::ApkEntry::Stored { data_offset, size } => (data_offset, size),
            super::apk_zip::ApkEntry::Compressed { method, .. } => {
                return Err(Error::new(
                    ErrorKind::Unsupported,
                    "fs.apk.stream",
                    format!("{key}: APK asset is compressed (method {method}); assets must be STORED"),
                ));
            }
        };
        Ok(Box::new(ApkStream { zip: self.zip.clone(), offset: data_offset, remaining: size }))
    }
}

#[cfg(any(target_os = "android", all(test, unix)))]
struct ApkStream {
    zip: Arc<super::apk_zip::ApkZip>,
    offset: u64,
    remaining: u64,
}

#[cfg(any(target_os = "android", all(test, unix)))]
impl ByteStream for ApkStream {
    fn try_next(&mut self) -> Result<Option<Bytes>> {
        if self.remaining == 0 {
            return Ok(None);
        }
        let len = self.remaining.min(64 * 1024) as usize;
        let mut chunk = vec![0; len];
        self.zip.read_at(self.offset, &mut chunk)?;
        self.offset += len as u64;
        self.remaining -= len as u64;
        Ok(Some(chunk.into()))
    }
    fn cancel(&mut self) {
        self.remaining = 0;
    }
}

/// User storage in a directory, confined to it: a symlink below the root is refused.
///
/// Operations run on this store's own thread. Dropping the store waits for them, so drop the
/// [`Mounts`] (or wait on [`UserStorage::flush`]) before exiting the process.
pub struct DirStorage {
    root: PathBuf,
    io: IoThread,
}

impl DirStorage {
    /// `root` is created by the first write.
    pub fn new(root: PathBuf) -> Result<Self> {
        Ok(Self { root, io: IoThread::new("efe-storage")? })
    }

    fn run<T: Send + 'static>(&self, f: impl FnOnce(&Path) -> Result<T> + Send + 'static) -> Result<Request<T>> {
        let root = self.root.clone();
        self.io.run(move || f(&root))
    }
}

impl UserStorage for DirStorage {
    fn read(&self, key: &Key) -> Result<Request<Bytes>> {
        let key = key.clone();
        self.run(move |root| confine::read(root, &key))
    }
    fn write(&self, key: &Key, data: Bytes) -> Result<Request<()>> {
        let key = key.clone();
        self.run(move |root| confine::write(root, &key, &data))
    }
    fn delete(&self, key: &Key) -> Result<Request<()>> {
        let key = key.clone();
        self.run(move |root| confine::delete(root, &key))
    }
    fn list(&self, prefix: Option<&Key>) -> Result<Request<Vec<Entry>>> {
        let prefix = prefix.cloned();
        self.run(move |root| confine::list(root, prefix.as_ref()))
    }
    fn estimate(&self) -> Result<Request<Estimate>> {
        self.run(|root| {
            let used = confine::list(root, None)?.iter().filter_map(|e| e.size).sum();
            Ok(Estimate { used, quota: None })
        })
    }
    fn request_persistence(&self) -> Result<Request<bool>> {
        Ok(Request::ready(Ok(true)))
    }
    fn flush(&self) -> Result<Request<()>> {
        self.run(|_| Ok(()))
    }
}
