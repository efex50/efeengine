//! Global hollow-solid island filtering, exact Euclidean radius erosion (Dial bucket queue
//! with `BinaryHeap` fallback for huge radii) and connected-region flood-fill keeping small platforms.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

use efeengine_platform::time::Instant;

use crate::bake::ground3d::grid::{WALL_AMBIGUOUS, WALL_NEG_X, WALL_NEG_Z, WALL_POS_X, WALL_POS_Z};
use crate::bake::ground3d::memory::{check_scratch, reserve_growth};
use crate::bake::ground3d::spans::{CARDINAL_DIRS, NO_SPAN, WalkGrid, touches_cell_edge};
use crate::bake::ground3d::types::GroundSettingsQ;
use crate::bake::types::{BakeError, BakeLimits};

/// Maximum bucket count threshold before switching from Dial buckets to `BinaryHeap`.
const MAX_DIAL_RADIUS_CELLS: u32 = 48;

enum Phase {
    Initialize { cursor: usize },
    HollowScan { cursor: usize },
    HollowBfs { scan_cursor: usize },
    HollowApply { scan_cursor: usize },
    ErodeSeed { cursor: usize },
    ErodeRelax,
    ErodeApply { cursor: usize },
    RegionScan { cursor: usize },
    RegionBfs { scan_cursor: usize, region_id: u32 },
    RegionApply { cursor: usize },
    Done,
}

enum ErodeQueue {
    Dial { buckets: Vec<Vec<(u32, i32, i32)>>, cur: usize },
    Heap(BinaryHeap<Reverse<(u64, u32, i32, i32)>>),
}

/// Resumable filter removing hollow-solid interior islands, eroding agent radius, and labelling
/// connected walkable regions (keeping small isolated platforms when `min_region_cells == 0`).
pub struct ClearanceAndRegionsJob {
    settings: GroundSettingsQ,
    limits: BakeLimits,
    grid: Option<WalkGrid>,
    /// Pre-erosion visited flags for hollow-solid detection.
    visited: Vec<bool>,
    bfs_queue: VecDeque<u32>,
    comp_nodes: Vec<u32>,
    comp_hollow: bool,
    /// Per-span exact erosion flag.
    eroded: Vec<bool>,
    /// Best squared cell offset distance seen per span during erosion propagation.
    best_d2: Vec<u64>,
    erode_queue: ErodeQueue,
    erode_queue_bytes: u64,
    /// Assigned region ID per walkable span (`NO_SPAN` if unassigned/dead).
    pub region_ids: Vec<u32>,
    region_sizes: Vec<u32>,
    next_region_id: u32,
    phase: Phase,
    work_done: u64,
    estimated_total: u64,
}

