//! Incremental weighted A* path search with admissible Dijkstra fallback and partial paths.

use crate::config::{DEFAULT_MAX_STATES, RequestPriority, WorkBudget};
use crate::error::NavError;
use crate::geometry::distance::{dist_ceil_doubled, dist_floor_doubled, dist_sq_qpoint};
use crate::graph::mesh::{NavMesh, NavSnapshot};
use crate::graph::overlay::{NavOverlay, effective_area_cost_q8, effective_transition_cost};
use crate::ids::{FilterId, MapId, RegionId, RegionRef};
use crate::query::filter::NavFilter;
use crate::query::funnel::FunnelState;
use crate::query::heap::{HeapKey, NOT_IN_HEAP};
use crate::query::nearest::{NearestState, project_region_unbounded};
use crate::query::path::{NavPath, PartialReason, PathOutcome, PathPoint};
use crate::query::scratch::{CorridorStep, GOAL_TID, NO_PARENT, START_TID, SearchNode, SearchScratch};
use crate::units::{NavExtent, NavPoint, Q2Point, QPoint};

/// Pathfinding request parameters for both low-level [`NavSearch`] and future runtime schedulers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathQuery {
    /// Target map handle (`MapId::INVALID` for standalone low-level mesh queries).
    pub map: MapId,
    /// Starting world-space position.
    pub start: NavPoint,
    /// Desired destination world-space position.
    pub goal: NavPoint,
    /// Filter handle used by the runtime scheduler (ignored by low-level [`NavSearch::begin`]).
    pub filter: FilterId,
    /// Search extent for projecting `start`.
    pub start_extent: NavExtent,
    /// Search extent for projecting `goal`.
    pub goal_extent: NavExtent,
    /// Return the closest reachable partial path when disconnected, goal-outside or limit-hit.
    pub allow_partial: bool,
    /// Allow returning a partial path that makes zero progress beyond the start position.
    pub allow_zero_progress_partial: bool,
    /// Optional preferred region for disambiguating stacked 3D layers at `start`.
    pub start_region_hint: Option<RegionId>,
    /// Optional preferred region for disambiguating stacked 3D layers at `goal`.
    pub goal_region_hint: Option<RegionId>,
    /// Hard upper bound on discovered states for this request.
    pub max_states: u32,
    /// Scheduling priority category.
    pub priority: RequestPriority,
    /// Stable caller/owner identifier for fairness and diagnostics.
    pub owner: u64,
}

impl PathQuery {
    /// Build a complete-path query using symmetric start and goal extents and default limits.
    pub fn new(map: MapId, start: NavPoint, goal: NavPoint, filter: FilterId, extent: NavExtent) -> Self {
        Self {
            map,
            start,
            goal,
            filter,
            start_extent: extent,
            goal_extent: extent,
            allow_partial: false,
            allow_zero_progress_partial: false,
            start_region_hint: None,
            goal_region_hint: None,
            max_states: DEFAULT_MAX_STATES,
            priority: RequestPriority::Normal,
            owner: 0,
        }
    }
}

/// Progress indicator returned by [`NavSearch::advance`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchProgress {
    /// Work budget exhausted before reaching a terminal result; call `advance` again.
    Pending,
    /// Search finished; call [`NavSearch::finish`] or [`NavSearch::finish_into`].
    Done,
}

#[derive(Clone, Copy, Debug)]
struct PartialBest {
    dist_sq: u128,
    region: u32,
    incoming_tid: u32,
    slot: u32,
    endpoint: QPoint,
    total_cost: u64,
}

#[derive(Clone, Copy, Debug)]
enum SearchPhase {
    ProjectStart(NearestState),
    ProjectGoal(NearestState),
    PrepareHeuristic { cursor: usize },
    InitStart,
    Searching { expanding_slot: Option<u32>, edge_cursor: usize, goal_edge_done: bool },
    Reconstructing { cursor_slot: u32, reversed: bool },
    Smoothing(FunnelState),
    Finalizing,
    Done,
}

