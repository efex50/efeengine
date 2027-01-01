//! Step-time and memory measurement of the `ground3d` baker, through its public API only.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::hint::black_box;
use std::time::{Duration, Instant};

use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakeStage, GroundBakeSettings, GroundInput, Triangle3,
};

use crate::alloc_track;
use crate::bake_ours::{stage_name, to_config, to_limits, to_settings, to_triangles};
use crate::types::{BakeSpec, MeshData};

/// Every stage a running job can report, in pipeline order.
pub const STAGES: [BakeStage; 9] = [
    BakeStage::Normalize,
    BakeStage::Hash,
    BakeStage::SpatialIndex,
    BakeStage::Generate,
    BakeStage::Merge,
    BakeStage::Assemble,
    BakeStage::Validate,
    BakeStage::Done,
    BakeStage::Cancelled,
];

/// Step-time limits in microseconds that are counted per stage.
pub const THRESHOLDS_US: [u64; 3] = [50, 100, 250];

/// Number of slowest steps of the first run that are measured again.
pub const SLOWEST: usize = 20;

/// Steps of the first run above this time are all measured again, so no deterministic one is missed.
pub const SUSPECT_NS: u64 = 100_000;

const BUCKETS: usize = 10_000;
const MAX_SUSPECTS: usize = 20_000;

/// Name of the stage `STAGES[index]`.
pub fn stage_label(index: usize) -> &'static str {
    stage_name(STAGES[index])
}

fn stage_index(stage: BakeStage) -> usize {
    STAGES.iter().position(|&s| s == stage).unwrap_or(STAGES.len() - 1)
}

/// Step times in 1 µs buckets up to 10 ms.
pub struct Histogram {
    buckets: Vec<u64>,
    count: u64,
    max_ns: u64,
    sum_ns: u64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self { buckets: vec![0; BUCKETS + 1], count: 0, max_ns: 0, sum_ns: 0 }
    }
}

impl Histogram {
    pub fn add(&mut self, ns: u64) {
        self.buckets[((ns / 1000) as usize).min(BUCKETS)] += 1;
        self.count += 1;
        self.max_ns = self.max_ns.max(ns);
        self.sum_ns += ns;
    }

    /// Upper edge in µs of the bucket holding quantile `q`; the maximum if it is above 10 ms.
    pub fn quantile_us(&self, q: f64) -> f64 {
        let rank = ((self.count as f64 * q).ceil() as u64).max(1);
        let mut seen = 0;
        for (us, &n) in self.buckets.iter().take(BUCKETS).enumerate() {
            seen += n;
            if seen >= rank {
                return (us + 1) as f64;
            }
        }
        self.max_ns as f64 / 1000.0
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn max_ns(&self) -> u64 {
        self.max_ns
    }

    pub fn sum_ns(&self) -> u64 {
        self.sum_ns
    }
}

/// Maximum and over-threshold counts of the steps of one stage.
#[derive(Clone, Copy, Debug, Default)]
pub struct StageStat {
    pub steps: u64,
    pub max_ns: u64,
    pub over: [u64; 3],
}

/// One step of a single-work-unit pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Step {
    pub ns: u64,
    pub index: u64,
    pub stage: usize,
}

/// The slowest steps of one pass: the `SLOWEST` longest and every step above `SUSPECT_NS`.
#[derive(Default)]
pub struct SlowSteps {
    top: BinaryHeap<Reverse<Step>>,
    suspects: Vec<Step>,
    pub suspects_dropped: u64,
}

impl SlowSteps {
    pub fn add(&mut self, step: Step) {
        if self.top.len() < SLOWEST {
            self.top.push(Reverse(step));
        } else if self.top.peek().is_some_and(|Reverse(least)| step > *least) {
            self.top.pop();
            self.top.push(Reverse(step));
        }
        if step.ns > SUSPECT_NS {
            if self.suspects.len() < MAX_SUSPECTS {
                self.suspects.push(step);
            } else {
                self.suspects_dropped += 1;
            }
        }
    }

    /// The steps to measure again, sorted by step index.
    pub fn watch_list(&self) -> Vec<Watch> {
        let top: Vec<Step> = self.top.iter().map(|Reverse(s)| *s).collect();
        let mut list: Vec<Watch> = top.iter().map(|&s| Watch::new(s, true)).collect();
        list.extend(self.suspects.iter().filter(|s| !top.contains(s)).map(|&s| Watch::new(s, false)));
        list.sort_by_key(|w| w.index);
        list
    }
}

