//! Adaptive quadtree subdivision over canonical floor-divided tiles with exact whole-cell
//! agent-radius clearance and deterministic area-zone overlays.

use std::sync::Arc;

use efeengine_platform::time::Instant;

use crate::bake::input::NormalizedTopDown;
use crate::bake::tiles::{TileCoord, div_floor_i32};
use crate::bake::topdown::clearance::{CellBox, EdgeIndex, EdgeRelation, RingOverlap, cell_edge_relation, cell_ring_relation};
use crate::bake::topdown::rings::{point_in_polygon_with_holes_i32, point_in_zone_q2};
use crate::bake::types::{BakeDiagnostic, BakeError, BakeLimits, BakeStage};

/// Accepted axis-aligned square cell proven to lie inside `W \ O` at clearance `>= clearance_q`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcceptedCell {
    /// Minimum X coordinate in quanta.
    pub x0: i32,
    /// Minimum Y coordinate in quanta.
    pub y0: i32,
    /// Maximum X coordinate in quanta.
    pub x1: i32,
    /// Maximum Y coordinate in quanta.
    pub y1: i32,
    /// Final area ID (`0..32`) after applying zone overlays.
    pub area: u8,
}

#[derive(Clone, Copy, Debug)]
struct PendingCell {
    box_q: CellBox,
    /// When `true`, an ancestor was already proven clear of every excluded edge and inside `W \ O`;
    /// children only need zone resolution.
    clearance_proven: bool,
    /// Known base area from the enclosing walkable polygon when `clearance_proven` is `true`.
    known_base_area: u8,
}

struct ActiveCheck {
    cell: PendingCell,
    bvh_stack: Vec<u32>,
    saw_ambiguous: bool,
    base_area: Option<u8>,
    poly_cursor: usize,
    zone_cursor: usize,
    winning_zone_area: Option<u8>,
    zone_partial: bool,
    /// `0` = edge BVH check, `1` = point-in-walkable/obstacle check, `2` = zone overlay check.
    phase: u8,
}

/// Output pair emitted when adaptive subdivision completes.
pub type SubdivideOutput = (Vec<AcceptedCell>, Vec<BakeDiagnostic>);

/// Resumable adaptive cell generator producing conservative accepted squares.
pub struct SubdivideJob {
    input: Arc<NormalizedTopDown>,
    edges: EdgeIndex,
    limits: BakeLimits,
    tiles: Vec<TileCoord>,
    tile_cursor: usize,
    stack: Vec<PendingCell>,
    active: Option<ActiveCheck>,
    accepted: Vec<AcceptedCell>,
    cells_visited: usize,
    work_done: u64,
    estimated_total: u64,
    diagnostics: Vec<BakeDiagnostic>,
    done: bool,
}