/// Incremental, budget-bounded weighted A* search with funnel smoothing and zero allocations per query.
pub struct NavSearch {
    snapshot: NavSnapshot,
    query: PathQuery,
    filter: NavFilter,
    scratch: SearchScratch,
    phase: SearchPhase,
    start_region: u32,
    start_q: QPoint,
    goal_region: Option<u32>,
    goal_is_blocked: bool,
    goal_q: QPoint,
    goal_q2: Q2Point,
    min_w: u64,
    use_zero_heuristic: bool,
    effective_max_states: usize,
    outcome: PathOutcome,
    reached_pt_q: QPoint,
    graph_cost: u64,
    best_partial: Option<PartialBest>,
}

impl NavSearch {
    /// Validate that inputs are consistent and initialize an incremental search reusing `scratch`.
    ///
    /// On error, returns `scratch` alongside the [`NavError`] so pooling callers never lose buffers.
    #[allow(clippy::result_large_err)] // Returning scratch inline avoids heap allocation on error.
    pub fn try_begin(
        snapshot: NavSnapshot,
        query: PathQuery,
        filter: NavFilter,
        mut scratch: SearchScratch,
    ) -> Result<Self, (NavError, SearchScratch)> {
        let mesh = snapshot.mesh();
        let mode = mesh.mode();
        let init_check = (|| -> Result<QPoint, NavError> {
            filter.validate()?;
            query.start_extent.validate()?;
            query.goal_extent.validate()?;
            if query.max_states == 0 {
                return Err(NavError::InvalidArgument);
            }
            if !query.start.matches_mode(mode) || !query.goal.matches_mode(mode) {
                return Err(NavError::WrongDimension);
            }
            // Validate coordinates early (even if goal is outside extent, non-finite/out-of-range fails).
            let _start_q = mesh.quantizer().quantize_point(mode, query.start)?;
            mesh.quantizer().quantize_point(mode, query.goal)
        })();
        let goal_q = match init_check {
            Ok(g) => g,
            Err(e) => return Err((e, scratch)),
        };

        scratch.clear();
        let proj_start = match NearestState::init(mesh, query.start, query.start_extent, query.start_region_hint, &mut scratch.bvh_stack) {
            Ok(s) => s,
            Err(e) => return Err((e, scratch)),
        };
        let effective_max_states = (query.max_states as usize).min(scratch.state_capacity());

        Ok(Self {
            snapshot,
            query,
            filter,
            scratch,
            phase: SearchPhase::ProjectStart(proj_start),
            start_region: 0,
            start_q: QPoint::default(),
            goal_region: None,
            goal_is_blocked: false,
            goal_q,
            goal_q2: goal_q.to_doubled(),
            min_w: 0,
            use_zero_heuristic: false,
            effective_max_states,
            outcome: PathOutcome::Complete,
            reached_pt_q: goal_q,
            graph_cost: 0,
            best_partial: None,
        })
    }

    /// Validate inputs and initialize an incremental search reusing `scratch`.
    pub fn begin(snapshot: NavSnapshot, query: PathQuery, filter: NavFilter, scratch: SearchScratch) -> Result<Self, NavError> {
        Self::try_begin(snapshot, query, filter, scratch).map_err(|(err, _)| err)
    }