/// A step index measured in every run. `min_ns` is free of one-time operating system delays.
#[derive(Clone, Copy, Debug)]
pub struct Watch {
    pub index: u64,
    pub stage: usize,
    pub first_ns: u64,
    pub min_ns: u64,
    /// Whether this is one of the `SLOWEST` steps of the first run.
    pub slowest: bool,
}

impl Watch {
    fn new(s: Step, slowest: bool) -> Self {
        Self { index: s.index, stage: s.stage, first_ns: s.ns, min_ns: s.ns, slowest }
    }
}

/// Lower `min_ns` of the watched steps with the times of one more pass. Call in step order,
/// with `cursor` starting at 0.
pub fn observe(watch: &mut [Watch], cursor: &mut usize, step: Step) {
    if let Some(w) = watch.get_mut(*cursor)
        && w.index == step.index
    {
        w.min_ns = w.min_ns.min(step.ns);
        *cursor += 1;
    }
}

/// Input of one fixture, converted once and cloned for every job.
pub struct Prepared {
    triangles: Vec<Triangle3>,
    settings: GroundBakeSettings,
    config: BakeConfig,
    limits: BakeLimits,
}

impl Prepared {
    pub fn new(mesh: &MeshData, spec: BakeSpec, max_cells: usize, max_scratch: u64) -> Self {
        let triangles = to_triangles(mesh);
        let limits = to_limits(triangles.len(), max_cells, max_scratch);
        Self { triangles, settings: to_settings(spec), config: to_config(spec), limits }
    }

    fn input(&self) -> BakeInput {
        BakeInput::Ground3D(GroundInput::new(self.triangles.clone(), self.settings))
    }

    fn job(&self) -> Result<BakeJob, String> {
        BakeJob::new(self.input(), self.config, self.limits).map_err(|e| e.to_string())
    }

    /// Wall time from `BakeJob::new` to the finished map, and the number of steps.
    pub fn total(&self, budget: BakeBudget) -> Result<(Duration, u64), String> {
        let input = self.input();
        let start = Instant::now();
        let mut job = BakeJob::new(input, self.config, self.limits).map_err(|e| e.to_string())?;
        let mut steps = 0;
        loop {
            let progress = job.step(budget).map_err(|e| e.to_string())?;
            steps += 1;
            if let BakeProgress::Complete(map) = progress {
                let elapsed = start.elapsed();
                drop(map);
                return Ok((elapsed, steps));
            }
        }
    }

    /// Run the job one work unit per step and time every step.
    pub fn units(&self, mut each: impl FnMut(Step)) -> Result<UnitPass, String> {
        let input = self.input();
        let start = Instant::now();
        let mut job = BakeJob::new(input, self.config, self.limits).map_err(|e| e.to_string())?;
        let new_ns = start.elapsed().as_nanos() as u64;
        let mut pass = UnitPass { new_ns, hist: Histogram::default(), stages: [StageStat::default(); STAGES.len()] };
        let mut stage = stage_index(job.stats().stage);
        let mut index = 0;
        loop {
            let start = Instant::now();
            let result = job.step(BakeBudget::work(1));
            let ns = start.elapsed().as_nanos() as u64;
            pass.hist.add(ns);
            let stat = &mut pass.stages[stage];
            stat.steps += 1;
            stat.max_ns = stat.max_ns.max(ns);
            for (over, limit) in stat.over.iter_mut().zip(THRESHOLDS_US) {
                *over += u64::from(ns > limit * 1000);
            }
            each(Step { ns, index, stage });
            index += 1;
            match result.map_err(|e| e.to_string())? {
                BakeProgress::Pending(stats) => stage = stage_index(stats.stage),
                BakeProgress::Complete(_) => return Ok(pass),
            }
        }
    }
}

/// Step times of one single-work-unit pass.
pub struct UnitPass {
    pub new_ns: u64,
    pub hist: Histogram,
    pub stages: [StageStat; STAGES.len()],
}

/// Memory use of one bake and the cost of cancelling it at its largest.
#[derive(Clone, Copy, Debug)]
pub struct MemoryPass {
    /// Peak live heap above the level before the input triangles were built; the output map is included.
    pub peak_heap: usize,
    pub peak_estimate: u64,
    /// Number of work units done when the estimate was largest.
    pub peak_step: u64,
    pub allocations: u64,
    pub largest_allocation: usize,
    pub cancel_and_drop: Duration,
    pub polygons: usize,
}

