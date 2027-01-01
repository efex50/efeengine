//! Transactional map publication records applied atomically at the fixed-tick boundary.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use efeengine_platform::{Completer, Request};

use crate::graph::mesh::NavMesh;
use crate::ids::{MapId, ObstacleId};
use crate::runtime::overlay_geom::ObstacleShape;

/// Metadata attached to a background-carved map publication so the mesh swap and overlay update
/// happen atomically in the same fixed-tick publish step.
#[derive(Clone)]
pub(crate) struct CarvePublishMeta {
    pub(crate) carved: Arc<[(ObstacleId, ObstacleShape, f32)]>,
    pub(crate) expected_game_replace_gen: u64,
    pub(crate) aborted: Arc<AtomicBool>,
}

/// Logical identity of a map source used to supersede outdated bake jobs and publications.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MapSourceKey(pub String);

impl MapSourceKey {
    /// Construct a source key from any string-like label.
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    /// Borrow the underlying string key.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Reason a queued publication record was discarded without replacing the live map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PublishDiscardReason {
    /// Target map handle is no longer loaded or its generation changed.
    MapMissing,
    /// Target map's scene ID changed or its scene was unloaded.
    SceneMismatch,
    /// A newer source revision was already published onto this map.
    StaleRevision,
    /// Failed to allocate a new map slot or advance revision counter.
    Limit,
}

/// Outcome delivered back to [`NavBuilds`](crate::NavBuilds) once `nav_publish` processes an op.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PublishOutcome {
    /// Atomically inserted or swapped into [`Navigation`](crate::Navigation).
    Published {
        /// Handle of the live map.
        map: MapId,
        /// Newly stamped topology revision.
        revision: u64,
    },
    /// Safely dropped without altering the live map.
    Discarded {
        /// Specific reason the result was thrown away.
        reason: PublishDiscardReason,
    },
}

/// Destination for a transactional map publication record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishTarget {
    /// Insert a new named map, or atomically replace the live map with the same name.
    UpsertByName {
        /// Unique runtime map name.
        name: String,
        /// Optional owning scene ID (checked against existing entry on replace).
        scene_id: Option<u32>,
    },
    /// Atomically replace an existing live map handle.
    ReplaceMap {
        /// Target map handle.
        map: MapId,
        /// Expected owning scene ID (`None` skips scene matching if the map is unowned).
        expected_scene_id: Option<u32>,
    },
}

/// Single atomic publication operation staged for the next `nav_publish` fixed-tick boundary.
pub struct PublishOp {
    /// Where to insert or replace the mesh.
    pub target: PublishTarget,
    /// Validated immutable mesh to publish.
    pub mesh: NavMesh,
    /// Monotonic source revision (`0` disables revision ordering checks).
    pub source_revision: u64,
    /// Optional completion receipt signaled when `publish_pending` processes this op.
    pub receipt: Option<Completer<PublishOutcome>>,
    /// Internal carve metadata when published by [`NavCarving`](crate::NavCarving).
    pub(crate) carve_meta: Option<CarvePublishMeta>,
}

impl PublishOp {
    /// Create a publication operation and return its non-blocking [`Request<PublishOutcome>`].
    pub fn with_receipt(target: PublishTarget, mesh: NavMesh, source_revision: u64) -> (Self, Request<PublishOutcome>) {
        let (completer, request) = Request::pending();
        (Self { target, mesh, source_revision, receipt: Some(completer), carve_meta: None }, request)
    }

    /// Create a fire-and-forget publication operation.
    pub fn new(target: PublishTarget, mesh: NavMesh, source_revision: u64) -> Self {
        Self { target, mesh, source_revision, receipt: None, carve_meta: None }
    }

    pub(crate) fn with_carve_meta(mut self, meta: Option<CarvePublishMeta>) -> Self {
        self.carve_meta = meta;
        self
    }
}

/// Group of publication operations applied together between ticks inside one `publish_pending` pass.
#[derive(Default)]
pub struct PublishBatch {
    /// Operations applied sequentially inside the same fixed-tick boundary.
    pub ops: Vec<PublishOp>,
}

impl PublishBatch {
    /// Create an empty batch.
    pub fn new() -> Self {
        Self { ops: Vec::new() }
    }

    /// Append one publication operation to the batch.
    pub fn push(&mut self, op: PublishOp) {
        self.ops.push(op);
    }

    /// Number of operations in this batch.
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Returns `true` when the batch contains no operations.
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }
}
