//! Structural, geometric and topological validation for [`NavMesh`].

use std::collections::BTreeMap;

use crate::error::TopologyError;
use crate::geometry::predicates::{PolygonCheck, segment_on_directed_edge_ccw, validate_convex_ccw_plane};
use crate::graph::mesh::NavMesh;
use crate::graph::region::{RegionKind, TransitionKind};
use crate::units::{AabbQ, MAX_AREAS, MAX_VERTICES_PER_REGION, NavMode};

/// Validate every invariant of `mesh`, returning a specific [`TopologyError`] on the first violation.
pub fn validate_mesh(mesh: &NavMesh) -> Result<(), TopologyError> {
    let mode = mesh.mode();
    let region_count = mesh.regions().len();
    let vertex_count = mesh.vertices().len();
    let trans_count = mesh.transitions().len();

    // 1. Validate regions, vertices, convexity and bounds.
    let mut expected_trans_cursor = 0usize;
    for (idx, r) in mesh.regions().iter().enumerate() {
        let rid = idx as u32;
        if r.id != rid {
            return Err(TopologyError::InvalidTransitionRange { region: rid });
        }
        if usize::from(r.area) >= MAX_AREAS {
            return Err(TopologyError::InvalidArea { region: rid, area: r.area });
        }
        let v_start = r.vertex_start as usize;
        let v_len = usize::from(r.vertex_count);
        let Some(v_end) = v_start.checked_add(v_len) else {
            return Err(TopologyError::VertexOutOfBounds { region: rid });
        };
        if v_end > vertex_count {
            return Err(TopologyError::VertexOutOfBounds { region: rid });
        }
        let verts = &mesh.vertices()[v_start..v_end];
        for &v in verts {
            if !v.is_in_range(mode) {
                return Err(TopologyError::CoordinateOutOfRange { region: rid });
            }
        }
        match r.kind {
            RegionKind::Waypoint => {
                if v_len != 1 {
                    return Err(TopologyError::InvalidVertexCount { region: rid, count: v_len });
                }
            }
            RegionKind::SurfaceInterval => {
                if mode != NavMode::Platform2D || v_len != 2 {
                    return Err(TopologyError::InvalidVertexCount { region: rid, count: v_len });
                }
                if verts[0].x >= verts[1].x {
                    return Err(TopologyError::DegenerateSurface { region: rid });
                }
            }
            RegionKind::ConvexPolygon => {
                if mode == NavMode::Platform2D || !(3..=MAX_VERTICES_PER_REGION).contains(&v_len) {
                    return Err(TopologyError::InvalidVertexCount { region: rid, count: v_len });
                }
                match validate_convex_ccw_plane(mode, verts) {
                    PolygonCheck::Valid => {}
                    PolygonCheck::InvalidCount => return Err(TopologyError::InvalidVertexCount { region: rid, count: v_len }),
                    PolygonCheck::SelfIntersecting => return Err(TopologyError::SelfIntersectingPolygon { region: rid }),
                    PolygonCheck::NonConvexOrCw => return Err(TopologyError::NonConvexPolygon { region: rid }),
                }
            }
        }
        let Some(computed_bounds) = AabbQ::from_points(verts) else {
            return Err(TopologyError::InvalidVertexCount { region: rid, count: v_len });
        };
        if computed_bounds != r.bounds {
            return Err(TopologyError::InvalidBounds { region: rid });
        }

        let t_start = r.transition_start as usize;
        let t_len = r.transition_count as usize;
        let Some(t_end) = t_start.checked_add(t_len) else {
            return Err(TopologyError::InvalidTransitionRange { region: rid });
        };
        if t_start != expected_trans_cursor || t_end > trans_count {
            return Err(TopologyError::InvalidTransitionRange { region: rid });
        }
        expected_trans_cursor = t_end;
        for t in &mesh.transitions()[t_start..t_end] {
            if t.from != rid {
                return Err(TopologyError::InvalidTransitionRange { region: rid });
            }
        }
        // Verify canonical order within outgoing transitions.
        for pair in mesh.transitions()[t_start..t_end].windows(2) {
            let a = (pair[0].to, pair[0].kind, pair[0].link_id);
            let b = (pair[1].to, pair[1].kind, pair[1].link_id);
            if a > b {
                return Err(TopologyError::InvalidTransitionRange { region: rid });
            }
        }
    }
    if expected_trans_cursor != trans_count {
        return Err(TopologyError::InvalidTransitionRange { region: 0 });
    }

    // 2. Validate transitions, portals, links and duplicate persistent link IDs.
    // Maps non-zero link_id -> list of (from, to) pairs seen so a single bidirectional link
    // (exactly one (u, v) and one (v, u)) is allowed while duplicates are rejected.
    let mut seen_links: BTreeMap<u64, Vec<(u32, u32)>> = BTreeMap::new();

    for (idx, t) in mesh.transitions().iter().enumerate() {
        let tid = idx as u32;
        if t.id != tid {
            return Err(TopologyError::InvalidTransitionRange { region: t.from });
        }
        if t.from as usize >= region_count {
            return Err(TopologyError::RegionOutOfBounds { transition: tid, region: t.from });
        }
        if t.to as usize >= region_count {
            return Err(TopologyError::RegionOutOfBounds { transition: tid, region: t.to });
        }
        if usize::from(t.area) >= MAX_AREAS {
            return Err(TopologyError::InvalidArea { region: t.from, area: t.area });
        }
        if t.link_id != 0 {
            let pairs = seen_links.entry(t.link_id).or_default();
            match pairs.as_slice() {
                [] => pairs.push((t.from, t.to)),
                [(a, b)] if *a == t.to && *b == t.from && t.from != t.to => pairs.push((t.from, t.to)),
                _ => return Err(TopologyError::DuplicateLinkId { link_id: t.link_id }),
            }
        }

        let from_r = &mesh.regions()[t.from as usize];
        let to_r = &mesh.regions()[t.to as usize];
        match t.kind {
            TransitionKind::Portal => {
                if t.from == t.to {
                    return Err(TopologyError::SelfLoop { transition: tid });
                }
                if from_r.kind != RegionKind::ConvexPolygon || to_r.kind != RegionKind::ConvexPolygon {
                    return Err(TopologyError::IncompatibleTransitionKind { transition: tid });
                }
                let p_idx = t.portal_or_action as usize;
                let Some(portal) = mesh.portals().get(p_idx) else {
                    return Err(TopologyError::InvalidPortalIndex { transition: tid });
                };
                if portal.right.plane(mode) == portal.left.plane(mode) {
                    return Err(TopologyError::DegeneratePortal { transition: tid });
                }
                let from_verts = mesh.region_vertices(from_r);
                let edge_idx = usize::from(portal.edge_index);
                if edge_idx >= from_verts.len() {
                    return Err(TopologyError::InvalidPortalIndex { transition: tid });
                }
                let fa = from_verts[edge_idx].plane(mode);
                let fb = from_verts[(edge_idx + 1) % from_verts.len()].plane(mode);
                if !segment_on_directed_edge_ccw(fa, fb, portal.right.plane(mode), portal.left.plane(mode)) {
                    return Err(TopologyError::InconsistentPortalWinding { transition: tid });
                }
                let to_verts = mesh.region_vertices(to_r);
                let matches_to = (0..to_verts.len()).any(|i| {
                    let ta = to_verts[i].plane(mode);
                    let tb = to_verts[(i + 1) % to_verts.len()].plane(mode);
                    segment_on_directed_edge_ccw(ta, tb, portal.left.plane(mode), portal.right.plane(mode))
                });
                if !matches_to {
                    return Err(TopologyError::InconsistentPortalWinding { transition: tid });
                }
                if portal.reciprocal != u32::MAX {
                    let Some(recip_t) = mesh.transitions().get(portal.reciprocal as usize) else {
                        return Err(TopologyError::ReciprocalPortalMismatch { transition: tid });
                    };
                    if recip_t.kind != TransitionKind::Portal || recip_t.from != t.to || recip_t.to != t.from {
                        return Err(TopologyError::ReciprocalPortalMismatch { transition: tid });
                    }
                    let Some(recip_p) = mesh.portals().get(recip_t.portal_or_action as usize) else {
                        return Err(TopologyError::ReciprocalPortalMismatch { transition: tid });
                    };
                    if recip_p.reciprocal != tid || recip_p.left != portal.right || recip_p.right != portal.left {
                        return Err(TopologyError::ReciprocalPortalMismatch { transition: tid });
                    }
                }
            }
            TransitionKind::WaypointEdge => {
                if t.from == t.to {
                    return Err(TopologyError::SelfLoop { transition: tid });
                }
                if from_r.kind != RegionKind::Waypoint || to_r.kind != RegionKind::Waypoint {
                    return Err(TopologyError::IncompatibleTransitionKind { transition: tid });
                }
            }
            TransitionKind::Link => {
                let a_idx = t.portal_or_action as usize;
                let Some(action) = mesh.actions().get(a_idx) else {
                    return Err(TopologyError::InvalidActionIndex { transition: tid });
                };
                if !action.takeoff.is_in_range(mode) || !action.landing.is_in_range(mode) {
                    return Err(TopologyError::CoordinateOutOfRange { region: t.from });
                }
                if let Some((t_min, t_max)) = action.takeoff_interval
                    && (!t_min.is_in_range(mode) || !t_max.is_in_range(mode) || t_min.x > t_max.x)
                {
                    return Err(TopologyError::CoordinateOutOfRange { region: t.from });
                }
                if let Some(vel) = action.initial_velocity
                    && (!vel.matches_mode(mode) || !vel.is_finite())
                {
                    return Err(TopologyError::InvalidActionIndex { transition: tid });
                }
            }
        }
    }

    // 3. Validate spatial index integrity.
    validate_spatial(mesh)?;
    Ok(())
}

