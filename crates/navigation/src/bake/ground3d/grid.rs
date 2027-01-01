//! Sparse global column grid storing sorted non-overlapping solid vertical spans.
//!
//! Uses mathematical floor division on global integer cell coordinates so tiled and untiled runs
//! share exact voxel columns with zero border duplication or mismatch.

use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Unbounded};

use crate::bake::ground3d::types::DEFAULT_GROUND_MAX_SPANS_PER_COLUMN;
use crate::bake::tiles::{TileCoord, div_floor_i64};
use crate::bake::types::{BakeError, BakeLimits};

/// Wall normal direction mask bit: `+X` outward normal.
pub const WALL_POS_X: u8 = 1 << 0;
/// Wall normal direction mask bit: `-X` outward normal.
pub const WALL_NEG_X: u8 = 1 << 1;
/// Wall normal direction mask bit: `+Z` outward normal.
pub const WALL_POS_Z: u8 = 1 << 2;
/// Wall normal direction mask bit: `-Z` outward normal.
pub const WALL_NEG_Z: u8 = 1 << 3;
/// Wall normal direction mask bit: two-sided or ambiguous normal (prevents hollow-box removal).
pub const WALL_AMBIGUOUS: u8 = 1 << 4;

/// A merged solid vertical interval inside a single `(cx, cz)` voxel column.
///
/// Heights are stored directly in integer quanta (`i32`) so tall multi-storey worlds never suffer
/// from `u16` height truncation or overflow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SolidSpan {
    /// Bottom solid height in quanta.
    pub y_min_q: i32,
    /// Top solid height in quanta (`>= y_min_q`; equal for zero-thickness slabs).
    pub y_max_q: i32,
    /// Representative walkable surface height at the cell center (in quanta, within `[y_min_q, y_max_q]`).
    pub walk_y_q: i32,
    /// Navigation area ID (`0..32`) for walkable top surfaces.
    pub area: u8,
    /// Whether the top surface passes role and slope walkability checks.
    pub walkable: bool,
    /// Whether the top surface came from a non-horizontal sloped triangle (`|ny| < |n|`).
    pub sloped: bool,
    /// Lowest height of the walkable top surface inside the cell; the surface covers
    /// `[surf_min_q, y_max_q]`.
    pub surf_min_q: i32,
    /// Sum over the source faces of this interval that cover the cell centre: `+1` for a face that
    /// points up, `-1` for one that points down (two-sided and vertical faces count `0`).
    pub winding: i16,
    /// Bitmask of horizontal outward wall directions contributed by steep faces in this interval.
    pub wall_mask: u8,
    /// Minimum local X offset (in quanta, `0..=cell_size_q`) covered by the walkable top surface.
    pub top_x0: u32,
    /// Maximum local X offset (in quanta, `0..=cell_size_q`) covered by the walkable top surface.
    pub top_x1: u32,
    /// Minimum local Z offset (in quanta, `0..=cell_size_q`) covered by the walkable top surface.
    pub top_z0: u32,
    /// Maximum local Z offset (in quanta, `0..=cell_size_q`) covered by the walkable top surface.
    pub top_z1: u32,
    /// Canonical sort tie-breaker for coplanar top surfaces.
    pub top_source_id: u64,
}