    /// Execute up to `work.remaining()` deterministic work units.
    pub fn advance(&mut self, work: &mut WorkBudget) -> Result<SearchProgress, NavError> {
        let mesh = self.snapshot.mesh();
        let overlay = self.snapshot.overlay();
        let mode = mesh.mode();

        loop {
            match self.phase {
                SearchPhase::ProjectStart(mut nearest) => {
                    let done = nearest.step(mesh, overlay, true, &self.filter, &mut self.scratch.bvh_stack, work)?;
                    if !done {
                        self.phase = SearchPhase::ProjectStart(nearest);
                        return Ok(SearchProgress::Pending);
                    }
                    let Some((rid, pt, _)) = nearest.best() else {
                        return Err(NavError::StartOutside);
                    };
                    self.start_region = rid;
                    self.start_q = pt;
                    let proj_goal = NearestState::init(
                        mesh,
                        self.query.goal,
                        self.query.goal_extent,
                        self.query.goal_region_hint,
                        &mut self.scratch.bvh_stack,
                    )?;
                    self.phase = SearchPhase::ProjectGoal(proj_goal);
                }
                SearchPhase::ProjectGoal(mut nearest) => {
                    let done = nearest.step(mesh, overlay, true, &self.filter, &mut self.scratch.bvh_stack, work)?;
                    if !done {
                        self.phase = SearchPhase::ProjectGoal(nearest);
                        return Ok(SearchProgress::Pending);
                    }
                    if let Some((rid, pt, _)) = nearest.best() {
                        if overlay.is_some_and(|ov| ov.is_region_blocked(rid)) {
                            // Treat a goal inside a blocked region identically to an unreachable goal.
                            self.goal_region = None;
                            self.goal_is_blocked = true;
                            self.goal_q = pt;
                            self.goal_q2 = pt.to_doubled();
                            self.use_zero_heuristic = true;
                        } else {
                            self.goal_region = Some(rid);
                            self.goal_is_blocked = false;
                            self.goal_q = pt;
                            self.goal_q2 = pt.to_doubled();
                            self.reached_pt_q = pt;
                        }
                    } else if self.query.allow_partial {
                        self.goal_region = None;
                        self.goal_is_blocked = false;
                        self.use_zero_heuristic = true;
                    } else {
                        return Err(NavError::GoalOutside);
                    }
                    let Some(min_w) = self.filter.min_allowed_area_cost(mesh.present_areas_mask()) else {
                        return Err(NavError::NoPath);
                    };
                    self.min_w = u64::from(min_w);
                    self.phase = SearchPhase::PrepareHeuristic { cursor: 0 };
                }
                SearchPhase::PrepareHeuristic { mut cursor } => {
                    if self.use_zero_heuristic {
                        self.phase = SearchPhase::InitStart;
                        continue;
                    }
                    let shortcuts = mesh.shortcut_links();
                    while cursor < shortcuts.len() {
                        if !work.consume(1) {
                            self.phase = SearchPhase::PrepareHeuristic { cursor };
                            return Ok(SearchProgress::Pending);
                        }
                        let tid = shortcuts[cursor];
                        cursor += 1;
                        let t = &mesh.transitions()[tid as usize];
                        let to_area = mesh.regions()[t.to as usize].area;
                        if !self.filter.allows_transition_with_overlay(t, to_area, overlay) {
                            continue;
                        }
                        let d_floor = dist_floor_doubled(mode, t.exit_point, t.arrival_point)?;
                        let lower_bound = d_floor.checked_mul(self.min_w).ok_or(NavError::Limit)?;
                        if t.traversal_cost < lower_bound {
                            self.use_zero_heuristic = true;
                            break;
                        }
                    }
                    self.phase = SearchPhase::InitStart;
                }
                SearchPhase::InitStart => {
                    if !work.consume(1) {
                        return Ok(SearchProgress::Pending);
                    }
                    let start_key = mesh.transition_count() as u32;
                    let start_q2 = self.start_q.to_doubled();
                    let h = if self.use_zero_heuristic || self.goal_region.is_none() {
                        0
                    } else {
                        dist_floor_doubled(mode, start_q2, self.goal_q2)?.checked_mul(self.min_w).ok_or(NavError::Limit)?
                    };
                    let start_slot = self.scratch.alloc_state(SearchNode {
                        state_key: start_key,
                        region: self.start_region,
                        entry: start_q2,
                        g_cost: 0,
                        h_cost: h,
                        f_cost: h,
                        parent_slot: NO_PARENT,
                        incoming_tid: START_TID,
                        closed: false,
                    })?;
                    self.scratch.heap.push(
                        start_slot,
                        HeapKey { f_cost: h, h_cost: h, g_cost: 0, region_id: self.start_region, incoming_tid: START_TID },
                        &mut self.scratch.heap_pos,
                    )?;
                    record_partial_candidate(
                        mesh,
                        overlay,
                        &self.filter,
                        self.query.allow_partial,
                        self.goal_q,
                        &self.scratch,
                        &mut self.best_partial,
                        start_slot,
                    )?;
                    self.phase = SearchPhase::Searching { expanding_slot: None, edge_cursor: 0, goal_edge_done: false };
                }
                SearchPhase::Searching { expanding_slot, mut edge_cursor, mut goal_edge_done } => {
                    let goal_key = (mesh.transition_count() + 1) as u32;
                    let slot = match expanding_slot {
                        Some(s) => s,
                        None => {
                            if !work.consume(1) {
                                return Ok(SearchProgress::Pending);
                            }
                            let Some((popped_slot, _)) = self.scratch.heap.pop(&mut self.scratch.heap_pos) else {
                                // Heap exhausted without popping goal.
                                let reason = if self.goal_region.is_none() && !self.goal_is_blocked {
                                    PartialReason::GoalOutside
                                } else {
                                    PartialReason::Unreachable
                                };
                                return self.enter_partial_or_err(reason, NavError::NoPath);
                            };
                            let node = self.scratch.nodes[popped_slot as usize];
                            if node.state_key == goal_key {
                                self.outcome = PathOutcome::Complete;
                                self.reached_pt_q = self.goal_q;
                                self.graph_cost = node.g_cost;
                                self.phase = SearchPhase::Reconstructing { cursor_slot: node.parent_slot, reversed: false };
                                continue;
                            }
                            self.scratch.nodes[popped_slot as usize].closed = true;
                            edge_cursor = 0;
                            goal_edge_done = false;
                            popped_slot
                        }
                    };

                    let node = self.scratch.nodes[slot as usize];
                    let region = &mesh.regions()[node.region as usize];

                    // Synthetic goal transition from `node.entry` to `goal_q2`.
                    if !goal_edge_done && self.goal_region == Some(node.region) {
                        if !work.consume(1) {
                            self.phase = SearchPhase::Searching { expanding_slot: Some(slot), edge_cursor, goal_edge_done };
                            return Ok(SearchProgress::Pending);
                        }
                        goal_edge_done = true;
                        let eff_w = effective_area_cost_q8(
                            self.filter.area_cost(region.area),
                            overlay.map_or(256, |ov| ov.region_cost_q8(node.region)),
                        )?;
                        let step_cost = edge_cost(mode, node.entry, self.goal_q2, eff_w)?;
                        let new_g = node.g_cost.checked_add(step_cost).ok_or(NavError::Limit)?;
                        let hit_limit = relax_state(
                            &mut self.scratch,
                            self.effective_max_states,
                            goal_key,
                            node.region,
                            self.goal_q2,
                            new_g,
                            0,
                            slot,
                            GOAL_TID,
                        )?;
                        if hit_limit {
                            return self.enter_partial_or_err(PartialReason::SearchLimit, NavError::SearchLimit);
                        }
                    }

                    // Outgoing canonical transitions.
                    let outgoing = mesh.region_transitions(region);
                    while edge_cursor < outgoing.len() {
                        if !work.consume(1) {
                            self.phase = SearchPhase::Searching { expanding_slot: Some(slot), edge_cursor, goal_edge_done };
                            return Ok(SearchProgress::Pending);
                        }
                        let t = &outgoing[edge_cursor];
                        edge_cursor += 1;
                        let to_r = &mesh.regions()[t.to as usize];
                        if !self.filter.allows_transition_with_overlay(t, to_r.area, overlay) {
                            continue;
                        }
                        let eff_w = effective_area_cost_q8(
                            self.filter.area_cost(region.area),
                            overlay.map_or(256, |ov| ov.region_cost_q8(node.region)),
                        )?;
                        let inside_cost = edge_cost(mode, node.entry, t.exit_point, eff_w)?;
                        let t_cost = effective_transition_cost(t.traversal_cost, overlay.map_or(256, |ov| ov.transition_cost_q8(t.id)))?;
                        let new_g = node.g_cost.checked_add(inside_cost).and_then(|v| v.checked_add(t_cost)).ok_or(NavError::Limit)?;
                        let h = if self.use_zero_heuristic || self.goal_region.is_none() {
                            0
                        } else {
                            dist_floor_doubled(mode, t.arrival_point, self.goal_q2)?.checked_mul(self.min_w).ok_or(NavError::Limit)?
                        };
                        let state_key = t.id;
                        let prev_len = self.scratch.nodes.len();
                        let hit_limit = relax_state(
                            &mut self.scratch,
                            self.effective_max_states,
                            state_key,
                            t.to,
                            t.arrival_point,
                            new_g,
                            h,
                            slot,
                            t.id,
                        )?;
                        if hit_limit {
                            return self.enter_partial_or_err(PartialReason::SearchLimit, NavError::SearchLimit);
                        }
                        if self.query.allow_partial
                            && let Some(new_slot) = self.scratch.lookup_state(state_key)
                            && (self.scratch.nodes.len() > prev_len || self.scratch.nodes[new_slot as usize].g_cost == new_g)
                        {
                            record_partial_candidate(
                                mesh,
                                overlay,
                                &self.filter,
                                self.query.allow_partial,
                                self.goal_q,
                                &self.scratch,
                                &mut self.best_partial,
                                new_slot,
                            )?;
                        }
                    }
                    self.phase = SearchPhase::Searching { expanding_slot: None, edge_cursor: 0, goal_edge_done: false };
                }
                SearchPhase::Reconstructing { mut cursor_slot, reversed } => {
                    if reversed {
                        if !work.consume(1) {
                            return Ok(SearchProgress::Pending);
                        }
                        // Populate RegionRef corridor and deduplicated traversed tile indices.
                        self.scratch.corridor_refs.clear();
                        self.scratch.traversed_tiles.clear();
                        let map_id = mesh.map_id();
                        let rev = mesh.revision() as u32;
                        for step in &self.scratch.corridor_steps {
                            let r = &mesh.regions()[step.region as usize];
                            let rr = RegionRef::new(map_id, r.tile, rev, r.id);
                            if self.scratch.corridor_refs.len() == self.scratch.corridor_refs.capacity() {
                                return Err(NavError::Limit);
                            }
                            self.scratch.corridor_refs.push(rr);
                            if self.scratch.traversed_tiles.last().copied() != Some(r.tile) {
                                if self.scratch.traversed_tiles.len() == self.scratch.traversed_tiles.capacity() {
                                    return Err(NavError::Limit);
                                }
                                self.scratch.traversed_tiles.push(r.tile);
                            }
                        }
                        let funnel = FunnelState::new(self.start_q, self.reached_pt_q);
                        self.phase = SearchPhase::Smoothing(funnel);
                    } else {
                        while cursor_slot != NO_PARENT {
                            if !work.consume(1) {
                                self.phase = SearchPhase::Reconstructing { cursor_slot, reversed: false };
                                return Ok(SearchProgress::Pending);
                            }
                            let n = self.scratch.nodes[cursor_slot as usize];
                            self.scratch.push_corridor_step(CorridorStep {
                                region: n.region,
                                incoming_tid: n.incoming_tid,
                                arrival: n.entry,
                            })?;
                            cursor_slot = n.parent_slot;
                        }
                        self.scratch.corridor_steps.reverse();
                        self.phase = SearchPhase::Reconstructing { cursor_slot: NO_PARENT, reversed: true };
                    }
                }
                SearchPhase::Smoothing(mut funnel) => {
                    let done = funnel.step(mesh, &mut self.scratch, work)?;
                    if !done {
                        self.phase = SearchPhase::Smoothing(funnel);
                        return Ok(SearchProgress::Pending);
                    }
                    self.phase = SearchPhase::Finalizing;
                }
                SearchPhase::Finalizing => {
                    if !work.consume(1) {
                        return Ok(SearchProgress::Pending);
                    }
                    self.phase = SearchPhase::Done;
                    return Ok(SearchProgress::Done);
                }
                SearchPhase::Done => return Ok(SearchProgress::Done),
            }
        }
    }

