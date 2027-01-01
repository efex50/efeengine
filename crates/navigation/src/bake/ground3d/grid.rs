//! Sparse global column grid storing sorted non-overlapping solid vertical spans.
//!
//! Uses mathematical floor division on global integer cell coordinates so tiled and untiled runs
//! share exact voxel columns with zero border duplication or mismatch.
//!
//! A column is a linked list, lowest span first, in the node pool of its storage tile. A tile is
//! given back with [`SparseSpanGrid::release_tile`] once nothing reads it any more.

use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Unbounded};

use crate::bake::ground3d::types::{DEFAULT_GROUND_MAX_SPANS_PER_COLUMN, GroundSettingsQ};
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

/// Cardinal horizontal step directions: `-X`, `+X`, `-Z`, `+Z`.
pub const CARDINAL_DIRS: [(i64, i64); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

/// [`SolidSpan::flags`] bit: the top surface passes role and slope walkability checks.
pub const SOLID_WALKABLE: u8 = 1 << 0;
/// [`SolidSpan::flags`] bit: the top surface came from a non-horizontal sloped triangle
/// (`|ny| < |n|`).
pub const SOLID_SLOPED: u8 = 1 << 1;
/// First of four [`SolidSpan::flags`] bits: the top surface rises in the direction `i` of
/// [`CARDINAL_DIRS`] when bit `SOLID_RISES_SHIFT + i` is set.
pub const SOLID_RISES_SHIFT: u32 = 2;
/// All four rise bits.
pub const SOLID_RISES: u8 = 0b1111 << SOLID_RISES_SHIFT;

/// End of a column list.
const NIL: u32 = u32::MAX;
/// Nodes of one pool chunk, less for tiles with fewer columns.
const MAX_CHUNK_NODES: usize = 256;
/// Pool chunks one release call frees at most (about 64 KiB).
const RELEASE_CHUNKS: usize = 7;
/// Estimated heap bytes of one tile in the ordered index.
const INDEX_ENTRY_BYTES: u64 = 48;

/// A merged solid vertical interval inside a single `(cx, cz)` voxel column.
///
/// Heights are stored directly in integer quanta (`i32`) so tall multi-storey worlds never suffer
/// from `u16` height truncation or overflow. Offsets inside a cell fit `u16`
/// ([`GroundSettingsQ::from_settings`] rejects larger cells).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SolidSpan {
    /// Bottom solid height in quanta.
    pub y_min_q: i32,
    /// Top solid height in quanta (`>= y_min_q`; equal for zero-thickness slabs).
    pub y_max_q: i32,
    /// Representative walkable surface height at the cell center (in quanta, within `[y_min_q, y_max_q]`).
    pub walk_y_q: i32,
    /// Lowest height of the walkable top surface inside the cell; the surface covers
    /// `[surf_min_q, y_max_q]`.
    pub surf_min_q: i32,
    /// Minimum local X offset (in quanta, `0..=cell_size_q`) covered by the walkable top surface.
    pub top_x0: u16,
    /// Maximum local X offset (in quanta, `0..=cell_size_q`) covered by the walkable top surface.
    pub top_x1: u16,
    /// Minimum local Z offset (in quanta, `0..=cell_size_q`) covered by the walkable top surface.
    pub top_z0: u16,
    /// Maximum local Z offset (in quanta, `0..=cell_size_q`) covered by the walkable top surface.
    pub top_z1: u16,
    /// Sum over the source faces of this interval that cover the cell centre: `+1` for a face that
    /// points up, `-1` for one that points down (two-sided and vertical faces count `0`).
    pub winding: i16,
    /// Navigation area ID (`0..32`) for walkable top surfaces.
    pub area: u8,
    /// [`SOLID_WALKABLE`], [`SOLID_SLOPED`] and [`SOLID_RISES`] bits.
    pub flags: u8,
    /// Bitmask of horizontal outward wall directions contributed by steep faces in this interval.
    pub wall_mask: u8,
}

