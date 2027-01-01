//! Layered walkable span assembly, headroom check, 4-neighbor step/slope connectivity and
//! `min_step_width` / narrow-curb filtering.

use std::collections::BTreeMap;

use efeengine_platform::time::Instant;

use crate::bake::ground3d::grid::{SolidSpan, SparseSpanGrid, surfaces_meet};
use crate::bake::ground3d::memory::{check_scratch, reserve_growth};
use crate::bake::ground3d::types::GroundSettingsQ;
use crate::bake::tiles::{TileCoord, div_floor_i64};
use crate::bake::types::{BakeError, BakeLimits};

/// Cardinal horizontal step directions: `-X`, `+X`, `-Z`, `+Z`.
pub const CARDINAL_DIRS: [(i64, i64); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

/// Opposite index inside [`CARDINAL_DIRS`].
pub const OPPOSITE_DIR: [usize; 4] = [1, 0, 3, 2];

/// No neighbor / sentinel span ID.
pub const NO_SPAN: u32 = u32::MAX;

/// Walkable layered span extracted from a solid column after headroom checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkSpan {
    /// Global cell X coordinate.
    pub cx: i64,
    /// Global cell Z coordinate.
    pub cz: i64,
    /// Logical tile ID (`0` when untiled; dense sorted tile index when tiled).
    pub tile_id: u32,
    /// Solid top surface height in quanta (used for conservative headroom checks).
    pub y_max_q: i32,
    /// Representative walkable surface height at the cell center in quanta.
    pub walk_y_q: i32,
    /// Optional ceiling bottom height in quanta directly above this span.
    pub ceiling_y_q: Option<i32>,
    /// Lowest height of the top surface inside the cell; the surface covers `[surf_min_q, y_max_q]`.
    pub surf_min_q: i32,
    /// `true` when a line from this span straight up leaves more closed solids than it enters, so
    /// the span lies inside one.
    pub enclosed: bool,
    /// Area ID (`0..32`).
    pub area: u8,
    /// Whether this surface came from a non-horizontal sloped triangle.
    pub sloped: bool,
    /// Local X coverage `[top_x0, top_x1]` of the top surface inside the cell (quanta).
    pub top_x0: u32,
    pub top_x1: u32,
    /// Local Z coverage `[top_z0, top_z1]` of the top surface inside the cell (quanta).
    pub top_z0: u32,
    pub top_z1: u32,
    /// Index in `solid_spans` of the cell for fast vertical inspection.
    pub solid_idx: u16,
    /// Connected walkable neighbor IDs in [`CARDINAL_DIRS`] order (`NO_SPAN` if blocked/disconnected).
    pub neighbors: [u32; 4],
    /// `true` when on some side the top surface ends inside the cell and there is no neighbor, so
    /// the support has a ledge inside this cell. Set after linking.
    pub open_edge: bool,
    /// Whether this span remains alive (not filtered as a narrow curb, hollow interior or eroded).
    pub alive: bool,
}

impl WalkSpan {
    /// True horizontal coverage width along axis `0 = X` or `1 = Z` in quanta.
    pub const fn local_width_q(&self, is_z: bool) -> u32 {
        if is_z { self.top_z1.saturating_sub(self.top_z0) } else { self.top_x1.saturating_sub(self.top_x0) }
    }
}

/// Flat deterministic collection of layered walkable spans with per-column index ranges.
pub struct WalkGrid {
    /// Original solid column grid (retained for wall-normal and headroom lookups).
    pub solid: SparseSpanGrid,
    /// All walkable spans ordered canonically by `(tile_coord, local_z, local_x, solid_idx)`.
    pub spans: Vec<WalkSpan>,
    /// For each allocated tile, row-major `(start_idx, count)` into `spans` per local column.
    pub col_ranges: Vec<Box<[(u32, u16)]>>,
    /// Map from global `TileCoord` to index inside `col_ranges` (same order as `solid.sorted_tiles()`).
    pub tile_lookup: BTreeMap<TileCoord, u32>,
    /// Dense logical tile IDs (`0` when untiled).
    pub dense_tile_ids: BTreeMap<TileCoord, u32>,
    /// Number of narrow-curb spans removed by `min_step_width`.
    pub curbs_removed: u64,
    /// Number of hollow-solid interior spans removed.
    pub hollow_removed: u64,
    /// Number of spans removed by radius erosion.
    pub eroded_removed: u64,
    /// Number of spans removed by `min_region_cells`.
    pub small_region_removed: u64,
}

