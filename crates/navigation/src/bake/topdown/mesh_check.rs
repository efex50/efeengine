//! Per-region/per-transition incremental validation and BVH-accelerated 2D link snapping for
//! top-down mesh assembly.

use crate::bake::types::{BakeError, TopDownInputError};
use crate::error::TopologyError;
use crate::geometry::distance::{dist_sq_2d_i128, point_to_aabb_dist_sq_plane};
use crate::geometry::predicates::{PolygonCheck, segment_on_directed_edge_ccw, validate_convex_ccw_plane};
use crate::geometry::projection::closest_point_on_convex_2d;
use crate::graph::mesh::NavMesh;
use crate::graph::region::{Region, TransitionKind};
use crate::graph::spatial::SpatialIndex;
use crate::units::{AabbQ, MAX_AREAS, NavMode, QPoint};

/// Validate invariants for a single region in a top-down mesh.
pub(crate) fn validate_one_region(mesh: &NavMesh, idx: usize) -> Result<(), BakeError> {
    let r = &mesh.regions[idx];
    if r.id != idx as u32 {
        return Err(TopologyError::InvalidTransitionRange { region: r.id }.into());
    }
    if usize::from(r.area) >= MAX_AREAS {
        return Err(TopologyError::InvalidArea { region: r.id, area: r.area }.into());
    }
    let vs = r.vertex_start as usize;
    let ve = vs + usize::from(r.vertex_count);
    let verts = &mesh.vertices[vs..ve];
    if verts.len() != 4 || verts.iter().any(|v| !v.is_in_range(NavMode::TopDown2D)) {
        return Err(TopologyError::InvalidVertexCount { region: r.id, count: verts.len() }.into());
    }
    if validate_convex_ccw_plane(NavMode::TopDown2D, verts) != PolygonCheck::Valid {
        return Err(TopologyError::NonConvexPolygon { region: r.id }.into());
    }
    let computed = AabbQ::from_points(verts).ok_or(BakeError::InvalidConfig { reason: "empty region vertices" })?;
    if computed != r.bounds {
        return Err(TopologyError::InvalidBounds { region: r.id }.into());
    }
    let ts = r.transition_start as usize;
    let te = ts + r.transition_count as usize;
    if te > mesh.transitions.len() {
        return Err(TopologyError::InvalidTransitionRange { region: r.id }.into());
    }
    for t in &mesh.transitions[ts..te] {
        if t.from != r.id {
            return Err(TopologyError::InvalidTransitionRange { region: r.id }.into());
        }
    }
    for pair in mesh.transitions[ts..te].windows(2) {
        if (pair[0].to, pair[0].kind, pair[0].link_id) > (pair[1].to, pair[1].kind, pair[1].link_id) {
            return Err(TopologyError::InvalidTransitionRange { region: r.id }.into());
        }
    }
    Ok(())
}

