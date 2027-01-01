//! Generational map and filter tables, revision stamping, scene tracking and staged transactions.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::error::NavError;
use crate::graph::mesh::{NavMesh, NavSnapshot};
use crate::ids::{FIRST_GENERATION, FilterId, MapId, ObstacleId};
use crate::query::filter::NavFilter;
use crate::runtime::changes::{CarvePublishMeta, PublishBatch, PublishDiscardReason, PublishOutcome, PublishTarget};
use crate::runtime::overlay_geom::ObstacleShape;
use crate::units::NavMode;

pub(crate) type CarveMapUpdate = (MapId, Option<Arc<[(ObstacleId, ObstacleShape, f32)]>>);

pub(crate) struct MapEntry {
    pub(crate) name: Option<String>,
    pub(crate) scene_id: Option<u32>,
    pub(crate) mode: NavMode,
    pub(crate) revision: u64,
    pub(crate) source_revision: u64,
    pub(crate) game_replace_gen: u64,
    pub(crate) last_replace_was_carve: bool,
    pub(crate) snapshot: NavSnapshot,
}

struct MapSlot {
    generation: u32,
    retired: bool,
    entry: Option<MapEntry>,
}

#[allow(clippy::large_enum_variant)] // Stored inline in the pending queue without extra per-op boxing.
pub(crate) enum PendingMapOp {
    Replace { map: MapId, mesh: NavMesh, expected_scene_id: Option<u32> },
    Publish(PublishBatch),
    Remove { map: MapId },
    UnloadScene { scene_id: u32 },
}

/// Generational table of live navigation maps with deterministic name lookup and staged publication.
pub(crate) struct MapTable {
    slots: Vec<MapSlot>,
    free_list: Vec<u32>,
    names: BTreeMap<String, MapId>,
    pending: Vec<PendingMapOp>,
    live_count: usize,
    retired_slots: usize,
    last_scene_seq: u64,
}

impl Default for MapTable {
    fn default() -> Self {
        Self::new()
    }
}

