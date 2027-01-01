//! Layered walkable span assembly, headroom check, 4-neighbor step/slope connectivity and
//! `min_step_width` / narrow-curb filtering.

use std::collections::BTreeMap;

use efeengine_platform::time::Instant;

pub use crate::bake::ground3d::grid::CARDINAL_DIRS;
use crate::bake::ground3d::grid::{SOLID_RISES, SOLID_RISES_SHIFT, SolidSpan, SparseSpanGrid, surfaces_meet};
use crate::bake::ground3d::memory::check_scratch;
use crate::bake::ground3d::storage::ChunkVec;
use crate::bake::ground3d::types::GroundSettingsQ;
use crate::bake::tiles::{TileCoord, div_floor_i64};
use crate::bake::types::{BakeError, BakeLimits};

/// Opposite index inside [`CARDINAL_DIRS`].
pub const OPPOSITE_DIR: [usize; 4] = [1, 0, 3, 2];

/// No neighbor / sentinel span ID.
pub const NO_SPAN: u32 = u32::MAX;

/// Estimated heap bytes of one entry of a tile map.
const MAP_ENTRY_BYTES: u64 = 48;
/// Tile map entries one release step drops.
const RELEASE_ENTRIES: usize = 64;

/// [`WalkSpan`] without a ceiling. No coordinate reaches this value.
const NO_CEILING: i32 = i32::MAX;

const SLOPED: u8 = 1 << 0;
pub(super) const ALIVE: u8 = 1 << 1;
const OPEN_EDGE: u8 = 1 << 2;
const ENCLOSED: u8 = 1 << 3;
/// Reached by the hollow filter.
pub(super) const VISITED: u8 = 1 << 4;
/// Removed by the radius erosion, applied after every span was checked.
pub(super) const ERODED: u8 = 1 << 5;
/// Removed by `min_step_width`, applied after every span was checked.
const CURB: u8 = 1 << 6;

/// Walkable layered span extracted from a solid column after headroom checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkSpan {
    /// Global cell X coordinate.
    pub cx: i32,
    /// Global cell Z coordinate.
    pub cz: i32,
    /// Logical tile ID (`0` when untiled; dense sorted tile index when tiled).
    pub tile_id: u32,
    /// Solid top surface height in quanta (used for conservative headroom checks).
    pub y_max_q: i32,
    /// Representative walkable surface height at the cell center in quanta.
    pub walk_y_q: i32,
    ceiling_q: i32,
    /// Lowest height of the top surface inside the cell; the surface covers `[surf_min_q, y_max_q]`.
    pub surf_min_q: i32,
    /// Connected walkable neighbor IDs in [`CARDINAL_DIRS`] order (`NO_SPAN` if blocked/disconnected).
    pub neighbors: [u32; 4],
    /// Local X coverage `[top_x0, top_x1]` of the top surface inside the cell (quanta).
    pub top_x0: u16,
    /// End of the local X coverage.
    pub top_x1: u16,
    /// Local Z coverage `[top_z0, top_z1]` of the top surface inside the cell (quanta).
    pub top_z0: u16,
    /// End of the local Z coverage.
    pub top_z1: u16,
    /// Area ID (`0..32`).
    pub area: u8,
    flags: u8,
    /// Bit `dir`: the top surface rises in this direction of [`CARDINAL_DIRS`].
    rises: u8,
    /// Per direction of [`CARDINAL_DIRS`], what the neighbor column holds in the body band: bit
    /// `dir` any solid matter, bit `4 + dir` a wall seen from behind. Only read on sides without a
    /// neighbor, and only filled with the hollow filter on.
    pub(super) border: u8,
}

impl WalkSpan {
    /// True horizontal coverage width along axis `0 = X` or `1 = Z` in quanta.
    #[allow(clippy::cast_lossless)] // `u32::from` is not `const`.
    pub const fn local_width_q(&self, is_z: bool) -> u32 {
        (if is_z { self.top_z1.saturating_sub(self.top_z0) } else { self.top_x1.saturating_sub(self.top_x0) }) as u32
    }

