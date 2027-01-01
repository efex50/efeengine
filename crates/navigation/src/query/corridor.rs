//! Corridor portal validation, surface-height restoration and portal-midpoint fallback.

use crate::error::NavError;
use crate::geometry::predicates::{intersect_segments_rounded, point_in_convex_ccw_plane, segment_crosses_portal_closed};
use crate::geometry::projection::interpolate_height_on_convex_3d;
use crate::graph::mesh::NavMesh;
use crate::graph::region::RegionKind;
use crate::query::scratch::{FunnelPortal, RawPathPoint};
use crate::units::{NavMode, QPoint};

/// Append a validated portal-midpoint polyline for a continuous polygon run when smoothing fails
/// or encounters degenerate portals.
pub(crate) fn build_midpoint_fallback(
    mesh: &NavMesh,
    portals: &[FunnelPortal],
    start: QPoint,
    start_area: u8,
    start_step: u32,
    end: QPoint,
    end_area: u8,
    end_step: u32,
    out: &mut Vec<RawPathPoint>,
) -> Result<(), NavError> {
    out.clear();
    push_dedup(out, RawPathPoint { pos: start, area: start_area, action: None, corridor_idx: start_step })?;
    for p in portals {
        let mid_q2 = QPoint::midpoint_doubled(p.right, p.left);
        let mut mid = mid_q2.to_qpoint_rounded();
        if mesh.mode() == NavMode::Ground3D {
            let verts = mesh.region_vertices(&mesh.regions()[p.to_region as usize]);
            if let Some(y) = interpolate_height_on_convex_3d(verts, mid) {
                mid.y = y;
            }
        }
        push_dedup(out, RawPathPoint { pos: mid, area: p.to_area, action: None, corridor_idx: p.to_step })?;
    }
    push_dedup(out, RawPathPoint { pos: end, area: end_area, action: None, corridor_idx: end_step })?;
    Ok(())
}

/// Verify that a smoothed polyline stays inside the expected polygon corridor and crosses every
/// portal in order using exact integer intersection predicates.
pub(crate) fn validate_run_points(
    mesh: &NavMesh,
    portals: &[FunnelPortal],
    start_region: u32,
    end_region: u32,
    points: &[RawPathPoint],
) -> bool {
    let mode = mesh.mode();
    let Some(first) = points.first() else {
        return false;
    };
    let Some(last) = points.last() else {
        return false;
    };

    let start_r = &mesh.regions()[start_region as usize];
    if start_r.kind == RegionKind::ConvexPolygon && !point_in_convex_ccw_plane(mode, mesh.region_vertices(start_r), first.pos) {
        return false;
    }
    let end_r = &mesh.regions()[end_region as usize];
    if end_r.kind == RegionKind::ConvexPolygon && !point_in_convex_ccw_plane(mode, mesh.region_vertices(end_r), last.pos) {
        return false;
    }

    if portals.is_empty() {
        return true;
    }

    let mut p_idx = 0usize;
    for seg in points.windows(2) {
        let a = seg[0].pos;
        let b = seg[1].pos;
        while p_idx < portals.len() {
            let p = portals[p_idx];
            if segment_crosses_portal_closed(mode, a, b, p.right, p.left) {
                p_idx += 1;
            } else {
                break;
            }
        }
        // Check that `b` lies inside the region reached after crossing portals up to `p_idx`.
        let cur_rid = if p_idx == 0 { portals[0].from_region } else { portals[p_idx - 1].to_region };
        let cur_r = &mesh.regions()[cur_rid as usize];
        if cur_r.kind == RegionKind::ConvexPolygon && !point_in_convex_ccw_plane(mode, mesh.region_vertices(cur_r), b) {
            return false;
        }
    }
    p_idx == portals.len()
}

