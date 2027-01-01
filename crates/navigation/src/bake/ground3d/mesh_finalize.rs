//! Orders draft edges and derives transition ranges one record at a time.

use std::collections::BTreeMap;

use crate::bake::ground3d::memory::reserve_growth;
use crate::bake::ground3d::types::{NormalizedGround3D, NormalizedLink3D};
use crate::bake::types::{BakeError, BakeLimits, GroundInputError, action_kind_from_code};
use crate::graph::mesh::NavMesh;
use crate::graph::region::{ActionRecord, PortalEdge, Region, Transition, TransitionKind};
use crate::graph::spatial::SpatialIndex;
use crate::ids::MapId;
use crate::units::{AabbQ, NavMode, QPoint};

pub(super) struct DraftTrans {
    pub(super) from: u32,
    pub(super) to: u32,
    pub(super) kind: TransitionKind,
    pub(super) portal: Option<PortalEdge>,
    pub(super) action: Option<ActionRecord>,
    pub(super) area: u8,
    pub(super) required_capabilities: u32,
    pub(super) traversal_cost: u64,
    pub(super) link_id: u64,
    pub(super) enabled: bool,
}

type TransitionKey = (u32, u32, TransitionKind, u64, QPoint, QPoint, usize);

#[derive(Default)]
pub(super) struct TransitionAssembly {
    draft: BTreeMap<TransitionKey, DraftTrans>,
    region_cursor: usize,
    bounds: Option<AabbQ>,
    present_areas: u32,
    transitions: Vec<Transition>,
    portals: Vec<PortalEdge>,
    actions: Vec<ActionRecord>,
    shortcut_links: Vec<u32>,
}

impl TransitionAssembly {
    pub(super) const DRAFT_BYTES: u64 = (std::mem::size_of::<(TransitionKey, DraftTrans)>() + 64) as u64;

    pub(super) fn push(&mut self, t: DraftTrans) {
        let (right, left) = t.portal.map_or((QPoint::default(), QPoint::default()), |p| (p.right, p.left));
        self.draft.insert((t.from, t.to, t.kind, t.link_id, right, left, self.draft.len()), t);
    }

    pub(super) fn len(&self) -> usize {
        self.draft.len()
    }

    pub(super) fn memory_bytes_estimate(&self) -> u64 {
        let draft = self.draft.len() * (std::mem::size_of::<(TransitionKey, DraftTrans)>() + 64);
        (draft
            + capacity_bytes(&self.transitions)
            + capacity_bytes(&self.portals)
            + capacity_bytes(&self.actions)
            + capacity_bytes(&self.shortcut_links)) as u64
    }

    pub(super) fn step(&mut self, regions: &mut [Region], resident: u64, limits: BakeLimits) -> Result<bool, BakeError> {
        let Some(region) = regions.get_mut(self.region_cursor) else { return Ok(true) };
        if self.draft.first_key_value().is_some_and(|(_, edge)| edge.from == region.id) {
            let (_, edge) = self.draft.pop_first().expect("the next edge belongs to this region");
            self.append(edge, resident, limits)?;
            region.transition_count += 1;
        } else {
            region.transition_start = self.transitions.len() as u32 - region.transition_count;
            self.present_areas |= 1u32 << region.area;
            self.bounds = Some(self.bounds.map_or(region.bounds, |bounds| bounds.union(region.bounds)));
            self.region_cursor += 1;
        }
        Ok(false)
    }

    fn append(&mut self, edge: DraftTrans, resident: u64, limits: BakeLimits) -> Result<(), BakeError> {
        let bytes = resident + self.memory_bytes_estimate();
        reserve_growth(&mut self.transitions, 1, bytes, limits)?;
        let bytes = resident + self.memory_bytes_estimate();
        let id = self.transitions.len() as u32;
        self.present_areas |= 1u32 << edge.area;
        let (portal_or_action, exit_point, arrival_point) = match edge.kind {
            TransitionKind::Portal => {
                let portal = edge.portal.ok_or(BakeError::InvalidConfig { reason: "missing portal record" })?;
                let index = self.portals.len() as u32;
                let mid = QPoint::midpoint_doubled(portal.right, portal.left);
                reserve_growth(&mut self.portals, 1, bytes, limits)?;
                self.portals.push(portal);
                (index, mid, mid)
            }
            TransitionKind::Link => {
                let action = edge.action.ok_or(BakeError::InvalidConfig { reason: "missing action record" })?;
                let index = self.actions.len() as u32;
                let exit = action.takeoff.to_doubled();
                let arrival = action.landing.to_doubled();
                reserve_growth(&mut self.actions, 1, bytes, limits)?;
                if exit != arrival {
                    let bytes = resident + self.memory_bytes_estimate();
                    reserve_growth(&mut self.shortcut_links, 1, bytes, limits)?;
                    self.shortcut_links.push(id);
                }
                self.actions.push(action);
                (index, exit, arrival)
            }
            TransitionKind::WaypointEdge => {
                return Err(BakeError::InvalidConfig { reason: "unexpected waypoint edge in ground3d bake" });
            }
        };
        self.transitions.push(Transition {
            id,
            from: edge.from,
            to: edge.to,
            kind: edge.kind,
            portal_or_action,
            exit_point,
            arrival_point,
            area: edge.area,
            required_capabilities: edge.required_capabilities,
            traversal_cost: edge.traversal_cost,
            link_id: edge.link_id,
            enabled: edge.enabled,
        });
        Ok(())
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
    vec.capacity() * std::mem::size_of::<T>()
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
        kind: TransitionKind::Link,
        portal: None,
        action: Some(ActionRecord {
            kind,
            link_id: link.id,
            takeoff,
            landing,
            initial_velocity: vel,
            duration_ticks: link.duration_ticks,
            user_tag: link.user_tag,
        }),
        area: link.area,
        required_capabilities: link.required_capabilities,
        traversal_cost: link.traversal_cost,
        link_id: link.id,
        enabled: link.enabled,
    };
    Ok([Some(make_edge(from_r, to_r, from_pt, to_pt)), (link.direction == 1).then(|| make_edge(to_r, from_r, to_pt, from_pt))])
}
