//! [`NavCarving`] resource and deterministic fixed-tick carving lifecycle manager.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use efeengine_core::prelude::Ctx;

use crate::bake::input::BakeInput;
use crate::bake::job_types::{BakeRequest, BakeTarget, BuildStatus};
use crate::bake::jobs::NavBuilds;
use crate::bake::types::{BakeConfig, BakeError, BakeLimits};
use crate::carve::source::{CarveSource, carved_job, register_source_checked};
use crate::error::NavError;
use crate::ids::{BakeId, MapId, ObstacleId};
use crate::runtime::changes::{CarvePublishMeta, MapSourceKey};
use crate::runtime::overlay::same_carve_geometry;
use crate::runtime::overlay_geom::{ObstacleEffect, ObstacleShape};
use crate::runtime::scheduler::Navigation;

/// Registered name of the `FixedUpdate` obstacle carving system (`order::EARLY + 15`).
pub const CARVE_SYSTEM: &str = "nav_carve";

/// Configuration governing [`NavCarving`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CarveConfig {
    /// Fixed simulation ticks a blocking carve obstacle must stay unchanged before it is carved.
    pub settle_ticks: u32,
    /// Maximum resting carve obstacles included in a single map's carve bake.
    pub max_obstacles_per_map: usize,
}

impl Default for CarveConfig {
    fn default() -> Self {
        Self { settle_ticks: 30, max_obstacles_per_map: 256 }
    }
}

impl CarveConfig {
    /// Validate that `max_obstacles_per_map` is strictly positive.
    pub const fn validate(self) -> Result<(), NavError> {
        if self.max_obstacles_per_map == 0 {
            return Err(NavError::InvalidArgument);
        }
        Ok(())
    }
}

/// High-level background carving state reported per map by [`NavCarving::status`].
///
/// The number of source links dropped during the latest carved bake is exposed by
/// [`NavCarving::dropped_links`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CarveStatus {
    /// No source is registered, or the live mesh already matches all settled carve obstacles.
    Idle,
    /// One or more carve obstacles (or stale carved holes) are waiting for `settle_ticks`.
    Settling,
    /// A low-priority background bake is queued, running or awaiting the next `nav_publish`.
    Baking,
    /// The latest carve attempt failed; obstacles keep acting through the overlay until the set changes.
    Failed(String),
}

#[derive(Clone, Copy, Debug)]
struct CarvedEntry {
    id: ObstacleId,
    shape: ObstacleShape,
    clearance: f32,
}

impl CarvedEntry {
    fn same_geom(self, other: Self) -> bool {
        self.id == other.id && same_carve_geometry((self.shape, self.clearance), (other.shape, other.clearance))
    }
}

fn same_carved_set(a: &[CarvedEntry], b: &[CarvedEntry]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(&x, &y)| x.same_geom(y))
}

struct TrackedObstacle {
    shape: ObstacleShape,
    clearance: f32,
    still_ticks: u32,
}

struct ActiveJob {
    bake_id: BakeId,
    target_set: Vec<CarvedEntry>,
    aborted: Arc<AtomicBool>,
    /// `true` once this job is the replacement for a previously cancelled carve job so constant
    /// churn cannot starve map updates indefinitely.
    uninterruptible: bool,
}

struct MapCarveState {
    source: CarveSource,
    limits: BakeLimits,
    scene_id: Option<u32>,
    game_replace_gen: u64,
    tracked: BTreeMap<ObstacleId, TrackedObstacle>,
    /// Countdown before removing stale holes left by moved or removed obstacles.
    stale_hole_ticks: Option<u32>,
    active_job: Option<ActiveJob>,
    /// Remembered failure so an identical failing obstacle set is not retried continuously.
    failed_set: Option<(Vec<CarvedEntry>, String)>,
    status: CarveStatus,
    dropped_links: u32,
}

impl MapCarveState {
    fn abort_active(&mut self, pending_cancels: &mut Vec<BakeId>) {
        if let Some(job) = self.active_job.take() {
            job.aborted.store(true, Ordering::Release);
            pending_cancels.push(job.bake_id);
        }
    }
}

