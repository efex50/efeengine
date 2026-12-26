//! Files: read-only game [assets](AssetStore) and writable [user data](UserStorage), addressed by
//! [`Key`], on three backends chosen once at boot: native disk, plain web and installed PWA.
//! Trusted host paths (developer tools) use [`native`](self::native).

mod memory;
mod path;

#[cfg(any(target_os = "android", all(test, unix)))]
mod apk_zip;
#[cfg(not(target_family = "wasm"))]
mod confine;
#[cfg(not(target_family = "wasm"))]
pub mod native;

#[cfg(target_family = "wasm")]
mod browser;
#[cfg(target_family = "wasm")]
mod pwa;
#[cfg(target_family = "wasm")]
pub mod web;

use std::sync::Arc;

pub use memory::{MemoryAssets, MemoryStorage};
pub use path::{Key, MAX_KEY_BYTES, MAX_KEY_SEGMENTS};

use crate::{Bytes, Request, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    Native,
    Web,
    Pwa,
}

/// Where user data actually goes. `Memory` is lost on exit: show the player a warning.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Persistence {
    NativeDisk,
    Opfs,
    IndexedDb,
    Memory,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities {
    pub backend: Backend,
    pub persistence: Persistence,
    /// The whole bundle is readable without a network.
    pub offline_bundle: bool,
    /// The system will not evict user data on its own.
    pub eviction_protected: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Estimate {
    pub used: u64,
    pub quota: Option<u64>,
}

/// The state of a game's user storage, for debug displays. Plain data: whoever owns the stores
/// keeps it current.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StorageInfo {
    pub persistence: Persistence,
    /// See [`Capabilities::eviction_protected`]; also true once the system granted a later request.
    pub eviction_protected: bool,
    /// `None` until the first estimate arrives (or when there is none).
    pub estimate: Option<Estimate>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub key: Key,
    pub size: Option<u64>,
}

/// Read-only game content.
pub trait AssetStore: Send + Sync {
    /// Immediate. In the browser a known asset that was not preloaded or fetched is
    /// [`NotReady`](crate::ErrorKind::NotReady); an unknown key is `NotFound`.
    fn get_bytes(&self, key: &Key) -> Result<Bytes>;
    fn get_str(&self, key: &Key) -> Result<Arc<str>>;
    /// Recursive, sorted by key, without duplicates. `prefix` matches whole segments.
    fn list(&self, prefix: Option<&Key>) -> Result<Vec<Entry>>;
    /// Loads an asset without blocking; afterwards `get_bytes` returns it.
    fn fetch(&self, key: &Key) -> Result<Request<Bytes>>;
    /// Reads an asset in chunks, for content too large to hold at once.
    fn stream(&self, key: &Key) -> Result<Box<dyn ByteStream>>;
}

pub trait ByteStream: Send {
    /// The next chunk, `Ok(None)` at the end, or [`WouldBlock`](crate::ErrorKind::WouldBlock)
    /// while it is still on its way.
    fn try_next(&mut self) -> Result<Option<Bytes>>;
    fn cancel(&mut self);
}

/// Writable per-game data (saves, settings, installed mods) or cache.
///
/// Operations on one store run in the order they were issued, so a `read` issued after a `write`
/// sees it. A key cannot be both a value and a prefix of another key (as on a filesystem).
/// Deleting a missing key succeeds.
pub trait UserStorage: Send + Sync {
    fn read(&self, key: &Key) -> Result<Request<Bytes>>;
    fn write(&self, key: &Key, data: Bytes) -> Result<Request<()>>;
    fn delete(&self, key: &Key) -> Result<Request<()>>;
    fn list(&self, prefix: Option<&Key>) -> Result<Request<Vec<Entry>>>;
    fn estimate(&self) -> Result<Request<Estimate>>;
    /// Asks the system not to evict the data. `false`: refused.
    fn request_persistence(&self) -> Result<Request<bool>>;
    /// Completes once every operation issued before it has finished.
    fn flush(&self) -> Result<Request<()>>;
}

#[derive(Clone)]
pub struct Mounts {
    pub assets: Arc<dyn AssetStore>,
    pub user: Arc<dyn UserStorage>,
    pub cache: Arc<dyn UserStorage>,
    pub capabilities: Capabilities,
}

/// The stores of one game. `game_id` names its user and cache directories and must be a single
/// key segment.
///
/// Native: assets are read below `root` (default: the current directory; on Android, `assets/`
/// inside the APK passed to [`crate::android::init`]). Web: returns what
/// [`web::boot`](self::web) prepared ([`NotReady`](crate::ErrorKind::NotReady) before it), and
/// `root`, if given, is a key prefix inside the bundle.
pub fn mount(game_id: &str, root: Option<&std::path::Path>) -> Result<Mounts> {
    #[cfg(not(target_family = "wasm"))]
    return native::mount(game_id, root);
    #[cfg(target_family = "wasm")]
    web::mount(game_id, root)
}

pub(crate) fn check_game_id(game_id: &str) -> Result<()> {
    let key = Key::parse(game_id)?;
    if key.segments().count() != 1 {
        return Err(crate::Error::new(crate::ErrorKind::InvalidPath, "fs.mount", "game id must be a single segment"));
    }
    Ok(())
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests;
