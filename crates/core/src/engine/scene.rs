//! Scene files (docs/SCENES.md, phase S1): a versioned RON file that lists the mods and
//! plugins a scene needs, the systems it enables and its entities with their components.
//!
//! Components are read and written by registry name through the [`TypeRegistry`](super::types::TypeRegistry)
//! (field layout and bytes), so Rust components marked `#[script_component]` and mod components
//! (`mod:<mod>/<Name>`) use the same codec. A field is a number or `true`/`false`; a field with
//! more than one value (`Vec2`, arrays) is a list. Entity fields are stored as raw bits. A scene
//! entity may carry an `id` (the raw bits it had when captured; snapshots set it): on load every
//! entity field whose value is one of the file's ids is remapped to the newly spawned entity, so
//! references between the scene's entities survive. Plain scene files have no ids and need no
//! remapping.
//!
//! ```text
//! Scene(
//!     format: 1,
//!     name: "level_1",
//!     requires: [],
//!     systems: ["plugin:coin_dash"],
//!     entities: [
//!         (components: { "Transform": { "position": [0.0, 1.0], "rotation": 0.0, "scale": [1.0, 1.0] } }),
//!     ],
//! )
//! ```
//!
//! Loading validates the whole file before it spawns anything: a bad file changes nothing.

mod capture;
mod load;
mod restart;
mod snapshot;
mod state;

pub use super::scene_files::{SceneFileSource, SceneFiles, StdSceneFiles};
pub use super::scene_format::{SCENE_FORMAT, Scene, SceneEntity, SceneError, SceneValue};
pub(crate) use super::scene_format::{decode_component, encode_component};
pub use restart::{RestartSnapshot, RestoreReport, RestoreSnapshotPlugin, restore_snapshot};
pub use snapshot::Snapshot;
pub(crate) use state::SceneState;
pub use state::{ResourceCopy, SceneLoaded, SceneOwned, SceneUnloaded, SystemInfo};