/// Engine resource managing background carving of resting obstacles into registered map sources.
///
/// Installed only when [`NavigationPlugin::with_carving`](crate::NavigationPlugin::with_carving)
/// is used; without it nothing is allocated and no per-tick work runs.
pub struct NavCarving {
    config: CarveConfig,
    maps: BTreeMap<MapId, MapCarveState>,
    carved_live: BTreeSet<ObstacleId>,
    pending_cancels: Vec<BakeId>,
    /// Input revision of the next bake, over all maps: it never goes back when a source is replaced.
    next_revision: u64,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<NavCarving>();
};

impl Default for NavCarving {
    fn default() -> Self {
        Self::new(CarveConfig::default())
    }
}

impl NavCarving {
    /// Create a carving resource with `config` (panics if invalid; prefer [`try_new`](Self::try_new)).
    pub fn new(config: CarveConfig) -> Self {
        Self::try_new(config).expect("CarveConfig must satisfy CarveConfig::validate")
    }

    /// Create a carving resource, validating `config` without panicking.
    pub fn try_new(config: CarveConfig) -> Result<Self, NavError> {
        config.validate()?;
        Ok(Self { config, maps: BTreeMap::new(), carved_live: BTreeSet::new(), pending_cancels: Vec::new(), next_revision: 1 })
    }

    /// Active carving configuration.
    pub const fn config(&self) -> &CarveConfig {
        &self.config
    }

    /// Register (or replace) the immutable bake source for `map`.
    ///
    /// Already-normalized [`BakeInput`] variants reuse their `Arc` without copying geometry.
    /// Verifies that `input`'s mode, profile and quantizer match the live map in `nav`.
    pub fn register_source(
        &mut self,
        nav: &Navigation,
        map: MapId,
        input: BakeInput,
        config: BakeConfig,
        limits: BakeLimits,
    ) -> Result<(), BakeError> {
        let snap = nav.snapshot(map)?;
        let live_mode = snap.mesh().mode();
        let live_profile = snap.mesh().profile();
        let live_quantizer = snap.mesh().quantizer();
        let source = register_source_checked(input, config, limits, live_mode, live_profile, live_quantizer)?;
        let scene_id = nav.map_scene_id(map)?;
        let game_replace_gen = nav.map_game_replace_gen(map)?;

        if let Some(mut old) = self.maps.remove(&map) {
            old.abort_active(&mut self.pending_cancels);
        }
        let state = MapCarveState {
            source,
            limits,
            scene_id,
            game_replace_gen,
            tracked: BTreeMap::new(),
            stale_hole_ticks: None,
            active_job: None,
            failed_set: None,
            status: CarveStatus::Idle,
            dropped_links: 0,
        };
        self.maps.insert(map, state);
        Ok(())
    }

    /// Remove the registered source for `map` and abort any in-flight carve bake for it.
    pub fn unregister_source(&mut self, map: MapId) {
        if let Some(mut state) = self.maps.remove(&map) {
            state.abort_active(&mut self.pending_cancels);
            self.carved_live.retain(|&oid| !state.tracked.contains_key(&oid));
        }
    }

    /// Return the current carving status for `map` (`Idle` when unregistered).
    pub fn status(&self, map: MapId) -> CarveStatus {
        self.maps.get(&map).map_or(CarveStatus::Idle, |s| s.status.clone())
    }

    /// Number of source links (or ladders in platformer mode) dropped by the latest carved bake of `map`.
    pub fn dropped_links(&self, map: MapId) -> u32 {
        self.maps.get(&map).map_or(0, |s| s.dropped_links)
    }

    /// Returns `true` when no map sources are registered and no cancellations are pending.
    pub fn is_empty(&self) -> bool {
        self.maps.is_empty() && self.pending_cancels.is_empty()
    }

    /// Returns `true` when `obstacle` is currently carved into its map's live mesh (and suppressed
    /// in the overlay).
    pub fn carved(&self, obstacle: ObstacleId) -> bool {
        self.carved_live.contains(&obstacle)
    }

