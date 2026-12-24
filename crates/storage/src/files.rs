//! The engine's scene and prefab files, served from the storage layers.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use efeengine_core::ecs::{SceneFiles, StdSceneFiles};
use efeengine_platform::{Error, ErrorKind};

use crate::state::Shared;

pub(crate) struct Files(pub(crate) Arc<Shared>);

fn io_error(e: Error) -> io::Error {
    let kind = match e.kind {
        ErrorKind::NotFound => io::ErrorKind::NotFound,
        // Callers tell "try again later" from a missing file by this kind and the message.
        ErrorKind::NotReady => io::ErrorKind::WouldBlock,
        ErrorKind::PermissionDenied => io::ErrorKind::PermissionDenied,
        ErrorKind::InvalidData => io::ErrorKind::InvalidData,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, format!("{:?}: {}", e.kind, e.message))
}

impl Files {
    /// Synchronous writes are for trusted native paths: below the content root for relative ones.
    fn trusted(&self, path: &Path) -> PathBuf {
        match &self.0.root {
            Some(root) => root.join(path),
            None => path.to_path_buf(),
        }
    }
}

impl SceneFiles for Files {
    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        match self.0.logical(path) {
            Some(key) => self.0.read_file(&key).map(|text| text.to_string()).map_err(io_error),
            None => StdSceneFiles.read_to_string(&self.trusted(path)),
        }
    }

    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        StdSceneFiles.write(&self.trusted(path), data)
    }

    fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        StdSceneFiles.create_dir_all(&self.trusted(dir))
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        StdSceneFiles.remove_file(&self.trusted(path))
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        match self.0.logical(dir) {
            Some(key) => Ok(self.0.file_names(&key).into_iter().map(|name| dir.join(name)).collect()),
            None => StdSceneFiles.list(&self.trusted(dir)),
        }
    }
}
