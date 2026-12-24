//! The data of scene and prefab files and their component codec. Below both [`scene`](super::scene)
//! and [`prefab`](super::prefab), which do not import each other.

mod codec;
mod prefab_data;

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub(crate) use codec::{decode_component, encode_component};
pub(super) use codec::{decode_component_lenient, int_of, remap_entities, renumber_entities};
pub use prefab_data::{PREFAB_FORMAT, PREFABS_DIR, Prefab, PrefabApplyReport, PrefabInstance, valid_prefab_name};

/// The scene file format this engine reads and writes.
pub const SCENE_FORMAT: u32 = 1;

/// One field value: a scalar, or a list for fields with more than one value.
#[derive(Debug, Clone, PartialEq)]
pub enum SceneValue {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    List(Vec<SceneValue>),
}

impl Serialize for SceneValue {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            SceneValue::Bool(v) => s.serialize_bool(*v),
            SceneValue::Int(v) => s.serialize_i64(*v),
            SceneValue::UInt(v) => s.serialize_u64(*v),
            SceneValue::Float(v) => s.serialize_f64(*v),
            SceneValue::List(v) => v.serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for SceneValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = SceneValue;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a number, a bool or a list of them")
            }
            fn visit_bool<E>(self, v: bool) -> Result<SceneValue, E> {
                Ok(SceneValue::Bool(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<SceneValue, E> {
                Ok(SceneValue::Int(v))
            }
            fn visit_u64<E>(self, v: u64) -> Result<SceneValue, E> {
                Ok(SceneValue::UInt(v))
            }
            fn visit_f64<E>(self, v: f64) -> Result<SceneValue, E> {
                Ok(SceneValue::Float(v))
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut a: A) -> Result<SceneValue, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = a.next_element()? {
                    out.push(v);
                }
                Ok(SceneValue::List(out))
            }
        }
        d.deserialize_any(V)
    }
}

/// One entity of a scene: components by registry name, fields by name. Sorted maps keep the
/// written file stable.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneEntity {
    /// Stable id: the entity's raw bits when it was captured. Entity-typed fields of the scene
    /// that hold this value are remapped to the new entity on load. Optional; scene files
    /// written by [`Engine::save_scene`](crate::engine::Engine::save_scene) have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// The entity's [`Name`](crate::engine::components::Name) (Rust-only component, so it is not one of
    /// `components`): written by capture and snapshot, put back by load and restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A placed prefab (docs/SCENES.md S5): the name of a prefab file. The entry then lists no
    /// `components`; the entities of the prefab are spawned (root first, `id` and `name` here
    /// are the root's), with `overrides` applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefab: Option<String>,
    /// Field values of a placed prefab that differ from the prefab: `component -> field -> value`
    /// for the prefab's root, `#<local id>:<component>` for another entity of the prefab. A
    /// component the prefab lacks is added with these fields (the others zero). Only valid with
    /// `prefab`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, BTreeMap<String, SceneValue>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub components: BTreeMap<String, BTreeMap<String, SceneValue>>,
}

/// A scene file in memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// File format version (required); this engine reads [`SCENE_FORMAT`].
    pub format: u32,
    pub name: String,
    /// Plugins or mods that must be loaded.
    #[serde(default)]
    pub requires: Vec<String>,
    /// System names, or `plugin:<name>` for all systems of a plugin.
    #[serde(default)]
    pub systems: Vec<String>,
    #[serde(default)]
    pub entities: Vec<SceneEntity>,
}

/// Why a scene could not be read, checked or written. `scene` is the scene's name (the file
/// path or `<unnamed>` while it could not be parsed).
#[derive(Debug, thiserror::Error)]
pub enum SceneError {
    #[error("scene `{scene}`: cannot parse: {msg}")]
    Parse { scene: String, msg: String },
    #[error("scene `{scene}`: format {found} is not supported (this engine reads format {SCENE_FORMAT})")]
    Format { scene: String, found: u32 },
    #[error("scene `{scene}`: requires `{name}`, which is not loaded (neither a plugin nor a mod)")]
    Requires { scene: String, name: String },
    #[error("scene `{scene}`: unknown system `{name}`")]
    System { scene: String, name: String },
    #[error("scene `{scene}`: entity {entity}: unknown component `{component}`")]
    UnknownComponent { scene: String, entity: usize, component: String },
    #[error("scene `{scene}`: entity {entity}: `{component}` is not a component")]
    NotComponent { scene: String, entity: usize, component: String },
    #[error("scene `{scene}`: entity {entity}: `{component}`: field `{field}`: {msg}")]
    Field { scene: String, entity: usize, component: String, field: String, msg: String },
    #[error("scene `{scene}`: entity {entity}: `{component}`: {msg}")]
    Insert { scene: String, entity: usize, component: String, msg: String },
    #[error("scene `{scene}`: entity {entity}: id {id} is used by an earlier entity")]
    DuplicateId { scene: String, entity: usize, id: u64 },
    #[error("scene `{scene}`: entity {entity}: EditorId {id} is used by an earlier entity")]
    DuplicateEditorId { scene: String, entity: usize, id: u64 },
    #[error("scene `{scene}`: entity {entity}: prefab `{prefab}`: {msg}")]
    Prefab { scene: String, entity: usize, prefab: String, msg: String },
    #[error("no scene is loaded")]
    NoScene,
    #[error("snapshot is inconsistent: {0}")]
    Snapshot(String),
    #[error("scene file `{path}`: {msg}")]
    Io { path: String, msg: String },
}

impl SceneError {
    /// The error with its entity index translated through `origin` (expanded index to the
    /// index of the entry in the file): prefab placements expand to several entities.
    pub(in crate::engine) fn remap_entity(mut self, origin: &[usize]) -> SceneError {
        match &mut self {
            SceneError::UnknownComponent { entity, .. }
            | SceneError::NotComponent { entity, .. }
            | SceneError::Field { entity, .. }
            | SceneError::Insert { entity, .. }
            | SceneError::DuplicateId { entity, .. }
            | SceneError::DuplicateEditorId { entity, .. }
            | SceneError::Prefab { entity, .. } => {
                if let Some(o) = origin.get(*entity) {
                    *entity = *o;
                }
            }
            _ => {}
        }
        self
    }
}

impl Scene {
    /// Parse a scene from RON text (the format version is checked by [`Engine::load_scene_str`](crate::engine::Engine::load_scene_str)).
    pub fn from_ron(text: &str) -> Result<Scene, SceneError> {
        ron::from_str(text).map_err(|e| SceneError::Parse { scene: "<unnamed>".into(), msg: e.to_string() })
    }

    /// Write the scene as RON. The output is stable: the same scene gives the same text.
    pub fn to_ron(&self) -> String {
        let cfg = ron::ser::PrettyConfig::new().struct_names(true);
        ron::ser::to_string_pretty(self, cfg).expect("a scene always serialises") + "\n"
    }
}