/// Measure memory in one pass and `cancel()` plus drop in a second one.
pub fn memory_pass(mesh: &MeshData, spec: BakeSpec, max_cells: usize, max_scratch: u64) -> Result<MemoryPass, String> {
    alloc_track::reset();
    let prepared = Prepared::new(mesh, spec, max_cells, max_scratch);
    // Move the triangles into the job: a real caller does not keep a second copy.
    let Prepared { triangles, settings, config, limits } = prepared;
    let input = BakeInput::Ground3D(GroundInput::new(triangles, settings));
    let mut job = BakeJob::new(input, config, limits).map_err(|e| e.to_string())?;
    let mut peak_estimate = job.stats().scratch_bytes_estimate;
    let (mut peak_step, mut done) = (0, 0);
    let map = loop {
        let progress = job.step(BakeBudget::work(1)).map_err(|e| e.to_string())?;
        done += 1;
        match progress {
            BakeProgress::Pending(stats) => {
                if stats.scratch_bytes_estimate > peak_estimate {
                    peak_estimate = stats.scratch_bytes_estimate;
                    peak_step = done;
                }
            }
            BakeProgress::Complete(map) => break map,
        }
    };
    let (peak_heap, allocations) = alloc_track::stats();
    let largest_allocation = alloc_track::largest();
    let polygons = map.mesh.regions().len();
    drop(black_box(map));
    drop(job);

    let mut job = Prepared::new(mesh, spec, max_cells, max_scratch).job()?;
    for _ in 0..peak_step {
        job.step(BakeBudget::work(1)).map_err(|e| e.to_string())?;
    }
    let start = Instant::now();
    job.cancel();
    drop(job);
    let cancel_and_drop = start.elapsed();
    Ok(MemoryPass { peak_heap, peak_estimate, peak_step, allocations, largest_allocation, cancel_and_drop, polygons })
}

/// Mean cost of the `Instant` pair around every step, in nanoseconds.
pub fn timer_cost_ns() -> f64 {
    let n = 1_000_000u32;
    let mut sum = 0u64;
    for _ in 0..n {
        let start = Instant::now();
        sum += black_box(start).elapsed().as_nanos() as u64;
    }
    sum as f64 / f64::from(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;

    fn step(index: u64, ns: u64) -> Step {
        Step { ns, index, stage: 0 }
    }

    #[test]
    fn histogram_quantiles_are_bucket_upper_edges() {
        let mut h = Histogram::default();
        for _ in 0..98 {
            h.add(500);
        }
        h.add(7_200);
        h.add(20_000_000);
        assert_eq!((h.quantile_us(0.5), h.quantile_us(0.99), h.quantile_us(0.999)), (1.0, 8.0, 20_000.0));
        assert_eq!((h.count(), h.max_ns()), (100, 20_000_000));
    }

    #[test]
    fn one_time_delays_disappear_from_the_minimum() {
        let mut slow = SlowSteps::default();
        for i in 0..100 {
            // Step 7 is always slow, step 50 only in this pass.
            slow.add(step(i, if i == 7 || i == 50 { 400_000 } else { 1_000 + i }));
        }
        let mut watch = slow.watch_list();
        assert_eq!(watch.iter().filter(|w| w.slowest).count(), SLOWEST);
        let mut cursor = 0;
        for i in 0..100 {
            observe(&mut watch, &mut cursor, step(i, if i == 7 { 390_000 } else { 900 }));
        }
        let above: Vec<u64> = watch.iter().filter(|w| w.min_ns > SUSPECT_NS).map(|w| w.index).collect();
        assert_eq!(above, [7]);
    }

    #[test]
    fn unit_passes_are_deterministic_and_memory_is_seen() {
        let mesh = fixtures::two_storeys_unconnected();
        let spec = BakeSpec::indoor();
        let prepared = Prepared::new(&mesh, spec, 262_144, 64 << 20);
        let a = prepared.units(|_| {}).unwrap();
        let b = prepared.units(|_| {}).unwrap();
        assert_eq!(a.hist.count(), b.hist.count());
        assert_eq!(a.stages.iter().map(|s| s.steps).sum::<u64>(), a.hist.count());
        let memory = memory_pass(&mesh, spec, 262_144, 64 << 20).unwrap();
        assert!(memory.peak_step > 0 && memory.polygons > 0);
        assert!(memory.largest_allocation > 0 && memory.peak_estimate > 0);
    }
}
