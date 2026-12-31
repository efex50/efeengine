//! Steppable untrusted-mesh validator and derived-field builder for decoded `.efnav` v1.0 files.

use std::collections::BTreeMap;

use crate::asset::decode::DecodedAsset;
use crate::asset::format::{AssetError, AssetLimits, try_reserve_exact};
use crate::error::TopologyError;
use crate::geometry::predicates::{PolygonCheck, segment_on_directed_edge_ccw, validate_convex_ccw_plane};
use crate::graph::mesh::NavMesh;
use crate::graph::region::{RegionKind, TransitionKind};
use crate::graph::spatial::SpatialIndex;
use crate::ids::MapId;
use crate::units::{AabbQ, MAX_AREAS, NavMode, QPoint};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValidatePhase {
    Regions,
    Transitions,
    Tiles,
    Done,
}

/// Bounded incremental validator matching every invariant of [`validate_mesh`](crate::validate_mesh)
/// plus `.efnav` limits (`max_vertices_per_polygon`, `max_outgoing_per_region`, contiguous vertices
/// and optional `TILE` descriptors).
///
/// Also derives `bounds_q`, `present_areas_mask`, `shortcut_links` and transition
/// `exit_point`/`arrival_point` deterministically.
pub(crate) struct AssetValidator {
    mode: NavMode,
    limits: AssetLimits,
    phase: ValidatePhase,
    cursor: usize,
    vertex_cursor: usize,
    trans_cursor: usize,
    tile_region_cursor: usize,
    bounds_q: Option<AabbQ>,
    present_areas_mask: u32,
    shortcut_links: Vec<u32>,
    /// Maps non-zero `link_id` -> `(first_from, first_to, count)`.
    /// Allows at most one forward `(a, b)` and one matching reverse `(b, a)` transition.
    seen_links: BTreeMap<u64, (u32, u32, u8)>,
    seen_link_bytes: u64,
    base_memory_bytes: u64,
    done_units: u64,
    total_units: u64,
}

impl AssetValidator {
    pub(crate) fn new(asset: &DecodedAsset, limits: AssetLimits, base_memory_bytes: u64) -> Result<Self, AssetError> {
        let mut shortcut_links = Vec::new();
        let max_shortcuts = asset.actions.len().min(asset.transitions.len());
        if max_shortcuts > 0 {
            try_reserve_exact(&mut shortcut_links, max_shortcuts, "shortcut_links")?;
        }
        let total_units = asset.regions.len() as u64 + asset.transitions.len() as u64 + asset.tiles.len() as u64;
        Ok(Self {
            mode: asset.header.mode,
            limits,
            phase: ValidatePhase::Regions,
            cursor: 0,
            vertex_cursor: 0,
            trans_cursor: 0,
            tile_region_cursor: 0,
            bounds_q: None,
            present_areas_mask: 0,
            shortcut_links,
            seen_links: BTreeMap::new(),
            seen_link_bytes: 0,
            base_memory_bytes,
            done_units: 0,
            total_units,
        })
    }

    pub(crate) const fn done_units(&self) -> u64 {
        self.done_units
    }

    pub(crate) const fn total_units(&self) -> u64 {
        self.total_units
    }

    /// Approximate extra scratch memory held during validation (bytes).
    pub(crate) fn scratch_bytes(&self) -> u64 {
        self.seen_link_bytes.saturating_add((self.shortcut_links.capacity() * std::mem::size_of::<u32>()) as u64)
    }

    /// Validate one region, transition or tile descriptor. Returns `Ok(true)` once finished.
    pub(crate) fn step_one(&mut self, asset: &mut DecodedAsset) -> Result<bool, AssetError> {
        let mode = self.mode;
        loop {
            match self.phase {
                ValidatePhase::Regions => {
                    if self.cursor >= asset.regions.len() {
                        if self.vertex_cursor != asset.vertices.len() {
                            return Err(AssetError::InvalidRecord { what: "VERT contains unreferenced trailing vertices" });
                        }
                        if self.trans_cursor != asset.transitions.len() {
                            return Err(TopologyError::InvalidTransitionRange { region: 0 }.into());
                        }
                        self.phase = ValidatePhase::Transitions;
                        self.cursor = 0;
                        continue;
                    }
                    self.validate_region(asset, mode, self.cursor)?;
                    self.cursor += 1;
                    self.done_units += 1;
                    return Ok(false);
                }
                ValidatePhase::Transitions => {
                    if self.cursor >= asset.transitions.len() {
                        self.seen_links.clear();
                        self.seen_link_bytes = 0;
                        self.phase = ValidatePhase::Tiles;
                        self.cursor = 0;
                        continue;
                    }
                    self.validate_transition(asset, mode, self.cursor)?;
                    self.cursor += 1;
                    self.done_units += 1;
                    return Ok(false);
                }
                ValidatePhase::Tiles => {
                    if self.cursor >= asset.tiles.len() {
                        self.phase = ValidatePhase::Done;
                        return Ok(true);
                    }
                    self.validate_tile(asset, mode, self.cursor)?;
                    self.cursor += 1;
                    self.done_units += 1;
                    return Ok(false);
                }
                ValidatePhase::Done => return Ok(true),
            }
        }
    }

