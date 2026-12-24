//! The byte source behind scene and prefab files. Below [`scene`](super::scene) and
//! [`prefab`](super::prefab).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

#[cfg(not(target_family = "wasm"))]
impl SceneFiles for StdSceneFiles {
    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        std::fs::read_to_string(path)
    }
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        efeengine_platform::fs::native::write_atomic(path, data).map_err(|e| {
            let kind = match e.kind {
                efeengine_platform::ErrorKind::NotFound => io::ErrorKind::NotFound,
                efeengine_platform::ErrorKind::PermissionDenied => io::ErrorKind::PermissionDenied,
                _ => io::ErrorKind::Other,
            };
            io::Error::new(kind, e.message)
        })
    }
    fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        Ok(std::fs::read_dir(dir)?.flatten().map(|e| e.path()).collect())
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