impl ClearanceAndRegionsJob {
    /// Prepare hollow-island filtering, radius erosion and region labelling over `grid`.
    pub fn new(grid: WalkGrid, settings: GroundSettingsQ, limits: BakeLimits) -> Result<Self, BakeError> {
        let n = grid.spans.len();
        let rc = settings.radius_cells;
        let bucket_count = if rc <= MAX_DIAL_RADIUS_CELLS { (2 * (rc as usize + 1).pow(2)).max(4) + 1 } else { 0 };
        let value = grid.memory_bytes_estimate() + n as u64 * 14 + (bucket_count * std::mem::size_of::<Vec<(u32, i32, i32)>>()) as u64;
        let limit = limits.max_scratch_bytes;
        if value > limit {
            return Err(BakeError::Limit { what: "scratch_bytes", value, limit });
        }
        let erode_queue = if rc <= MAX_DIAL_RADIUS_CELLS {
            let mut buckets = Vec::new();
            buckets.try_reserve_exact(bucket_count).map_err(|_| BakeError::Limit {
                what: "scratch_bytes",
                value,
                limit: limits.max_scratch_bytes,
            })?;
            buckets.resize_with(bucket_count, Vec::new);
            ErodeQueue::Dial { buckets, cur: 0 }
        } else {
            ErodeQueue::Heap(BinaryHeap::new())
        };

        let est = (n as u64).saturating_mul(5).max(1);
        Ok(Self {
            settings,
            limits,
            grid: Some(grid),
            visited: Vec::with_capacity(if settings.filter_hollow_islands { n } else { 0 }),
            bfs_queue: VecDeque::new(),
            comp_nodes: Vec::new(),
            comp_hollow: true,
            eroded: Vec::with_capacity(n),
            best_d2: Vec::with_capacity(n),
            erode_queue,
            erode_queue_bytes: (bucket_count * std::mem::size_of::<Vec<(u32, i32, i32)>>()) as u64,
            region_ids: Vec::with_capacity(n),
            region_sizes: Vec::new(),
            next_region_id: 0,
            phase: Phase::Initialize { cursor: 0 },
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

    /// Approximate heap bytes currently held.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let base = self.grid.as_ref().map_or(0, WalkGrid::memory_bytes_estimate);
        let aux = self.visited.capacity()
            + self.eroded.capacity()
            + self.best_d2.capacity() * 8
            + (self.comp_nodes.capacity() + self.bfs_queue.capacity() + self.region_ids.capacity() + self.region_sizes.capacity()) * 4;
        base.saturating_add(aux as u64).saturating_add(self.erode_queue_bytes)
    }

    /// Advance by up to `max_work` units. Returns `Ok(true)` once finished.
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
                Phase::Initialize { cursor } => {
                    let total = self.grid.as_ref().expect("walk grid present").spans.len();
                    if cursor == total {
                        self.phase = if self.settings.filter_hollow_islands {
                            Phase::HollowScan { cursor: 0 }
                        } else {
                            Phase::ErodeSeed { cursor: 0 }
                        };
                        continue;
                    }
                    if self.settings.filter_hollow_islands {
                        self.visited.push(false);
                    }
                    self.eroded.push(false);
                    self.best_d2.push(u64::MAX);
                    self.region_ids.push(NO_SPAN);
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::Initialize { cursor: cursor + 1 };
                }
                Phase::HollowScan { mut cursor } => {
                    let wg = self.grid.as_ref().expect("walk grid present");
                    if cursor >= wg.spans.len() {
                        self.visited.clear();
                        self.visited.shrink_to_fit();
                        self.phase = Phase::ErodeSeed { cursor: 0 };
                        continue;
                    }
                    if wg.spans[cursor].alive && !self.visited[cursor] {
                        self.visited[cursor] = true;
                        self.bfs_queue.clear();
                        self.comp_nodes.clear();
                        self.bfs_queue.push_back(cursor as u32);
                        self.comp_hollow = true;
                        self.phase = Phase::HollowBfs { scan_cursor: cursor + 1 };
                    } else {
                        cursor += 1;
                        self.phase = Phase::HollowScan { cursor };
                    }
                    self.work_done += 1;
                    remaining -= 1;
                }
                Phase::HollowBfs { scan_cursor } => {
                    let wg = self.grid.as_ref().expect("walk grid present");
                    let Some(u) = self.bfs_queue.pop_front() else {
                        self.phase = if self.comp_hollow && !self.comp_nodes.is_empty() {
                            Phase::HollowApply { scan_cursor }
                        } else {
                            Phase::HollowScan { cursor: scan_cursor }
                        };
                        continue;
                    };
                    self.comp_nodes.push(u);
                    let su = wg.spans[u as usize];
                    // Every interior span inside a closed outward-facing solid must sit under an
                    // upward-facing top cap (never open sky and never a downward room ceiling).
                    if self.comp_hollow && (su.ceiling_y_q.is_none() || su.ceiling_downward) {
                        self.comp_hollow = false;
                    }
                    for dir in 0..4 {
                        let nb = su.neighbors[dir];
                        if nb == NO_SPAN {
                            if self.comp_hollow && !boundary_hits_outward_wall(wg, su, dir, self.settings) {
                                self.comp_hollow = false;
                            }
                        } else if wg.spans[nb as usize].alive && !self.visited[nb as usize] {
                            self.visited[nb as usize] = true;
                            self.bfs_queue.push_back(nb);
                        }
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::HollowBfs { scan_cursor };
                }
                Phase::HollowApply { scan_cursor } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if let Some(u) = self.comp_nodes.pop() {
                        wg.spans[u as usize].alive = false;
                        wg.spans[u as usize].neighbors = [NO_SPAN; 4];
                        wg.hollow_removed += 1;
                        self.work_done += 1;
                        remaining -= 1;
                        self.phase = Phase::HollowApply { scan_cursor };
                    } else {
                        self.phase = Phase::HollowScan { cursor: scan_cursor };
                    }
                }
                Phase::ErodeSeed { mut cursor } => {
                    let seeds = {
                        let wg = self.grid.as_ref().expect("walk grid present");
                        if cursor >= wg.spans.len() {
                            None
                        } else {
                            let su = wg.spans[cursor];
                            let mut out = [(0i32, 0i32); 8];
                            let mut count = 0usize;
                            if su.alive {
                                let mut seeded = [false; 4];
                                for (dir, &(dx, dz)) in CARDINAL_DIRS.iter().enumerate() {
                                    if su.neighbors[dir] == NO_SPAN {
                                        seeded[dir] = true;
                                        // If support ends inside this cell, the blocked space starts
                                        // here. Seeding the next cell would overestimate ledge clearance.
                                        out[count] = if touches_cell_edge(su, dir, self.settings.cell_size_q as u32) {
                                            (dx as i32, dz as i32)
                                        } else {
                                            (0, 0)
                                        };
                                        count += 1;
                                    }
                                }
                                for (dx, dz, d0, d1) in [(-1i32, -1i32, 0usize, 2usize), (1, -1, 1, 2), (-1, 1, 0, 3), (1, 1, 1, 3)] {
                                    if seeded[d0] || seeded[d1] {
                                        continue;
                                    }
                                    let n0 = su.neighbors[d0];
                                    let n1 = su.neighbors[d1];
                                    let via0 = if n0 == NO_SPAN { NO_SPAN } else { wg.spans[n0 as usize].neighbors[d1] };
                                    let via1 = if n1 == NO_SPAN { NO_SPAN } else { wg.spans[n1 as usize].neighbors[d0] };
                                    if via0 == NO_SPAN || via1 == NO_SPAN {
                                        out[count] = (dx, dz);
                                        count += 1;
                                    }
                                }
                            }
                            Some((out, count))
                        }
                    };
                    let Some((out, count)) = seeds else {
                        self.phase = Phase::ErodeRelax;
                        continue;
                    };
                    for &(dx, dz) in &out[..count] {
                        self.push_erode(cursor as u32, dx, dz)?;
                    }
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::ErodeSeed { cursor };
                }
                Phase::ErodeRelax => {
                    let Some((u, dx, dz)) = self.pop_erode() else {
                        self.phase = Phase::ErodeApply { cursor: 0 };
                        continue;
                    };
                    // Stale entries still consume a queue operation and a work unit.
                    self.work_done += 1;
                    remaining -= 1;
                    let d2 = offset_d2(dx, dz);
                    if d2 > self.best_d2[u as usize] {
                        self.phase = Phase::ErodeRelax;
                        continue;
                    }
                    let cs = i128::from(self.settings.cell_size_q);
                    let r_sq = (self.settings.total_radius_q as i128) * (self.settings.total_radius_q as i128);
                    // Full-cell-edge distance: closest corner of cell `u` to blocked cell `(u.x+dx, u.z+dz)`.
                    let ex = i128::from((dx.abs() - 1).max(0));
                    let ez = i128::from((dz.abs() - 1).max(0));
                    let edge_d2_q = (ex * cs) * (ex * cs) + (ez * cs) * (ez * cs);
                    if edge_d2_q < r_sq {
                        self.eroded[u as usize] = true;
                    }

                    let max_off = (self.settings.radius_cells as i32).saturating_add(1);
                    let to_push = {
                        let wg = self.grid.as_ref().expect("walk grid present");
                        let neighbors = wg.spans[u as usize].neighbors;
                        let mut out = [(0u32, 0i32, 0i32); 4];
                        let mut count = 0usize;
                        for (dir, &(sx, sz)) in CARDINAL_DIRS.iter().enumerate() {
                            let v = neighbors[dir];
                            if v == NO_SPAN || !wg.spans[v as usize].alive {
                                continue;
                            }
                            let ndx = dx - sx as i32;
                            let ndz = dz - sz as i32;
                            if ndx.abs() > max_off || ndz.abs() > max_off {
                                continue;
                            }
                            let nd2 = offset_d2(ndx, ndz);
                            if nd2 < self.best_d2[v as usize] {
                                let vex = i128::from((ndx.abs() - 1).max(0));
                                let vez = i128::from((ndz.abs() - 1).max(0));
                                let v_edge_d2_q = (vex * cs) * (vex * cs) + (vez * cs) * (vez * cs);
                                if v_edge_d2_q < r_sq {
                                    out[count] = (v, ndx, ndz);
                                    count += 1;
                                }
                            }
                        }
                        (out, count)
                    };
                    for &(v, ndx, ndz) in &to_push.0[..to_push.1] {
                        self.push_erode(v, ndx, ndz)?;
                    }
                    let mem = self.memory_bytes_estimate();
                    if mem > self.limits.max_scratch_bytes {
                        return Err(BakeError::Limit { what: "scratch_bytes", value: mem, limit: self.limits.max_scratch_bytes });
                    }
                    self.phase = Phase::ErodeRelax;
                }
                Phase::ErodeApply { mut cursor } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if cursor >= wg.spans.len() {
                        self.best_d2.clear();
                        self.best_d2.shrink_to_fit();
                        self.erode_queue = ErodeQueue::Heap(BinaryHeap::new());
                        self.erode_queue_bytes = 0;
                        self.phase = Phase::RegionScan { cursor: 0 };
                        continue;
                    }
                    if self.eroded[cursor] && wg.spans[cursor].alive {
                        wg.spans[cursor].alive = false;
                        wg.eroded_removed += 1;
                    }
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::ErodeApply { cursor };
                }
                Phase::RegionScan { mut cursor } => {
                    let wg = self.grid.as_ref().expect("walk grid present");
                    if cursor >= wg.spans.len() {
                        if self.settings.min_region_cells > 0 {
                            self.phase = Phase::RegionApply { cursor: 0 };
                        } else {
                            self.phase = Phase::Done;
                            return Ok(true);
                        }
                        continue;
                    }
                    if wg.spans[cursor].alive && self.region_ids[cursor] == NO_SPAN {
                        let rid = self.next_region_id;
                        self.next_region_id = self.next_region_id.saturating_add(1);
                        self.region_ids[cursor] = rid;
                        self.region_sizes.push(0);
                        self.bfs_queue.clear();
                        self.bfs_queue.push_back(cursor as u32);
                        self.phase = Phase::RegionBfs { scan_cursor: cursor + 1, region_id: rid };
                    } else {
                        cursor += 1;
                        self.phase = Phase::RegionScan { cursor };
                    }
                    self.work_done += 1;
                    remaining -= 1;
                }
                Phase::RegionBfs { scan_cursor, region_id } => {
                    let wg = self.grid.as_ref().expect("walk grid present");
                    let Some(u) = self.bfs_queue.pop_front() else {
                        self.phase = Phase::RegionScan { cursor: scan_cursor };
                        continue;
                    };
                    self.region_sizes[region_id as usize] += 1;
                    let su = wg.spans[u as usize];
                    for dir in 0..4 {
                        let nb = su.neighbors[dir];
                        if nb != NO_SPAN && wg.spans[nb as usize].alive && self.region_ids[nb as usize] == NO_SPAN {
                            self.region_ids[nb as usize] = region_id;
                            self.bfs_queue.push_back(nb);
                        }
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::RegionBfs { scan_cursor, region_id };
                }
                Phase::RegionApply { mut cursor } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if cursor >= wg.spans.len() {
                        self.phase = Phase::Done;
                        return Ok(true);
                    }
                    let rid = self.region_ids[cursor];
                    if rid != NO_SPAN && wg.spans[cursor].alive && self.region_sizes[rid as usize] < self.settings.min_region_cells {
                        wg.spans[cursor].alive = false;
                        self.region_ids[cursor] = NO_SPAN;
                        wg.small_region_removed += 1;
                    }
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::RegionApply { cursor };
                }
                Phase::Done => return Ok(true),
            }
        }
        Ok(false)
    }

    /// Consume the finished job into `(WalkGrid, region_ids)`.
    pub fn finish(mut self) -> (WalkGrid, Vec<u32>) {
        (self.grid.take().expect("walk grid finished"), std::mem::take(&mut self.region_ids))
    }

    fn push_erode(&mut self, u: u32, dx: i32, dz: i32) -> Result<(), BakeError> {
        let d2 = offset_d2(dx, dz);
        if d2 >= self.best_d2[u as usize] {
            return Ok(());
        }
        self.best_d2[u as usize] = d2;
        let bytes = self.memory_bytes_estimate();
        match &mut self.erode_queue {
            ErodeQueue::Dial { buckets, cur } => {
                let idx = d2 as usize;
                if idx < buckets.len() {
                    let old_capacity = buckets[idx].capacity();
                    reserve_growth(&mut buckets[idx], 1, bytes, self.limits)?;
                    buckets[idx].push((u, dx, dz));
                    self.erode_queue_bytes += ((buckets[idx].capacity() - old_capacity) * std::mem::size_of::<(u32, i32, i32)>()) as u64;
                    if idx < *cur {
                        *cur = idx;
                    }
                }
            }
            ErodeQueue::Heap(h) => {
                let old_capacity = h.capacity();
                if h.len() == old_capacity {
                    let extra = old_capacity.max(4);
                    let value = bytes + (extra * std::mem::size_of::<(u64, u32, i32, i32)>()) as u64;
                    check_scratch(value, self.limits)?;
                    h.try_reserve_exact(extra).map_err(|_| BakeError::Limit {
                        what: "scratch_bytes",
                        value,
                        limit: self.limits.max_scratch_bytes,
                    })?;
                }
                h.push(Reverse((d2, u, dx, dz)));
                self.erode_queue_bytes += ((h.capacity() - old_capacity) * std::mem::size_of::<(u64, u32, i32, i32)>()) as u64;
            }
        }
        Ok(())
    }

    fn pop_erode(&mut self) -> Option<(u32, i32, i32)> {
        match &mut self.erode_queue {
            ErodeQueue::Dial { buckets, cur } => {
                while *cur < buckets.len() {
                    if let Some(item) = buckets[*cur].pop() {
                        return Some(item);
                    }
                    *cur += 1;
                }
                None
            }
            ErodeQueue::Heap(h) => h.pop().map(|Reverse((_, u, dx, dz))| (u, dx, dz)),
        }
    }
}