    fn validate_region(&mut self, asset: &DecodedAsset, mode: NavMode, idx: usize) -> Result<(), AssetError> {
        let r = &asset.regions[idx];
        let rid = idx as u32;
        if r.id != rid {
            return Err(TopologyError::InvalidTransitionRange { region: rid }.into());
        }
        if usize::from(r.area) >= MAX_AREAS {
            return Err(TopologyError::InvalidArea { region: rid, area: r.area }.into());
        }
        let v_start = r.vertex_start as usize;
        let v_len = usize::from(r.vertex_count);
        if v_start != self.vertex_cursor {
            return Err(TopologyError::VertexOutOfBounds { region: rid }.into());
        }
        let v_end = v_start.checked_add(v_len).ok_or(TopologyError::VertexOutOfBounds { region: rid })?;
        if v_end > asset.vertices.len() {
            return Err(TopologyError::VertexOutOfBounds { region: rid }.into());
        }
        self.vertex_cursor = v_end;

        let verts = &asset.vertices[v_start..v_end];
        for &v in verts {
            if !v.is_in_range(mode) {
                return Err(TopologyError::CoordinateOutOfRange { region: rid }.into());
            }
        }
        match r.kind {
            RegionKind::Waypoint => {
                if v_len != 1 {
                    return Err(TopologyError::InvalidVertexCount { region: rid, count: v_len }.into());
                }
            }
            RegionKind::SurfaceInterval => {
                if mode != NavMode::Platform2D || v_len != 2 {
                    return Err(TopologyError::InvalidVertexCount { region: rid, count: v_len }.into());
                }
                if verts[0].x >= verts[1].x {
                    return Err(TopologyError::DegenerateSurface { region: rid }.into());
                }
            }
            RegionKind::ConvexPolygon => {
                if v_len > self.limits.max_vertices_per_polygon {
                    return Err(AssetError::Limit {
                        what: "vertices_per_polygon",
                        value: v_len as u64,
                        limit: self.limits.max_vertices_per_polygon as u64,
                    });
                }
                if mode == NavMode::Platform2D || v_len < 3 {
                    return Err(TopologyError::InvalidVertexCount { region: rid, count: v_len }.into());
                }
                match validate_convex_ccw_plane(mode, verts) {
                    PolygonCheck::Valid => {}
                    PolygonCheck::InvalidCount => return Err(TopologyError::InvalidVertexCount { region: rid, count: v_len }.into()),
                    PolygonCheck::SelfIntersecting => return Err(TopologyError::SelfIntersectingPolygon { region: rid }.into()),
                    PolygonCheck::NonConvexOrCw => return Err(TopologyError::NonConvexPolygon { region: rid }.into()),
                }
            }
        }
        let computed_bounds = AabbQ::from_points(verts).ok_or(TopologyError::InvalidVertexCount { region: rid, count: v_len })?;
        if computed_bounds != r.bounds {
            return Err(TopologyError::InvalidBounds { region: rid }.into());
        }
        self.bounds_q = Some(match self.bounds_q {
            None => computed_bounds,
            Some(b) => b.union(computed_bounds),
        });
        self.present_areas_mask |= 1u32 << r.area;

        let t_start = r.transition_start as usize;
        let t_len = r.transition_count as usize;
        if t_len > self.limits.max_outgoing_per_region {
            return Err(AssetError::Limit {
                what: "outgoing_per_region",
                value: t_len as u64,
                limit: self.limits.max_outgoing_per_region as u64,
            });
        }
        let t_end = t_start.checked_add(t_len).ok_or(TopologyError::InvalidTransitionRange { region: rid })?;
        if t_start != self.trans_cursor || t_end > asset.transitions.len() {
            return Err(TopologyError::InvalidTransitionRange { region: rid }.into());
        }
        self.trans_cursor = t_end;
        let slice = &asset.transitions[t_start..t_end];
        for t in slice {
            if t.from != rid {
                return Err(TopologyError::InvalidTransitionRange { region: rid }.into());
            }
        }
        for pair in slice.windows(2) {
            let a = (pair[0].to, pair[0].kind, pair[0].link_id);
            let b = (pair[1].to, pair[1].kind, pair[1].link_id);
            if a > b {
                return Err(TopologyError::InvalidTransitionRange { region: rid }.into());
            }
        }
        Ok(())
    }