impl SolidSpan {
    /// Merge `other` into `self` when their vertical intervals overlap or touch (`<= 1` quantum).
    pub fn merge_with(&mut self, other: Self) {
        // Two walkable surfaces that meet are one surface: its height range and its horizontal
        // coverage are the union.
        let joined = self.walkable && other.walkable && surfaces_meet(self.surf_min_q, self.y_max_q, other.surf_min_q, other.y_max_q);
        // The other side's top wins: it is higher, or it is the only walkable one at this height.
        let take_top = other.y_max_q > self.y_max_q || (other.y_max_q == self.y_max_q && other.walkable && !self.walkable);

        self.y_min_q = self.y_min_q.min(other.y_min_q);
        self.winding = self.winding.saturating_add(other.winding);
        self.wall_mask |= other.wall_mask;

        if joined {
            self.surf_min_q = self.surf_min_q.min(other.surf_min_q);
            self.top_x0 = self.top_x0.min(other.top_x0);
            self.top_x1 = self.top_x1.max(other.top_x1);
            self.top_z0 = self.top_z0.min(other.top_z0);
            self.top_z1 = self.top_z1.max(other.top_z1);
            self.sloped |= other.sloped;
            if take_top {
                self.y_max_q = other.y_max_q;
                self.walk_y_q = other.walk_y_q;
                self.area = other.area;
                self.top_source_id = other.top_source_id;
            } else if other.y_max_q == self.y_max_q {
                self.walk_y_q = self.walk_y_q.max(other.walk_y_q);
                if (other.area, other.top_source_id) < (self.area, self.top_source_id) {
                    self.area = other.area;
                    self.top_source_id = other.top_source_id;
                }
            }
        } else if take_top {
            self.y_max_q = other.y_max_q;
            self.walk_y_q = other.walk_y_q;
            self.surf_min_q = other.surf_min_q;
            self.area = other.area;
            self.walkable = other.walkable;
            self.sloped = other.sloped;
            self.top_x0 = other.top_x0;
            self.top_x1 = other.top_x1;
            self.top_z0 = other.top_z0;
            self.top_z1 = other.top_z1;
            self.top_source_id = other.top_source_id;
        }
    }
}

/// Whether two height ranges overlap or are at most one quantum apart.
pub(super) fn surfaces_meet(a_lo: i32, a_hi: i32, b_lo: i32, b_hi: i32) -> bool {
    i64::from(a_lo.max(b_lo)) <= i64::from(a_hi.min(b_hi)) + 1
}

/// Fixed-size block of columns belonging to one global tile coordinate.
pub struct TileColumns {
    /// Global tile coordinate `(tz, tx)` (ordered canonically).
    pub coord: TileCoord,
    /// Side length of this tile in columns (`tile_cells`).
    pub side: u32,
    /// Row-major `side * side` list of sorted non-overlapping solid span vectors.
    pub columns: Box<[Vec<SolidSpan>]>,
}

impl TileColumns {
    fn new(coord: TileCoord, side: u32) -> Result<Self, BakeError> {
        let len = (side as usize).checked_mul(side as usize).ok_or(BakeError::Limit {
            what: "tile_columns",
            value: u64::MAX,
            limit: u64::MAX,
        })?;
        let mut columns = Vec::new();
        columns.try_reserve_exact(len).map_err(|_| BakeError::Limit {
            what: "scratch_bytes",
            value: (len as u64).saturating_mul(std::mem::size_of::<Vec<SolidSpan>>() as u64),
            limit: u64::MAX,
        })?;
        columns.resize_with(len, Vec::new);
        Ok(Self { coord, side, columns: columns.into_boxed_slice() })
    }
}

/// Deterministic sparse tile-backed column grid supporting negative and wide coordinates.
pub struct SparseSpanGrid {
    /// Storage bucket side in cells, capped at 64 independently of the logical tile size.
    pub storage_tile_cells: i64,
    /// `true` when explicit tiling is enabled (`settings.tile_cells > 0`).
    pub tiled: bool,
    max_spans_per_column: usize,
    limits: BakeLimits,
    index: BTreeMap<TileCoord, u32>,
    tiles: Vec<TileColumns>,
    total_columns: usize,
    total_spans: usize,
    span_capacity: usize,
    last_tile: Option<(TileCoord, u32)>,
}

impl SparseSpanGrid {
    /// Create an empty sparse span grid enforcing `limits` and `max_spans_per_column`.
    pub fn new(tile_cells: u16, max_spans_per_column: u16, limits: BakeLimits) -> Self {
        let tiled = tile_cells > 0;
        let storage_tile_cells = if tiled { i64::from(tile_cells.min(64)) } else { 64 };
        Self {
            storage_tile_cells,
            tiled,
            max_spans_per_column: usize::from(max_spans_per_column.clamp(1, DEFAULT_GROUND_MAX_SPANS_PER_COLUMN)),
            limits,
            index: BTreeMap::new(),
            tiles: Vec::new(),
            total_columns: 0,
            total_spans: 0,
            span_capacity: 0,
            last_tile: None,
        }
    }