impl SubdivideJob {
    /// Initialize subdivision across all canonical tiles overlapping walkable polygons.
    pub fn new(input: Arc<NormalizedTopDown>, edges: EdgeIndex, limits: BakeLimits) -> Result<Self, BakeError> {
        let settings = input.settings();
        let wb = input.walkable_bounds();
        let span_x = wb.max.0 as i64 - wb.min.0 as i64;
        let span_y = wb.max.1 as i64 - wb.min.1 as i64;
        let max_span = span_x.max(span_y);

        // Fast conservative empty exit when the agent diameter exceeds every walkable polygon span.
        if settings.clearance_q.saturating_mul(2) > max_span {
            return Ok(Self {
                input,
                edges,
                limits,
                tiles: Vec::new(),
                tile_cursor: 0,
                stack: Vec::new(),
                active: None,
                accepted: Vec::new(),
                cells_visited: 0,
                work_done: 0,
                estimated_total: 1,
                diagnostics: vec![BakeDiagnostic::new(
                    BakeStage::Generate,
                    "agent diameter exceeds walkable bounds; generated empty navigation map",
                )],
                done: true,
            });
        }

        let tile_size_q = settings.tile_size_q;
        let mut tiles = Vec::new();
        for poly in input.walkable() {
            let b = poly.outer.bounds;
            let tx0 = div_floor_i32(b.min.0, tile_size_q);
            let ty0 = div_floor_i32(b.min.1, tile_size_q);
            // Subtract 1 from max so a boundary landing exactly on a tile line does not spawn an empty neighbor tile.
            let tx1 = div_floor_i32(b.max.0.saturating_sub(1).max(b.min.0), tile_size_q);
            let ty1 = div_floor_i32(b.max.1.saturating_sub(1).max(b.min.1), tile_size_q);
            let count_x = (tx1 as i64 - tx0 as i64 + 1) as u64;
            let count_y = (ty1 as i64 - ty0 as i64 + 1) as u64;
            let tile_count = count_x.saturating_mul(count_y);
            if (tiles.len() as u64).saturating_add(tile_count) > limits.max_cells as u64 {
                return Err(BakeError::Limit {
                    what: "initial_tiles",
                    value: (tiles.len() as u64).saturating_add(tile_count),
                    limit: limits.max_cells as u64,
                });
            }
            for ty in ty0..=ty1 {
                for tx in tx0..=tx1 {
                    tiles.push(TileCoord { ty, tx });
                }
            }
        }
        tiles.sort();
        tiles.dedup();
        let estimated_total = (tiles.len() as u64).saturating_mul(16).max(1);
        Ok(Self {
            input,
            edges,
            limits,
            tiles,
            tile_cursor: 0,
            stack: Vec::new(),
            active: None,
            accepted: Vec::new(),
            cells_visited: 0,
            work_done: 0,
            estimated_total,
            diagnostics: Vec::new(),
            done: false,
        })
    }

    /// Whether subdivision has completed.
    pub const fn is_done(&self) -> bool {
        self.done
    }

    /// Work units consumed so far.
    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    /// Estimated total work units (grows gently as cells subdivide).
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate scratch bytes currently allocated.
    pub fn memory_bytes_estimate(&self) -> u64 {
        self.edges.memory_bytes_estimate()
            + (self.tiles.capacity() * std::mem::size_of::<TileCoord>()
                + self.stack.capacity() * std::mem::size_of::<PendingCell>()
                + self.accepted.capacity() * std::mem::size_of::<AcceptedCell>()) as u64
    }

    /// Advance subdivision by up to `max_work` units or until `deadline`.
    ///
    /// Returns `Some((accepted_cells, diagnostics))` once finished.
    pub fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<SubdivideOutput>, BakeError> {
        if self.done {
            if self.accepted.is_empty() && self.diagnostics.is_empty() {
                self.diagnostics.push(BakeDiagnostic::new(BakeStage::Generate, "no walkable area remained after agent radius clearance"));
            }
            return Ok(Some((std::mem::take(&mut self.accepted), std::mem::take(&mut self.diagnostics))));
        }

        let mut spent = 0u64;
        while spent < max_work {
            if let Some(dl) = deadline
                && spent > 0
                && Instant::now() >= dl
            {
                break;
            }
            spent += 1;
            self.work_done += 1;
            if self.step_one()? {
                self.done = true;
                if self.accepted.is_empty() && self.diagnostics.is_empty() {
                    self.diagnostics
                        .push(BakeDiagnostic::new(BakeStage::Generate, "no walkable area remained after agent radius clearance"));
                }
                return Ok(Some((std::mem::take(&mut self.accepted), std::mem::take(&mut self.diagnostics))));
            }
        }
        Ok(None)
    }