impl WalkGrid {
    /// Return the slice of walkable span IDs `(start, count)` in global column `(cx, cz)`.
    pub fn column_range(&self, cx: i64, cz: i64) -> (usize, usize) {
        let (coord, lx, lz) = self.solid.cell_to_tile_local(cx, cz);
        let Some(&t_idx) = self.tile_lookup.get(&coord) else { return (0, 0) };
        let side = self.solid.storage_tile_cells as usize;
        let (start, count) = self.col_ranges[t_idx as usize][lz * side + lx];
        (start as usize, usize::from(count))
    }

    /// Borrow solid spans at global column `(cx, cz)`.
    pub fn solid_column(&self, cx: i64, cz: i64) -> &[SolidSpan] {
        self.solid.column(cx, cz)
    }

    /// Approximate heap memory currently held in bytes.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let spans_b = (self.spans.capacity() as u64).saturating_mul(std::mem::size_of::<WalkSpan>() as u64);
        let side = self.solid.storage_tile_cells as u64;
        let ranges_b = self.col_ranges.len() as u64 * (side * side * std::mem::size_of::<(u32, u16)>() as u64 + 128);
        self.solid.memory_bytes_estimate().saturating_add(spans_b).saturating_add(ranges_b)
    }

    /// Find the compatible walkable neighbor of `span_id` in direction `dir`, if any.
    pub(crate) fn find_link_target(&self, span_id: u32, dir: usize, settings: GroundSettingsQ) -> Option<u32> {
        let a = self.spans[span_id as usize];
        let (dx, dz) = CARDINAL_DIRS[dir];
        let nx = a.cx + dx;
        let nz = a.cz + dz;
        let (start, count) = self.column_range(nx, nz);
        if count == 0 {
            return None;
        }
        let max_slope_dy = settings.max_slope_dy_per_cell_q().saturating_add(2);
        let mut best: Option<(i64, u32)> = None;
        for cand_id in start..(start + count) {
            let b = self.spans[cand_id];
            if !b.alive {
                continue;
            }
            if !can_step_between(a, b, dir, settings, max_slope_dy) {
                continue;
            }
            let dy = (i64::from(b.walk_y_q) - i64::from(a.walk_y_q)).abs();
            if best.is_none_or(|(bdy, bid)| dy < bdy || (dy == bdy && (cand_id as u32) < bid)) {
                best = Some((dy, cand_id as u32));
            }
        }
        best.map(|(_, id)| id)
    }
}

enum Phase {
    PrepareTiles { after: Option<TileCoord> },
    Extract { tile_pos: usize, col_idx: usize },
    Connect { span_idx: usize },
    FilterCurbs { span_idx: usize, probe: Option<CurbProbe> },
    DropCurbs { span_idx: usize },
    Reconnect { span_idx: usize },
    Done,
}

/// Resumable builder creating [`WalkGrid`] with headroom, step/slope and `min_step_width` checks.
pub struct BuildWalkSpansJob {
    settings: GroundSettingsQ,
    limits: BakeLimits,
    grid: Option<WalkGrid>,
    sorted_tiles: Vec<(TileCoord, u32)>,
    drop_flags: Vec<bool>,
    phase: Phase,
    work_done: u64,
    estimated_total: u64,
}

impl BuildWalkSpansJob {
    /// Prepare walkable span extraction over a completed [`SparseSpanGrid`].
    pub fn new(solid: SparseSpanGrid, settings: GroundSettingsQ, limits: BakeLimits) -> Result<Self, BakeError> {
        let est = (solid.total_columns() as u64).saturating_add(solid.total_spans() as u64 * 3).max(1);
        Ok(Self {
            settings,
            limits,
            grid: Some(WalkGrid {
                solid,
                spans: Vec::new(),
                col_ranges: Vec::new(),
                tile_lookup: BTreeMap::new(),
                dense_tile_ids: BTreeMap::new(),
                curbs_removed: 0,
                hollow_removed: 0,
                eroded_removed: 0,
                small_region_removed: 0,
            }),
            sorted_tiles: Vec::new(),
            drop_flags: Vec::new(),
            phase: Phase::PrepareTiles { after: None },
            work_done: 0,
            estimated_total: est,
        })
    }

    /// Atomic work units completed so far.
    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    /// Estimated total atomic work units.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate scratch bytes currently held.
    pub fn memory_bytes_estimate(&self) -> u64 {
        self.grid.as_ref().map_or(0, WalkGrid::memory_bytes_estimate).saturating_add(self.drop_flags.capacity() as u64)
    }