impl SolidSpan {
    /// Whether the top surface passes role and slope walkability checks.
    pub const fn walkable(&self) -> bool {
        self.flags & SOLID_WALKABLE != 0
    }

    /// Whether the top surface came from a non-horizontal sloped triangle.
    pub const fn sloped(&self) -> bool {
        self.flags & SOLID_SLOPED != 0
    }

    /// Merge `other` into `self` when their vertical intervals overlap or touch (`<= 1` quantum).
    ///
    /// Of two walkable surfaces at the same top height the smaller area id wins, whatever the
    /// triangles they came from.
    pub fn merge_with(&mut self, other: Self) {
        // Two walkable surfaces that meet are one surface: its height range and its horizontal
        // coverage are the union.
        let joined = self.walkable() && other.walkable() && surfaces_meet(self.surf_min_q, self.y_max_q, other.surf_min_q, other.y_max_q);
        // The other side's top wins: it is higher, or it is the only walkable one at this height.
        let take_top = other.y_max_q > self.y_max_q || (other.y_max_q == self.y_max_q && other.walkable() && !self.walkable());

        self.y_min_q = self.y_min_q.min(other.y_min_q);
        self.winding = self.winding.saturating_add(other.winding);
        self.wall_mask |= other.wall_mask;

        if joined {
            self.surf_min_q = self.surf_min_q.min(other.surf_min_q);
            self.top_x0 = self.top_x0.min(other.top_x0);
            self.top_x1 = self.top_x1.max(other.top_x1);
            self.top_z0 = self.top_z0.min(other.top_z0);
            self.top_z1 = self.top_z1.max(other.top_z1);
            self.flags |= other.flags & (SOLID_SLOPED | SOLID_RISES);
            if take_top {
                self.y_max_q = other.y_max_q;
                self.walk_y_q = other.walk_y_q;
                self.area = other.area;
            } else if other.y_max_q == self.y_max_q {
                self.walk_y_q = self.walk_y_q.max(other.walk_y_q);
                self.area = self.area.min(other.area);
            }
        } else if take_top {
            self.y_max_q = other.y_max_q;
            self.walk_y_q = other.walk_y_q;
            self.surf_min_q = other.surf_min_q;
            self.area = other.area;
            self.flags = other.flags;
            self.top_x0 = other.top_x0;
            self.top_x1 = other.top_x1;
            self.top_z0 = other.top_z0;
            self.top_z1 = other.top_z1;
        }
    }
}

/// Whether two height ranges overlap or are at most one quantum apart.
pub(super) fn surfaces_meet(a_lo: i32, a_hi: i32, b_lo: i32, b_hi: i32) -> bool {
    i64::from(a_lo.max(b_lo)) <= i64::from(a_hi.min(b_hi)) + 1
}

/// One span of a column and the next one above it (or the next free node).
#[derive(Clone, Copy)]
struct Node {
    span: SolidSpan,
    next: u32,
}

/// Fixed-size block of columns belonging to one global tile coordinate.
pub struct TileColumns {
    /// Global tile coordinate `(tz, tx)` (ordered canonically).
    pub coord: TileCoord,
    /// Side length of this tile in columns (`tile_cells`).
    pub side: u32,
    /// Row-major `side * side` first nodes of the columns.
    heads: Box<[u32]>,
    /// Node pool in chunks of `1 << shift` nodes.
    chunks: Vec<Vec<Node>>,
    free: u32,
    shift: u32,
}

impl TileColumns {
    fn new(coord: TileCoord, side: u32) -> Result<Self, BakeError> {
        let len = (side as usize).checked_mul(side as usize).ok_or(BakeError::Limit {
            what: "tile_columns",
            value: u64::MAX,
            limit: u64::MAX,
        })?;
        let mut heads = Vec::new();
        heads.try_reserve_exact(len).map_err(|_| BakeError::Limit {
            what: "scratch_bytes",
            value: (len as u64).saturating_mul(size_of::<u32>() as u64),
            limit: u64::MAX,
        })?;
        heads.resize(len, NIL);
        let shift = len.next_power_of_two().clamp(4, MAX_CHUNK_NODES).ilog2();
        Ok(Self { coord, side, heads: heads.into_boxed_slice(), chunks: Vec::new(), free: NIL, shift })
    }

