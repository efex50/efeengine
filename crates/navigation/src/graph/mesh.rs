//! Immutable validated navigation mesh and cloneable snapshot handle.

use std::sync::Arc;

use crate::config::AgentProfile;
use crate::graph::overlay::NavOverlay;
use crate::graph::region::{ActionRecord, PortalEdge, Region, Transition};
use crate::graph::spatial::SpatialIndex;
use crate::ids::MapId;
use crate::units::{AabbQ, NavBounds, NavMode, QPoint, Quantizer};

/// Immutable validated navigation topology shared across queries.
#[derive(Clone, Debug)]
pub struct NavMesh {
    pub(crate) map_id: MapId,
    pub(crate) revision: u64,
    pub(crate) mode: NavMode,
    pub(crate) profile: AgentProfile,
    pub(crate) quantizer: Quantizer,
    pub(crate) bounds_q: Option<AabbQ>,
    pub(crate) vertices: Box<[QPoint]>,
    pub(crate) regions: Box<[Region]>,
    pub(crate) transitions: Box<[Transition]>,
    pub(crate) portals: Box<[PortalEdge]>,
    pub(crate) actions: Box<[ActionRecord]>,
    pub(crate) shortcut_links: Box<[u32]>,
    pub(crate) present_areas_mask: u32,
    pub(crate) spatial: SpatialIndex,
}

impl NavMesh {
    /// Navigation mode and axis convention.
    pub const fn mode(&self) -> NavMode {
        self.mode
    }

    /// Physical agent profile baked/authored for this mesh.
    pub const fn profile(&self) -> &AgentProfile {
        &self.profile
    }

    /// Map handle associated with this mesh (`MapId::INVALID` for standalone meshes).
    pub const fn map_id(&self) -> MapId {
        self.map_id
    }

    /// Monotonic revision of this mesh topology.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Quantizer mapping world-unit coordinates to integer quanta.
    pub const fn quantizer(&self) -> Quantizer {
        self.quantizer
    }

    /// Number of navigable regions.
    pub fn region_count(&self) -> usize {
        self.regions.len()
    }

    /// Number of directed transitions.
    pub fn transition_count(&self) -> usize {
        self.transitions.len()
    }

    /// Number of portal records.
    pub fn portal_count(&self) -> usize {
        self.portals.len()
    }

    /// Number of explicit link action records.
    pub fn action_count(&self) -> usize {
        self.actions.len()
    }

    /// World-space bounding box covering all regions, or `None` when the mesh is empty.
    pub fn bounds(&self) -> Option<NavBounds> {
        self.bounds_q.map(|b| self.quantizer.dequantize_bounds(self.mode, b))
    }

    /// Quantized bounding box covering all regions.
    pub const fn bounds_q(&self) -> Option<AabbQ> {
        self.bounds_q
    }

    /// Bitmask of area IDs present on at least one region or link.
    pub const fn present_areas_mask(&self) -> u32 {
        self.present_areas_mask
    }

    /// All regions in stable ID order.
    pub fn regions(&self) -> &[Region] {
        &self.regions
    }

    /// All vertices referenced by regions.
    pub fn vertices(&self) -> &[QPoint] {
        &self.vertices
    }

    /// Vertices belonging to `region`.
    pub fn region_vertices(&self, region: &Region) -> &[QPoint] {
        let start = region.vertex_start as usize;
        let end = start + region.vertex_count as usize;
        &self.vertices[start..end]
    }

    /// All directed transitions in canonical order.
    pub fn transitions(&self) -> &[Transition] {
        &self.transitions
    }

    /// Outgoing directed transitions belonging to `region`.
    pub fn region_transitions(&self, region: &Region) -> &[Transition] {
        let start = region.transition_start as usize;
        let end = start + region.transition_count as usize;
        &self.transitions[start..end]
    }

    /// All portal edge records.
    pub fn portals(&self) -> &[PortalEdge] {
        &self.portals
    }

    /// All link action records.
    pub fn actions(&self) -> &[ActionRecord] {
        &self.actions
    }

    /// Indices of link transitions with non-zero displacement that could violate A* admissibility.
    pub fn shortcut_links(&self) -> &[u32] {
        &self.shortcut_links
    }

    /// Deterministic flat BVH accelerating bounded nearest-point lookup.
    pub const fn spatial(&self) -> &SpatialIndex {
        &self.spatial
    }

    /// Wrap this mesh in a cloneable [`NavSnapshot`] for incremental queries.
    pub fn snapshot(self) -> NavSnapshot {
        NavSnapshot::new(Arc::new(self))
    }
}

/// Cheaply cloneable immutable handle to a [`NavMesh`] and optional [`NavOverlay`] used by
/// incremental searches so every search sees one unchanging state for its entire lifetime.
#[derive(Clone, Debug)]
pub struct NavSnapshot {
    mesh: Arc<NavMesh>,
    overlay: Option<Arc<NavOverlay>>,
}

impl NavSnapshot {
    /// Wrap a shared [`NavMesh`] in a snapshot handle with no dynamic overlay.
    pub fn new(mesh: Arc<NavMesh>) -> Self {
        Self { mesh, overlay: None }
    }

    /// Wrap a shared [`NavMesh`] together with an optional immutable [`NavOverlay`].
    pub fn with_overlay(mesh: Arc<NavMesh>, overlay: Option<Arc<NavOverlay>>) -> Self {
        Self { mesh, overlay }
    }

    /// Borrow the underlying immutable [`NavMesh`].
    pub fn mesh(&self) -> &NavMesh {
        &self.mesh
    }

    /// Clone the underlying `Arc<NavMesh>` handle without cloning the mesh data.
    pub fn mesh_arc(&self) -> Arc<NavMesh> {
        Arc::clone(&self.mesh)
    }

    /// Borrow the immutable dynamic overlay captured with this snapshot, if any.
    pub fn overlay(&self) -> Option<&NavOverlay> {
        self.overlay.as_deref()
    }
}