    /// Execute up to `max_work` units. Returns `Ok(true)` once done.
    pub fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<bool, BakeError> {
        let mut remaining = max_work;
        while remaining > 0 {
            if let Some(dl) = deadline
                && remaining < max_work
                && Instant::now() >= dl
            {
                break;
            }
            let current = std::mem::replace(&mut self.phase, Phase::Done);
            match current {
                Phase::PrepareTiles { after } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    let Some((coord, raw_idx)) = wg.solid.next_tile(after) else {
                        self.phase = Phase::Extract { tile_pos: 0, col_idx: 0 };
                        continue;
                    };
                    let side = wg.solid.storage_tile_cells as usize;
                    let cells = side * side;
                    let value = wg.memory_bytes_estimate() + (cells * std::mem::size_of::<(u32, u16)>()) as u64 + 128;
                    let limit = self.limits.max_scratch_bytes;
                    check_scratch(value, self.limits)?;
                    let mut ranges = Vec::new();
                    ranges.try_reserve_exact(cells).map_err(|_| BakeError::Limit { what: "scratch_bytes", value, limit })?;
                    ranges.resize(cells, (0, 0));
                    let index = self.sorted_tiles.len() as u32;
                    wg.tile_lookup.insert(coord, index);
                    wg.col_ranges.push(ranges.into_boxed_slice());
                    self.sorted_tiles.push((coord, raw_idx));
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::PrepareTiles { after: Some(coord) };
                }
                Phase::Extract { mut tile_pos, mut col_idx } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if tile_pos >= self.sorted_tiles.len() {
                        if self.settings.min_step_width_q > 0 {
                            let bytes = wg.memory_bytes_estimate();
                            reserve_growth(&mut self.drop_flags, wg.spans.len(), bytes, self.limits)?;
                        }
                        self.phase = Phase::Connect { span_idx: 0 };
                        continue;
                    }
                    let (coord, raw_idx) = self.sorted_tiles[tile_pos];
                    let side = wg.solid.storage_tile_cells as usize;
                    let total_cols = side * side;
                    if col_idx >= total_cols {
                        tile_pos += 1;
                        col_idx = 0;
                        self.phase = Phase::Extract { tile_pos, col_idx };
                        continue;
                    }
                    let lx = col_idx % side;
                    let lz = col_idx / side;
                    let cx = i64::from(coord.tx) * wg.solid.storage_tile_cells + lx as i64;
                    let cz = i64::from(coord.ty) * wg.solid.storage_tile_cells + lz as i64;
                    let count = wg.solid.tile(raw_idx).columns[col_idx].iter().filter(|span| span.walkable).count();
                    let bytes = wg.memory_bytes_estimate();
                    reserve_growth(&mut wg.spans, count, bytes, self.limits)?;
                    let col = &wg.solid.tile(raw_idx).columns[col_idx];
                    // Winding of everything above the current solid span.
                    let mut above: i32 = col.iter().map(|span| i32::from(span.winding)).sum();
                    let start = wg.spans.len();
                    let mut count = 0u16;
                    for (si, s) in col.iter().enumerate() {
                        above -= i32::from(s.winding);
                        if !s.walkable {
                            continue;
                        }
                        let next = col.get(si + 1);
                        if let Some(n) = next {
                            let headroom = i64::from(n.y_min_q) - i64::from(s.y_max_q);
                            if headroom < self.settings.clearance_q {
                                continue;
                            }
                        }
                        let tile_id = if self.settings.tile_cells == 0 {
                            0
                        } else {
                            let side = i64::from(self.settings.tile_cells);
                            let logical = TileCoord { tx: div_floor_i64(cx, side) as i32, ty: div_floor_i64(cz, side) as i32 };
                            let next_id = wg.dense_tile_ids.len() as u32;
                            *wg.dense_tile_ids.entry(logical).or_insert(next_id)
                        };
                        wg.spans.push(WalkSpan {
                            cx,
                            cz,
                            tile_id,
                            y_max_q: s.y_max_q,
                            walk_y_q: s.walk_y_q,
                            ceiling_y_q: next.map(|n| n.y_min_q),
                            surf_min_q: s.surf_min_q,
                            enclosed: above > 0,
                            area: s.area,
                            sloped: s.sloped,
                            top_x0: s.top_x0,
                            top_x1: s.top_x1,
                            top_z0: s.top_z0,
                            top_z1: s.top_z1,
                            solid_idx: si as u16,
                            neighbors: [NO_SPAN; 4],
                            open_edge: false,
                            alive: true,
                        });
                        count = count.saturating_add(1);
                    }
                    if count > 0 {
                        let start_u32 = u32::try_from(start).map_err(|_| BakeError::Limit {
                            what: "walk_spans",
                            value: start as u64,
                            limit: u64::from(u32::MAX),
                        })?;
                        wg.col_ranges[tile_pos][col_idx] = (start_u32, count);
                    }
                    if wg.spans.len() > self.limits.max_cells.saturating_mul(usize::from(self.settings.max_spans_per_column).min(64)) {
                        return Err(BakeError::Limit {
                            what: "walk_spans",
                            value: wg.spans.len() as u64,
                            limit: self.limits.max_cells.saturating_mul(usize::from(self.settings.max_spans_per_column).min(64)) as u64,
                        });
                    }
                    let mem = wg.memory_bytes_estimate();
                    if mem > self.limits.max_scratch_bytes {
                        return Err(BakeError::Limit { what: "scratch_bytes", value: mem, limit: self.limits.max_scratch_bytes });
                    }
                    col_idx += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::Extract { tile_pos, col_idx };
                }
                Phase::Connect { mut span_idx } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if span_idx >= wg.spans.len() {
                        if self.settings.min_step_width_q > 0 {
                            self.phase = Phase::FilterCurbs { span_idx: 0, probe: None };
                        } else {
                            self.phase = Phase::Done;
                            return Ok(true);
                        }
                        continue;
                    }
                    // Symmetric mutual links: accept `a -> b` only when `b` also accepts `a`.
                    let mut links = [NO_SPAN; 4];
                    for dir in 0..4 {
                        if let Some(target) = wg.find_link_target(span_idx as u32, dir, self.settings)
                            && wg.find_link_target(target, OPPOSITE_DIR[dir], self.settings) == Some(span_idx as u32)
                        {
                            links[dir] = target;
                        }
                    }
                    wg.spans[span_idx].neighbors = links;
                    wg.spans[span_idx].open_edge = has_open_edge(wg.spans[span_idx], self.settings.cell_size_q as u32);
                    span_idx += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::Connect { span_idx };
                }
                Phase::FilterCurbs { mut span_idx, mut probe } => {
                    let wg = self.grid.as_ref().expect("walk grid present");
                    if span_idx >= wg.spans.len() {
                        self.phase = Phase::DropCurbs { span_idx: 0 };
                        continue;
                    }
                    let span = wg.spans[span_idx];
                    if !span.alive || span.sloped {
                        self.drop_flags.push(false);
                        span_idx += 1;
                    } else {
                        let scan = probe.get_or_insert_with(|| CurbProbe::new(span_idx as u32, span));
                        if let Some(drop_span) = scan.step(wg, span_idx as u32, self.settings) {
                            self.drop_flags.push(drop_span);
                            span_idx += 1;
                            probe = None;
                        }
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::FilterCurbs { span_idx, probe };
                }
                Phase::DropCurbs { mut span_idx } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if span_idx >= wg.spans.len() {
                        if wg.curbs_removed > 0 {
                            self.phase = Phase::Reconnect { span_idx: 0 };
                        } else {
                            self.phase = Phase::Done;
                            return Ok(true);
                        }
                        continue;
                    }
                    if self.drop_flags[span_idx] {
                        wg.spans[span_idx].alive = false;
                        wg.spans[span_idx].neighbors = [NO_SPAN; 4];
                        wg.curbs_removed += 1;
                    }
                    span_idx += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::DropCurbs { span_idx };
                }
                Phase::Reconnect { mut span_idx } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if span_idx >= wg.spans.len() {
                        self.phase = Phase::Done;
                        return Ok(true);
                    }
                    if wg.spans[span_idx].alive {
                        for dir in 0..4 {
                            let nb = wg.spans[span_idx].neighbors[dir];
                            if nb != NO_SPAN && !wg.spans[nb as usize].alive {
                                wg.spans[span_idx].neighbors[dir] = NO_SPAN;
                            }
                        }
                        wg.spans[span_idx].open_edge = has_open_edge(wg.spans[span_idx], self.settings.cell_size_q as u32);
                    }
                    span_idx += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::Reconnect { span_idx };
                }
                Phase::Done => return Ok(true),
            }
        }
        Ok(false)
    }

    /// Consume the finished builder into a [`WalkGrid`].
    pub fn finish(mut self) -> WalkGrid {
        self.grid.take().expect("walk grid finished")
    }
}

