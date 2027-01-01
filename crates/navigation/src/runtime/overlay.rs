//! Dynamic obstacle handles, link switches, per-map reference counts and copy-on-write
//! [`NavOverlay`] snapshots applied together at `publish_pending`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::error::NavError;
use crate::graph::mesh::NavMesh;
use crate::graph::overlay::NavOverlay;
use crate::ids::{FIRST_GENERATION, MapId, ObstacleId};
use crate::query::filter::AREA_COST_ONE_Q8;
use crate::query::path::NavPath;
use crate::runtime::link_index::LinkIndex;
use crate::runtime::overlay_geom::{Obstacle, ObstacleEffect, ObstacleShape, PreparedObstacle};

struct ObstacleSlot {
    generation: u32,
    retired: bool,
    live: Option<LiveObstacle>,
}

struct LiveObstacle {
    map: MapId,
    /// Latest submitted descriptor (visible immediately via `Navigation::obstacle`).
    submitted: Obstacle,
}

#[derive(Clone, Debug)]
struct AppliedFootprint {
    effect: ObstacleEffect,
    regions: Vec<u32>,
    transitions: Vec<u32>,
}

#[derive(Clone, Debug)]
enum PendingOverlayOp {
    Add { id: ObstacleId, map: MapId, obstacle: Obstacle },
    Move { id: ObstacleId, map: MapId, shape: ObstacleShape },
    SetCarve { id: ObstacleId, map: MapId, carve: bool },
    Remove { id: ObstacleId, map: MapId },
    SetLink { map: MapId, link_id: u64, enabled: bool },
}

/// Normalize `-0.0` to `+0.0` and return exact `f32` bit pattern for deterministic equality.
#[inline]
fn norm_bits(v: f32) -> u32 {
    if v == 0.0 { 0.0f32.to_bits() } else { v.to_bits() }
}

/// Canonical bitwise equality for `(shape, clearance)` treating `-0.0` and `+0.0` as equal.
pub(crate) fn same_carve_geometry(a: (ObstacleShape, f32), b: (ObstacleShape, f32)) -> bool {
    if norm_bits(a.1) != norm_bits(b.1) {
        return false;
    }
    match (a.0, b.0) {
        (ObstacleShape::Disc2 { center: ca, radius: ra }, ObstacleShape::Disc2 { center: cb, radius: rb }) => {
            norm_bits(ca.x) == norm_bits(cb.x) && norm_bits(ca.y) == norm_bits(cb.y) && norm_bits(ra) == norm_bits(rb)
        }
        (ObstacleShape::Box2 { center: ca, half: ha, angle: aa }, ObstacleShape::Box2 { center: cb, half: hb, angle: ab }) => {
            norm_bits(ca.x) == norm_bits(cb.x)
                && norm_bits(ca.y) == norm_bits(cb.y)
                && norm_bits(ha.x) == norm_bits(hb.x)
                && norm_bits(ha.y) == norm_bits(hb.y)
                && norm_bits(aa) == norm_bits(ab)
        }
        (ObstacleShape::Cylinder3 { base: ba, radius: ra, height: ha }, ObstacleShape::Cylinder3 { base: bb, radius: rb, height: hb }) => {
            norm_bits(ba.x) == norm_bits(bb.x)
                && norm_bits(ba.y) == norm_bits(bb.y)
                && norm_bits(ba.z) == norm_bits(bb.z)
                && norm_bits(ra) == norm_bits(rb)
                && norm_bits(ha) == norm_bits(hb)
        }
        (ObstacleShape::Box3 { center: ca, half: ha, rotation: ra }, ObstacleShape::Box3 { center: cb, half: hb, rotation: rb }) => {
            norm_bits(ca.x) == norm_bits(cb.x)
                && norm_bits(ca.y) == norm_bits(cb.y)
                && norm_bits(ca.z) == norm_bits(cb.z)
                && norm_bits(ha.x) == norm_bits(hb.x)
                && norm_bits(ha.y) == norm_bits(hb.y)
                && norm_bits(ha.z) == norm_bits(hb.z)
                && norm_bits(ra.x) == norm_bits(rb.x)
                && norm_bits(ra.y) == norm_bits(rb.y)
                && norm_bits(ra.z) == norm_bits(rb.z)
                && norm_bits(ra.w) == norm_bits(rb.w)
        }
        _ => false,
    }
}