const fn offset_d2(dx: i32, dz: i32) -> u64 {
    let x = dx as i64;
    let z = dz as i64;
    (x * x + z * z) as u64
}

/// Check whether stepping out of `su` in cardinal direction `dir` hits an outward-pointing wall
/// of a closed solid (back-face hit, NOT two-sided/ambiguous and NOT an open cliff).
fn boundary_hits_outward_wall(wg: &WalkGrid, su: crate::bake::ground3d::spans::WalkSpan, dir: usize, settings: GroundSettingsQ) -> bool {
    let (dx, dz) = CARDINAL_DIRS[dir];
    let expected_bit = match dir {
        0 => WALL_NEG_X,
        1 => WALL_POS_X,
        2 => WALL_NEG_Z,
        _ => WALL_POS_Z,
    };
    let check_lo = i64::from(su.walk_y_q) + settings.climb_q.max(1);
    let check_hi = i64::from(su.walk_y_q) + settings.clearance_q;

    let mut found_expected = false;
    for s in wg.solid_column(su.cx + dx, su.cz + dz) {
        if i64::from(s.y_max_q) < check_lo || i64::from(s.y_min_q) > check_hi {
            continue;
        }
        if s.wall_mask & WALL_AMBIGUOUS != 0 {
            return false;
        }
        if s.wall_mask & expected_bit != 0 {
            found_expected = true;
        } else if s.wall_mask != 0 {
            // Hit a front-facing or perpendicular wall — not cleanly enclosed by back-faces.
            return false;
        }
    }
    found_expected
}