    /// Ceiling bottom height in quanta directly above this span, if there is one.
    pub const fn ceiling_y_q(&self) -> Option<i32> {
        if self.ceiling_q == NO_CEILING { None } else { Some(self.ceiling_q) }
    }

    /// Whether this surface came from a non-horizontal sloped triangle.
    pub const fn sloped(&self) -> bool {
        self.has(SLOPED)
    }

    /// Whether this span remains alive (not filtered as a narrow curb, hollow interior or eroded).
    pub const fn alive(&self) -> bool {
        self.has(ALIVE)
    }

    /// `true` when on some side the top surface ends inside the cell and there is no neighbor, so
    /// the support has a ledge inside this cell. Set after linking.
    pub const fn open_edge(&self) -> bool {
        self.has(OPEN_EDGE)
    }

    /// `true` when a line from this span straight up leaves more closed solids than it enters, so
    /// the span lies inside one.
    pub const fn enclosed(&self) -> bool {
        self.has(ENCLOSED)
    }

    pub(super) const fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    pub(super) const fn set(&mut self, flag: u8, on: bool) {
        if on {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
    }

    /// Take the span out of the walkable set, links included.
    pub(super) const fn remove(&mut self) {
        self.set(ALIVE, false);
        self.neighbors = [NO_SPAN; 4];
    }
}

/// Flat deterministic collection of layered walkable spans with per-column index ranges.
pub struct WalkGrid {
    /// All walkable spans ordered canonically by `(tile_coord, local_z, local_x, height)`.
    pub spans: ChunkVec<WalkSpan>,
    /// Per storage tile, `side * side + 1` start indices into `spans`: local column `i` holds the
    /// spans `starts[i]..starts[i + 1]`.
    pub col_ranges: Vec<Box<[u32]>>,
    /// Map from global `TileCoord` to index inside `col_ranges` (the solid grid's tile order).
    pub tile_lookup: BTreeMap<TileCoord, u32>,
    /// Dense logical tile IDs (`0` when untiled).
    pub dense_tile_ids: BTreeMap<TileCoord, u32>,
    /// Side of a storage tile in cells.
    tile_side: i64,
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
    /// Return the walkable span IDs `(start, count)` of global column `(cx, cz)`.
    pub fn column_range(&self, cx: i64, cz: i64) -> (usize, usize) {
        let s = self.tile_side;
        let (tx, tz) = (div_floor_i64(cx, s), div_floor_i64(cz, s));
        let coord = TileCoord { ty: tz as i32, tx: tx as i32 };
        let Some(starts) = self.tile_lookup.get(&coord).and_then(|&t| self.col_ranges.get(t as usize)) else { return (0, 0) };
        let col = ((cz - tz * s) * s + (cx - tx * s)) as usize;
        let start = starts[col] as usize;
        (start, (starts[col + 1] as usize).saturating_sub(start))
    }

    fn ranges_bytes(&self) -> u64 {
        let side = self.tile_side as u64;
        self.col_ranges.len() as u64 * (side * side + 1) * size_of::<u32>() as u64
            + (self.col_ranges.capacity() * size_of::<Box<[u32]>>()) as u64
    }

    /// Approximate heap memory currently held in bytes.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let maps = (self.tile_lookup.len() + self.dense_tile_ids.len()) as u64 * MAP_ENTRY_BYTES;
        self.spans.memory_bytes() + self.ranges_bytes() + maps
    }

    /// Give back a bounded piece of the spans, ranges and maps. Returns `true` once the grid
    /// holds no memory.
    pub(super) fn release_step(&mut self) -> bool {
        if !self.spans.release_step() {
            return false;
        }
        if self.col_ranges.pop().is_some() {
            return false;
        }
        self.col_ranges = Vec::new();
        for _ in 0..RELEASE_ENTRIES {
            let lookup = self.tile_lookup.pop_first().is_some();
            let dense = self.dense_tile_ids.pop_first().is_some();
            if !lookup && !dense {
                return true;
            }
        }
        false
    }