/// Per-map overlay bookkeeping retained across mesh replacements until the map is removed.
#[derive(Default)]
pub(crate) struct MapOverlayState {
    /// Active published obstacle descriptors keyed by handle slot (retained for mesh replacement).
    published: BTreeMap<ObstacleId, Obstacle>,
    /// The holes of the live mesh. An obstacle with exactly this shape and clearance is left out of
    /// the overlay; one that moved away is not, and is again when it comes back to its hole.
    baked_carved: BTreeMap<ObstacleId, (ObstacleShape, f32)>,
    /// Exact region/transition footprint currently counted for each published obstacle.
    applied: BTreeMap<ObstacleId, AppliedFootprint>,
    /// Per-region blocking obstacle counts (lazily allocated to `mesh.region_count()`).
    region_block_counts: Vec<u32>,
    /// Per-transition blocking obstacle counts (lazily allocated to `mesh.transition_count()`).
    transition_block_counts: Vec<u32>,
    /// Number of currently blocked regions (fast empty check).
    blocked_region_total: usize,
    /// Number of currently blocked transitions (fast empty check).
    blocked_transition_total: usize,
    /// Per-region active `(obstacle_id, cost_q8)` entries (only populated for `CostQ8` obstacles).
    region_cost_entries: BTreeMap<u32, Vec<(ObstacleId, u16)>>,
    /// Per-transition active `(obstacle_id, cost_q8)` entries (only populated for `CostQ8` obstacles).
    transition_cost_entries: BTreeMap<u32, Vec<(ObstacleId, u16)>>,
    /// Persistent runtime link switches keyed by authored non-zero `link_id`.
    link_switches: BTreeMap<u64, bool>,
    /// Cached `link_id -> [transition_id]` index rebuilt lazily or on mesh replacement.
    link_id_map: Option<BTreeMap<u64, Vec<u32>>>,
    /// Cached flat BVH over `Link` and `WaypointEdge` transitions.
    link_bvh: Option<LinkIndex>,
    /// Monotonic revision bumped whenever this map's published overlay changes.
    pub(crate) revision: u64,
    dirty: bool,
    scratch_regions: Vec<u32>,
    scratch_transitions: Vec<u32>,
}

impl MapOverlayState {
    fn ensure_counts(&mut self, mesh: &NavMesh) {
        if self.region_block_counts.len() != mesh.region_count() {
            self.region_block_counts.clear();
            self.region_block_counts.resize(mesh.region_count(), 0);
            self.blocked_region_total = 0;
        }
        if self.transition_block_counts.len() != mesh.transition_count() {
            self.transition_block_counts.clear();
            self.transition_block_counts.resize(mesh.transition_count(), 0);
            self.blocked_transition_total = 0;
        }
    }

    fn ensure_link_bvh(&mut self, mesh: &NavMesh) -> &LinkIndex {
        self.link_bvh.get_or_insert_with(|| LinkIndex::build(mesh))
    }

    fn ensure_link_id_map(&mut self, mesh: &NavMesh) -> &BTreeMap<u64, Vec<u32>> {
        self.link_id_map.get_or_insert_with(|| {
            let mut map: BTreeMap<u64, Vec<u32>> = BTreeMap::new();
            for t in mesh.transitions() {
                if t.link_id != 0 {
                    map.entry(t.link_id).or_default().push(t.id);
                }
            }
            map
        })
    }

    fn has_any_effect(&self) -> bool {
        self.blocked_region_total > 0
            || self.blocked_transition_total > 0
            || !self.region_cost_entries.is_empty()
            || !self.transition_cost_entries.is_empty()
            || !self.link_switches.is_empty()
    }