    /// Number of allocated storage tiles.
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// Total columns allocated across all storage tiles.
    pub const fn total_columns(&self) -> usize {
        self.total_columns
    }

    /// Total merged solid spans currently stored.
    pub const fn total_spans(&self) -> usize {
        self.total_spans
    }

    /// Approximate heap bytes currently held by tiles, column headers and solid spans.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let col_hdr = (self.total_columns as u64).saturating_mul(std::mem::size_of::<Vec<SolidSpan>>() as u64);
        let spans = (self.span_capacity as u64).saturating_mul(std::mem::size_of::<SolidSpan>() as u64);
        let map = (self.tiles.len() as u64).saturating_mul(48) + (self.tiles.capacity() * std::mem::size_of::<TileColumns>()) as u64;
        col_hdr.saturating_add(spans).saturating_add(map)
    }

    /// Map global cell `(cx, cz)` to `(TileCoord, local_x, local_z)`.
    pub const fn cell_to_tile_local(&self, cx: i64, cz: i64) -> (TileCoord, usize, usize) {
        let s = self.storage_tile_cells;
        let tx = div_floor_i64(cx, s);
        let tz = div_floor_i64(cz, s);
        let lx = (cx - tx * s) as usize;
        let lz = (cz - tz * s) as usize;
        (TileCoord { ty: tz as i32, tx: tx as i32 }, lx, lz)
    }

    /// Insert and merge a solid span into global column `(cx, cz)`.
    pub fn insert_span(&mut self, cx: i64, cz: i64, span: SolidSpan) -> Result<(), BakeError> {
        let s = self.storage_tile_cells;
        let tx = i32::try_from(div_floor_i64(cx, s)).map_err(|_| BakeError::Limit {
            what: "tile_coord",
            value: u64::MAX,
            limit: u64::from(i32::MAX as u32),
        })?;
        let tz = i32::try_from(div_floor_i64(cz, s)).map_err(|_| BakeError::Limit {
            what: "tile_coord",
            value: u64::MAX,
            limit: u64::from(i32::MAX as u32),
        })?;
        let coord = TileCoord { ty: tz, tx };
        let lx = (cx - i64::from(tx) * s) as usize;
        let lz = (cz - i64::from(tz) * s) as usize;

        let tile_idx = match self.last_tile {
            Some((c, idx)) if c == coord => idx,
            _ => {
                let idx = if let Some(&existing) = self.index.get(&coord) {
                    existing
                } else {
                    let add_cols = (s as usize).checked_mul(s as usize).ok_or(BakeError::Limit {
                        what: "grid_cells",
                        value: u64::MAX,
                        limit: self.limits.max_cells as u64,
                    })?;
                    let new_cols = self.total_columns.checked_add(add_cols).ok_or(BakeError::Limit {
                        what: "grid_cells",
                        value: u64::MAX,
                        limit: self.limits.max_cells as u64,
                    })?;
                    if new_cols > self.limits.max_cells {
                        return Err(BakeError::Limit { what: "grid_cells", value: new_cols as u64, limit: self.limits.max_cells as u64 });
                    }
                    let est = self
                        .memory_bytes_estimate()
                        .saturating_add((add_cols as u64).saturating_mul(std::mem::size_of::<Vec<SolidSpan>>() as u64))
                        .saturating_add(48);
                    let est = if self.tiles.len() == self.tiles.capacity() {
                        est.saturating_add((self.tiles.capacity().max(4) * std::mem::size_of::<TileColumns>()) as u64)
                    } else {
                        est
                    };
                    if est > self.limits.max_scratch_bytes {
                        return Err(BakeError::Limit { what: "scratch_bytes", value: est, limit: self.limits.max_scratch_bytes });
                    }
                    let idx = u32::try_from(self.tiles.len()).map_err(|_| BakeError::Limit {
                        what: "tile_count",
                        value: self.tiles.len() as u64,
                        limit: u64::from(u32::MAX),
                    })?;
                    let tile = TileColumns::new(coord, s as u32)?;
                    self.tiles.push(tile);
                    self.index.insert(coord, idx);
                    self.total_columns = new_cols;
                    idx
                };
                self.last_tile = Some((coord, idx));
                idx
            }
        };

        let col_idx = lz * (s as usize) + lx;
        let before_bytes = self.memory_bytes_estimate();
        let col = &mut self.tiles[tile_idx as usize].columns[col_idx];
        let before = col.len();
        let capacity = col.capacity();
        let start = col.partition_point(|solid| i64::from(solid.y_max_q) + 1 < i64::from(span.y_min_q));
        let adds_entry = col.get(start).is_none_or(|solid| i64::from(solid.y_min_q) > i64::from(span.y_max_q) + 1);
        if adds_entry {
            if before == self.max_spans_per_column {
                return Err(BakeError::Limit {
                    what: "spans_per_column",
                    value: (before + 1) as u64,
                    limit: self.max_spans_per_column as u64,
                });
            }
            if before == capacity {
                // Single-span columns are common. Reserve one entry and grow only for layered columns.
                let extra = capacity.max(1);
                let value = before_bytes.saturating_add((extra * std::mem::size_of::<SolidSpan>()) as u64);
                let limit = self.limits.max_scratch_bytes;
                if value > limit {
                    return Err(BakeError::Limit { what: "scratch_bytes", value, limit });
                }
                col.try_reserve_exact(extra).map_err(|_| BakeError::Limit { what: "scratch_bytes", value, limit })?;
                self.span_capacity += col.capacity() - capacity;
            }
        }
        insert_and_merge_sorted(col, start, span);
        self.total_spans = self.total_spans - before + col.len();
        Ok(())
    }

    /// Borrow sorted solid spans at global column `(cx, cz)`, or `&[]` if unallocated/empty.
    pub fn column(&self, cx: i64, cz: i64) -> &[SolidSpan] {
        let s = self.storage_tile_cells;
        let Ok(tx) = i32::try_from(div_floor_i64(cx, s)) else { return &[] };
        let Ok(tz) = i32::try_from(div_floor_i64(cz, s)) else { return &[] };
        let coord = TileCoord { ty: tz, tx };
        let Some(&idx) = self.index.get(&coord) else { return &[] };
        let lx = (cx - i64::from(tx) * s) as usize;
        let lz = (cz - i64::from(tz) * s) as usize;
        &self.tiles[idx as usize].columns[lz * (s as usize) + lx]
    }

    /// Canonical list of allocated `(TileCoord, tile_idx)` sorted row-major by `(tz, tx)`.
    pub fn sorted_tiles(&self) -> Vec<(TileCoord, u32)> {
        self.index.iter().map(|(&c, &i)| (c, i)).collect()
    }

    /// Find the next allocated tile in canonical order without copying the index.
    pub(super) fn next_tile(&self, after: Option<TileCoord>) -> Option<(TileCoord, u32)> {
        let lower = after.map_or(Unbounded, Excluded);
        self.index.range((lower, Unbounded)).next().map(|(&coord, &id)| (coord, id))
    }

    /// Borrow a tile directly by internal index.
    pub fn tile(&self, idx: u32) -> &TileColumns {
        &self.tiles[idx as usize]
    }

    /// Map a storage [`TileCoord`] to its dense `0..tile_count` index (`0` when untiled).
    pub fn dense_tile_ids(&self) -> BTreeMap<TileCoord, u32> {
        let mut out = BTreeMap::new();
        for (dense, &coord) in self.index.keys().enumerate() {
            out.insert(coord, if self.tiled { dense as u32 } else { 0 });
        }
        out
    }
}

fn insert_and_merge_sorted(col: &mut Vec<SolidSpan>, start: usize, mut span: SolidSpan) {
    let mut end = start;
    while end < col.len() && (col[end].y_min_q as i64) <= (span.y_max_q as i64) + 1 {
        span.merge_with(col[end]);
        end += 1;
    }
    if start == end {
        col.insert(start, span);
    } else {
        col[start] = span;
        if end > start + 1 {
            col.drain((start + 1)..end);
        }
    }
}