    fn enter_partial_or_err(&mut self, reason: PartialReason, err: NavError) -> Result<SearchProgress, NavError> {
        if !self.query.allow_partial {
            return Err(err);
        }
        let Some(best) = self.best_partial else {
            return Err(NavError::NoPath);
        };
        let zero_progress = best.region == self.start_region && best.endpoint == self.start_q && best.incoming_tid == START_TID;
        if zero_progress && !self.query.allow_zero_progress_partial {
            return Err(NavError::NoPath);
        }
        self.outcome = PathOutcome::Partial(reason);
        self.reached_pt_q = best.endpoint;
        self.graph_cost = best.total_cost;
        self.phase = SearchPhase::Reconstructing { cursor_slot: best.slot, reversed: false };
        Ok(SearchProgress::Pending)
    }

    /// Consume the finished search and write its result into a newly allocated [`NavPath`].
    pub fn finish(self) -> Result<(NavPath, SearchScratch), NavError> {
        let mut path =
            NavPath::with_capacity(self.scratch.raw_points.len(), self.scratch.corridor_refs.len(), self.scratch.pending_actions.len());
        let scratch = self.finish_into(&mut path)?;
        Ok((path, scratch))
    }

    /// Consume the finished search and write its result into `out`, returning `scratch` even on error.
    ///
    /// Returns `Err((NavError::Limit, scratch))` if `out` lacks capacity; performs zero heap
    /// allocations when `out` was pre-allocated with sufficient capacity.
    #[allow(clippy::result_large_err)] // Returning scratch inline avoids heap allocation on error.
    pub fn try_finish_into(self, out: &mut NavPath) -> Result<SearchScratch, (NavError, SearchScratch)> {
        if !matches!(self.phase, SearchPhase::Done) {
            return Err((NavError::NotReady, self.scratch));
        }
        let mesh = self.snapshot.mesh();
        let mode = mesh.mode();
        let q = mesh.quantizer();
        out.clear();
        out.map = mesh.map_id();
        out.revision = mesh.revision();
        out.outcome = self.outcome;
        out.requested_goal = self.query.goal;
        out.reached_goal = q.dequantize_point(mode, self.reached_pt_q);
        out.graph_cost = self.graph_cost;

        let copy = (|| -> Result<(), NavError> {
            for &rp in &self.scratch.raw_points {
                out.push_point_checked(PathPoint { position: q.dequantize_point(mode, rp.pos), area: rp.area, action: rp.action }, false)?;
                out.push_point_corridor_idx_checked(rp.corridor_idx, false)?;
            }
            for (idx, &rr) in self.scratch.corridor_refs.iter().enumerate() {
                out.push_corridor_checked(rr, false)?;
                let tid = self.scratch.corridor_steps.get(idx).map_or(START_TID, |cs| cs.incoming_tid);
                out.push_corridor_tid_checked(tid, false)?;
            }
            for &pa in &self.scratch.pending_actions {
                out.push_action_checked(pa.to_path_action(mode, q), false)?;
            }
            for &tile in &self.scratch.traversed_tiles {
                out.push_tile_checked(tile, false)?;
            }
            for &link_id in &self.scratch.traversed_links {
                out.push_link_checked(link_id, false)?;
            }
            Ok(())
        })();
        if let Err(err) = copy {
            out.clear();
            return Err((err, self.scratch));
        }
        out.recompute_length();
        Ok(self.scratch)
    }