fn can_step_between(a: WalkSpan, b: WalkSpan, dir: usize, settings: GroundSettingsQ, max_slope_dy: i64) -> bool {
    let ay = i64::from(a.walk_y_q);
    let by = i64::from(b.walk_y_q);
    let dy = (by - ay).abs();
    let side = settings.cell_size_q as u32;
    let (a_lo, a_hi, b_lo, b_hi) =
        if dir < 2 { (a.top_z0, a.top_z1, b.top_z0, b.top_z1) } else { (a.top_x0, a.top_x1, b.top_x0, b.top_x1) };
    if a_lo.max(b_lo) >= a_hi.min(b_hi) {
        return false;
    }
    if dy == 0 && (!touches_cell_edge(a, dir, side) || !touches_cell_edge(b, OPPOSITE_DIR[dir], side)) {
        return false;
    }

    // Shared vertical clearance over the step riser must fit agent height + skin.
    let top_floor = i64::from(a.y_max_q.max(b.y_max_q));
    if let Some(ca) = a.ceiling_y_q
        && i64::from(ca) - top_floor < settings.clearance_q
    {
        return false;
    }
    if let Some(cb) = b.ceiling_y_q
        && i64::from(cb) - top_floor < settings.clearance_q
    {
        return false;
    }

    if dy <= settings.climb_q {
        return true;
    }
    // Allow continuous walkable slopes even at coarse cell sizes where `cs * tan(slope) > max_step`.
    // A continuous surface has the same heights on the common edge of the two cells.
    a.sloped
        && b.sloped
        && dy <= max_slope_dy
        && touches_cell_edge(a, dir, side)
        && touches_cell_edge(b, OPPOSITE_DIR[dir], side)
        && surfaces_meet(a.surf_min_q, a.y_max_q, b.surf_min_q, b.y_max_q)
}