    /// Drop sources and cancel active carve jobs for every map belonging to `scene_id`.
    pub fn handle_scene_unloaded(&mut self, scene_id: u32, builds: &mut NavBuilds) {
        let doomed: Vec<MapId> = self.maps.iter().filter_map(|(&id, s)| (s.scene_id == Some(scene_id)).then_some(id)).collect();
        for map in doomed {
            self.unregister_source(map);
        }
        self.flush_cancels(builds);
    }

    fn flush_cancels(&mut self, builds: &mut NavBuilds) {
        for bake_id in self.pending_cancels.drain(..) {
            let _ = builds.cancel(bake_id);
            let _ = builds.release(bake_id);
        }
    }

    /// Run one deterministic fixed-tick carving step after `nav_publish`.
    ///
    /// Processes maps and obstacles strictly in `(MapId, ObstacleId)` order, updates settle
    /// counters, polls/supersedes active jobs in `builds`, and refreshes [`carved`](Self::carved).
    pub fn tick(&mut self, nav: &mut Navigation, builds: &mut NavBuilds) {
        self.flush_cancels(builds);
        self.carved_live.clear();
        if self.maps.is_empty() {
            return;
        }

        if self.maps.iter().all(|(&map, state)| {
            state.active_job.is_none()
                && state.tracked.is_empty()
                && state.stale_hole_ticks.is_none()
                && state.failed_set.is_none()
                && matches!(state.status, CarveStatus::Idle)
                && nav.map_game_replace_gen(map).ok() == Some(state.game_replace_gen)
                && nav.published_obstacles(map).all(|(_, obs)| !(obs.carve && obs.effect == ObstacleEffect::Block))
                && nav.baked_holes(map).next().is_none()
        }) {
            return;
        }

        let mut drop_maps: Vec<MapId> = Vec::new();
        let map_ids: Vec<MapId> = self.maps.keys().copied().collect();

        for map in map_ids {
            // Drop source if map was removed, unloaded, or replaced by the game itself.
            let Ok(live_gen) = nav.map_game_replace_gen(map) else {
                drop_maps.push(map);
                continue;
            };
            let Some(state) = self.maps.get_mut(&map) else {
                continue;
            };
            if live_gen != state.game_replace_gen {
                drop_maps.push(map);
                continue;
            }

            // 1. Poll any active carve job in `NavBuilds`.
            if let Some(bake_id) = state.active_job.as_ref().map(|j| j.bake_id) {
                match builds.status(bake_id) {
                    Ok(BuildStatus::Published { stats, .. }) => {
                        let _ = builds.release(bake_id);
                        if state.active_job.take().is_some() {
                            state.failed_set = None;
                            state.dropped_links = stats.dropped_links;
                        }
                    }
                    Ok(BuildStatus::Failed(err)) => {
                        let _ = builds.release(bake_id);
                        if let Some(job) = state.active_job.take() {
                            state.failed_set = Some((job.target_set, err.to_string()));
                        }
                    }
                    Ok(BuildStatus::Cancelled | BuildStatus::Superseded) | Err(_) => {
                        let _ = builds.release(bake_id);
                        state.active_job = None;
                    }
                    Ok(BuildStatus::Queued | BuildStatus::Running { .. } | BuildStatus::ReadyToPublish { .. }) => {}
                }
            }

            // 2. Gather live published blocking carve obstacles in deterministic ObstacleId order.
            let current: Vec<CarvedEntry> = nav
                .published_obstacles(map)
                .filter(|(_, obs)| obs.carve && obs.effect == ObstacleEffect::Block)
                .map(|(id, obs)| CarvedEntry { id, shape: obs.shape, clearance: obs.clearance })
                .collect();

            // The holes of the live mesh, also those whose obstacle is gone.
            let baked: Vec<CarvedEntry> = nav.baked_holes(map).map(|(id, shape, clearance)| CarvedEntry { id, shape, clearance }).collect();

            // Sync `carved_live` with the live overlay's baked state.
            for &entry in &current {
                if nav.is_baked_carved(map, entry.id) {
                    self.carved_live.insert(entry.id);
                }
            }

            // 3. Advance per-obstacle settling timers (reset when added or moved).
            let mut next_tracked: BTreeMap<ObstacleId, TrackedObstacle> = BTreeMap::new();
            let mut ready_set: Vec<CarvedEntry> = Vec::new();
            let mut any_settling = false;
            for entry in &current {
                let still_ticks = match state.tracked.get(&entry.id) {
                    Some(prev) if same_carve_geometry((prev.shape, prev.clearance), (entry.shape, entry.clearance)) => {
                        prev.still_ticks.saturating_add(1)
                    }
                    _ => 0,
                };
                // An obstacle that lies in its own hole needs no settling.
                if still_ticks >= self.config.settle_ticks || baked.iter().any(|b| b.same_geom(*entry)) {
                    ready_set.push(*entry);
                } else {
                    any_settling = true;
                }
                next_tracked.insert(entry.id, TrackedObstacle { shape: entry.shape, clearance: entry.clearance, still_ticks });
            }
            state.tracked = next_tracked;

            // Detect whether any baked hole belongs to a removed or moved obstacle.
            let has_stale_hole = baked.iter().any(|hole| !current.iter().any(|cur| cur.same_geom(*hole)));
            let stale_hole_ready = if has_stale_hole {
                let ticks = match state.stale_hole_ticks {
                    Some(t) => t.saturating_add(1),
                    None => 0,
                };
                state.stale_hole_ticks = Some(ticks);
                if ticks < self.config.settle_ticks {
                    any_settling = true;
                    false
                } else {
                    true
                }
            } else {
                state.stale_hole_ticks = None;
                false
            };

            // Determine desired bake set: keep still-baked holes whose obstacle hasn't settled out yet
            // only until `stale_hole_ready` fires (prevents clearing holes before settle_ticks expires).
            let desired_set: Vec<CarvedEntry> = if has_stale_hole && !stale_hole_ready {
                let mut combined = ready_set.clone();
                for hole in &baked {
                    if !current.iter().any(|cur| cur.same_geom(*hole)) && !combined.iter().any(|c| c.id == hole.id) {
                        combined.push(*hole);
                    }
                }
                combined.sort_unstable_by_key(|e| e.id);
                combined
            } else {
                ready_set
            };

            let needs_bake = !same_carved_set(&desired_set, &baked);

            // 4. Enforce superseding / anti-starvation and start/cancel background bake jobs.
            let mut next_uninterruptible = false;
            if let Some(job) = state.active_job.as_ref() {
                if !same_carved_set(&job.target_set, &desired_set) && !job.uninterruptible {
                    // Supersede once immediately; mark the replacement uninterruptible so constant
                    // churn still publishes periodic updates.
                    let bake_id = job.bake_id;
                    job.aborted.store(true, Ordering::Release);
                    let _ = builds.cancel(bake_id);
                    let _ = builds.release(bake_id);
                    state.active_job = None;
                    next_uninterruptible = true;
                } else {
                    state.status = CarveStatus::Baking;
                    continue;
                }
            }

            if !needs_bake {
                state.failed_set = None;
                state.status = if any_settling { CarveStatus::Settling } else { CarveStatus::Idle };
                continue;
            }

            if desired_set.len() > self.config.max_obstacles_per_map {
                let reason = format!("carve obstacle limit exceeded ({} > {})", desired_set.len(), self.config.max_obstacles_per_map);
                state.failed_set = Some((desired_set, reason.clone()));
                state.status = CarveStatus::Failed(reason);
                continue;
            }

            if let Some((ref failed, ref reason)) = state.failed_set
                && same_carved_set(failed, &desired_set)
            {
                state.status = CarveStatus::Failed(reason.clone());
                continue;
            }

            // Submit a new low-priority carve bake.
            let carve_rev = self.next_revision;
            let shapes: Vec<(ObstacleShape, f32)> = desired_set.iter().map(|e| (e.shape, e.clearance)).collect();
            let job = carved_job(state.source.clone(), shapes, carve_rev, state.limits);
            let aborted = Arc::new(AtomicBool::new(false));
            let carved_arc: Arc<[(ObstacleId, ObstacleShape, f32)]> =
                desired_set.iter().map(|e| (e.id, e.shape, e.clearance)).collect::<Vec<_>>().into();
            let req = BakeRequest {
                target: BakeTarget::Replace { map, expected_scene_id: state.scene_id },
                source_key: Some(MapSourceKey::new(format!("__nav_carve:{}:{}", map.slot(), map.generation()))),
                input_revision: carve_rev,
                job,
            };
            let meta =
                CarvePublishMeta { carved: carved_arc, expected_game_replace_gen: state.game_replace_gen, aborted: Arc::clone(&aborted) };
            match builds.request_bake_with_meta(req, true, Some(meta)) {
                Ok(bake_id) => {
                    self.next_revision = carve_rev.saturating_add(1);
                    state.failed_set = None;
                    state.active_job = Some(ActiveJob { bake_id, target_set: desired_set, aborted, uninterruptible: next_uninterruptible });
                    state.status = CarveStatus::Baking;
                }
                Err(BakeError::QueueFull) => {
                    // Transient congestion: keep obstacles in the overlay and retry next tick.
                    state.status = CarveStatus::Settling;
                }
                Err(err) => {
                    let reason = err.to_string();
                    state.failed_set = Some((desired_set, reason.clone()));
                    state.status = CarveStatus::Failed(reason);
                }
            }
        }

        for map in drop_maps {
            self.unregister_source(map);
        }
        self.flush_cancels(builds);
    }
}