impl MapTable {
    pub(crate) fn new() -> Self {
        Self {
            slots: Vec::new(),
            free_list: Vec::new(),
            names: BTreeMap::new(),
            pending: Vec::new(),
            live_count: 0,
            retired_slots: 0,
            last_scene_seq: 0,
        }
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

    pub(crate) fn has_scene_maps(&self) -> bool {
        self.slots.iter().any(|s| s.entry.as_ref().is_some_and(|e| e.scene_id.is_some()))
    }

    pub(crate) fn last_scene_seq(&self) -> u64 {
        self.last_scene_seq
    }

    pub(crate) fn advance_scene_seq(&mut self, seq: u64) {
        if seq > self.last_scene_seq {
            self.last_scene_seq = seq;
        }
    }

    /// Iterate all named live maps in deterministic name order.
    #[cfg(feature = "scripts")]
    pub(crate) fn iter_named(&self) -> impl Iterator<Item = (&str, MapId, NavMode, u64)> {
        self.names.iter().filter_map(|(name, &id)| {
            let entry = self.get(id)?;
            Some((name.as_str(), id, entry.mode, entry.revision))
        })
    }

    fn alloc_slot(&mut self) -> Result<MapId, NavError> {
        if let Some(slot_idx) = self.free_list.pop() {
            let slot = &self.slots[slot_idx as usize];
            return MapId::from_parts(slot_idx, slot.generation).ok_or(NavError::Limit);
        }
        let slot_idx = u32::try_from(self.slots.len()).map_err(|_| NavError::Limit)?;
        self.slots.push(MapSlot { generation: FIRST_GENERATION, retired: false, entry: None });
        MapId::from_parts(slot_idx, FIRST_GENERATION).ok_or(NavError::Limit)
    }

    pub(crate) fn insert_inner(&mut self, name: Option<&str>, mut mesh: NavMesh, scene_id: Option<u32>) -> Result<MapId, NavError> {
        if let Some(n) = name
            && (n.is_empty() || self.names.contains_key(n))
        {
            return Err(NavError::InvalidArgument);
        }
        let id = self.alloc_slot()?;
        let mode = mesh.mode();
        mesh.map_id = id;
        mesh.revision = 1;
        let snapshot = NavSnapshot::new(Arc::new(mesh));
        let owned_name = name.map(str::to_owned);
        if let Some(ref n) = owned_name {
            self.names.insert(n.clone(), id);
        }
        self.slots[id.slot() as usize].entry = Some(MapEntry {
            name: owned_name,
            scene_id,
            mode,
            revision: 1,
            source_revision: 0,
            game_replace_gen: 0,
            last_replace_was_carve: false,
            snapshot,
        });
        self.live_count += 1;
        Ok(id)
    }

    pub(crate) fn get(&self, id: MapId) -> Option<&MapEntry> {
        if !id.is_valid() {
            return None;
        }
        let slot = self.slots.get(id.slot() as usize)?;
        if slot.retired || slot.generation != id.generation() {
            return None;
        }
        slot.entry.as_ref()
    }

    fn get_mut(&mut self, id: MapId) -> Option<&mut MapEntry> {
        if !id.is_valid() {
            return None;
        }
        let slot = self.slots.get_mut(id.slot() as usize)?;
        if slot.retired || slot.generation != id.generation() {
            return None;
        }
        slot.entry.as_mut()
    }

    pub(crate) fn find(&self, name: &str) -> Option<MapId> {
        self.names.get(name).copied()
    }

    pub(crate) fn set_overlay(&mut self, id: MapId, overlay: Option<Arc<crate::graph::overlay::NavOverlay>>) {
        if let Some(entry) = self.get_mut(id) {
            let mesh = entry.snapshot.mesh_arc();
            entry.snapshot = NavSnapshot::with_overlay(mesh, overlay);
        }
    }

    pub(crate) fn replace_immediate(&mut self, id: MapId, mut mesh: NavMesh) -> Result<u64, NavError> {
        let entry = self.get_mut(id).ok_or(NavError::InvalidHandle)?;
        let next_rev = entry.revision.checked_add(1).ok_or(NavError::Limit)?;
        let mode = mesh.mode();
        mesh.map_id = id;
        mesh.revision = next_rev;
        entry.mode = mode;
        entry.revision = next_rev;
        entry.game_replace_gen = entry.game_replace_gen.saturating_add(1);
        entry.last_replace_was_carve = false;
        entry.snapshot = NavSnapshot::new(Arc::new(mesh));
        Ok(next_rev)
    }

    pub(crate) fn queue_replace(&mut self, id: MapId, mesh: NavMesh) -> Result<(), NavError> {
        let entry = self.get(id).ok_or(NavError::InvalidHandle)?;
        self.pending.push(PendingMapOp::Replace { map: id, mesh, expected_scene_id: entry.scene_id });
        Ok(())
    }

    pub(crate) fn queue_publish_batch(&mut self, batch: PublishBatch) {
        if !batch.is_empty() {
            self.pending.push(PendingMapOp::Publish(batch));
        }
    }

    pub(crate) fn apply_publish_batch(&mut self, batch: PublishBatch, replaced: &mut Vec<CarveMapUpdate>) {
        for op in batch.ops {
            if op.receipt.as_ref().is_some_and(efeengine_platform::Completer::is_abandoned) {
                continue;
            }
            let outcome = self.apply_publish_op(op.target, op.mesh, op.source_revision, op.carve_meta.as_ref(), replaced);
            if let Some(receipt) = op.receipt {
                receipt.complete(Ok(outcome));
            }
        }
    }

    fn apply_publish_op(
        &mut self,
        target: PublishTarget,
        mesh: NavMesh,
        source_revision: u64,
        carve_meta: Option<&CarvePublishMeta>,
        replaced: &mut Vec<CarveMapUpdate>,
    ) -> PublishOutcome {
        match target {
            PublishTarget::UpsertByName { name, scene_id } => {
                if let Some(existing) = self.names.get(&name).copied() {
                    let out = self.replace_checked(existing, mesh, scene_id, source_revision, carve_meta);
                    if matches!(out, PublishOutcome::Published { .. }) {
                        replaced.push((existing, carve_meta.map(|m| Arc::clone(&m.carved))));
                    }
                    return out;
                }
                let Ok(id) = self.insert_inner(Some(&name), mesh, scene_id) else {
                    return PublishOutcome::Discarded { reason: PublishDiscardReason::Limit };
                };
                if let Some(entry) = self.get_mut(id) {
                    entry.source_revision = source_revision;
                }
                PublishOutcome::Published { map: id, revision: 1 }
            }
            PublishTarget::ReplaceMap { map, expected_scene_id } => {
                let out = self.replace_checked(map, mesh, expected_scene_id, source_revision, carve_meta);
                if matches!(out, PublishOutcome::Published { .. }) {
                    replaced.push((map, carve_meta.map(|m| Arc::clone(&m.carved))));
                }
                out
            }
        }
    }

    fn replace_checked(
        &mut self,
        map: MapId,
        mut mesh: NavMesh,
        expected_scene_id: Option<u32>,
        source_revision: u64,
        carve_meta: Option<&CarvePublishMeta>,
    ) -> PublishOutcome {
        if let Some(meta) = carve_meta
            && meta.aborted.load(Ordering::Acquire)
        {
            return PublishOutcome::Discarded { reason: PublishDiscardReason::StaleRevision };
        }
        let Some(entry) = self.get_mut(map) else {
            return PublishOutcome::Discarded { reason: PublishDiscardReason::MapMissing };
        };
        if entry.scene_id != expected_scene_id {
            return PublishOutcome::Discarded { reason: PublishDiscardReason::SceneMismatch };
        }
        if let Some(meta) = carve_meta
            && meta.expected_game_replace_gen != entry.game_replace_gen
        {
            return PublishOutcome::Discarded { reason: PublishDiscardReason::StaleRevision };
        }
        // The revisions of carved maps count on their own: the game must be able to publish the next
        // revision of its source, however many holes were cut since the last one.
        let source_revision = if carve_meta.is_some() { 0 } else { source_revision };
        if source_revision > 0 && source_revision < entry.source_revision {
            return PublishOutcome::Discarded { reason: PublishDiscardReason::StaleRevision };
        }
        let Some(next_rev) = entry.revision.checked_add(1) else {
            return PublishOutcome::Discarded { reason: PublishDiscardReason::Limit };
        };
        let mode = mesh.mode();
        mesh.map_id = map;
        mesh.revision = next_rev;
        entry.mode = mode;
        entry.revision = next_rev;
        if source_revision > entry.source_revision {
            entry.source_revision = source_revision;
        }
        if carve_meta.is_some() {
            entry.last_replace_was_carve = true;
        } else {
            entry.game_replace_gen = entry.game_replace_gen.saturating_add(1);
            entry.last_replace_was_carve = false;
        }
        entry.snapshot = NavSnapshot::new(Arc::new(mesh));
        PublishOutcome::Published { map, revision: next_rev }
    }

    pub(crate) fn queue_remove(&mut self, id: MapId) -> Result<(), NavError> {
        if self.get(id).is_none() {
            return Err(NavError::InvalidHandle);
        }
        self.pending.push(PendingMapOp::Remove { map: id });
        Ok(())
    }

    pub(crate) fn queue_scene_unload(&mut self, scene_id: u32) {
        self.pending.push(PendingMapOp::UnloadScene { scene_id });
    }

    pub(crate) fn take_pending(&mut self) -> Vec<PendingMapOp> {
        std::mem::take(&mut self.pending)
    }

    pub(crate) fn remove_immediate(&mut self, id: MapId) -> Result<(), NavError> {
        if !id.is_valid() {
            return Err(NavError::InvalidHandle);
        }
        let slot = self.slots.get_mut(id.slot() as usize).ok_or(NavError::InvalidHandle)?;
        if slot.retired || slot.generation != id.generation() {
            return Err(NavError::InvalidHandle);
        }
        let entry = slot.entry.take().ok_or(NavError::InvalidHandle)?;
        if let Some(name) = entry.name {
            self.names.remove(&name);
        }
        self.live_count -= 1;
        if let Some(next_id) = id.next_generation() {
            slot.generation = next_id.generation();
            self.free_list.push(id.slot());
        } else {
            slot.retired = true;
            self.retired_slots += 1;
        }
        Ok(())
    }

    /// Remove every live map tagged with `scene_id`, returning their removed [`MapId`]s in slot order.
    pub(crate) fn remove_scene_maps(&mut self, scene_id: u32) -> Vec<MapId> {
        let mut removed = Vec::new();
        for slot_idx in 0..self.slots.len() {
            let matches = self.slots[slot_idx].entry.as_ref().is_some_and(|e| e.scene_id == Some(scene_id));
            if matches
                && let Some(id) = MapId::from_parts(slot_idx as u32, self.slots[slot_idx].generation)
                && self.remove_immediate(id).is_ok()
            {
                removed.push(id);
            }
        }
        removed
    }
}

struct FilterSlot {
    generation: u32,
    filter: Option<NavFilter>,
}

/// Generational table of named query filters.
pub(crate) struct FilterTable {
    slots: Vec<FilterSlot>,
    names: BTreeMap<String, FilterId>,
}

impl Default for FilterTable {
    fn default() -> Self {
        Self::new()
    }
}

impl FilterTable {
    pub(crate) fn new() -> Self {
        Self { slots: Vec::new(), names: BTreeMap::new() }
    }

