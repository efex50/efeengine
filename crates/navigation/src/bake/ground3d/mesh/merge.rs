//! Growing one rectangle of cells from a seed, in bounded steps.

use crate::bake::ground3d::mesh_ops::HeightCheck;
use crate::bake::ground3d::spans::{NO_SPAN, WalkGrid};
use crate::bake::ground3d::storage::ChunkVec;

/// Most cells along one side of a rectangle.
pub(super) const MAX_RECT_SIDE: usize = 32;

/// Merged axis-aligned cell rectangle belonging to a single logical tile, area and connected layer.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rect3D {
    pub(super) tile_id: u32,
    pub(super) area: u8,
    pub(super) cx0: i32,
    pub(super) cz0: i32,
    /// Exclusive.
    pub(super) cx1: i32,
    /// Exclusive.
    pub(super) cz1: i32,
    /// Exact global quantized corner heights for `(v0=(cx0,cz0), v1=(cx0,cz1), v2=(cx1,cz1), v3=(cx1,cz0))`.
    pub(super) y_corners: [i32; 4],
    /// The span of cell `(cx0, cz0)`.
    pub(super) seed: u32,
    /// The region, or the first of 2 CCW triangles (`max_vertices_per_region == 3`).
    pub(super) region_a: u32,
    pub(super) region_b: u32,
}

/// What the growth of a rectangle reads.
pub(super) struct MergeView<'a> {
    pub(super) grid: &'a WalkGrid,
    pub(super) region_ids: &'a ChunkVec<u32>,
    pub(super) corner_y: &'a ChunkVec<[i32; 4]>,
    pub(super) detail_err: i64,
}

/// A rectangle while it grows: first in `+X`, then row by row in `+Z`, then its cells are marked.
pub(super) struct GrowRect {
    row_heads: [u32; MAX_RECT_SIDE],
    width: usize,
    height: usize,
    row_end: u32,
    painted_rows: usize,
    corners: [i32; 4],
    flat: bool,
    phase: GrowPhase,
}

enum GrowPhase {
    Widen,
    Deepen,
    /// Comparing the heights of a candidate: one more column, or one more row starting at `next`.
    Check {
        check: HeightCheck,
        next: u32,
        deeper: bool,
    },
    Paint,
}

impl GrowRect {
    pub(super) fn new(seed: u32, corners: [i32; 4], height: i32) -> Self {
        let mut row_heads = [NO_SPAN; MAX_RECT_SIDE];
        row_heads[0] = seed;
        Self {
            row_heads,
            width: 1,
            height: 1,
            row_end: seed,
            painted_rows: 0,
            corners,
            flat: corners == [height; 4],
            phase: GrowPhase::Widen,
        }
    }

    /// One work unit. Returns the rectangle once its cells are marked with `rect_id` in `owner`.
    pub(super) fn step(&mut self, view: &MergeView<'_>, owner: &mut ChunkVec<u32>, rect_id: u32) -> Option<Rect3D> {
        let seed = self.row_heads[0];
        let start = view.grid.spans[seed as usize];
        let (w, h) = (self.width, self.height);
        match &mut self.phase {
            GrowPhase::Widen => {
                let next = view.grid.spans[self.row_end as usize].neighbors[1];
                if w < MAX_RECT_SIDE && self.can_include(view, owner, next) {
                    if self.flat && cell_is_flat_at(view, next, start.walk_y_q) {
                        self.width += 1;
                        self.row_end = next;
                    } else {
                        self.check(view, next, false);
                    }
                } else {
                    self.phase = GrowPhase::Deepen;
                }
            }
            GrowPhase::Deepen => {
                let prev = self.row_heads[h - 1];
                let next = view.grid.spans[prev as usize].neighbors[3];
                if h < MAX_RECT_SIDE && self.can_append_row(view, owner, prev, next) {
                    if self.flat && row_is_flat_at(view, next, w, start.walk_y_q) {
                        self.row_heads[h] = next;
                        self.height += 1;
                    } else {
                        self.check(view, next, true);
                    }
                } else {
                    self.phase = GrowPhase::Paint;
                }
            }
            GrowPhase::Check { check, next, deeper } => {
                let (next, deeper) = (*next, *deeper);
                if let Some(ok) = check.step(view.grid, view.corner_y, view.detail_err) {
                    self.apply(ok, next, deeper);
                }
            }
            GrowPhase::Paint => {
                let head = self.row_heads[self.painted_rows];
                let mut span = head;
                for x in 0..w {
                    owner[span as usize] = rect_id;
                    if x + 1 < w {
                        span = view.grid.spans[span as usize].neighbors[1];
                    }
                }
                if self.painted_rows == 0 {
                    self.corners[3] = view.corner_y[span as usize][3];
                }
                self.painted_rows += 1;
                if self.painted_rows == h {
                    self.corners[1] = view.corner_y[head as usize][1];
                    self.corners[2] = view.corner_y[span as usize][2];
                    return Some(Rect3D {
                        tile_id: start.tile_id,
                        area: start.area,
                        cx0: start.cx,
                        cz0: start.cz,
                        cx1: start.cx + w as i32,
                        cz1: start.cz + h as i32,
                        y_corners: self.corners,
                        seed,
                        region_a: NO_SPAN,
                        region_b: NO_SPAN,
                    });
                }
            }
        }
        None
    }

