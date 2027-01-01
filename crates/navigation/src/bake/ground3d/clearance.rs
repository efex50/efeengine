//! Global removal of floors inside closed solids, radius erosion (a disc check per span, see
//! `footprint.rs`) and connected-region flood-fill keeping small platforms.

use efeengine_platform::time::Instant;

use crate::bake::ground3d::footprint::FootprintCheck;
use crate::bake::ground3d::spans::{ALIVE, ERODED, NO_SPAN, VISITED, WalkGrid};
use crate::bake::ground3d::storage::ChunkVec;
use crate::bake::ground3d::types::GroundSettingsQ;
use crate::bake::types::{BakeError, BakeLimits};

enum Phase {
    Initialize {
        cursor: usize,
    },
    HollowScan {
        cursor: usize,
    },
    HollowBfs {
        scan_cursor: usize,
    },
    HollowApply {
        scan_cursor: usize,
        index: usize,
    },
    Erode {
        cursor: usize,
        started: bool,
    },
    ErodeApply {
        cursor: usize,
    },
    RegionScan {
        cursor: usize,
    },
    RegionBfs {
        scan_cursor: usize,
        region_id: u32,
    },
    RegionApply {
        cursor: usize,
    },
    /// Free the queue and the region sizes.
    Release,
    Done,
}

/// Resumable filter removing hollow-solid interior islands, eroding agent radius, and labelling
/// connected walkable regions (keeping small isolated platforms when `min_region_cells == 0`).
pub struct ClearanceAndRegionsJob {
    settings: GroundSettingsQ,
    limits: BakeLimits,
    grid: Option<WalkGrid>,
    /// Breadth-first queue of the current component. Its entries are the cells of the component.
    queue: ChunkVec<u32>,
    /// First entry of `queue` that was not expanded yet.
    head: usize,
    /// Whether every span of the component lies inside a closed solid.
    comp_enclosed: bool,
    /// Whether every border of the component meets solid matter.
    comp_walled: bool,
    /// Whether some border of the component meets a wall from behind.
    comp_back_face: bool,
    /// The disc check, until erosion ends.
    footprint: Option<FootprintCheck>,
    /// Assigned region ID per walkable span (`NO_SPAN` if unassigned/dead).
    pub region_ids: ChunkVec<u32>,
    region_sizes: ChunkVec<u32>,
    phase: Phase,
    work_done: u64,
    estimated_total: u64,
}

impl ClearanceAndRegionsJob {
    /// Prepare hollow-island filtering, radius erosion and region labelling over `grid`.
    pub fn new(grid: WalkGrid, settings: GroundSettingsQ, limits: BakeLimits) -> Result<Self, BakeError> {
        let n = grid.spans.len();
        let footprint = FootprintCheck::new(settings, limits, grid.memory_bytes_estimate())?;
        let erode_units = (footprint.disc_cells() / 128).max(1);

        let est = (n as u64).saturating_mul(4u64.saturating_add(erode_units)).max(1);
        Ok(Self {
            settings,
            limits,
            grid: Some(grid),
            queue: ChunkVec::new(),
            head: 0,
            comp_enclosed: false,
            comp_walled: false,
            comp_back_face: false,
            footprint: Some(footprint),
            region_ids: ChunkVec::new(),
            region_sizes: ChunkVec::new(),
            phase: Phase::Initialize { cursor: 0 },
            work_done: 0,
            estimated_total: est,
        })
    }