    /// Whether the live mesh has a hole for exactly this obstacle at this place.
    fn in_own_hole(&self, id: ObstacleId, obs: Obstacle) -> bool {
        obs.carve
            && obs.effect == ObstacleEffect::Block
            && self.baked_carved.get(&id).is_some_and(|&baked| same_carve_geometry(baked, (obs.shape, obs.clearance)))
    }

    /// Count the regions and links that `obs` touches, in place of what obstacle `id` touched before.
    /// A moving obstacle that still touches the same ones changes nothing and wakes nobody.
    fn apply_footprint(&mut self, mesh: &NavMesh, id: ObstacleId, obs: Obstacle) {
        if self.in_own_hole(id, obs) {
            self.unapply_footprint(id);
            return;
        }
        let Ok(prep) = PreparedObstacle::from_shape(mesh, obs.shape, obs.clearance) else {
            self.unapply_footprint(id);
            return;
        };
        let mut regions = std::mem::take(&mut self.scratch_regions);
        let mut transitions = std::mem::take(&mut self.scratch_transitions);
        prep.collect_regions(mesh, &mut regions);
        prep.collect_links(self.ensure_link_bvh(mesh), &mut transitions);
        regions.sort_unstable();
        regions.dedup();
        transitions.sort_unstable();
        transitions.dedup();
        if self.applied.get(&id).is_some_and(|old| old.effect == obs.effect && old.regions == regions && old.transitions == transitions) {
            self.scratch_regions = regions;
            self.scratch_transitions = transitions;
            return;
        }
        self.unapply_footprint(id);

        if !regions.is_empty() || !transitions.is_empty() {
            self.ensure_counts(mesh);
            match obs.effect {
                ObstacleEffect::Block => {
                    for &rid in &regions {
                        let c = &mut self.region_block_counts[rid as usize];
                        if *c == 0 {
                            self.blocked_region_total += 1;
                        }
                        *c += 1;
                    }
                    for &tid in &transitions {
                        let c = &mut self.transition_block_counts[tid as usize];
                        if *c == 0 {
                            self.blocked_transition_total += 1;
                        }
                        *c += 1;
                    }
                }
                ObstacleEffect::CostQ8(cost) if cost > AREA_COST_ONE_Q8 => {
                    for &rid in &regions {
                        self.region_cost_entries.entry(rid).or_default().push((id, cost));
                    }
                    for &tid in &transitions {
                        self.transition_cost_entries.entry(tid).or_default().push((id, cost));
                    }
                }
                ObstacleEffect::CostQ8(_) => {}
            }
            self.dirty = true;
        }

        let stored_regions = regions.clone();
        let stored_transitions = transitions.clone();
        self.scratch_regions = regions;
        self.scratch_transitions = transitions;
        self.applied.insert(id, AppliedFootprint { effect: obs.effect, regions: stored_regions, transitions: stored_transitions });
    }

    fn unapply_footprint(&mut self, id: ObstacleId) {
        let Some(fp) = self.applied.remove(&id) else {
            return;
        };
        if fp.regions.is_empty() && fp.transitions.is_empty() {
            return;
        }
        match fp.effect {
            ObstacleEffect::Block => {
                for rid in fp.regions {
                    if let Some(c) = self.region_block_counts.get_mut(rid as usize)
                        && *c > 0
                    {
                        *c -= 1;
                        if *c == 0 {
                            self.blocked_region_total = self.blocked_region_total.saturating_sub(1);
                        }
                    }
                }
                for tid in fp.transitions {
                    if let Some(c) = self.transition_block_counts.get_mut(tid as usize)
                        && *c > 0
                    {
                        *c -= 1;
                        if *c == 0 {
                            self.blocked_transition_total = self.blocked_transition_total.saturating_sub(1);
                        }
                    }
                }
            }
            ObstacleEffect::CostQ8(cost) if cost > AREA_COST_ONE_Q8 => {
                for rid in fp.regions {
                    if let Some(list) = self.region_cost_entries.get_mut(&rid) {
                        list.retain(|&(oid, _)| oid != id);
                        if list.is_empty() {
                            self.region_cost_entries.remove(&rid);
                        }
                    }
                }
                for tid in fp.transitions {
                    if let Some(list) = self.transition_cost_entries.get_mut(&tid) {
                        list.retain(|&(oid, _)| oid != id);
                        if list.is_empty() {
                            self.transition_cost_entries.remove(&tid);
                        }
                    }
                }
            }
            ObstacleEffect::CostQ8(_) => {}
        }
        self.dirty = true;
    }

