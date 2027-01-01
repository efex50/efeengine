//! Global removal of floors inside closed solids, radius erosion (a disc check per span, see
//! `footprint.rs`) and connected-region flood-fill keeping small platforms.

use std::collections::VecDeque;

use efeengine_platform::time::Instant;

use crate::bake::ground3d::footprint::FootprintCheck;
use crate::bake::ground3d::grid::{WALL_NEG_X, WALL_NEG_Z, WALL_POS_X, WALL_POS_Z};
use crate::bake::ground3d::spans::{CARDINAL_DIRS, NO_SPAN, WalkGrid, WalkSpan};
use crate::bake::ground3d::types::GroundSettingsQ;
use crate::bake::types::{BakeError, BakeLimits};

enum Phase {
    Initialize { cursor: usize },
    HollowScan { cursor: usize },
    HollowBfs { scan_cursor: usize },
    HollowApply { scan_cursor: usize },
    Erode { cursor: usize, started: bool },
    ErodeApply { cursor: usize },
    RegionScan { cursor: usize },
    RegionBfs { scan_cursor: usize, region_id: u32 },
    RegionApply { cursor: usize },
    Done,
}

/// Resumable filter removing hollow-solid interior islands, eroding agent radius, and labelling
/// connected walkable regions (keeping small isolated platforms when `min_region_cells == 0`).
pub struct ClearanceAndRegionsJob {
    settings: GroundSettingsQ,
    grid: Option<WalkGrid>,
    /// Pre-erosion visited flags for hollow-solid detection.
    visited: Vec<bool>,
    bfs_queue: VecDeque<u32>,
    comp_nodes: Vec<u32>,
    /// Whether every span of the component lies inside a closed solid.
    comp_enclosed: bool,
    /// Whether every border of the component meets solid matter.
    comp_walled: bool,
    /// Whether some border of the component meets a wall from behind.
    comp_back_face: bool,
    /// Per-span erosion flag.
    eroded: Vec<bool>,
    /// The disc check, until erosion ends.
    footprint: Option<FootprintCheck>,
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
        let value = grid.memory_bytes_estimate() + n as u64 * 6;
        let footprint = FootprintCheck::new(settings, limits, value)?;
        let erode_units = (footprint.disc_cells() / 128).max(1);

        let est = (n as u64).saturating_mul(4u64.saturating_add(erode_units)).max(1);
        Ok(Self {
            settings,
            grid: Some(grid),
            visited: Vec::with_capacity(if settings.filter_hollow_islands { n } else { 0 }),
            bfs_queue: VecDeque::new(),
            comp_nodes: Vec::new(),
            comp_enclosed: false,
            comp_walled: false,
            comp_back_face: false,
            eroded: Vec::with_capacity(n),
            footprint: Some(footprint),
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
            + (self.comp_nodes.capacity() + self.bfs_queue.capacity() + self.region_ids.capacity() + self.region_sizes.capacity()) * 4;
        let footprint = if self.footprint.is_some() { FootprintCheck::bytes(self.settings) } else { 0 };
        base.saturating_add(aux as u64).saturating_add(footprint)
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
                            Phase::Erode { cursor: 0, started: false }
                        };
                        continue;
                    }
                    if self.settings.filter_hollow_islands {
                        self.visited.push(false);
                    }
                    self.eroded.push(false);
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
                        self.phase = Phase::Erode { cursor: 0, started: false };
                        continue;
                    }
                    if wg.spans[cursor].alive && !self.visited[cursor] {
                        self.visited[cursor] = true;
                        self.bfs_queue.clear();
                        self.comp_nodes.clear();
                        self.bfs_queue.push_back(cursor as u32);
                        self.comp_enclosed = true;
                        self.comp_walled = true;
                        self.comp_back_face = false;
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
                        self.phase = if self.comp_enclosed && self.comp_walled && self.comp_back_face {
                            Phase::HollowApply { scan_cursor }
                        } else {
                            Phase::HollowScan { cursor: scan_cursor }
                        };
                        continue;
                    };
                    self.comp_nodes.push(u);
                    let su = wg.spans[u as usize];
                    // A floor inside a closed solid: every span is enclosed, every border meets
                    // solid matter, and some border meets a wall from behind.
                    self.comp_enclosed &= su.enclosed;
                    for dir in 0..4 {
                        let nb = su.neighbors[dir];
                        if nb == NO_SPAN {
                            if self.comp_enclosed && self.comp_walled {
                                let (solid, back_face) = border_matter(wg, su, dir, self.settings);
                                self.comp_walled &= solid;
                                self.comp_back_face |= back_face;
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
                Phase::Erode { mut cursor, mut started } => {
                    let wg = self.grid.as_ref().expect("walk grid present");
                    if cursor >= wg.spans.len() {
                        self.footprint = None;
                        self.phase = Phase::ErodeApply { cursor: 0 };
                        continue;
                    }
                    if wg.spans[cursor].alive {
                        let check = self.footprint.as_mut().expect("footprint check during erosion");
                        if !started {
                            check.begin(cursor as u32);
                            started = true;
                        }
                        if let Some(eroded) = check.step(wg) {
                            self.eroded[cursor] = eroded;
                            cursor += 1;
                            started = false;
                        }
                    } else {
                        cursor += 1;
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::Erode { cursor, started };
                }
                Phase::ErodeApply { mut cursor } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if cursor >= wg.spans.len() {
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
}

/// What the neighbor column holds in the body band of `su` on side `dir`: any solid matter (a
/// surface, or the inside of a closed solid), and a one-sided wall seen from behind (as from inside
/// a closed solid).
fn border_matter(wg: &WalkGrid, su: WalkSpan, dir: usize, settings: GroundSettingsQ) -> (bool, bool) {
    let (dx, dz) = CARDINAL_DIRS[dir];
    let expected_bit = match dir {
        0 => WALL_NEG_X,
        1 => WALL_POS_X,
        2 => WALL_NEG_Z,
        _ => WALL_POS_Z,
    };
    let check_lo = i64::from(su.walk_y_q) + settings.climb_q.max(1);
    let check_hi = i64::from(su.walk_y_q) + settings.clearance_q;

    let (mut solid, mut back_face) = (false, false);
    // Winding over the band: positive when the band is inside a closed solid, as beyond the edge of
    // a floor that a box hangs over.
    let mut above = 0i32;
    for s in wg.solid_column(su.cx + dx, su.cz + dz) {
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