    /// Start the height check of the candidate and run its first step.
    fn check(&mut self, view: &MergeView<'_>, next: u32, deeper: bool) {
        let (w, h) = (self.width + usize::from(!deeper), self.height + usize::from(deeper));
        let Some(mut check) = HeightCheck::new(view.grid, view.corner_y, self.row_heads[0], w, h) else {
            self.apply(false, next, deeper);
            return;
        };
        match check.step(view.grid, view.corner_y, view.detail_err) {
            Some(ok) => self.apply(ok, next, deeper),
            None => self.phase = GrowPhase::Check { check, next, deeper },
        }
    }

    /// Take over the candidate, which is not flat, or stop growing on its side.
    fn apply(&mut self, ok: bool, next: u32, deeper: bool) {
        if ok {
            if deeper {
                self.row_heads[self.height] = next;
                self.height += 1;
            } else {
                self.width += 1;
                self.row_end = next;
            }
            self.flat = false;
        }
        self.phase = match (ok, deeper) {
            (true, false) => GrowPhase::Widen,
            (false, false) | (true, true) => GrowPhase::Deepen,
            (false, true) => GrowPhase::Paint,
        };
    }

    fn can_append_row(&self, view: &MergeView<'_>, owner: &ChunkVec<u32>, mut prev: u32, mut next: u32) -> bool {
        for _ in 0..self.width {
            if !self.can_include(view, owner, next) || view.grid.spans[prev as usize].neighbors[3] != next {
                return false;
            }
            prev = view.grid.spans[prev as usize].neighbors[1];
            next = view.grid.spans[next as usize].neighbors[1];
        }
        true
    }

    fn can_include(&self, view: &MergeView<'_>, owner: &ChunkVec<u32>, span_id: u32) -> bool {
        if span_id == NO_SPAN {
            return false;
        }
        let seed = self.row_heads[0] as usize;
        let s = view.grid.spans[span_id as usize];
        let start = view.grid.spans[seed];
        s.alive()
            && owner[span_id as usize] == NO_SPAN
            && s.tile_id == start.tile_id
            && s.area == start.area
            && view.region_ids[span_id as usize] == view.region_ids[seed]
    }
}

fn cell_is_flat_at(view: &MergeView<'_>, cell: u32, height: i32) -> bool {
    view.grid.spans[cell as usize].walk_y_q == height && view.corner_y[cell as usize] == [height; 4]
}

fn row_is_flat_at(view: &MergeView<'_>, mut cell: u32, len: usize, height: i32) -> bool {
    for _ in 0..len {
        if !cell_is_flat_at(view, cell, height) {
            return false;
        }
        cell = view.grid.spans[cell as usize].neighbors[1];
    }
    true
}