/// Insert crossing points at area-cost boundaries and 3D height transitions along a smoothed segment
/// `[a, b]` spanning `portals[start_p..end_p]`, restoring exact surface height in `Ground3D`.
pub(crate) fn expand_segment_boundaries(
    mesh: &NavMesh,
    portals: &[FunnelPortal],
    p_cursor: &mut usize,
    a: RawPathPoint,
    b: RawPathPoint,
    out: &mut Vec<RawPathPoint>,
) -> Result<bool, NavError> {
    let mode = mesh.mode();
    let ap = a.pos.plane(mode);
    let bp = b.pos.plane(mode);

    while *p_cursor < portals.len() {
        let p = portals[*p_cursor];
        if !segment_crosses_portal_closed(mode, a.pos, b.pos, p.right, p.left) {
            break;
        }
        let area_changes = p.from_area != p.to_area;
        let mut need_split = area_changes;
        let crossing_opt = if area_changes || mode == NavMode::Ground3D {
            let rp = p.right.plane(mode);
            let lp = p.left.plane(mode);
            if let Some(ix) = intersect_segments_rounded(ap, bp, rp, lp) {
                let mut q = QPoint::from_plane_height(mode, ix.0, ix.1, 0);
                if mode == NavMode::Ground3D {
                    let verts = mesh.region_vertices(&mesh.regions()[p.to_region as usize]);
                    q.y = interpolate_height_on_convex_3d(verts, q).unwrap_or(p.right.y);
                }
                Some(q)
            } else {
                // Parallel or touching at endpoint: use exact midpoint or shared endpoint.
                let mid = QPoint::midpoint_doubled(p.right, p.left).to_qpoint_rounded();
                Some(mid)
            }
        } else {
            None
        };

        if !need_split
            && mode == NavMode::Ground3D
            && let Some(cross) = crossing_opt
            && a.pos.plane(mode) != b.pos.plane(mode)
        {
            // Preserve height break if the portal surface deviates from the linear chord height.
            let expected_y = interpolate_chord_y(mode, a.pos, b.pos, cross);
            if (cross.y as i64 - expected_y as i64).abs() > 1 {
                need_split = true;
            }
        }

        if need_split
            && let Some(cross) = crossing_opt
            && cross != a.pos
            && cross != b.pos
        {
            let inside = segment_crosses_portal_closed(mode, cross, cross, p.right, p.left);
            let pt = if inside {
                cross
            } else {
                let mut mid = QPoint::midpoint_doubled(p.right, p.left).to_qpoint_rounded();
                if mode == NavMode::Ground3D {
                    let verts = mesh.region_vertices(&mesh.regions()[p.to_region as usize]);
                    if let Some(y) = interpolate_height_on_convex_3d(verts, mid) {
                        mid.y = y;
                    }
                }
                mid
            };
            push_dedup(out, RawPathPoint { pos: pt, area: p.to_area, action: None, corridor_idx: p.to_step })?;
        }
        *p_cursor += 1;
    }

    push_dedup(out, b)?;
    Ok(true)
}

fn interpolate_chord_y(mode: NavMode, a: QPoint, b: QPoint, p: QPoint) -> i32 {
    let ap = a.plane(mode);
    let bp = b.plane(mode);
    let pp = p.plane(mode);
    let dx = bp.0 as i128 - ap.0 as i128;
    let dy = bp.1 as i128 - ap.1 as i128;
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0 {
        return a.y;
    }
    let t = ((pp.0 as i128 - ap.0 as i128) * dx + (pp.1 as i128 - ap.1 as i128) * dy).clamp(0, len_sq);
    (a.y as i128 + crate::geometry::predicates::div_round_nearest_i128(t * (b.y as i128 - a.y as i128), len_sq)) as i32
}

/// Push `pt` into `out` while enforcing existing capacity and skipping redundant consecutive points.
pub(crate) fn push_dedup(out: &mut Vec<RawPathPoint>, pt: RawPathPoint) -> Result<(), NavError> {
    if let Some(last) = out.last()
        && last.pos == pt.pos
        && last.area == pt.area
        && last.action.is_none()
        && pt.action.is_none()
    {
        return Ok(());
    }
    if out.len() == out.capacity() {
        return Err(NavError::Limit);
    }
    out.push(pt);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgentProfile;
    use crate::graph::builder::NavGraphBuilder;
    use crate::graph::region::TransitionSpec;
    use crate::units::NavPoint;
    use efeengine_core::math::Vec2;

    #[test]
    fn validator_rejects_outside_segment_and_fallback_stays_valid() {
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
        b.connect(r0, r1, TransitionSpec::shared_edge()).unwrap();
        let mesh = b.build().unwrap();
        let p = mesh.portals()[0];
        let portals = [FunnelPortal { right: p.right, left: p.left, from_region: 0, to_region: 1, from_area: 0, to_area: 0, to_step: 1 }];
        let q = mesh.quantizer();
        let start = q.quantize_point(NavMode::TopDown2D, NavPoint::Two(Vec2::new(1.0, 2.0))).unwrap();
        let outside = q.quantize_point(NavMode::TopDown2D, NavPoint::Two(Vec2::new(4.0, 10.0))).unwrap();
        let end = q.quantize_point(NavMode::TopDown2D, NavPoint::Two(Vec2::new(7.0, 2.0))).unwrap();

        let bad = [
            RawPathPoint { pos: start, area: 0, action: None, corridor_idx: 0 },
            RawPathPoint { pos: outside, area: 0, action: None, corridor_idx: 1 },
            RawPathPoint { pos: end, area: 0, action: None, corridor_idx: 1 },
        ];
        assert!(!validate_run_points(&mesh, &portals, 0, 1, &bad));

        let mut fallback = Vec::with_capacity(8);
        build_midpoint_fallback(&mesh, &portals, start, 0, 0, end, 0, 1, &mut fallback).unwrap();
        assert!(validate_run_points(&mesh, &portals, 0, 1, &fallback));
        assert_eq!(fallback.len(), 3);
    }
}