    fn validate_transition(&mut self, asset: &mut DecodedAsset, mode: NavMode, idx: usize) -> Result<(), AssetError> {
        let region_count = asset.regions.len();
        let tid = idx as u32;
        let t = asset.transitions[idx];
        if t.id != tid {
            return Err(TopologyError::InvalidTransitionRange { region: t.from }.into());
        }
        if t.from as usize >= region_count {
            return Err(TopologyError::RegionOutOfBounds { transition: tid, region: t.from }.into());
        }
        if t.to as usize >= region_count {
            return Err(TopologyError::RegionOutOfBounds { transition: tid, region: t.to }.into());
        }
        if usize::from(t.area) >= MAX_AREAS {
            return Err(TopologyError::InvalidArea { region: t.from, area: t.area }.into());
        }
        self.present_areas_mask |= 1u32 << t.area;

        if t.link_id != 0 {
            if let Some(entry) = self.seen_links.get_mut(&t.link_id) {
                if entry.2 == 1 && entry.0 == t.to && entry.1 == t.from && t.from != t.to {
                    entry.2 = 2;
                } else {
                    return Err(TopologyError::DuplicateLinkId { link_id: t.link_id }.into());
                }
            } else {
                // Account for B-tree entry growth before inserting untrusted distinct link IDs.
                let next_link_bytes = self.seen_link_bytes.checked_add(32).ok_or(AssetError::Overflow { what: "link_id table" })?;
                let total = self.base_memory_bytes.checked_add(next_link_bytes).ok_or(AssetError::Overflow { what: "memory estimate" })?;
                if total > self.limits.max_memory_bytes {
                    return Err(AssetError::Limit { what: "memory_bytes", value: total, limit: self.limits.max_memory_bytes });
                }
                self.seen_link_bytes = next_link_bytes;
                self.seen_links.insert(t.link_id, (t.from, t.to, 1));
            }
        }

        let from_r = &asset.regions[t.from as usize];
        let to_r = &asset.regions[t.to as usize];
        let (exit_point, arrival_point) = match t.kind {
            TransitionKind::Portal => {
                if t.from == t.to {
                    return Err(TopologyError::SelfLoop { transition: tid }.into());
                }
                if from_r.kind != RegionKind::ConvexPolygon || to_r.kind != RegionKind::ConvexPolygon {
                    return Err(TopologyError::IncompatibleTransitionKind { transition: tid }.into());
                }
                let portal =
                    *asset.portals.get(t.portal_or_action as usize).ok_or(TopologyError::InvalidPortalIndex { transition: tid })?;
                if portal.right.plane(mode) == portal.left.plane(mode) {
                    return Err(TopologyError::DegeneratePortal { transition: tid }.into());
                }
                let from_vs = from_r.vertex_start as usize;
                let from_verts = &asset.vertices[from_vs..from_vs + usize::from(from_r.vertex_count)];
                let ei = usize::from(portal.edge_index);
                if ei >= from_verts.len() {
                    return Err(TopologyError::InvalidPortalIndex { transition: tid }.into());
                }
                let fa = from_verts[ei].plane(mode);
                let fb = from_verts[(ei + 1) % from_verts.len()].plane(mode);
                if !segment_on_directed_edge_ccw(fa, fb, portal.right.plane(mode), portal.left.plane(mode)) {
                    return Err(TopologyError::InconsistentPortalWinding { transition: tid }.into());
                }
                let to_vs = to_r.vertex_start as usize;
                let to_verts = &asset.vertices[to_vs..to_vs + usize::from(to_r.vertex_count)];
                let matches_to = (0..to_verts.len()).any(|i| {
                    let ta = to_verts[i].plane(mode);
                    let tb = to_verts[(i + 1) % to_verts.len()].plane(mode);
                    segment_on_directed_edge_ccw(ta, tb, portal.left.plane(mode), portal.right.plane(mode))
                });
                if !matches_to {
                    return Err(TopologyError::InconsistentPortalWinding { transition: tid }.into());
                }
                if portal.reciprocal != u32::MAX {
                    let recip_t = asset
                        .transitions
                        .get(portal.reciprocal as usize)
                        .ok_or(TopologyError::ReciprocalPortalMismatch { transition: tid })?;
                    if recip_t.kind != TransitionKind::Portal || recip_t.from != t.to || recip_t.to != t.from {
                        return Err(TopologyError::ReciprocalPortalMismatch { transition: tid }.into());
                    }
                    let recip_p = asset
                        .portals
                        .get(recip_t.portal_or_action as usize)
                        .ok_or(TopologyError::ReciprocalPortalMismatch { transition: tid })?;
                    if recip_p.reciprocal != tid || recip_p.left != portal.right || recip_p.right != portal.left {
                        return Err(TopologyError::ReciprocalPortalMismatch { transition: tid }.into());
                    }
                }
                let mid = QPoint::midpoint_doubled(portal.right, portal.left);
                (mid, mid)
            }
            TransitionKind::WaypointEdge => {
                if t.from == t.to {
                    return Err(TopologyError::SelfLoop { transition: tid }.into());
                }
                if from_r.kind != RegionKind::Waypoint || to_r.kind != RegionKind::Waypoint {
                    return Err(TopologyError::IncompatibleTransitionKind { transition: tid }.into());
                }
                if t.portal_or_action != u32::MAX {
                    return Err(AssetError::InvalidRecord { what: "EDGE.portal_or_action for WaypointEdge must be u32::MAX" });
                }
                let arrival = asset.vertices[to_r.vertex_start as usize].to_doubled();
                (arrival, arrival)
            }
            TransitionKind::Link => {
                let action =
                    *asset.actions.get(t.portal_or_action as usize).ok_or(TopologyError::InvalidActionIndex { transition: tid })?;
                if !action.takeoff.is_in_range(mode) || !action.landing.is_in_range(mode) {
                    return Err(TopologyError::CoordinateOutOfRange { region: t.from }.into());
                }
                if let Some(vel) = action.initial_velocity
                    && (!vel.matches_mode(mode) || !vel.is_finite())
                {
                    return Err(TopologyError::InvalidActionIndex { transition: tid }.into());
                }
                let exit = action.takeoff.to_doubled();
                let arrival = action.landing.to_doubled();
                if exit != arrival {
                    self.shortcut_links.push(tid);
                }
                (exit, arrival)
            }
        };

        let slot = &mut asset.transitions[idx];
        slot.exit_point = exit_point;
        slot.arrival_point = arrival_point;
        Ok(())
    }