/// `FixedUpdate` system (`order::EARLY + 15`) driving [`NavCarving::tick`].
pub fn run_carve_tick(cx: &mut Ctx<'_>) {
    if cx.resources.get::<NavCarving>().as_deref().is_none_or(NavCarving::is_empty) {
        return;
    }
    let Some(mut carving) = cx.resources.remove::<NavCarving>() else {
        return;
    };
    if let Some(mut nav) = cx.resources.remove::<Navigation>() {
        if let Some(mut builds) = cx.resources.remove::<NavBuilds>() {
            carving.tick(&mut nav, &mut builds);
            cx.resources.insert(builds);
        }
        cx.resources.insert(nav);
    }
    cx.resources.insert(carving);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bake::input::{Polygon2, TopDownInput};
    use crate::bake::job_types::{BakeJob, BakeSchedulerConfig};
    use crate::bake::types::{BakeBudget, BakeProgress, TopDownBakeConfig};
    use crate::runtime::overlay_geom::Obstacle;
    use efeengine_core::math::Vec2;

    #[test]
    fn carve_job_has_lower_priority_than_normal_bake_request() {
        let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 12.0, 12.0, 0, 1)], ..Default::default() };
        let cfg = BakeConfig::top_down(0.35).with_top_down(TopDownBakeConfig::new(0.35).with_cell_sizes(0.25, 4.0));
        let mut init_job = BakeJob::new(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default()).unwrap();
        let mesh = loop {
            if let BakeProgress::Complete(m) = init_job.step(BakeBudget::unlimited()).unwrap() {
                break m.mesh;
            }
        };
        let mut nav = Navigation::default();
        let map = nav.insert_map("p", mesh).unwrap();
        let mut builds = NavBuilds::new(BakeSchedulerConfig {
            use_workers: false,
            max_concurrent_jobs: 1,
            cooperative_budget: BakeBudget::work(100_000),
            ..Default::default()
        });
        let mut carving = NavCarving::new(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 16 });
        carving.register_source(&nav, map, BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default()).unwrap();
        nav.add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(6.0, 6.0), half: Vec2::splat(0.6), angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: true,
            },
        )
        .unwrap();
        nav.publish_pending();
        carving.tick(&mut nav, &mut builds);
        let carve_id = carving.maps.get(&map).unwrap().active_job.as_ref().unwrap().bake_id;

        // Submit a normal bake job while the low-priority carve job is still queued (not yet admitted).
        let normal_job = BakeJob::new(BakeInput::TopDown2D(input), cfg, BakeLimits::default()).unwrap();
        let normal_id = builds
            .request_bake(BakeRequest { target: BakeTarget::Detached, source_key: None, input_revision: 1, job: normal_job })
            .unwrap();

        builds.advance(&mut nav);
        assert!(matches!(builds.status(normal_id).unwrap(), BuildStatus::ReadyToPublish { .. }));
        assert!(matches!(builds.status(carve_id).unwrap(), BuildStatus::Queued));
    }
}