    /// Drop cached mesh indices and re-apply all published obstacles and link switches onto `mesh`.
    pub(crate) fn rebuild_for_mesh(&mut self, mesh: &NavMesh) -> Option<Arc<NavOverlay>> {
        self.link_id_map = None;
        self.link_bvh = None;
        self.applied.clear();
        self.region_block_counts.clear();
        self.transition_block_counts.clear();
        self.blocked_region_total = 0;
        self.blocked_transition_total = 0;
        self.region_cost_entries.clear();
        self.transition_cost_entries.clear();

        if !self.published.is_empty() {
            self.ensure_link_bvh(mesh);
            let items: Vec<(ObstacleId, Obstacle)> = self.published.iter().map(|(&id, &obs)| (id, obs)).collect();
            for (id, obs) in items {
                // Only apply compatible dimensions (keeps runtime safe if a map ever swapped mode).
                if obs.shape.is_3d() == mesh.mode().is_3d() {
                    self.apply_footprint(mesh, id, obs);
                }
            }
        }
        self.dirty = false;
        self.build_overlay(mesh)
    }

    fn build_overlay(&mut self, mesh: &NavMesh) -> Option<Arc<NavOverlay>> {
        if !self.has_any_effect() {
            return None;
        }

        let blocked_regions = if self.blocked_region_total > 0 {
            let mut bits = vec![0u64; mesh.region_count().div_ceil(64)];
            for (idx, &count) in self.region_block_counts.iter().enumerate() {
                if count > 0 {
                    bits[idx >> 6] |= 1u64 << (idx & 63);
                }
            }
            bits.into_boxed_slice()
        } else {
            Box::new([])
        };

        let blocked_transitions = if self.blocked_transition_total > 0 {
            let mut bits = vec![0u64; mesh.transition_count().div_ceil(64)];
            for (idx, &count) in self.transition_block_counts.iter().enumerate() {
                if count > 0 {
                    bits[idx >> 6] |= 1u64 << (idx & 63);
                }
            }
            bits.into_boxed_slice()
        } else {
            Box::new([])
        };

        let (switched_transitions, switched_enabled) = if self.link_switches.is_empty() {
            (Box::new([]) as Box<[u64]>, Box::new([]) as Box<[u64]>)
        } else {
            let words = mesh.transition_count().div_ceil(64);
            let mut mask = vec![0u64; words];
            let mut val = vec![0u64; words];
            let switches = self.link_switches.clone();
            let id_map = self.ensure_link_id_map(mesh);
            let mut any = false;
            for (link_id, enabled) in switches {
                if let Some(tids) = id_map.get(&link_id) {
                    for &tid in tids {
                        let idx = tid as usize;
                        mask[idx >> 6] |= 1u64 << (idx & 63);
                        if enabled {
                            val[idx >> 6] |= 1u64 << (idx & 63);
                        }
                        any = true;
                    }
                }
            }
            if any { (mask.into_boxed_slice(), val.into_boxed_slice()) } else { (Box::new([]) as Box<[u64]>, Box::new([]) as Box<[u64]>) }
        };

        let region_cost_q8 = if self.region_cost_entries.is_empty() {
            Box::new([])
        } else {
            let mut costs = vec![AREA_COST_ONE_Q8; mesh.region_count()];
            for (&rid, entries) in &self.region_cost_entries {
                if let Some(slot) = costs.get_mut(rid as usize) {
                    let mut best = AREA_COST_ONE_Q8;
                    for &(_, c) in entries {
                        if c > best {
                            best = c;
                        }
                    }
                    *slot = best;
                }
            }
            costs.into_boxed_slice()
        };

        let transition_cost_q8 = if self.transition_cost_entries.is_empty() {
            Box::new([])
        } else {
            let mut costs = vec![AREA_COST_ONE_Q8; mesh.transition_count()];
            for (&tid, entries) in &self.transition_cost_entries {
                if let Some(slot) = costs.get_mut(tid as usize) {
                    let mut best = AREA_COST_ONE_Q8;
                    for &(_, c) in entries {
                        if c > best {
                            best = c;
                        }
                    }
                    *slot = best;
                }
            }
            costs.into_boxed_slice()
        };

        let overlay = NavOverlay::from_parts(
            blocked_regions,
            blocked_transitions,
            switched_transitions,
            switched_enabled,
            region_cost_q8,
            transition_cost_q8,
        );
        if overlay.is_empty() { None } else { Some(Arc::new(overlay)) }
    }