/// Whether two linked spans may share a corner height: their surfaces meet, or their heights differ
/// by at most half of the allowed detail error. Across a stair riser they do not.
pub(super) fn smooth(a: &WalkSpan, b: &WalkSpan, detail_max_error_q: i32) -> bool {
    surfaces_meet(a.surf_min_q, a.y_max_q, b.surf_min_q, b.y_max_q)
        || (i64::from(a.walk_y_q) - i64::from(b.walk_y_q)).abs() <= i64::from(detail_max_error_q) / 2
}

/// [`WalkSpan::open_edge`] of a linked span.
fn has_open_edge(span: WalkSpan, side: u32) -> bool {
    (0..4).any(|dir| span.neighbors[dir] == NO_SPAN && !touches_cell_edge(span, dir, side))
}

pub(super) fn touches_cell_edge(span: WalkSpan, dir: usize, side: u32) -> bool {
    match dir {
        0 => span.top_x0 == 0,
        1 => span.top_x1 == side,
        2 => span.top_z0 == 0,
        _ => span.top_z1 == side,
    }
}

/// Walk one tread neighbor per unit to determine whether a lower approach has enough landing depth.
struct CurbProbe {
    axis: usize,
    positive: bool,
    lower: bool,
    cursor: u32,
    width: i64,
}

impl CurbProbe {
    fn new(seed: u32, span: WalkSpan) -> Self {
        Self { axis: 0, positive: false, lower: false, cursor: seed, width: i64::from(span.local_width_q(false)) }
    }

    fn step(&mut self, grid: &WalkGrid, seed: u32, settings: GroundSettingsQ) -> Option<bool> {
        let origin = grid.spans[seed as usize];
        let dir = 2 * self.axis + usize::from(self.positive);
        let neighbor = grid.spans[self.cursor as usize].neighbors[dir];
        if self.width < settings.min_step_width_q && neighbor != NO_SPAN {
            let span = grid.spans[neighbor as usize];
            let rise = i64::from(span.walk_y_q) - i64::from(origin.walk_y_q);
            let tolerance = i64::from(settings.cell_height_q);
            if rise.abs() <= tolerance {
                self.width += i64::from(span.local_width_q(self.axis == 1));
                self.cursor = neighbor;
                if self.width < settings.min_step_width_q {
                    return None;
                }
            } else if rise < -tolerance {
                self.lower = true;
            }
        }
        if self.width < settings.min_step_width_q && !self.positive {
            self.positive = true;
            self.cursor = seed;
            return None;
        }
        if self.lower && self.width < settings.min_step_width_q {
            return Some(true);
        }
        if self.axis == 1 {
            return Some(false);
        }
        self.axis = 1;
        self.positive = false;
        self.lower = false;
        self.cursor = seed;
        self.width = i64::from(origin.local_width_q(true));
        None
    }
}
