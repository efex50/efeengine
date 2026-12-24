//! A `SceneFileSource` resource replaces the file system behind scene and prefab files.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use efeengine_core::ecs::{Scene, SceneEntity, SceneError, SceneFileSource, SceneFiles};
use efeengine_core::engine::prefab::{PREFAB_FORMAT, Prefab};
use efeengine_core::prelude::*;

#[derive(Clone, Default)]
struct Memory(Arc<Mutex<BTreeMap<PathBuf, Vec<u8>>>>);

fn missing() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "not in memory")
}

impl SceneFiles for Memory {
    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let data = self.0.lock().unwrap().get(path).cloned().ok_or_else(missing)?;
        Ok(String::from_utf8(data).unwrap())
    }
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        self.0.lock().unwrap().insert(path.to_owned(), data.to_vec());
        Ok(())
    }
    fn create_dir_all(&self, _dir: &Path) -> io::Result<()> {
        Ok(())
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.0.lock().unwrap().remove(path).map(|_| ()).ok_or_else(missing)
    }
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        Ok(self.0.lock().unwrap().keys().filter(|p| p.parent() == Some(dir)).cloned().collect())
    }
}

#[test]
fn scene_and_prefab_files_go_through_the_source() {
    let files = Memory::default();
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.resources_mut().insert(SceneFileSource::new(files.clone()));
    // Not a directory of the real file system.
    engine.set_prefab_dir("mem/prefabs");

    let entity = SceneEntity { id: Some(1), name: Some("Box".into()), ..Default::default() };
    let mut with_transform = entity.clone();
    with_transform.components.insert("Transform".into(), Default::default());
    let prefab = Prefab { format: PREFAB_FORMAT, name: "Box".into(), entities: vec![with_transform] };
    engine.save_prefab(&prefab).unwrap();
    assert!(files.0.lock().unwrap().contains_key(Path::new("mem/prefabs/Box.ron")));
    assert_eq!(engine.prefab_names(), ["Box"]);
    assert_eq!(engine.load_prefab("Box").unwrap().entities.len(), 1);

    let scene = Scene {
        format: 1,
        name: "level".into(),
        requires: Vec::new(),
        systems: Vec::new(),
        entities: vec![SceneEntity { prefab: Some("Box".into()), ..Default::default() }],
    };
    files.write(Path::new("mem/level.ron"), scene.to_ron().as_bytes()).unwrap();
    assert_eq!(engine.load_scene_file("mem/level.ron").unwrap().len(), 1);
    engine.save_scene("mem/saved.ron").unwrap();
    assert!(files.read_to_string(Path::new("mem/saved.ron")).unwrap().contains("\"Box\""));

    engine.remove_prefab("Box").unwrap();
    assert!(engine.prefab_names().is_empty());
    // Removing what is not there stays fine.
    engine.remove_prefab("Box").unwrap();
    assert!(matches!(engine.load_scene_file("mem/nope.ron"), Err(SceneError::Io { .. })));
}