    /// Consume the finished search and write its result into a caller-owned reusable [`NavPath`].
    ///
    /// Returns `Err(NavError::Limit)` if `out` lacks capacity; performs zero heap allocations when
    /// `out` was pre-allocated with sufficient capacity.
    pub fn finish_into(self, out: &mut NavPath) -> Result<SearchScratch, NavError> {
        self.try_finish_into(out).map_err(|(err, _)| err)
    }

    /// Abort the search and reclaim its reusable [`SearchScratch`] without allocation.
    pub fn cancel(self) -> SearchScratch {
        self.scratch
    }

    /// Borrow the immutable map snapshot this search runs against.
    pub fn snapshot(&self) -> &NavSnapshot {
        &self.snapshot
    }

    /// Borrow the path query being solved.
    pub const fn query(&self) -> &PathQuery {
        &self.query
    }

    /// Read-only view of discovered search nodes for headless debug extraction.
    pub(crate) fn debug_nodes(&self) -> &[SearchNode] {
        &self.scratch.nodes
    }

    /// Returns `true` when `slot` is currently in the open frontier heap.
    pub(crate) fn debug_is_frontier(&self, slot: usize) -> bool {
        self.scratch.heap_pos.get(slot).is_some_and(|&p| p != NOT_IN_HEAP)
    }
}