    /// The solid spans of local column `lz * side + lx`, lowest first. Empty once the tile was
    /// released.
    pub fn column(&self, col_idx: usize) -> ColumnIter<'_> {
        ColumnIter { tile: Some(self), next: self.heads.get(col_idx).copied().unwrap_or(NIL) }
    }

    fn node(&self, index: u32) -> &Node {
        &self.chunks[(index >> self.shift) as usize][index as usize & ((1 << self.shift) - 1)]
    }

    fn node_mut(&mut self, index: u32) -> &mut Node {
        &mut self.chunks[(index >> self.shift) as usize][index as usize & ((1 << self.shift) - 1)]
    }

    const fn chunk_bytes(&self) -> u64 {
        ((1usize << self.shift) * size_of::<Node>()) as u64
    }

    fn outer_bytes(&self) -> u64 {
        (self.chunks.capacity() * size_of::<Vec<Node>>()) as u64
    }

    /// Store `node`. `scratch` is the memory in use; it may only grow within `limit`.
    fn alloc(&mut self, node: Node, scratch: u64, limit: u64) -> Result<u32, BakeError> {
        if self.free != NIL {
            let index = self.free;
            self.free = self.node(index).next;
            *self.node_mut(index) = node;
            return Ok(index);
        }
        let cap = 1usize << self.shift;
        if self.chunks.last().is_none_or(|chunk| chunk.len() == cap) {
            let more = if self.chunks.len() == self.chunks.capacity() { self.chunks.capacity().max(1) } else { 0 };
            let value = scratch.saturating_add(self.chunk_bytes() + (more * size_of::<Vec<Node>>()) as u64);
            let error = BakeError::Limit { what: "scratch_bytes", value, limit };
            if value > limit {
                return Err(error);
            }
            if more > 0 {
                self.chunks.try_reserve_exact(more).map_err(|_| error.clone())?;
            }
            let mut chunk = Vec::new();
            chunk.try_reserve_exact(cap).map_err(|_| error)?;
            self.chunks.push(chunk);
        }
        let chunk = self.chunks.len() - 1;
        self.chunks[chunk].push(node);
        Ok(((chunk << self.shift) + self.chunks[chunk].len() - 1) as u32)
    }

    fn release(&mut self, index: u32) {
        let free = self.free;
        self.node_mut(index).next = free;
        self.free = index;
    }
}

/// Iterator over the spans of one column, lowest first.
pub struct ColumnIter<'a> {
    tile: Option<&'a TileColumns>,
    next: u32,
}

impl<'a> Iterator for ColumnIter<'a> {
    type Item = &'a SolidSpan;

    fn next(&mut self) -> Option<&'a SolidSpan> {
        let tile = self.tile?;
        if self.next == NIL {
            return None;
        }
        let node = tile.node(self.next);
        self.next = node.next;
        Some(&node.span)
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
    /// Heap bytes of all heads and node pools.
    tile_bytes: u64,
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
            tile_bytes: 0,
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

    /// Total merged solid spans stored, released tiles included.
    pub const fn total_spans(&self) -> usize {
        self.total_spans
    }

    /// Approximate heap bytes currently held by tiles, column heads and solid spans.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let tiles = (self.tiles.capacity() * size_of::<TileColumns>()) as u64;
        self.tile_bytes.saturating_add(tiles).saturating_add(self.tiles.len() as u64 * INDEX_ENTRY_BYTES)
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