pub(crate) fn validate_spatial(mesh: &NavMesh) -> Result<(), TopologyError> {
    let region_count = mesh.regions().len();
    let spatial = mesh.spatial();
    if region_count == 0 {
        return if spatial.nodes().is_empty() && spatial.region_order().is_empty() {
            Ok(())
        } else {
            Err(TopologyError::InvalidSpatialIndex)
        };
    }
    if spatial.nodes().is_empty() || spatial.region_order().len() != region_count {
        return Err(TopologyError::InvalidSpatialIndex);
    }
    let mut seen = vec![false; region_count];
    let nodes = spatial.nodes();
    let order = spatial.region_order();
    for (idx, node) in nodes.iter().enumerate() {
        if node.is_leaf() {
            let start = node.left_or_start as usize;
            let Some(end) = start.checked_add(node.count as usize) else {
                return Err(TopologyError::InvalidSpatialIndex);
            };
            if end > order.len() {
                return Err(TopologyError::InvalidSpatialIndex);
            }
            for &rid in &order[start..end] {
                let Some(slot) = seen.get_mut(rid as usize) else {
                    return Err(TopologyError::InvalidSpatialIndex);
                };
                if *slot {
                    return Err(TopologyError::InvalidSpatialIndex);
                }
                *slot = true;
            }
        } else {
            let left = node.left_or_start as usize;
            let Some(right) = left.checked_add(1) else {
                return Err(TopologyError::InvalidSpatialIndex);
            };
            if left <= idx || right >= nodes.len() {
                return Err(TopologyError::InvalidSpatialIndex);
            }
        }
    }
    if seen.into_iter().all(|s| s) { Ok(()) } else { Err(TopologyError::InvalidSpatialIndex) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgentProfile;
    use crate::graph::builder::NavGraphBuilder;
    use crate::graph::region::TransitionSpec;
    use crate::units::NavPoint;
    use efeengine_core::math::Vec2;

    fn two_rooms() -> NavMesh {
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
        let r0 = b
            .add_polygon(
                &[
                    NavPoint::Two(Vec2::new(0.0, 0.0)),
                    NavPoint::Two(Vec2::new(4.0, 0.0)),
                    NavPoint::Two(Vec2::new(4.0, 4.0)),
                    NavPoint::Two(Vec2::new(0.0, 4.0)),
                ],
                0,
            )
            .unwrap();
        let r1 = b
            .add_polygon(
                &[
                    NavPoint::Two(Vec2::new(4.0, 0.0)),
                    NavPoint::Two(Vec2::new(8.0, 0.0)),
                    NavPoint::Two(Vec2::new(8.0, 4.0)),
                    NavPoint::Two(Vec2::new(4.0, 4.0)),
                ],
                0,
            )
            .unwrap();
        b.connect_both(r0, r1, TransitionSpec::shared_edge()).unwrap();
        b.build().unwrap()
    }

    #[test]
    fn validator_catches_corrupted_reciprocal_portal_and_area_and_bounds() {
        let mut mesh = two_rooms();
        assert!(validate_mesh(&mesh).is_ok());

        mesh.portals[0].reciprocal = 99;
        assert!(matches!(validate_mesh(&mesh), Err(TopologyError::ReciprocalPortalMismatch { .. })));
        mesh.portals[0].reciprocal = 1;

        mesh.regions[0].area = 32;
        assert!(matches!(validate_mesh(&mesh), Err(TopologyError::InvalidArea { .. })));
        mesh.regions[0].area = 0;

        mesh.regions[0].bounds.max.x += 1;
        assert!(matches!(validate_mesh(&mesh), Err(TopologyError::InvalidBounds { .. })));
        mesh.regions[0].bounds.max.x -= 1;

        mesh.portals[0].left = mesh.portals[0].right;
        assert!(matches!(validate_mesh(&mesh), Err(TopologyError::DegeneratePortal { .. })));
    }
}