/// Checked integer edge cost `⌈‖a - b‖⌉ × area_cost_q8` in doubled quanta.
fn edge_cost(mode: crate::units::NavMode, a: Q2Point, b: Q2Point, area_cost_q8: u64) -> Result<u64, NavError> {
    if a == b {
        return Ok(0);
    }
    let d = dist_ceil_doubled(mode, a, b)?;
    d.checked_mul(area_cost_q8).ok_or(NavError::Limit)
}

/// Explicitly named blocking search helper for offline tools, benchmarks and unit tests.
///
/// Writes into reusable `out` without allocating when `scratch` and `out` have sufficient capacity.
pub fn find_path_blocking(
    snapshot: NavSnapshot,
    query: PathQuery,
    filter: NavFilter,
    scratch: SearchScratch,
    out: &mut NavPath,
) -> Result<SearchScratch, NavError> {
    let mut search = NavSearch::begin(snapshot, query, filter, scratch)?;
    let mut budget = WorkBudget::unlimited();
    loop {
        if search.advance(&mut budget)? == SearchProgress::Done {
            return search.finish_into(out);
        }
    }
}

fn relax_state(
    scratch: &mut SearchScratch,
    effective_max_states: usize,
    state_key: u32,
    region: u32,
    entry: Q2Point,
    new_g: u64,
    h: u64,
    parent_slot: u32,
    incoming_tid: u32,
) -> Result<bool, NavError> {
    let new_f = new_g.checked_add(h).ok_or(NavError::Limit)?;
    let key = HeapKey { f_cost: new_f, h_cost: h, g_cost: new_g, region_id: region, incoming_tid };

    if let Some(existing_slot) = scratch.lookup_state(state_key) {
        let existing = &mut scratch.nodes[existing_slot as usize];
        // Strict improvement only: keep original predecessor on equal cost.
        if new_g >= existing.g_cost {
            return Ok(false);
        }
        existing.g_cost = new_g;
        existing.h_cost = h;
        existing.f_cost = new_f;
        existing.parent_slot = parent_slot;
        let pos = scratch.heap_pos[existing_slot as usize];
        if pos == NOT_IN_HEAP {
            existing.closed = false;
            scratch.heap.push(existing_slot, key, &mut scratch.heap_pos)?;
        } else {
            scratch.heap.decrease_key(pos as usize, key, &mut scratch.heap_pos);
        }
        return Ok(false);
    }

    if scratch.nodes.len() >= effective_max_states {
        return Ok(true);
    }
    let slot = scratch.alloc_state(SearchNode {
        state_key,
        region,
        entry,
        g_cost: new_g,
        h_cost: h,
        f_cost: new_f,
        parent_slot,
        incoming_tid,
        closed: false,
    })?;
    scratch.heap.push(slot, key, &mut scratch.heap_pos)?;
    Ok(false)
}