    /// The dense index of the tile of `coord`, allocating it when it is new.
    fn tile_index(&mut self, coord: TileCoord) -> Result<u32, BakeError> {
        if let Some((c, idx)) = self.last_tile
            && c == coord
        {
            return Ok(idx);
        }
        let idx = if let Some(&existing) = self.index.get(&coord) {
            existing
        } else {
            let s = self.storage_tile_cells;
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
            let heads = (add_cols as u64).saturating_mul(size_of::<u32>() as u64);
            let more = if self.tiles.len() == self.tiles.capacity() { self.tiles.capacity().max(4) } else { 0 };
            let est = self
                .memory_bytes_estimate()
                .saturating_add(heads)
                .saturating_add(INDEX_ENTRY_BYTES + (more * size_of::<TileColumns>()) as u64);
            let limit = self.limits.max_scratch_bytes;
            let error = BakeError::Limit { what: "scratch_bytes", value: est, limit };
            if est > limit {
                return Err(error);
            }
            let idx = u32::try_from(self.tiles.len()).map_err(|_| BakeError::Limit {
                what: "tile_count",
                value: self.tiles.len() as u64,
                limit: u64::from(u32::MAX),
            })?;
            if more > 0 {
                self.tiles.try_reserve_exact(more).map_err(|_| error)?;
            }
            let tile = TileColumns::new(coord, s as u32)?;
            self.tiles.push(tile);
            self.index.insert(coord, idx);
            self.tile_bytes += heads;
            self.total_columns = new_cols;
            idx
        };
        self.last_tile = Some((coord, idx));
        Ok(idx)
    }

    /// Insert and merge a solid span into global column `(cx, cz)`.
    pub fn insert_span(&mut self, cx: i64, cz: i64, span: SolidSpan) -> Result<(), BakeError> {
        let s = self.storage_tile_cells;
        let narrow = |v: i64| {
            i32::try_from(v).map_err(|_| BakeError::Limit { what: "tile_coord", value: u64::MAX, limit: u64::from(i32::MAX as u32) })
        };
        let tx = narrow(div_floor_i64(cx, s))?;
        let tz = narrow(div_floor_i64(cz, s))?;
        let lx = (cx - i64::from(tx) * s) as usize;
        let lz = (cz - i64::from(tz) * s) as usize;
        let tile_idx = self.tile_index(TileCoord { ty: tz, tx })? as usize;

        let col_idx = lz * (s as usize) + lx;
        let bytes = self.memory_bytes_estimate();
        let tile = &mut self.tiles[tile_idx];

        // The first span that does not end below the new one, with a gap between them.
        let (mut before, mut at, mut len) = (NIL, tile.heads[col_idx], 0usize);
        while at != NIL && i64::from(tile.node(at).span.y_max_q) + 1 < i64::from(span.y_min_q) {
            (before, at, len) = (at, tile.node(at).next, len + 1);
        }
        let touches = |node: &Node, top: i32| i64::from(node.span.y_min_q) <= i64::from(top) + 1;

        if at == NIL || !touches(tile.node(at), span.y_max_q) {
            let mut rest = at;
            while rest != NIL {
                (rest, len) = (tile.node(rest).next, len + 1);
            }
            if len == self.max_spans_per_column {
                return Err(BakeError::Limit {
                    what: "spans_per_column",
                    value: (len + 1) as u64,
                    limit: self.max_spans_per_column as u64,
                });
            }
            let old = tile.chunk_bytes() * tile.chunks.len() as u64 + tile.outer_bytes();
            let new = tile.alloc(Node { span, next: at }, bytes, self.limits.max_scratch_bytes)?;
            self.tile_bytes += tile.chunk_bytes() * tile.chunks.len() as u64 + tile.outer_bytes() - old;
            if before == NIL {
                tile.heads[col_idx] = new;
            } else {
                tile.node_mut(before).next = new;
            }
            self.total_spans += 1;
            return Ok(());
        }

        // Merge the new span with every span it reaches; the first of them takes the result.
        let mut merged = span;
        merged.merge_with(tile.node(at).span);
        let mut next = tile.node(at).next;
        while next != NIL && touches(tile.node(next), merged.y_max_q) {
            merged.merge_with(tile.node(next).span);
            let after = tile.node(next).next;
            tile.release(next);
            self.total_spans -= 1;
            next = after;
        }
        *tile.node_mut(at) = Node { span: merged, next };
        Ok(())
    }

