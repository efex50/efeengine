//! Per-map obstacle footprints, link switches and copy-on-write [`NavOverlay`] rebuilds.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::graph::mesh::NavMesh;
use crate::graph::overlay::NavOverlay;
use crate::ids::ObstacleId;
use crate::query::filter::AREA_COST_ONE_Q8;
use crate::query::path::NavPath;
use crate::runtime::link_index::LinkIndex;
use crate::runtime::overlay_geom::{Obstacle, ObstacleEffect, ObstacleShape, PreparedObstacle};

#[derive(Clone, Debug)]
struct AppliedFootprint {
    effect: ObstacleEffect,
    regions: Vec<u32>,
    transitions: Vec<u32>,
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
pub(super) struct MapOverlayState {
    /// Active published obstacle descriptors keyed by handle slot (retained for mesh replacement).
    pub(super) published: BTreeMap<ObstacleId, Obstacle>,
    /// The holes of the live mesh. An obstacle with exactly this shape and clearance is left out of
    /// the overlay; one that moved away is not, and is again when it comes back to its hole.
    pub(super) baked_carved: BTreeMap<ObstacleId, (ObstacleShape, f32)>,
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
    pub(super) link_switches: BTreeMap<u64, bool>,
    /// Cached `link_id -> [transition_id]` index rebuilt lazily or on mesh replacement.
    link_id_map: Option<BTreeMap<u64, Vec<u32>>>,
    /// Cached flat BVH over `Link` and `WaypointEdge` transitions.
    link_bvh: Option<LinkIndex>,
    /// Monotonic revision bumped whenever this map's published overlay changes.
    pub(crate) revision: u64,
    pub(super) dirty: bool,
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

    pub(super) fn ensure_link_id_map(&mut self, mesh: &NavMesh) -> &BTreeMap<u64, Vec<u32>> {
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
    pub(super) fn in_own_hole(&self, id: ObstacleId, obs: Obstacle) -> bool {
        obs.carve
            && obs.effect == ObstacleEffect::Block
            && self.baked_carved.get(&id).is_some_and(|&baked| same_carve_geometry(baked, (obs.shape, obs.clearance)))
    }

    /// Count the regions and links that `obs` touches, in place of what obstacle `id` touched before.
    /// A moving obstacle that still touches the same ones changes nothing and wakes nobody.
    pub(super) fn apply_footprint(&mut self, mesh: &NavMesh, id: ObstacleId, obs: Obstacle) {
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

    pub(super) fn unapply_footprint(&mut self, id: ObstacleId) {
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
    pub(super) fn rebuild_for_mesh(&mut self, mesh: &NavMesh) -> Option<Arc<NavOverlay>> {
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

    pub(super) fn build_overlay(&mut self, mesh: &NavMesh) -> Option<Arc<NavOverlay>> {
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

    pub(super) fn path_clear_of_obstacles(&self, mesh: &NavMesh, path: &NavPath, cursor: usize) -> bool {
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
