//! Carrying the world over a restart of the game (docs/EDITOR.md E6.2).

use crate::engine::scene_files::{SceneFiles, StdSceneFiles};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::SceneOwned;
use super::load::DecodedEntity;
use crate::engine::Engine;
use crate::engine::scene_format::{PrefabInstance, SCENE_FORMAT, Scene, SceneError, decode_component_lenient, int_of};
use crate::engine::schedule::Stage;

/// The world handed from one run of the game to the next on a seamless restart (docs/EDITOR.md
/// E6.2): the same entity list as a [`Snapshot`] (with ids, so references survive), plus
/// ownership, as RON text. [`Engine::restore_lenient`] reads it with a tolerant decoder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestartSnapshot {
    pub scene: Scene,
    /// Per entity of `scene`: the `(scene id, scene name)` of its `SceneOwned`, if any.
    pub owners: Vec<Option<(u32, String)>>,
    /// Per entity of `scene`: the prefab it belongs to and its local id in it, if linked (the
    /// prefab is read again when the snapshot is restored).
    #[serde(default)]
    pub prefabs: Vec<Option<(String, u64)>>,
}

impl RestartSnapshot {
    pub fn to_ron(&self) -> String {
        let cfg = ron::ser::PrettyConfig::new().struct_names(true);
        ron::ser::to_string_pretty(self, cfg).expect("a restart snapshot always serialises") + "\n"
    }

    pub fn from_ron(text: &str) -> Result<Self, SceneError> {
        ron::from_str(text).map_err(|e| SceneError::Parse { scene: "<restart snapshot>".into(), msg: e.to_string() })
    }
}

/// What [`Engine::restore_lenient`] did: how many entities it spawned and everything it had to
/// drop, default or skip.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RestoreReport {
    pub entities: usize,
    pub warnings: Vec<String>,
}

impl Engine {
    /// Capture what a restart must carry over: [`snapshot`](Self::snapshot)'s entities and
    /// ownership, as a serialisable value.
    pub fn restart_snapshot(&self) -> RestartSnapshot {
        let snap = self.snapshot();
        let prefabs = snap.tags.iter().map(|t| t.as_ref().map(|t| (t.prefab().to_string(), t.local()))).collect();
        RestartSnapshot { scene: snap.scene, owners: snap.owners, prefabs }
    }

    /// Replace the world's captured entities with those of `snap`, tolerating a changed
    /// layout (see `decode_component_lenient`): unknown fields are dropped, new fields are
    /// zero, a component the game no longer registers is skipped (all with a warning in the
    /// report), and the entity is kept with its other components. References between the
    /// restored entities are remapped as in [`restore`](Self::restore).
    ///
    /// Ownership: entities that belonged to the scene now active (same name, usually the one
    /// the game's setup just loaded) are owned by it again; other scene owners get a fresh
    /// scene id. System flags and resources are not restored: the new run's setup decides them.
    ///
    /// Fails (world untouched) only for a wrong format version or a malformed snapshot.
    pub fn restore_lenient(&mut self, snap: &RestartSnapshot) -> Result<RestoreReport, SceneError> {
        let name = snap.scene.name.clone();
        if snap.scene.format != SCENE_FORMAT {
            return Err(SceneError::Format { scene: name, found: snap.scene.format });
        }
        if snap.owners.len() != snap.scene.entities.len() {
            return Err(SceneError::Snapshot(format!("{} owner entries for {} entities", snap.owners.len(), snap.scene.entities.len())));
        }
        let mut ids = BTreeSet::new();
        for (i, ent) in snap.scene.entities.iter().enumerate() {
            if let Some(id) = ent.id.filter(|id| !ids.insert(*id)) {
                return Err(SceneError::DuplicateId { scene: name, entity: i, id });
            }
        }
        let mut warnings = Vec::new();
        let mut decoded: Vec<DecodedEntity> = Vec::with_capacity(snap.scene.entities.len());
        let mut editor_ids = BTreeSet::new();
        for (i, ent) in snap.scene.entities.iter().enumerate() {
            let mut comps = Vec::new();
            for (cname, fields) in &ent.components {
                let what = format!("entity {i} component `{cname}`");
                match self.types().by_name(cname) {
                    None => warnings.push(format!("{what}: no such component any more, skipped")),
                    Some(entry) if !entry.is_component() => warnings.push(format!("{what}: is no longer a component, skipped")),
                    Some(entry) => {
                        let bytes = decode_component_lenient(entry, fields, &what, &mut warnings);
                        if cname == "EditorId" {
                            // Duplicate editor ids would break the editor's lookups.
                            let id = fields.get("id").and_then(int_of);
                            if id.is_some_and(|id| !editor_ids.insert(id)) {
                                warnings.push(format!("{what}: duplicate editor id, skipped"));
                                continue;
                            }
                        }
                        comps.push((entry.id(), bytes));
                    }
                }
            }
            decoded.push(comps);
        }
        // Scene ids: the active scene keeps its id, any other old scene gets a new one.
        let active = self.scene_state.active.as_ref().map(|a| (a.id, a.name.to_string()));
        let mut next = self.scene_state.next_id;
        let mut fresh: BTreeMap<u32, u32> = BTreeMap::new();
        let owners: Vec<Option<SceneOwned>> = snap
            .owners
            .iter()
            .map(|o| {
                o.as_ref().map(|(old, n)| match &active {
                    Some((id, an)) if an == n => SceneOwned { id: *id, name: Arc::from(n.as_str()) },
                    _ => {
                        let id = *fresh.entry(*old).or_insert_with(|| {
                            next += 1;
                            next
                        });
                        SceneOwned { id, name: Arc::from(n.as_str()) }
                    }
                })
            })
            .collect();
        for e in self.captured_entities(false) {
            let _ = self.state.world.despawn(e);
        }
        let tags: Vec<Option<PrefabInstance>> = (0..owners.len())
            .map(|i| snap.prefabs.get(i).cloned().flatten().and_then(|(name, local)| self.prefab_tag(&name, local)))
            .collect();
        let spawned = self.spawn_decoded(&snap.scene, &decoded, &owners, &tags)?;
        self.scene_state.next_id = next;
        Ok(RestoreReport { entities: spawned.len(), warnings })
    }
}