    /// The sorted solid spans at global column `(cx, cz)`, empty if unallocated.
    pub fn column(&self, cx: i64, cz: i64) -> ColumnIter<'_> {
        let empty = ColumnIter { tile: None, next: NIL };
        let s = self.storage_tile_cells;
        let Ok(tx) = i32::try_from(div_floor_i64(cx, s)) else { return empty };
        let Ok(tz) = i32::try_from(div_floor_i64(cz, s)) else { return empty };
        let coord = TileCoord { ty: tz, tx };
        let Some(&idx) = self.index.get(&coord) else { return empty };
        let lx = (cx - i64::from(tx) * s) as usize;
        let lz = (cz - i64::from(tz) * s) as usize;
        self.tiles[idx as usize].column(lz * (s as usize) + lx)
    }

    /// What the neighbor column of `(cx, cz)` on side `dir` holds in the body band above a floor
    /// at `walk_y_q`: any solid matter (a surface, or the inside of a closed solid), and a
    /// one-sided wall seen from behind (as from inside a closed solid).
    pub(super) fn border_matter(&self, cx: i64, cz: i64, walk_y_q: i32, dir: usize, settings: GroundSettingsQ) -> (bool, bool) {
        let (dx, dz) = CARDINAL_DIRS[dir];
        let expected_bit = match dir {
            0 => WALL_NEG_X,
            1 => WALL_POS_X,
            2 => WALL_NEG_Z,
            _ => WALL_POS_Z,
        };
        let check_lo = i64::from(walk_y_q) + settings.climb_q.max(1);
        let check_hi = i64::from(walk_y_q) + settings.clearance_q;

        let (mut solid, mut back_face) = (false, false);
        // Winding over the band: positive when the band is inside a closed solid, as beyond the
        // edge of a floor that a box hangs over.
        let mut above = 0i32;
        for s in self.column(cx + dx, cz + dz) {
            if i64::from(s.y_max_q) < check_lo {
                continue;
            }
            if i64::from(s.y_min_q) > check_hi {
                above += i32::from(s.winding);
                continue;
            }
            solid = true;
            back_face |= s.wall_mask & expected_bit != 0;
        }
        (solid || above > 0, back_face)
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

    /// Give back up to about 64 KiB of the tile `idx`. Returns `true` once the tile holds no
    /// memory; its columns are empty from the first call on.
    pub fn release_tile(&mut self, idx: u32) -> bool {
        let tile = &mut self.tiles[idx as usize];
        self.tile_bytes -= (tile.heads.len() * size_of::<u32>()) as u64;
        tile.heads = Box::default();
        let chunk_bytes = tile.chunk_bytes();
        for _ in 0..RELEASE_CHUNKS {
            if tile.chunks.pop().is_some() {
                self.tile_bytes -= chunk_bytes;
            }
        }
        if !tile.chunks.is_empty() {
            return false;
        }
        self.tile_bytes -= tile.outer_bytes();
        tile.chunks = Vec::new();
        true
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

#[cfg(test)]
mod tests {
    use super::*;

    fn span(y0: i32, y1: i32, area: u8, flags: u8) -> SolidSpan {
        SolidSpan {
            y_min_q: y0,
            y_max_q: y1,
            walk_y_q: y1,
            surf_min_q: y0,
            top_x0: 0,
            top_x1: 128,
            top_z0: 0,
            top_z1: 128,
            winding: 0,
            area,
            flags,
            wall_mask: 0,
        }
    }

    fn heights(grid: &SparseSpanGrid, cx: i64) -> Vec<(i32, i32)> {
        grid.column(cx, 0).map(|s| (s.y_min_q, s.y_max_q)).collect()
    }

    #[test]
    fn sizes() {
        assert!(size_of::<SolidSpan>() <= 32, "{}", size_of::<SolidSpan>());
        assert!(size_of::<Node>() <= 36, "{}", size_of::<Node>());
    }

    #[test]
    fn cells_wider_than_their_u16_offsets_are_rejected() {
        use crate::bake::ground3d::types::GroundBakeSettings;
        let quantizer = crate::units::Quantizer::meters();
        let metres = |quanta: u32| quanta as f32 / quantizer.quanta_per_unit() as f32;
        let quantize =
            |cell| GroundSettingsQ::from_settings(GroundBakeSettings::indoor_default().with_cell_sizes(cell, 0.03125), quantizer);
        assert_eq!(quantize(metres(65_535)).map(|s| s.cell_size_q), Ok(65_535));
        assert_eq!(quantize(metres(65_536)), Err(BakeError::InvalidConfig { reason: "cell_size exceeds 65535 quanta" }));
    }

    #[test]
    fn columns_stay_sorted_and_merged_and_reuse_freed_nodes() {
        let mut grid = SparseSpanGrid::new(64, 4, BakeLimits::default());
        for (y0, y1) in [(40, 50), (0, 10), (60, 70), (20, 30)] {
            grid.insert_span(3, 0, span(y0, y1, 0, 0)).unwrap();
        }
        assert_eq!(heights(&grid, 3), [(0, 10), (20, 30), (40, 50), (60, 70)]);
        // Touching an old span merges and does not count against the limit of four.
        grid.insert_span(3, 0, span(31, 59, 0, 0)).unwrap();
        assert_eq!(heights(&grid, 3), [(0, 10), (20, 70)]);
        assert_eq!(grid.total_spans(), 2);
        let bytes = grid.memory_bytes_estimate();
        grid.insert_span(3, 0, span(100, 101, 0, 0)).unwrap();
        grid.insert_span(3, 0, span(-10, -9, 0, 0)).unwrap();
        assert_eq!(heights(&grid, 3), [(-10, -9), (0, 10), (20, 70), (100, 101)]);
        assert_eq!(grid.memory_bytes_estimate(), bytes, "freed nodes are used again");
        let error = grid.insert_span(3, 0, span(200, 201, 0, 0)).unwrap_err();
        assert_eq!(error, BakeError::Limit { what: "spans_per_column", value: 5, limit: 4 });
    }

    #[test]
    fn the_smaller_area_wins_a_shared_top_in_any_order() {
        for areas in [[3, 1, 2], [1, 2, 3], [2, 3, 1]] {
            let mut grid = SparseSpanGrid::new(64, 4, BakeLimits::default());
            for area in areas {
                grid.insert_span(0, 0, span(5, 5, area, SOLID_WALKABLE)).unwrap();
            }
            assert_eq!(grid.column(0, 0).map(|s| s.area).collect::<Vec<_>>(), [1]);
        }
    }

    #[test]
    fn a_released_tile_is_empty() {
        let mut grid = SparseSpanGrid::new(64, 64, BakeLimits::default());
        let empty = grid.memory_bytes_estimate();
        for cz in 0..64 {
            for cx in 0..64 {
                for layer in 0..2 {
                    grid.insert_span(cx, cz, span(layer * 10, layer * 10 + 1, 0, 0)).unwrap();
                }
            }
        }
        let mut calls = 1;
        while !grid.release_tile(0) {
            calls += 1;
        }
        // 32 chunks of 256 nodes, 7 a call.
        assert_eq!(calls, 5);
        assert_eq!(grid.column(0, 0).count(), 0);
        let rest = grid.memory_bytes_estimate() - empty;
        assert!(rest < 1024, "{rest}");
    }

    #[test]
    fn small_tiles_use_small_pool_chunks() {
        let mut grid = SparseSpanGrid::new(1, 64, BakeLimits::default());
        grid.insert_span(0, 0, span(0, 1, 0, 0)).unwrap();
        assert!(grid.memory_bytes_estimate() < 600, "{}", grid.memory_bytes_estimate());
    }
}