fn record_partial_candidate(
    mesh: &NavMesh,
    overlay: Option<&NavOverlay>,
    filter: &NavFilter,
    allow_partial: bool,
    goal_q: QPoint,
    scratch: &SearchScratch,
    best_partial: &mut Option<PartialBest>,
    slot: u32,
) -> Result<(), NavError> {
    if !allow_partial {
        return Ok(());
    }
    let node = scratch.nodes[slot as usize];
    if overlay.is_some_and(|ov| ov.is_region_blocked(node.region)) {
        return Ok(());
    }
    let Some(endpoint) = project_region_unbounded(mesh, node.region, goal_q) else {
        return Ok(());
    };
    let d2 = dist_sq_qpoint(mesh.mode(), endpoint, goal_q);
    let region_area = mesh.regions()[node.region as usize].area;
    let eff_w = effective_area_cost_q8(filter.area_cost(region_area), overlay.map_or(256, |ov| ov.region_cost_q8(node.region)))?;
    let tail_cost = edge_cost(mesh.mode(), node.entry, endpoint.to_doubled(), eff_w)?;
    let total_cost = node.g_cost.checked_add(tail_cost).ok_or(NavError::Limit)?;
    let candidate_key = (d2, total_cost, node.region, node.incoming_tid);
    let better = match *best_partial {
        None => true,
        Some(prev) => candidate_key < (prev.dist_sq, prev.total_cost, prev.region, prev.incoming_tid),
    };
    if better {
        *best_partial = Some(PartialBest { dist_sq: d2, region: node.region, incoming_tid: node.incoming_tid, slot, endpoint, total_cost });
    }
    Ok(())
}
