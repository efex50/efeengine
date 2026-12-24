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

/// The default source: the host file system (every call fails on wasm).
pub struct StdSceneFiles;

impl SceneFiles for StdSceneFiles {
    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        std::fs::read_to_string(path)
    }
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        std::fs::write(path, data)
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