    fn step_one(&mut self) -> Result<bool, BakeError> {
        if let Some(mut act) = self.active.take() {
            let still_active = self.step_active(&mut act)?;
            if still_active {
                self.active = Some(act);
            }
            return Ok(false);
        }

        let pending = if let Some(cell) = self.stack.pop() {
            cell
        } else if self.tile_cursor < self.tiles.len() {
            let tile = self.tiles[self.tile_cursor];
            self.tile_cursor += 1;
            let s = self.input.settings().tile_size_q;
            let (x0, y0, x1, y1) = tile.bounds_i64(s);
            let box_q = CellBox::new(x0 as i32, y0 as i32, x1 as i32, y1 as i32);
            PendingCell { box_q, clearance_proven: false, known_base_area: 0 }
        } else {
            return Ok(true);
        };

        self.cells_visited += 1;
        if self.cells_visited > self.limits.max_cells {
            return Err(BakeError::Limit { what: "cells", value: self.cells_visited as u64, limit: self.limits.max_cells as u64 });
        }
        if self.work_done >= self.estimated_total {
            self.estimated_total = self.work_done.saturating_add((self.stack.len() as u64).saturating_add(16));
        }

        // Fast reject: skip any cell that does not overlap at least one walkable polygon AABB.
        let overlaps_walkable = self.input.walkable().iter().any(|w| pending.box_q.intersects_expanded(w.outer.bounds, 0));
        if !overlaps_walkable {
            return Ok(false);
        }

        let start_phase = if pending.clearance_proven { 2 } else { u8::from(self.edges.is_empty()) };
        let bvh_stack = if start_phase == 0 { vec![0u32] } else { Vec::new() };
        self.active = Some(ActiveCheck {
            cell: pending,
            bvh_stack,
            saw_ambiguous: false,
            base_area: if pending.clearance_proven { Some(pending.known_base_area) } else { None },
            poly_cursor: 0,
            zone_cursor: self.input.zones().len(),
            winning_zone_area: None,
            zone_partial: false,
            phase: start_phase,
        });
        Ok(false)
    }