    /// Find the compatible walkable neighbor of `span_id` in direction `dir`, if any.
    pub(crate) fn find_link_target(&self, span_id: u32, dir: usize, settings: GroundSettingsQ) -> Option<u32> {
        let a = self.spans[span_id as usize];
        let (dx, dz) = CARDINAL_DIRS[dir];
        let nx = i64::from(a.cx) + dx;
        let nz = i64::from(a.cz) + dz;
        let (start, count) = self.column_range(nx, nz);
        if count == 0 {
            return None;
        }
        let max_slope_dy = settings.max_slope_dy_per_cell_q().saturating_add(2);
        let mut best: Option<(i64, u32)> = None;
        for cand_id in start..(start + count) {
            let b = self.spans[cand_id];
            if !b.alive() {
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
    PrepareTiles {
        after: Option<TileCoord>,
    },
    Extract {
        tile_pos: usize,
        col_idx: usize,
    },
    /// Free the solid tiles nothing reads any more, before tile `next_tile` is extracted.
    ReleaseSolid {
        next_tile: usize,
    },
    Connect {
        span_idx: usize,
    },
    FilterCurbs {
        span_idx: usize,
        probe: Option<CurbProbe>,
    },
    DropCurbs {
        span_idx: usize,
    },
    Reconnect {
        span_idx: usize,
    },
    Done,
}

/// Resumable builder creating [`WalkGrid`] with headroom, step/slope and `min_step_width` checks.
///
/// It frees the solid grid tile by tile while it extracts the spans.
pub struct BuildWalkSpansJob {
    settings: GroundSettingsQ,
    limits: BakeLimits,
    /// Held until every span was extracted.
    solid: Option<SparseSpanGrid>,
    grid: Option<WalkGrid>,
    sorted_tiles: Vec<(TileCoord, u32)>,
    /// How many of `sorted_tiles` were released.
    released: usize,
    phase: Phase,
    work_done: u64,
    estimated_total: u64,
}

impl BuildWalkSpansJob {
    /// Prepare walkable span extraction over a completed [`SparseSpanGrid`].
    pub fn new(solid: SparseSpanGrid, settings: GroundSettingsQ, limits: BakeLimits) -> Result<Self, BakeError> {
        let est = (solid.total_columns() as u64).saturating_add(solid.total_spans() as u64 * 3).max(1);
        let grid = WalkGrid {
            spans: ChunkVec::new(),
            col_ranges: Vec::new(),
            tile_lookup: BTreeMap::new(),
            dense_tile_ids: BTreeMap::new(),
            tile_side: solid.storage_tile_cells,
            curbs_removed: 0,
            hollow_removed: 0,
            eroded_removed: 0,
            small_region_removed: 0,
        };
        Ok(Self {
            settings,
            limits,
            solid: Some(solid),
            grid: Some(grid),
            sorted_tiles: Vec::new(),
            released: 0,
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
        let grid = self.grid.as_ref().map_or(0, WalkGrid::memory_bytes_estimate);
        let solid = self.solid.as_ref().map_or(0, SparseSpanGrid::memory_bytes_estimate);
        grid + solid + (self.sorted_tiles.capacity() * size_of::<(TileCoord, u32)>()) as u64
    }

    /// Record the next storage tile in canonical order. `false` after the last one.
    fn prepare_tile(&mut self, after: Option<TileCoord>) -> Result<Option<TileCoord>, BakeError> {
        let solid = self.solid.as_ref().expect("solid grid before extraction");
        let Some((coord, raw_idx)) = solid.next_tile(after) else { return Ok(None) };
        let full = self.sorted_tiles.len() == self.sorted_tiles.capacity();
        let more = if full { self.sorted_tiles.capacity().max(4) } else { 0 };
        let value = self.memory_bytes_estimate() + MAP_ENTRY_BYTES + (more * size_of::<(TileCoord, u32)>()) as u64;
        check_scratch(value, self.limits)?;
        let limit = self.limits.max_scratch_bytes;
        self.sorted_tiles.try_reserve_exact(more).map_err(|_| BakeError::Limit { what: "scratch_bytes", value, limit })?;
        let index = self.sorted_tiles.len() as u32;
        self.grid.as_mut().expect("walk grid present").tile_lookup.insert(coord, index);
        self.sorted_tiles.push((coord, raw_idx));
        Ok(Some(coord))
    }

    /// Allocate the column ranges of the next tile.
    fn add_ranges(&mut self) -> Result<(), BakeError> {
        let wg = self.grid.as_ref().expect("walk grid present");
        let len = (wg.tile_side * wg.tile_side) as usize + 1;
        let more = if wg.col_ranges.len() == wg.col_ranges.capacity() { wg.col_ranges.capacity().max(4) } else { 0 };
        let value = self.memory_bytes_estimate() + (len * size_of::<u32>() + more * size_of::<Box<[u32]>>()) as u64;
        check_scratch(value, self.limits)?;
        let limit = self.limits.max_scratch_bytes;
        let error = |_| BakeError::Limit { what: "scratch_bytes", value, limit };
        let mut starts = Vec::new();
        starts.try_reserve_exact(len).map_err(error)?;
        let wg = self.grid.as_mut().expect("walk grid present");
        starts.resize(len, wg.spans.len() as u32);
        wg.col_ranges.try_reserve_exact(more).map_err(error)?;
        wg.col_ranges.push(starts.into_boxed_slice());
        Ok(())
    }

    /// Extract the walk spans of one column of the tile at `tile_pos`.
    fn extract_column(&mut self, tile_pos: usize, col_idx: usize) -> Result<(), BakeError> {
        let (coord, raw_idx) = self.sorted_tiles[tile_pos];
        let solid = self.solid.as_ref().expect("solid grid during extraction");
        let wg = self.grid.as_mut().expect("walk grid present");
        let other = solid.memory_bytes_estimate() + (self.sorted_tiles.capacity() * size_of::<(TileCoord, u32)>()) as u64;
        let side = wg.tile_side as usize;
        let cx = i64::from(coord.tx) * wg.tile_side + (col_idx % side) as i64;
        let cz = i64::from(coord.ty) * wg.tile_side + (col_idx / side) as i64;
        let tile = solid.tile(raw_idx);

        // Winding of everything above the current solid span.
        let mut above: i32 = tile.column(col_idx).map(|span| i32::from(span.winding)).sum();
        let mut column = tile.column(col_idx).peekable();
        while let Some(s) = column.next() {
            above -= i32::from(s.winding);
            if !s.walkable() {
                continue;
            }
            let next: Option<SolidSpan> = column.peek().map(|&&n| n);
            if let Some(n) = next
                && i64::from(n.y_min_q) - i64::from(s.y_max_q) < self.settings.clearance_q
            {
                continue;
            }
            let tile_id = if self.settings.tile_cells == 0 {
                0
            } else {
                let side = i64::from(self.settings.tile_cells);
                let logical = TileCoord { tx: div_floor_i64(cx, side) as i32, ty: div_floor_i64(cz, side) as i32 };
                let next_id = wg.dense_tile_ids.len() as u32;
                *wg.dense_tile_ids.entry(logical).or_insert(next_id)
            };
            let mut border = 0;
            if self.settings.filter_hollow_islands {
                for dir in 0..4 {
                    let (matter, back_face) = solid.border_matter(cx, cz, s.walk_y_q, dir, self.settings);
                    border |= u8::from(matter) << dir | u8::from(back_face) << (4 + dir);
                }
            }
            let mut flags = ALIVE;
            if s.sloped() {
                flags |= SLOPED;
            }
            if above > 0 {
                flags |= ENCLOSED;
            }
            let span = WalkSpan {
                cx: cx as i32,
                cz: cz as i32,
                tile_id,
                y_max_q: s.y_max_q,
                walk_y_q: s.walk_y_q,
                ceiling_q: next.map_or(NO_CEILING, |n| n.y_min_q),
                surf_min_q: s.surf_min_q,
                neighbors: [NO_SPAN; 4],
                top_x0: s.top_x0,
                top_x1: s.top_x1,
                top_z0: s.top_z0,
                top_z1: s.top_z1,
                area: s.area,
                flags,
                rises: (s.flags & SOLID_RISES) >> SOLID_RISES_SHIFT,
                border,
            };
            let bytes = other + wg.memory_bytes_estimate();
            wg.spans.push(span, bytes, self.limits)?;
        }

        let len = wg.spans.len();
        let max = self.limits.max_cells.saturating_mul(usize::from(self.settings.max_spans_per_column).min(64));
        if len > max {
            return Err(BakeError::Limit { what: "walk_spans", value: len as u64, limit: max as u64 });
        }
        let end = u32::try_from(len).map_err(|_| BakeError::Limit { what: "walk_spans", value: len as u64, limit: u64::from(u32::MAX) })?;
        wg.col_ranges[tile_pos][col_idx + 1] = end;
        check_scratch(other + wg.memory_bytes_estimate(), self.limits)
    }

    /// Release a piece of the next solid tile whose neighbors were all extracted. `false` when no
    /// such tile is left before tile `next_tile` is extracted.
    fn release_solid(&mut self, next_tile: usize) -> bool {
        let Some(&(coord, raw_idx)) = self.sorted_tiles.get(self.released) else { return false };
        if next_tile < self.sorted_tiles.len() {
            // Tiles are visited by `(tz, tx)`: the last neighbor of `coord` is the one a row below.
            let last = self.sorted_tiles[next_tile - 1].0;
            if coord > (TileCoord { ty: last.ty - 1, tx: last.tx }) {
                return false;
            }
        }
        if self.solid.as_mut().expect("solid grid during extraction").release_tile(raw_idx) {
            self.released += 1;
        }
        true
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
                    let Some(coord) = self.prepare_tile(after)? else {
                        self.phase = Phase::Extract { tile_pos: 0, col_idx: 0 };
                        continue;
                    };
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::PrepareTiles { after: Some(coord) };
                }
                Phase::Extract { tile_pos, col_idx } => {
                    if tile_pos >= self.sorted_tiles.len() {
                        self.solid = None;
                        self.phase = Phase::Connect { span_idx: 0 };
                        continue;
                    }
                    let side = self.grid.as_ref().expect("walk grid present").tile_side as usize;
                    if col_idx >= side * side {
                        self.phase = Phase::ReleaseSolid { next_tile: tile_pos + 1 };
                        continue;
                    }
                    if col_idx == 0 && self.grid.as_ref().is_some_and(|wg| wg.col_ranges.len() == tile_pos) {
                        self.add_ranges()?;
                    }
                    self.extract_column(tile_pos, col_idx)?;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::Extract { tile_pos, col_idx: col_idx + 1 };
                }
                Phase::ReleaseSolid { next_tile } => {
                    if !self.release_solid(next_tile) {
                        self.phase = Phase::Extract { tile_pos: next_tile, col_idx: 0 };
                        continue;
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::ReleaseSolid { next_tile };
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
                    let open = has_open_edge(wg.spans[span_idx], self.settings.cell_size_q as u32);
                    wg.spans[span_idx].set(OPEN_EDGE, open);
                    span_idx += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::Connect { span_idx };
                }
                Phase::FilterCurbs { mut span_idx, mut probe } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if span_idx >= wg.spans.len() {
                        self.phase = Phase::DropCurbs { span_idx: 0 };
                        continue;
                    }
                    let span = wg.spans[span_idx];
                    if !span.alive() || span.sloped() {
                        span_idx += 1;
                    } else {
                        let scan = probe.get_or_insert_with(|| CurbProbe::new(span_idx as u32, span));
                        if let Some(drop_span) = scan.step(wg, span_idx as u32, self.settings) {
                            wg.spans[span_idx].set(CURB, drop_span);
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
                    if wg.spans[span_idx].has(CURB) {
                        wg.spans[span_idx].remove();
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
                    if wg.spans[span_idx].alive() {
                        for dir in 0..4 {
                            let nb = wg.spans[span_idx].neighbors[dir];
                            if nb != NO_SPAN && !wg.spans[nb as usize].alive() {
                                wg.spans[span_idx].neighbors[dir] = NO_SPAN;
                            }
                        }
                        let open = has_open_edge(wg.spans[span_idx], self.settings.cell_size_q as u32);
                        wg.spans[span_idx].set(OPEN_EDGE, open);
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
    // A crack up to one radius wide is walked over: the round end of the capsule sinks in by at most
    // 0.14 radius. A wider one is a gap, at equal heights and next to a step.
    if edge_gap(a, dir, side) + edge_gap(b, OPPOSITE_DIR[dir], side) > settings.radius_q {
        return false;
    }

    // Shared vertical clearance over the step riser must fit agent height + 2 * skin.
    let top_floor = i64::from(a.y_max_q.max(b.y_max_q));
    if let Some(ca) = a.ceiling_y_q()
        && i64::from(ca) - top_floor < settings.clearance_q
    {
        return false;
    }
    if let Some(cb) = b.ceiling_y_q()
        && i64::from(cb) - top_floor < settings.clearance_q
    {
        return false;
    }

    if dy <= settings.climb_q {
        return true;
    }
    // Allow continuous walkable slopes even at coarse cell sizes where `cs * tan(slope) > max_step`.
    // A continuous surface has the same heights on the common edge of the two cells.
    touches_cell_edge(a, dir, side)
        && touches_cell_edge(b, OPPOSITE_DIR[dir], side)
        && surfaces_meet(a.surf_min_q, a.y_max_q, b.surf_min_q, b.y_max_q)
        && slope_explains_rise(a, b, dir, max_slope_dy)
}

/// Whether a slope of one of the two surfaces leads up from the lower span to the higher one, by no
/// more than the steepest slope does over a cell. If not, a step can hide in the height ranges. The middle of the range is compared: the height at the cell
/// centre is less exact where several triangles share the cell.
fn slope_explains_rise(a: WalkSpan, b: WalkSpan, dir: usize, max_slope_dy: i64) -> bool {
    /// Twice the two quanta that rounding can add.
    const ROUNDING: i64 = 4;
    let doubled_middle = |s: WalkSpan| i64::from(s.surf_min_q) + i64::from(s.y_max_q);
    let rise = doubled_middle(b) - doubled_middle(a);
    let up = if rise > 0 { dir } else { OPPOSITE_DIR[dir] };
    rise.abs() <= ROUNDING || (rise.abs() <= 2 * max_slope_dy && (a.rises | b.rises) & (1 << up) != 0)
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

/// Distance from the top surface to the cell edge on side `dir`.
fn edge_gap(span: WalkSpan, dir: usize, side: u32) -> i64 {
    let side = i64::from(side);
    match dir {
        0 => i64::from(span.top_x0),
        1 => side - i64::from(span.top_x1),
        2 => i64::from(span.top_z0),
        _ => side - i64::from(span.top_z1),
    }
}

pub(super) fn touches_cell_edge(span: WalkSpan, dir: usize, side: u32) -> bool {
    edge_gap(span, dir, side) == 0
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size() {
        assert!(size_of::<WalkSpan>() <= 56, "{}", size_of::<WalkSpan>());
    }
}