/// Restores a restart snapshot on the second frame (after the game's own setup), tolerating a
/// changed component layout (see [`Engine::restore_lenient`]). The snapshot path comes from the
/// `EFE_RESTORE_SNAPSHOT` environment variable ([`RestoreSnapshotPlugin::from_env`], the default)
/// or [`RestoreSnapshotPlugin::with_restore`]. Its system is a global system, so it runs even
/// while the in-game editor is frozen in Edit mode. Add it after the game's setup plugins; it is
/// a no-op without a snapshot path. Also replaces the standalone editor link's restore
/// (docs/EDITOR.md E6.2).
pub struct RestoreSnapshotPlugin {
    restore: Option<PathBuf>,
}

impl RestoreSnapshotPlugin {
    /// Restore the file named by `EFE_RESTORE_SNAPSHOT`, if it is set and non-empty.
    pub fn from_env() -> Self {
        RestoreSnapshotPlugin {
            restore: efeengine_platform::env::var_os("EFE_RESTORE_SNAPSHOT").ok().flatten().filter(|v| !v.is_empty()).map(Into::into),
        }
    }

    /// Restore `path` on the second frame.
    pub fn with_restore(mut self, path: impl Into<PathBuf>) -> Self {
        self.restore = Some(path.into());
        self
    }

    /// The disabled plugin (adds nothing).
    pub fn off() -> Self {
        RestoreSnapshotPlugin { restore: None }
    }
}

impl Default for RestoreSnapshotPlugin {
    fn default() -> Self {
        Self::from_env()
    }
}

impl crate::engine::plugin::Plugin for RestoreSnapshotPlugin {
    fn name(&self) -> &str {
        "efeengine-restore-snapshot"
    }

    fn build(&self, engine: &mut Engine) {
        let Some(path) = self.restore.clone() else { return };
        let mut restore = Some((path, 0u32));
        engine
            .add_system(Stage::PostUpdate, move |ctx| {
                if let Some((path, frames)) = &mut restore {
                    *frames += 1;
                    if *frames == 2 {
                        let path = path.clone();
                        restore = None;
                        ctx.commands.engine_task(move |e| restore_snapshot(e, &path));
                    }
                }
            })
            .order(crate::engine::order::LATE + 100)
            .name("restore_snapshot");
        // The restore must run while the editor freezes the game (Edit mode): keep it running.
        if let Err(e) = engine.set_global_system("restore_snapshot") {
            engine.logger.error(&format!("restore snapshot: {e}"));
        }
    }
}

/// Read the restart snapshot at `path` and restore it; every outcome is logged, never fatal.
pub fn restore_snapshot(e: &mut Engine, path: &Path) {
    let text = match StdSceneFiles.read_to_string(path) {
        Ok(t) => t,
        Err(err) => return e.logger.error(&format!("restore snapshot: cannot read {}: {err}", path.display())),
    };
    match RestartSnapshot::from_ron(&text).and_then(|s| e.restore_lenient(&s)) {
        Ok(report) => {
            for w in &report.warnings {
                e.logger.warn(&format!("restart restore: {w}"));
            }
            e.logger.info(&format!("restart restore: {} entities restored, {} warnings", report.entities, report.warnings.len()));
        }
        Err(err) => e.logger.error(&format!("restart restore failed, world left as the game set it up: {err}")),
    }
}