    /// Execute one bounded atomic step of checking `act.cell`. Returns `true` if more work remains.
    fn step_active(&mut self, act: &mut ActiveCheck) -> Result<bool, BakeError> {
        let settings = self.input.settings();
        let can_subdivide = act.cell.box_q.width() > settings.min_cell_q;

        match act.phase {
            0 => {
                // Pop one edge-BVH node (testing up to 4 segments on leaves).
                let Some(node_idx) = act.bvh_stack.pop() else {
                    if act.saw_ambiguous {
                        if can_subdivide {
                            self.subdivide_cell(act.cell.box_q, false, 0)?;
                        }
                        return Ok(false);
                    }
                    act.phase = 1;
                    return Ok(true);
                };
                let node = self.edges.nodes()[node_idx as usize];
                if !act.cell.box_q.intersects_expanded(node.bounds, settings.clearance_q) {
                    return Ok(true);
                }
                if node.is_leaf() {
                    let start = node.left_or_start as usize;
                    let end = start + node.count as usize;
                    for &eid in &self.edges.order()[start..end] {
                        let seg = &self.edges.edges()[eid as usize];
                        match cell_edge_relation(act.cell.box_q, seg, settings.clearance_q) {
                            EdgeRelation::Clear => {}
                            EdgeRelation::Pruned => {
                                // Entire cell is provably within clearance of this edge: prune immediately.
                                return Ok(false);
                            }
                            EdgeRelation::Ambiguous => {
                                if !can_subdivide {
                                    // At finest resolution, omit unresolved cells conservatively.
                                    return Ok(false);
                                }
                                act.saw_ambiguous = true;
                            }
                        }
                    }
                } else {
                    let left = node.left_or_start;
                    act.bvh_stack.push(left + 1);
                    act.bvh_stack.push(left);
                }
                Ok(true)
            }
            1 => {
                // Cell is strictly clear of every excluded edge; testing its SW corner suffices.
                let corner = (act.cell.box_q.x0, act.cell.box_q.y0);
                let walk_len = self.input.walkable().len();
                let obs_len = self.input.obstacles().len();
                if act.poly_cursor < walk_len {
                    let poly = &self.input.walkable()[act.poly_cursor];
                    if act.base_area.is_none() && point_in_polygon_with_holes_i32(poly, corner) {
                        act.base_area = Some(poly.area);
                        act.poly_cursor = walk_len;
                    } else {
                        act.poly_cursor += 1;
                    }
                    return Ok(true);
                }
                let Some(base_area) = act.base_area else {
                    // Outside all walkable polygons (or inside a hole).
                    return Ok(false);
                };
                let obs_idx = act.poly_cursor - walk_len;
                if obs_idx < obs_len {
                    let obs = &self.input.obstacles()[obs_idx];
                    if point_in_polygon_with_holes_i32(obs, corner) {
                        // Cell lies wholly inside a solid obstacle.
                        return Ok(false);
                    }
                    act.poly_cursor += 1;
                    return Ok(true);
                }
                act.cell.known_base_area = base_area;
                act.cell.clearance_proven = true;
                act.zone_cursor = self.input.zones().len();
                act.phase = 2;
                Ok(true)
            }
            _ => {
                // Check zones from highest precedence to lowest (zones are sorted ascending).
                if act.zone_cursor > 0 {
                    act.zone_cursor -= 1;
                    let zone = &self.input.zones()[act.zone_cursor];
                    if !act.cell.box_q.intersects_expanded(zone.outer.bounds, 0) {
                        return Ok(true);
                    }
                    if !can_subdivide {
                        if point_in_zone_q2(zone, act.cell.box_q.center_doubled()) {
                            act.winning_zone_area = Some(zone.area);
                            act.zone_cursor = 0;
                        }
                        return Ok(true);
                    }
                    match cell_ring_relation(act.cell.box_q, zone.outer.bounds, &zone.outer.vertices, &zone.holes) {
                        RingOverlap::Disjoint => return Ok(true),
                        RingOverlap::Covers => {
                            // Full coverage at this priority: lower-priority zones cannot win here.
                            act.winning_zone_area = Some(zone.area);
                            act.zone_cursor = 0;
                            return Ok(true);
                        }
                        RingOverlap::Partial => {
                            // A zone with the base area still matters where it covers a lower one, such as a
                            // road through mud.
                            let covers_other = self.input.zones()[..act.zone_cursor]
                                .iter()
                                .any(|z| z.area != zone.area && act.cell.box_q.intersects_expanded(z.outer.bounds, 0));
                            if zone.area != act.cell.known_base_area || covers_other {
                                act.zone_partial = true;
                                // We must subdivide this clearance-proven cell to resolve the zone boundary.
                                self.subdivide_cell(act.cell.box_q, true, act.cell.known_base_area)?;
                                return Ok(false);
                            }
                            return Ok(true);
                        }
                    }
                }
                let final_area = act.winning_zone_area.unwrap_or(act.cell.known_base_area);
                if self.accepted.len() >= self.limits.max_cells {
                    return Err(BakeError::Limit {
                        what: "accepted_cells",
                        value: (self.accepted.len() + 1) as u64,
                        limit: self.limits.max_cells as u64,
                    });
                }
                self.accepted.push(AcceptedCell {
                    x0: act.cell.box_q.x0,
                    y0: act.cell.box_q.y0,
                    x1: act.cell.box_q.x1,
                    y1: act.cell.box_q.y1,
                    area: final_area,
                });
                Ok(false)
            }
        }
    }

    fn subdivide_cell(&mut self, b: CellBox, clearance_proven: bool, known_base_area: u8) -> Result<(), BakeError> {
        let half = b.width() / 2;
        if half <= 0 {
            return Ok(());
        }
        let mx = b.x0 + half;
        let my = b.y0 + half;
        // Push in reverse so SW, SE, NW, NE are popped in deterministic order.
        let children = [
            CellBox::new(mx, my, b.x1, b.y1),
            CellBox::new(b.x0, my, mx, b.y1),
            CellBox::new(mx, b.y0, b.x1, my),
            CellBox::new(b.x0, b.y0, mx, my),
        ];
        if self.stack.len().saturating_add(4) > self.limits.max_cells {
            return Err(BakeError::Limit {
                what: "subdivision_stack",
                value: (self.stack.len() + 4) as u64,
                limit: self.limits.max_cells as u64,
            });
        }
        for c in children {
            self.stack.push(PendingCell { box_q: c, clearance_proven, known_base_area });
        }
        Ok(())
    }
}