    pub(crate) fn register(&mut self, name: &str, filter: NavFilter) -> Result<FilterId, NavError> {
        if name.is_empty() || self.names.contains_key(name) {
            return Err(NavError::InvalidArgument);
        }
        filter.validate()?;
        let slot_idx = u32::try_from(self.slots.len()).map_err(|_| NavError::Limit)?;
        let id = FilterId::from_parts(slot_idx, FIRST_GENERATION).ok_or(NavError::Limit)?;
        self.slots.push(FilterSlot { generation: FIRST_GENERATION, filter: Some(filter) });
        self.names.insert(name.to_owned(), id);
        Ok(id)
    }

    pub(crate) fn find(&self, name: &str) -> Option<FilterId> {
        self.names.get(name).copied()
    }

    pub(crate) fn resolve(&self, id: FilterId) -> Result<NavFilter, NavError> {
        if !id.is_valid() {
            return Ok(NavFilter::all());
        }
        let slot = self.slots.get(id.slot() as usize).ok_or(NavError::InvalidHandle)?;
        if slot.generation != id.generation() {
            return Err(NavError::InvalidHandle);
        }
        slot.filter.ok_or(NavError::InvalidHandle)
    }

    #[cfg(feature = "scripts")]
    pub(crate) fn iter_named(&self) -> impl Iterator<Item = (&str, FilterId)> {
        self.names.iter().map(|(name, &id)| (name.as_str(), id))
    }
}
