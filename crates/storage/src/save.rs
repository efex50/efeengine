//! Queued saves of scenes and prefabs into the player's storage.

use std::path::Path;
use std::sync::Arc;

use efeengine_core::ecs::Scene;
use efeengine_core::engine::prefab::{Prefab, checked_prefab};
use efeengine_core::prelude::Engine;
use efeengine_platform::{Error, ErrorKind, Result, fs::Key};

use crate::state::{Shared, overlay_key};
use crate::{Storage, StorageStatus};

fn shared(engine: &Engine) -> Result<Arc<Shared>> {
    let storage = engine.resources().get::<Storage>();
    storage.map(|s| s.0.clone()).ok_or_else(|| Error::new(ErrorKind::NotReady, "storage.save", "add StoragePlugin first"))
}

fn content_key(shared: &Shared, path: &Path) -> Result<Key> {
    shared.logical(path).ok_or_else(|| {
        let message = format!("{}: not a path below the game's content root", path.display());
        Error::new(ErrorKind::InvalidPath, "storage.save", message)
    })
}

fn submit(engine: &mut Engine, path: &Path, text: Option<String>) -> Result<()> {
    let shared = shared(engine)?;
    let key = overlay_key(&content_key(&shared, path)?)?;
    let target = shared.submit(key, text.map(|t| t.into_bytes().into()))?;
    if let Some(status) = engine.resources_mut().get_mut::<StorageStatus>() {
        status.apply(&crate::StorageEvent::Saving(target));
        status.pending = shared.pending();
    }
    Ok(())
}

fn stem(path: &Path) -> &str {
    path.file_stem().and_then(|s| s.to_str()).unwrap_or("scene")
}

/// [`Engine::save_scene`] into the player's storage: the scene-owned entities, which
/// `load_scene_file(path)` returns once [`StorageEvent::Saved`](crate::StorageEvent) arrives.
pub fn save_scene(engine: &mut Engine, path: impl AsRef<Path>) -> Result<()> {
    let text = engine.capture_scene(stem(path.as_ref())).to_ron();
    submit(engine, path.as_ref(), Some(text))
}

/// Saves a scene value (for example [`Engine::capture_world_scene`]) after validating it.
pub fn save_scene_data(engine: &mut Engine, path: impl AsRef<Path>, scene: &Scene) -> Result<()> {
    engine.validate_scene(scene).map_err(|e| Error::new(ErrorKind::InvalidData, "storage.save", e.to_string()))?;
    submit(engine, path.as_ref(), Some(scene.to_ron()))
}

/// Checks `prefab` and saves it as `<prefab dir>/<name>.ron`; returns the normalised prefab. A
/// prefab registered in memory under the same name still wins over the saved file.
pub fn save_prefab(engine: &mut Engine, prefab: &Prefab) -> Result<Prefab> {
    let checked = checked_prefab(engine, prefab).map_err(|e| Error::new(ErrorKind::InvalidData, "storage.save", e.to_string()))?;
    let dir = engine.prefab_dir().ok_or_else(|| Error::new(ErrorKind::NotFound, "storage.save", "no prefab directory"))?;
    let path = dir.join(format!("{}.ron", checked.name));
    submit(engine, &path, Some(checked.to_ron()))?;
    Ok(checked)
}

/// Removes the player's saved copy of `path`; loads then return the bundled file again.
pub fn delete_overlay(engine: &mut Engine, path: impl AsRef<Path>) -> Result<()> {
    submit(engine, path.as_ref(), None)
}