    pub(crate) fn path_clear_of_obstacles(&self, mesh: &NavMesh, path: &NavPath, cursor: usize) -> bool {
        let pts = path.points();
        if cursor >= pts.len() {
            return false;
        }
        let mode = mesh.mode();
        let actions = path.actions();
        for pt in &pts[cursor..] {
            if let Some(ai) = pt.action {
                if mode == crate::units::NavMode::Platform2D {
                    return false;
                }
                if !self.link_switches.is_empty()
                    && let Some(act) = actions.get(ai as usize)
                    && act.link_id != 0
                    && self.link_switches.get(&act.link_id) == Some(&false)
                {
                    return false;
                }
            }
        }
        let q = mesh.quantizer();
        let start = cursor.saturating_sub(1);
        for obs in self.published.values() {
            if obs.effect != ObstacleEffect::Block || obs.shape.is_3d() != mode.is_3d() {
                continue;
            }
            let Ok(prep) = PreparedObstacle::from_shape(mesh, obs.shape, obs.clearance) else {
                return false;
            };
            for i in start..pts.len() {
                let Ok(qa) = q.quantize_point(mode, pts[i].position) else {
                    return false;
                };
                if prep.touches_segment(qa, qa) {
                    return false;
                }
                if i + 1 < pts.len() {
                    let Ok(qb) = q.quantize_point(mode, pts[i + 1].position) else {
                        return false;
                    };
                    if prep.touches_segment(qa, qb) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

/// Generational obstacle handle table and queued overlay transactions across all loaded maps.
#[derive(Default)]
pub(crate) struct OverlayState {
    slots: Vec<ObstacleSlot>,
    free_list: Vec<u32>,
    live_count: usize,
    retired_slots: usize,
    per_map: BTreeMap<MapId, MapOverlayState>,
    pending: Vec<PendingOverlayOp>,
}

impl OverlayState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn live_count(&self) -> usize {
        self.live_count
    }

    pub(crate) fn retired_slots(&self) -> usize {
        self.retired_slots
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn map_revision(&self, map: MapId) -> u64 {
        self.per_map.get(&map).map_or(0, |s| s.revision)
    }

    fn alloc_slot(&mut self) -> Result<ObstacleId, NavError> {
        if let Some(slot_idx) = self.free_list.pop() {
            let slot = &self.slots[slot_idx as usize];
            return ObstacleId::from_parts(slot_idx, slot.generation).ok_or(NavError::Limit);
        }
        let slot_idx = u32::try_from(self.slots.len()).map_err(|_| NavError::Limit)?;
        self.slots.push(ObstacleSlot { generation: FIRST_GENERATION, retired: false, live: None });
        ObstacleId::from_parts(slot_idx, FIRST_GENERATION).ok_or(NavError::Limit)
    }

    fn free_slot(&mut self, id: ObstacleId) -> Option<LiveObstacle> {
        if !id.is_valid() {
            return None;
        }
        let slot = self.slots.get_mut(id.slot() as usize)?;
        if slot.retired || slot.generation != id.generation() {
            return None;
        }
        let live = slot.live.take()?;
        self.live_count = self.live_count.saturating_sub(1);
        if let Some(next_id) = id.next_generation() {
            slot.generation = next_id.generation();
            self.free_list.push(id.slot());
        } else {
            slot.retired = true;
            self.retired_slots += 1;
        }
        Some(live)
    }

    pub(crate) fn add_obstacle(
        &mut self,
        map: MapId,
        mesh: &NavMesh,
        obstacle: Obstacle,
        max_obstacles: usize,
    ) -> Result<ObstacleId, NavError> {
        obstacle.validate(mesh.mode())?;
        if self.live_count >= max_obstacles {
            return Err(NavError::Limit);
        }
        // Reject coordinates that overflow quantized math right at submission time.
        let _ = PreparedObstacle::from_shape(mesh, obstacle.shape, obstacle.clearance)?;
        let id = self.alloc_slot()?;
        self.slots[id.slot() as usize].live = Some(LiveObstacle { map, submitted: obstacle });
        self.live_count += 1;
        self.pending.push(PendingOverlayOp::Add { id, map, obstacle });
        Ok(id)
    }

    pub(crate) fn move_obstacle<'a>(
        &mut self,
        id: ObstacleId,
        shape: ObstacleShape,
        mesh_lookup: impl FnOnce(MapId) -> Option<&'a NavMesh>,
    ) -> Result<(), NavError> {
        if !id.is_valid() {
            return Err(NavError::InvalidHandle);
        }
        let slot = self.slots.get_mut(id.slot() as usize).ok_or(NavError::InvalidHandle)?;
        if slot.retired || slot.generation != id.generation() {
            return Err(NavError::InvalidHandle);
        }
        let live = slot.live.as_mut().ok_or(NavError::InvalidHandle)?;
        let mesh = mesh_lookup(live.map).ok_or(NavError::InvalidHandle)?;
        shape.validate(mesh.mode())?;
        let _ = PreparedObstacle::from_shape(mesh, shape, live.submitted.clearance)?;
        live.submitted.shape = shape;
        let map = live.map;
        self.pending.push(PendingOverlayOp::Move { id, map, shape });
        Ok(())
    }

    pub(crate) fn remove_obstacle(&mut self, id: ObstacleId) -> Result<(), NavError> {
        let live = self.free_slot(id).ok_or(NavError::InvalidHandle)?;
        self.pending.push(PendingOverlayOp::Remove { id, map: live.map });
        Ok(())
    }

    pub(crate) fn obstacle(&self, id: ObstacleId) -> Result<Obstacle, NavError> {
        if !id.is_valid() {
            return Err(NavError::InvalidHandle);
        }
        let slot = self.slots.get(id.slot() as usize).ok_or(NavError::InvalidHandle)?;
        if slot.retired || slot.generation != id.generation() {
            return Err(NavError::InvalidHandle);
        }
        slot.live.as_ref().map(|l| l.submitted).ok_or(NavError::InvalidHandle)
    }

    pub(crate) fn obstacle_map(&self, id: ObstacleId) -> Option<MapId> {
        if !id.is_valid() {
            return None;
        }
        let slot = self.slots.get(id.slot() as usize)?;
        if slot.retired || slot.generation != id.generation() {
            return None;
        }
        slot.live.as_ref().map(|l| l.map)
    }

    pub(crate) fn set_link_enabled(&mut self, map: MapId, mesh: &NavMesh, link_id: u64, enabled: bool) -> Result<u32, NavError> {
        if link_id == 0 {
            return Err(NavError::InvalidArgument);
        }
        let state = self.per_map.entry(map).or_default();
        let count = state.ensure_link_id_map(mesh).get(&link_id).map_or(0, Vec::len);
        if count == 0 {
            return Err(NavError::InvalidArgument);
        }
        self.pending.push(PendingOverlayOp::SetLink { map, link_id, enabled });
        Ok(count as u32)
    }

    /// Remove all obstacles and switches belonging to `map`, invalidating their [`ObstacleId`]s.
    pub(crate) fn remove_map(&mut self, map: MapId) {
        self.per_map.remove(&map);
        let mut to_free = Vec::new();
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(live) = slot.live.as_ref()
                && live.map == map
                && let Some(id) = ObstacleId::from_parts(idx as u32, slot.generation)
            {
                to_free.push(id);
            }
        }
        for id in to_free {
            let _ = self.free_slot(id);
        }
    }

    pub(crate) fn set_obstacle_carve(&mut self, id: ObstacleId, carve: bool) -> Result<(), NavError> {
        if !id.is_valid() {
            return Err(NavError::InvalidHandle);
        }
        let slot = self.slots.get_mut(id.slot() as usize).ok_or(NavError::InvalidHandle)?;
        if slot.retired || slot.generation != id.generation() {
            return Err(NavError::InvalidHandle);
        }
        let live = slot.live.as_mut().ok_or(NavError::InvalidHandle)?;
        if carve && !matches!(live.submitted.effect, ObstacleEffect::Block) {
            return Err(NavError::InvalidArgument);
        }
        live.submitted.carve = carve;
        let map = live.map;
        self.pending.push(PendingOverlayOp::SetCarve { id, map, carve });
        Ok(())
    }

    pub(crate) fn published_obstacles(&self, map: MapId) -> impl Iterator<Item = (ObstacleId, Obstacle)> + '_ {
        self.per_map.get(&map).into_iter().flat_map(|s| s.published.iter().map(|(&id, &obs)| (id, obs)))
    }

    pub(crate) fn is_baked_carved(&self, map: MapId, id: ObstacleId) -> bool {
        self.per_map.get(&map).is_some_and(|s| s.published.get(&id).is_some_and(|&obs| s.in_own_hole(id, obs)))
    }

    /// The holes of the live mesh of `map` in [`ObstacleId`] order, also those of obstacles that
    /// moved away or were removed since.
    pub(crate) fn baked_holes(&self, map: MapId) -> impl Iterator<Item = (ObstacleId, ObstacleShape, f32)> + '_ {
        self.per_map.get(&map).into_iter().flat_map(|s| s.baked_carved.iter().map(|(&id, &(shape, clearance))| (id, shape, clearance)))
    }

    pub(crate) fn path_clear_of_obstacles(&self, map: MapId, mesh: &NavMesh, path: &NavPath, cursor: usize) -> bool {
        self.per_map.get(&map).is_none_or(|s| s.path_clear_of_obstacles(mesh, path, cursor))
    }

    /// Re-apply every published obstacle and link switch of `map` onto a newly replaced mesh.
    ///
    /// When `carved` is `Some(list)`, exactly those `(id, shape, clearance)` entries are treated as
    /// already baked into `mesh` and skipped from the overlay in the same step. When `None` (a game
    /// `replace_map`), all carved state is cleared and every obstacle acts through the overlay again.
    pub(crate) fn rebuild_for_replaced_map(
        &mut self,
        map: MapId,
        mesh: &NavMesh,
        carved: Option<&[(ObstacleId, ObstacleShape, f32)]>,
    ) -> Option<Arc<NavOverlay>> {
        let state = self.per_map.get_mut(&map)?;
        state.baked_carved.clear();
        if let Some(list) = carved {
            for &(id, shape, clearance) in list {
                state.baked_carved.insert(id, (shape, clearance));
            }
        }
        let overlay = state.rebuild_for_mesh(mesh);
        state.revision = state.revision.saturating_add(1);
        overlay
    }

    /// Apply all queued overlay ops in submission order, rebuilding each dirty map's snapshot once.
    ///
    /// Returns `(map, new_overlay)` pairs for every map whose published overlay changed.
    pub(crate) fn apply_pending<F>(&mut self, mut mesh_for: F) -> Vec<(MapId, Option<Arc<NavOverlay>>)>
    where
        F: FnMut(MapId) -> Option<Arc<NavMesh>>,
    {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let ops = std::mem::take(&mut self.pending);
        let mut touched_maps: BTreeSet<MapId> = BTreeSet::new();

        for op in ops {
            match op {
                PendingOverlayOp::Add { id, map, obstacle } => {
                    let Some(mesh) = mesh_for(map) else { continue };
                    let state = self.per_map.entry(map).or_default();
                    state.published.insert(id, obstacle);
                    if obstacle.shape.is_3d() == mesh.mode().is_3d() {
                        state.apply_footprint(&mesh, id, obstacle);
                    }
                    touched_maps.insert(map);
                }
                PendingOverlayOp::Move { id, map, shape } => {
                    let Some(mesh) = mesh_for(map) else { continue };
                    let state = self.per_map.entry(map).or_default();
                    if let Some(obs) = state.published.get_mut(&id) {
                        obs.shape = shape;
                        let updated = *obs;
                        if updated.shape.is_3d() == mesh.mode().is_3d() {
                            state.apply_footprint(&mesh, id, updated);
                        } else {
                            state.unapply_footprint(id);
                        }
                        touched_maps.insert(map);
                    }
                }
                PendingOverlayOp::SetCarve { id, map, carve } => {
                    let Some(mesh) = mesh_for(map) else { continue };
                    let state = self.per_map.entry(map).or_default();
                    if let Some(obs) = state.published.get_mut(&id) {
                        if obs.carve == carve {
                            continue;
                        }
                        obs.carve = carve;
                        let updated = *obs;
                        if updated.shape.is_3d() == mesh.mode().is_3d() {
                            state.apply_footprint(&mesh, id, updated);
                        } else {
                            state.unapply_footprint(id);
                        }
                        touched_maps.insert(map);
                    }
                }
                PendingOverlayOp::Remove { id, map } => {
                    if let Some(state) = self.per_map.get_mut(&map)
                        && state.published.remove(&id).is_some()
                    {
                        state.unapply_footprint(id);
                        touched_maps.insert(map);
                    }
                }
                PendingOverlayOp::SetLink { map, link_id, enabled } => {
                    if mesh_for(map).is_none() {
                        continue;
                    }
                    let state = self.per_map.entry(map).or_default();
                    state.link_switches.insert(link_id, enabled);
                    state.dirty = true;
                    touched_maps.insert(map);
                }
            }
        }

        let mut updates = Vec::new();
        for map in touched_maps {
            let Some(mesh) = mesh_for(map) else { continue };
            let Some(state) = self.per_map.get_mut(&map) else { continue };
            if !state.dirty {
                continue;
            }
            let overlay = state.build_overlay(&mesh);
            state.dirty = false;
            state.revision = state.revision.saturating_add(1);
            updates.push((map, overlay));
        }
        updates
    }
}

/// Returns `true` when any region or transition in the remaining path from `cursor` is blocked
/// or disabled under `overlay`. Obstacles or disabled links behind `cursor` do not count, and neither
/// does the region the agent stands in, because it may leave a blocked region. Only when the path ends
/// there it counts.
pub(crate) fn path_is_blocked(path: &NavPath, cursor: usize, mesh: &NavMesh, overlay: &NavOverlay) -> bool {
    let last = path.corridor.len().saturating_sub(1);
    let leaving = |step: usize| if step < last { step + 1 } else { step };
    let (region_start, tid_start) =
        if path.point_corridor_idx.len() != path.points.len() || path.corridor_tids.len() != path.corridor.len() || cursor == 0 {
            (leaving(0), 1usize)
        } else {
            let prev = path.point_corridor_idx[cursor - 1] as usize;
            let cur = path.point_corridor_idx[cursor] as usize;
            if prev < cur {
                let ts = if path.points[cursor - 1].action.is_some() { prev + 2 } else { prev + 1 };
                (prev + 1, ts)
            } else {
                (leaving(cur), cur + 1)
            }
        };
    if region_start < path.corridor.len() {
        for r in &path.corridor[region_start..] {
            if overlay.is_region_blocked(r.region) {
                return true;
            }
        }
    }
    if tid_start < path.corridor_tids.len() {
        let transitions = mesh.transitions();
        for &tid in &path.corridor_tids[tid_start..] {
            if let Some(t) = transitions.get(tid as usize)
                && !overlay.is_transition_enabled(t)
            {
                return true;
            }
        }
    }
    false
}
