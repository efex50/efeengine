//! Orders draft edges and derives transition ranges one record at a time.

use std::collections::BTreeMap;

use crate::bake::ground3d::memory::check_scratch;
use crate::bake::ground3d::types::{NormalizedGround3D, NormalizedLink3D};
use crate::bake::types::{BakeError, BakeLimits, GroundInputError, action_kind_from_code};
use crate::graph::mesh::NavMesh;
use crate::graph::region::{ActionRecord, PortalEdge, Region, Transition, TransitionKind};
use crate::graph::spatial::SpatialIndex;
use crate::ids::MapId;
use crate::units::{AabbQ, NavMode, QPoint};

/// One directed edge of the mesh before the final order is known.
pub(super) struct DraftTrans {
    pub(super) from: u32,
    pub(super) to: u32,
    pub(super) kind: DraftKind,
    pub(super) area: u8,
    pub(super) link_id: u64,
    pub(super) enabled: bool,
}

pub(super) enum DraftKind {
    Portal(PortalEdge),
    /// Off-mesh links are rare, so their data is boxed.
    Link(Box<DraftLink>),
}

pub(super) struct DraftLink {
    required_capabilities: u32,
    traversal_cost: u64,
    action: ActionRecord,
}

/// `(from, to, kind, link_id, portal right, portal left, insertion)`: the order of the mesh.
type TransitionKey = (u32, u32, TransitionKind, u64, QPoint, QPoint, u32);

/// What the key does not hold already.
struct DraftEdge {
    area: u8,
    edge_index: u8,
    enabled: bool,
    link: Option<Box<DraftLink>>,
}

#[derive(Default)]
pub(super) struct TransitionAssembly {
    draft: BTreeMap<TransitionKey, DraftEdge>,
    /// Records of each kind among the drafted edges, for the exact final arrays.
    portal_count: usize,
    action_count: usize,
    shortcut_count: usize,
    /// Boxed link records still in the draft.
    boxed: usize,
    region_cursor: usize,
    bounds: Option<AabbQ>,
    present_areas: u32,
    transitions: Vec<Transition>,
    portals: Vec<PortalEdge>,
    actions: Vec<ActionRecord>,
    shortcut_links: Vec<u32>,
}

impl TransitionAssembly {
    /// Heap bytes of one draft. A B-tree node holds at least 5 of its 11 entries and internal
    /// nodes add a little; `ground3d_memory` checks this against the allocator.
    pub(super) const DRAFT_BYTES: u64 = (size_of::<(TransitionKey, DraftEdge)>() * 9 / 4 + 8) as u64;

    pub(super) fn push(&mut self, t: DraftTrans) {
        let (kind, right, left, edge_index, link) = match t.kind {
            DraftKind::Portal(p) => {
                self.portal_count += 1;
                (TransitionKind::Portal, p.right, p.left, p.edge_index, None)
            }
            DraftKind::Link(link) => {
                self.action_count += 1;
                self.boxed += 1;
                self.shortcut_count += usize::from(link.action.takeoff != link.action.landing);
                (TransitionKind::Link, QPoint::default(), QPoint::default(), 0, Some(link))
            }
        };
        let key = (t.from, t.to, kind, t.link_id, right, left, self.draft.len() as u32);
        self.draft.insert(key, DraftEdge { area: t.area, edge_index, enabled: t.enabled, link });
    }

    pub(super) fn len(&self) -> usize {
        self.draft.len()
    }

    pub(super) fn memory_bytes_estimate(&self) -> u64 {
        let draft = self.draft.len() as u64 * Self::DRAFT_BYTES + (self.boxed * size_of::<DraftLink>()) as u64;
        let records = capacity_bytes(&self.transitions)
            + capacity_bytes(&self.portals)
            + capacity_bytes(&self.actions)
            + capacity_bytes(&self.shortcut_links);
        draft + records as u64
    }

    /// Allocate the final arrays at their exact size. `resident` is the memory in use.
    pub(super) fn reserve(&mut self, resident: u64, limits: BakeLimits) -> Result<(), BakeError> {
        let bytes = self.draft.len() * size_of::<Transition>()
            + self.portal_count * size_of::<PortalEdge>()
            + self.action_count * size_of::<ActionRecord>()
            + self.shortcut_count * size_of::<u32>();
        let value = resident.saturating_add(bytes as u64);
        check_scratch(value, limits)?;
        let error = |_| BakeError::Limit { what: "scratch_bytes", value, limit: limits.max_scratch_bytes };
        self.transitions.try_reserve_exact(self.draft.len()).map_err(error)?;
        self.portals.try_reserve_exact(self.portal_count).map_err(error)?;
        self.actions.try_reserve_exact(self.action_count).map_err(error)?;
        self.shortcut_links.try_reserve_exact(self.shortcut_count).map_err(error)
    }