    fn validate_tile(&mut self, asset: &DecodedAsset, mode: NavMode, idx: usize) -> Result<(), AssetError> {
        let tile = asset.tiles[idx];
        if !tile.bounds.min.is_in_range(mode) || !tile.bounds.max.is_in_range(mode) {
            return Err(AssetError::InvalidRecord { what: "TILE bounds out of range" });
        }
        if tile.bounds.min.x > tile.bounds.max.x || tile.bounds.min.y > tile.bounds.max.y || tile.bounds.min.z > tile.bounds.max.z {
            return Err(AssetError::InvalidRecord { what: "TILE bounds min > max" });
        }
        let start = tile.region_start as usize;
        if start < self.tile_region_cursor {
            return Err(AssetError::InvalidRecord { what: "TILE region ranges overlap or are unsorted" });
        }
        let end = start.checked_add(tile.region_count as usize).ok_or(AssetError::Overflow { what: "TILE region range" })?;
        if end > asset.regions.len() {
            return Err(AssetError::InvalidRecord { what: "TILE region range out of bounds" });
        }
        self.tile_region_cursor = end;
        for r in &asset.regions[start..end] {
            if r.bounds.min.x < tile.bounds.min.x
                || r.bounds.min.y < tile.bounds.min.y
                || r.bounds.min.z < tile.bounds.min.z
                || r.bounds.max.x > tile.bounds.max.x
                || r.bounds.max.y > tile.bounds.max.y
                || r.bounds.max.z > tile.bounds.max.z
            {
                return Err(AssetError::InvalidRecord { what: "TILE bounds do not enclose member regions" });
            }
        }
        Ok(())
    }

    /// Assemble the validated [`NavMesh`] using the rebuilt [`SpatialIndex`].
    pub(crate) fn finish(self, asset: DecodedAsset, spatial: SpatialIndex) -> NavMesh {
        NavMesh {
            map_id: MapId::INVALID,
            revision: 1,
            mode: asset.header.mode,
            profile: asset.profile,
            quantizer: asset.quantizer,
            bounds_q: self.bounds_q,
            vertices: asset.vertices.into_boxed_slice(),
            regions: asset.regions.into_boxed_slice(),
            transitions: asset.transitions.into_boxed_slice(),
            portals: asset.portals.into_boxed_slice(),
            actions: asset.actions.into_boxed_slice(),
            shortcut_links: self.shortcut_links.into_boxed_slice(),
            present_areas_mask: self.present_areas_mask,
            spatial,
        }
    }
}
