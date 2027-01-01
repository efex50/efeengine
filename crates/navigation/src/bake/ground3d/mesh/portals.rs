//! Portals between the rectangles, from the links of the cells on their east and `+Z` borders.

use crate::bake::ground3d::mesh::merge::{MAX_RECT_SIDE, Rect3D};
use crate::bake::ground3d::mesh_finalize::{DraftKind, DraftTrans};
use crate::bake::ground3d::mesh_ops::{avg_i32, lerp_edge_y};
use crate::bake::ground3d::spans::{NO_SPAN, OPPOSITE_DIR, WalkGrid};
use crate::bake::ground3d::storage::ChunkVec;
use crate::bake::types::BakeError;
use crate::graph::region::{PortalEdge, Region};
use crate::units::{NavMode, QPoint};

/// The borders of a rectangle that emit portals: `+X` and `+Z`. The opposite ones are the `+X` or
/// `+Z` border of the neighbor, so every edge is found once.
pub(super) const BORDERS: [usize; 2] = [1, 3];

/// Maximal row of border cells that link into the same rectangle.
#[derive(Clone, Copy, Default)]
pub(super) struct Run {
    pub(super) to_rect: u32,
    /// First cell along the border.
    pub(super) lo: i32,
    /// One past the last cell.
    pub(super) hi: i32,
}

/// The runs of border `dir` of `rects[rect_idx]` in the first `len` entries of the result.
pub(super) fn border_runs(
    grid: &WalkGrid,
    owner: &ChunkVec<u32>,
    rect: Rect3D,
    rect_idx: u32,
    dir: usize,
) -> ([Run; MAX_RECT_SIDE], usize) {
    let east = dir == 1;
    let (w, h) = (rect.cx1 - rect.cx0, rect.cz1 - rect.cz0);
    // To the first border cell, then along the border.
    let (to_border, steps, along, count, first) = if east { (1, w - 1, 3, h, rect.cz0) } else { (3, h - 1, 1, w, rect.cx0) };
    let mut span = rect.seed;
    for _ in 0..steps {
        span = grid.spans[span as usize].neighbors[to_border];
    }
    let mut runs = [Run::default(); MAX_RECT_SIDE];
    let mut len = 0usize;
    for i in 0..count {
        let s = grid.spans[span as usize];
        let nb = s.neighbors[dir];
        if nb != NO_SPAN && grid.spans[nb as usize].alive() {
            let to_rect = owner[nb as usize];
            if to_rect != rect_idx && to_rect != NO_SPAN {
                let pos = first + i;
                if len > 0 && runs[len - 1].to_rect == to_rect && runs[len - 1].hi == pos {
                    runs[len - 1].hi = pos + 1;
                } else {
                    runs[len] = Run { to_rect, lo: pos, hi: pos + 1 };
                    len += 1;
                }
            }
        }
        if i + 1 < count {
            span = s.neighbors[along];
        }
    }
    (runs, len)
}

/// The region of rectangle `r` that owns its side `dir`.
pub(super) fn rect_edge_region(r: Rect3D, dir: usize, split_tris: bool) -> u32 {
    if !split_tris {
        r.region_a
    } else if dir == 0 || dir == 3 {
        // West (`-X`: v0->v1) and South (`+Z`: v1->v2) belong to `ra = (v0, v1, v2)`.
        r.region_a
    } else {
        // East (`+X`: v2->v3) and North (`-Z`: v3->v0) belong to `rb = (v0, v2, v3)`.
        r.region_b
    }
}

/// The mesh built so far.
pub(super) struct Polygons<'a> {
    pub(super) regions: &'a [Region],
    pub(super) vertices: &'a [QPoint],
    /// Cell side in quanta.
    pub(super) cs: i64,
}

impl Polygons<'_> {
    /// The two portals over the cells `lo..hi` of the border `dir` of region `from_r`, which lies
    /// on the cell line `line`.
    pub(super) fn portal_pair(
        &self,
        from_r: u32,
        dir: usize,
        to_r: u32,
        line: i32,
        (lo, hi): (i32, i32),
    ) -> Result<[DraftTrans; 2], BakeError> {
        let point = |along: i32| {
            let (line, along) = ((i64::from(line) * self.cs) as i32, (i64::from(along) * self.cs) as i32);
            if dir == 1 { (line, along) } else { (along, line) }
        };
        let (p_lo, p_hi) = (point(lo), point(hi));

        let (e_from, from_right, from_left) = self.find_edge_and_endpoints(from_r, dir, p_lo, p_hi)?;
        let (e_to, to_right, to_left) = self.find_edge_and_endpoints(to_r, OPPOSITE_DIR[dir], p_lo, p_hi)?;

        // Symmetric Y average ensures exact bit-for-bit `portal.right == recip.left` and `portal.left == recip.right`.
        let fr_y = avg_i32(from_right.y, to_left.y);
        let fl_y = avg_i32(from_left.y, to_right.y);

        let right = QPoint::new(from_right.x, fr_y, from_right.z);
        let left = QPoint::new(from_left.x, fl_y, from_left.z);

        let edge = |from: u32, to: u32, edge_index: u8, right: QPoint, left: QPoint| DraftTrans {
            from,
            to,
            kind: DraftKind::Portal(PortalEdge { edge_index, right, left, reciprocal: u32::MAX }),
            area: self.regions[to as usize].area,
            link_id: 0,
            enabled: true,
        };
        Ok([edge(from_r, to_r, e_from, right, left), edge(to_r, from_r, e_to, left, right)])
    }

    fn find_edge_and_endpoints(&self, rid: u32, dir: usize, p_lo: (i32, i32), p_hi: (i32, i32)) -> Result<(u8, QPoint, QPoint), BakeError> {
        let r = &self.regions[rid as usize];
        let vs = r.vertex_start as usize;
        let ve = vs + usize::from(r.vertex_count);
        let verts = &self.vertices[vs..ve];
        // Facing `+X` (1): right is `z=hi`, left is `z=lo`.
        // Facing `-X` (0): right is `z=lo`, left is `z=hi`.
        // Facing `+Z` (3): right is `x=lo`, left is `x=hi`.
        // Facing `-Z` (2): right is `x=hi`, left is `x=lo`.
        let (target_r, target_l) = match dir {
            1 => (p_hi, p_lo),
            0 => (p_lo, p_hi),
            3 => (p_lo, p_hi),
            _ => (p_hi, p_lo),
        };
        for ei in 0..verts.len() {
            let a = verts[ei];
            let b = verts[(ei + 1) % verts.len()];
            let fa = a.plane(NavMode::Ground3D);
            let fb = b.plane(NavMode::Ground3D);
            let pr = QPoint::new(target_r.0, 0, target_r.1).plane(NavMode::Ground3D);
            let pl = QPoint::new(target_l.0, 0, target_l.1).plane(NavMode::Ground3D);
            if crate::geometry::predicates::segment_on_directed_edge_ccw(fa, fb, pr, pl) {
                let ry = lerp_edge_y(a, b, target_r.0, target_r.1);
                let ly = lerp_edge_y(a, b, target_l.0, target_l.1);
                return Ok((ei as u8, QPoint::new(target_r.0, ry, target_r.1), QPoint::new(target_l.0, ly, target_l.1)));
            }
        }
        Err(BakeError::InvalidConfig { reason: "portal endpoints do not align with owning polygon edge" })
    }
}