    /// Append one edge, or close the range of one region. [`Self::reserve`] comes first.
    pub(super) fn step(&mut self, regions: &mut [Region]) -> bool {
        let Some(region) = regions.get_mut(self.region_cursor) else { return true };
        if self.draft.first_key_value().is_some_and(|(key, _)| key.0 == region.id) {
            let (key, edge) = self.draft.pop_first().expect("the next edge belongs to this region");
            self.append(key, edge);
            region.transition_count += 1;
        } else {
            region.transition_start = self.transitions.len() as u32 - region.transition_count;
            self.present_areas |= 1u32 << region.area;
            self.bounds = Some(self.bounds.map_or(region.bounds, |bounds| bounds.union(region.bounds)));
            self.region_cursor += 1;
        }
        false
    }

    fn append(&mut self, (from, to, kind, link_id, right, left, _): TransitionKey, edge: DraftEdge) {
        let id = self.transitions.len() as u32;
        self.present_areas |= 1u32 << edge.area;
        let (portal_or_action, exit_point, arrival_point, required_capabilities, traversal_cost) = match edge.link {
            None => {
                let index = self.portals.len() as u32;
                let mid = QPoint::midpoint_doubled(right, left);
                self.portals.push(PortalEdge { edge_index: edge.edge_index, right, left, reciprocal: u32::MAX });
                (index, mid, mid, 0, 0)
            }
            Some(link) => {
                self.boxed -= 1;
                let index = self.actions.len() as u32;
                let exit = link.action.takeoff.to_doubled();
                let arrival = link.action.landing.to_doubled();
                if exit != arrival {
                    self.shortcut_links.push(id);
                }
                self.actions.push(link.action);
                (index, exit, arrival, link.required_capabilities, link.traversal_cost)
            }
        };
        self.transitions.push(Transition {
            id,
            from,
            to,
            kind,
            portal_or_action,
            exit_point,
            arrival_point,
            area: edge.area,
            required_capabilities,
            traversal_cost,
            link_id,
            enabled: edge.enabled,
        });
    }

    pub(super) fn finish(self, input: &NormalizedGround3D, spatial: SpatialIndex, vertices: Vec<QPoint>, regions: Vec<Region>) -> NavMesh {
        NavMesh {
            map_id: MapId::INVALID,
            revision: 1,
            mode: NavMode::Ground3D,
            profile: input.settings().to_profile(input.quantizer()),
            quantizer: input.quantizer(),
            bounds_q: self.bounds,
            vertices: vertices.into_boxed_slice(),
            regions: regions.into_boxed_slice(),
            transitions: self.transitions.into_boxed_slice(),
            portals: self.portals.into_boxed_slice(),
            actions: self.actions.into_boxed_slice(),
            shortcut_links: self.shortcut_links.into_boxed_slice(),
            present_areas_mask: self.present_areas,
            spatial,
        }
    }
}

fn capacity_bytes<T>(vec: &Vec<T>) -> usize {
    vec.capacity() * size_of::<T>()
}

pub(super) fn draft_link(
    link_index: usize,
    link: &NormalizedLink3D,
    from: (u32, QPoint),
    to: (u32, QPoint),
) -> Result<[Option<DraftTrans>; 2], BakeError> {
    let (from_r, from_pt) = from;
    let (to_r, to_pt) = to;
    if from_r == to_r {
        return Err(GroundInputError::InvalidLink { link_index, reason: "link start and end snapped to the same region" }.into());
    }
    let kind = action_kind_from_code(link.kind_code);
    let vel = link.initial_velocity_bits.map(|[x, y, z]| {
        crate::units::NavPoint::Three(efeengine_core::math::Vec3::new(f32::from_bits(x), f32::from_bits(y), f32::from_bits(z)))
    });
    let make_edge = |from, to, takeoff, landing| DraftTrans {
        from,
        to,
        kind: DraftKind::Link(Box::new(DraftLink {
            required_capabilities: link.required_capabilities,
            traversal_cost: link.traversal_cost,
            action: ActionRecord {
                kind,
                link_id: link.id,
                takeoff,
                landing,
                initial_velocity: vel,
                duration_ticks: link.duration_ticks,
                user_tag: link.user_tag,
                takeoff_interval: None,
                support_id: 0,
            },
        })),
        area: link.area,
        link_id: link.id,
        enabled: link.enabled,
    };
    Ok([Some(make_edge(from_r, to_r, from_pt, to_pt)), (link.direction == 1).then(|| make_edge(to_r, from_r, to_pt, from_pt))])
}