    /// Start the queue of a new component at `seed`, once [`ChunkVec::clear_keep_one`] emptied it.
    fn start_component(&mut self, seed: usize) -> Result<(), BakeError> {
        self.head = 0;
        let bytes = self.memory_bytes_estimate();
        self.queue.push(seed as u32, bytes, self.limits)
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
        let lists = self.queue.memory_bytes() + self.region_ids.memory_bytes() + self.region_sizes.memory_bytes();
        let footprint = if self.footprint.is_some() { FootprintCheck::bytes(self.settings) } else { 0 };
        base.saturating_add(lists).saturating_add(footprint)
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
                    let bytes = self.memory_bytes_estimate();
                    self.region_ids.push(NO_SPAN, bytes, self.limits)?;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::Initialize { cursor: cursor + 1 };
                }
                Phase::HollowScan { mut cursor } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if cursor >= wg.spans.len() {
                        self.phase = Phase::Erode { cursor: 0, started: false };
                        continue;
                    }
                    if wg.spans[cursor].alive() && !wg.spans[cursor].has(VISITED) {
                        // The queue of the component before is freed one chunk a unit.
                        if !self.queue.clear_keep_one() {
                            self.work_done += 1;
                            remaining -= 1;
                            self.phase = Phase::HollowScan { cursor };
                            continue;
                        }
                        wg.spans[cursor].set(VISITED, true);
                        self.start_component(cursor)?;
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
                    if self.head >= self.queue.len() {
                        self.phase = if self.comp_enclosed && self.comp_walled && self.comp_back_face {
                            Phase::HollowApply { scan_cursor, index: 0 }
                        } else {
                            Phase::HollowScan { cursor: scan_cursor }
                        };
                        continue;
                    }
                    let u = self.queue[self.head];
                    self.head += 1;
                    let other = self.memory_bytes_estimate() - self.queue.memory_bytes();
                    let wg = self.grid.as_mut().expect("walk grid present");
                    let su = wg.spans[u as usize];
                    // A floor inside a closed solid: every span is enclosed, every border meets
                    // solid matter, and some border meets a wall from behind.
                    self.comp_enclosed &= su.enclosed();
                    for dir in 0..4 {
                        let nb = su.neighbors[dir];
                        if nb == NO_SPAN {
                            if self.comp_enclosed && self.comp_walled {
                                self.comp_walled &= su.border & (1 << dir) != 0;
                                self.comp_back_face |= su.border & (1 << (4 + dir)) != 0;
                            }
                        } else if wg.spans[nb as usize].alive() && !wg.spans[nb as usize].has(VISITED) {
                            wg.spans[nb as usize].set(VISITED, true);
                            let bytes = other + self.queue.memory_bytes();
                            self.queue.push(nb, bytes, self.limits)?;
                        }
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::HollowBfs { scan_cursor };
                }
                Phase::HollowApply { scan_cursor, index } => {
                    if index >= self.queue.len() {
                        self.phase = Phase::HollowScan { cursor: scan_cursor };
                        continue;
                    }
                    let wg = self.grid.as_mut().expect("walk grid present");
                    wg.spans[self.queue[index] as usize].remove();
                    wg.hollow_removed += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::HollowApply { scan_cursor, index: index + 1 };
                }
                Phase::Erode { mut cursor, mut started } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if cursor >= wg.spans.len() {
                        self.footprint = None;
                        self.phase = Phase::ErodeApply { cursor: 0 };
                        continue;
                    }
                    if wg.spans[cursor].alive() {
                        let check = self.footprint.as_mut().expect("footprint check during erosion");
                        if !started {
                            check.begin(cursor as u32);
                            started = true;
                        }
                        if let Some(eroded) = check.step(wg) {
                            wg.spans[cursor].set(ERODED, eroded);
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
                    if wg.spans[cursor].has(ERODED) && wg.spans[cursor].alive() {
                        wg.spans[cursor].set(ALIVE, false);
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
                        self.phase = if self.settings.min_region_cells > 0 { Phase::RegionApply { cursor: 0 } } else { Phase::Release };
                        continue;
                    }
                    if wg.spans[cursor].alive() && self.region_ids[cursor] == NO_SPAN {
                        if !self.queue.clear_keep_one() {
                            self.work_done += 1;
                            remaining -= 1;
                            self.phase = Phase::RegionScan { cursor };
                            continue;
                        }
                        let rid = self.region_sizes.len() as u32;
                        self.region_ids[cursor] = rid;
                        let bytes = self.memory_bytes_estimate();
                        self.region_sizes.push(0, bytes, self.limits)?;
                        self.start_component(cursor)?;
                        self.phase = Phase::RegionBfs { scan_cursor: cursor + 1, region_id: rid };
                    } else {
                        cursor += 1;
                        self.phase = Phase::RegionScan { cursor };
                    }
                    self.work_done += 1;
                    remaining -= 1;
                }
                Phase::RegionBfs { scan_cursor, region_id } => {
                    if self.head >= self.queue.len() {
                        self.phase = Phase::RegionScan { cursor: scan_cursor };
                        continue;
                    }
                    let u = self.queue[self.head];
                    self.head += 1;
                    let other = self.memory_bytes_estimate() - self.queue.memory_bytes();
                    let wg = self.grid.as_ref().expect("walk grid present");
                    self.region_sizes[region_id as usize] += 1;
                    let su = wg.spans[u as usize];
                    for dir in 0..4 {
                        let nb = su.neighbors[dir];
                        if nb != NO_SPAN && wg.spans[nb as usize].alive() && self.region_ids[nb as usize] == NO_SPAN {
                            self.region_ids[nb as usize] = region_id;
                            let bytes = other + self.queue.memory_bytes();
                            self.queue.push(nb, bytes, self.limits)?;
                        }
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::RegionBfs { scan_cursor, region_id };
                }
                Phase::RegionApply { mut cursor } => {
                    let wg = self.grid.as_mut().expect("walk grid present");
                    if cursor >= wg.spans.len() {
                        self.phase = Phase::Release;
                        continue;
                    }
                    let rid = self.region_ids[cursor];
                    if rid != NO_SPAN && wg.spans[cursor].alive() && self.region_sizes[rid as usize] < self.settings.min_region_cells {
                        wg.spans[cursor].set(ALIVE, false);
                        self.region_ids[cursor] = NO_SPAN;
                        wg.small_region_removed += 1;
                    }
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::RegionApply { cursor };
                }
                Phase::Release => {
                    if self.queue.release_step() && self.region_sizes.release_step() {
                        self.phase = Phase::Done;
                        return Ok(true);
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::Release;
                }
                Phase::Done => return Ok(true),
            }
        }
        Ok(false)
    }

    /// Consume the finished job into `(WalkGrid, region_ids)`.
    pub fn finish(mut self) -> (WalkGrid, ChunkVec<u32>) {
        (self.grid.take().expect("walk grid finished"), std::mem::take(&mut self.region_ids))
    }
}
