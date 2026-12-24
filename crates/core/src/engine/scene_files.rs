//! The byte source behind scene and prefab files. Below [`scene`](super::scene) and
//! [`prefab`](super::prefab).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(not(target_family = "wasm"))]
use efeengine_platform::fs::native;

use super::Engine;

/// Where `load_scene_file`, the scene saves and the prefab directory read and write. Paths are
/// the ones the game passed (prefab files are `<prefab dir>/<name>.ron`). Errors use
/// [`io::ErrorKind`], `NotFound` for a missing file in particular.
pub trait SceneFiles: Send + Sync {
    fn read_to_string(&self, path: &Path) -> io::Result<String>;
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()>;
    fn create_dir_all(&self, dir: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    /// The files directly in `dir`, as paths that [`read_to_string`](Self::read_to_string) takes.
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>>;
}

/// The default source: trusted paths of the host file system, writes replace the file atomically.
/// In the browser there is none: every call fails with [`io::ErrorKind::Unsupported`].
pub struct StdSceneFiles;

/// Far above any scene or prefab; stops a wrong path from filling the memory.
#[cfg(not(target_family = "wasm"))]
const MAX_FILE_BYTES: u64 = 64 << 20;

#[cfg(not(target_family = "wasm"))]
fn io_error(e: efeengine_platform::Error) -> io::Error {
    use efeengine_platform::ErrorKind as Kind;
    let kind = match e.kind {
        Kind::NotFound => io::ErrorKind::NotFound,
        Kind::PermissionDenied => io::ErrorKind::PermissionDenied,
        Kind::InvalidData => io::ErrorKind::InvalidData,
        Kind::TooLarge => io::ErrorKind::FileTooLarge,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, e.message)
}

#[cfg(not(target_family = "wasm"))]
impl SceneFiles for StdSceneFiles {
    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let bytes = native::read(path, MAX_FILE_BYTES).map_err(io_error)?;
        String::from_utf8(bytes.to_vec()).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        native::write_atomic(path, data).map_err(io_error)
    }
    fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        native::create_dir_all(dir).map_err(io_error)
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        native::remove_file(path).map_err(io_error)
    }
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        native::read_dir(dir).map_err(io_error)
    }
}

#[cfg(target_family = "wasm")]
fn no_file_system() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "no file system in the browser: add efeengine_storage::StoragePlugin, load with load_scene_file \
         and save with efeengine_storage::save_scene / save_prefab / delete_overlay",
    )
}

#[cfg(target_family = "wasm")]
impl SceneFiles for StdSceneFiles {
    fn read_to_string(&self, _path: &Path) -> io::Result<String> {
        Err(no_file_system())
    }
    fn write(&self, _path: &Path, _data: &[u8]) -> io::Result<()> {
        Err(no_file_system())
    }
    fn create_dir_all(&self, _dir: &Path) -> io::Result<()> {
        Err(no_file_system())
    }
    fn remove_file(&self, _path: &Path) -> io::Result<()> {
        Err(no_file_system())
    }
    fn list(&self, _dir: &Path) -> io::Result<Vec<PathBuf>> {
        Err(no_file_system())
    }
}

/// Resource that replaces the [`StdSceneFiles`] default, so a storage plugin can serve scenes
/// and prefabs from its own stores: `engine.resources_mut().insert(SceneFileSource::new(..))`.
#[derive(Clone)]
pub struct SceneFileSource(Arc<dyn SceneFiles>);

impl SceneFileSource {
    pub fn new(files: impl SceneFiles + 'static) -> Self {
        SceneFileSource(Arc::new(files))
    }
}

impl Engine {
    pub(super) fn scene_files(&self) -> Arc<dyn SceneFiles> {
        match self.resources().get::<SceneFileSource>() {
            Some(s) => s.0.clone(),
            None => Arc::new(StdSceneFiles),
        }
    }
}
