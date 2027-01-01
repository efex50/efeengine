//! Dynamic obstacle handles, link switches, per-map reference counts and copy-on-write
//! [`NavOverlay`] snapshots applied together at `publish_pending`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::overlay_map::MapOverlayState;
pub(crate) use super::overlay_map::same_carve_geometry;
use crate::error::NavError;
use crate::graph::mesh::NavMesh;
use crate::graph::overlay::NavOverlay;
use crate::ids::{FIRST_GENERATION, MapId, ObstacleId};
use crate::query::path::NavPath;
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
enum PendingOverlayOp {
    Add { id: ObstacleId, map: MapId, obstacle: Obstacle },
    Move { id: ObstacleId, map: MapId, shape: ObstacleShape },
    SetCarve { id: ObstacleId, map: MapId, carve: bool },
    Remove { id: ObstacleId, map: MapId },
    SetLink { map: MapId, link_id: u64, enabled: bool },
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