/// Validate invariants for a single transition in a top-down mesh.
pub(crate) fn validate_one_transition(mesh: &NavMesh, idx: usize) -> Result<(), BakeError> {
    let t = &mesh.transitions[idx];
    let tid = idx as u32;
    if t.id != tid {
        return Err(TopologyError::InvalidTransitionRange { region: t.from }.into());
    }
    if t.from as usize >= mesh.regions.len() || t.to as usize >= mesh.regions.len() {
        return Err(TopologyError::RegionOutOfBounds { transition: tid, region: t.to }.into());
    }
    if usize::from(t.area) >= MAX_AREAS {
        return Err(TopologyError::InvalidArea { region: t.from, area: t.area }.into());
    }
    match t.kind {
        TransitionKind::Portal => {
            if t.from == t.to {
                return Err(TopologyError::SelfLoop { transition: tid }.into());
            }
            let portal = mesh.portals.get(t.portal_or_action as usize).ok_or(TopologyError::InvalidPortalIndex { transition: tid })?;
            let rp = portal.right.plane(NavMode::TopDown2D);
            let lp = portal.left.plane(NavMode::TopDown2D);
            if rp == lp {
                return Err(TopologyError::DegeneratePortal { transition: tid }.into());
            }
            let from_verts = mesh.region_vertices(&mesh.regions[t.from as usize]);
            let ei = usize::from(portal.edge_index);
            if ei >= from_verts.len() {
                return Err(TopologyError::InvalidPortalIndex { transition: tid }.into());
            }
            let fa = from_verts[ei].plane(NavMode::TopDown2D);
            let fb = from_verts[(ei + 1) % from_verts.len()].plane(NavMode::TopDown2D);
            if !segment_on_directed_edge_ccw(fa, fb, rp, lp) {
                return Err(TopologyError::InconsistentPortalWinding { transition: tid }.into());
            }
            let to_verts = mesh.region_vertices(&mesh.regions[t.to as usize]);
            let matches_to = (0..to_verts.len()).any(|i| {
                segment_on_directed_edge_ccw(
                    to_verts[i].plane(NavMode::TopDown2D),
                    to_verts[(i + 1) % to_verts.len()].plane(NavMode::TopDown2D),
                    lp,
                    rp,
                )
            });
            if !matches_to {
                return Err(TopologyError::InconsistentPortalWinding { transition: tid }.into());
            }
            if portal.reciprocal != u32::MAX {
                let recip_t =
                    mesh.transitions.get(portal.reciprocal as usize).ok_or(TopologyError::ReciprocalPortalMismatch { transition: tid })?;
                let recip_p = mesh
                    .portals
                    .get(recip_t.portal_or_action as usize)
                    .ok_or(TopologyError::ReciprocalPortalMismatch { transition: tid })?;
                if recip_t.kind != TransitionKind::Portal
                    || recip_t.from != t.to
                    || recip_t.to != t.from
                    || recip_p.reciprocal != tid
                    || recip_p.left != portal.right
                    || recip_p.right != portal.left
                {
                    return Err(TopologyError::ReciprocalPortalMismatch { transition: tid }.into());
                }
            }
        }
        TransitionKind::Link => {
            let action = mesh.actions.get(t.portal_or_action as usize).ok_or(TopologyError::InvalidActionIndex { transition: tid })?;
            if !action.takeoff.is_in_range(NavMode::TopDown2D) || !action.landing.is_in_range(NavMode::TopDown2D) {
                return Err(TopologyError::CoordinateOutOfRange { region: t.from }.into());
            }
        }
        TransitionKind::WaypointEdge => {
            return Err(TopologyError::IncompatibleTransitionKind { transition: tid }.into());
        }
    }
    Ok(())
}

/// BVH-accelerated exact closest-point snap in `TopDown2D` matching `NavGraphBuilder::add_link`.
pub(crate) fn snap_point_2d(
    regions: &[Region],
    vertices: &[QPoint],
    spatial: &SpatialIndex,
    p: QPoint,
    h_ext_q: i64,
) -> Option<(u32, QPoint)> {
    if spatial.is_empty() {
        return None;
    }
    let h_sq = (h_ext_q as i128).saturating_mul(h_ext_q as i128) as u128;
    let mut best: Option<(u128, u32, QPoint)> = None;
    let mut stack = vec![0u32];
    while let Some(ni) = stack.pop() {
        let node = spatial.nodes()[ni as usize];
        let max_d2 = best.map_or(h_sq, |(d, _, _)| d);
        if point_to_aabb_dist_sq_plane(NavMode::TopDown2D, p, node.bounds) > max_d2 {
            continue;
        }
        if node.is_leaf() {
            let start = node.left_or_start as usize;
            let end = start + node.count as usize;
            for &rid in &spatial.region_order()[start..end] {
                let r = &regions[rid as usize];
                if point_to_aabb_dist_sq_plane(NavMode::TopDown2D, p, r.bounds) > best.map_or(h_sq, |(d, _, _)| d) {
                    continue;
                }
                let vs = r.vertex_start as usize;
                let ve = vs + usize::from(r.vertex_count);
                if let Some(proj) = closest_point_on_convex_2d(NavMode::TopDown2D, &vertices[vs..ve], p) {
                    let d2 = dist_sq_2d_i128((proj.x as i64, proj.y as i64), (p.x as i64, p.y as i64));
                    if d2 <= h_sq && best.is_none_or(|(bd2, brid, _)| d2 < bd2 || (d2 == bd2 && rid < brid)) {
                        best = Some((d2, rid, proj));
                    }
                }
            }
        } else {
            let left = node.left_or_start;
            stack.push(left + 1);
            stack.push(left);
        }
    }
    best.map(|(_, rid, pt)| (rid, pt))
}

/// Convert a snap failure into the standardized [`TopDownInputError::InvalidLink`].
#[allow(dead_code)]
pub(crate) fn snap_error(link_index: usize, reason: &'static str) -> BakeError {
    TopDownInputError::InvalidLink { link_index, reason }.into()
}
