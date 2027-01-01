//! JSON report schema, canonical float hashing, percentile statistics, and report comparison.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Fixed simulation timestep used across every benchmark fixture (60 Hz).
pub const DT: f32 = 1.0 / 60.0;

/// Default deterministic seed for fixture setup and input generation.
pub const DEFAULT_SEED: u64 = 0x5EED_00C5_2027_0101;

/// Default checkpoint interval in ticks.
pub const DEFAULT_CHECKPOINT_EVERY: u64 = 100;

/// Default tick count for the full determinism benchmark run.
pub const DEFAULT_TICKS: u64 = 10_000;

/// Deterministic SplitMix64 PRNG so fixtures never rely on OS randomness or external crates.
#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    /// Create a new generator from a fixed 64-bit seed.
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Return the next pseudo-random `u64`.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Return a float uniformly distributed in `[0.0, 1.0)`.
    pub fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    /// Return a float uniformly distributed in `[min, max)`.
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        min + (max - min) * self.next_f32()
    }
}

/// FNV-1a 64-bit streaming hasher used for canonical simulation state hashes.
#[derive(Clone, Copy, Debug)]
pub struct StateHasher {
    state: u64,
    non_finite_count: u64,
}

impl Default for StateHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl StateHasher {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;

    /// Create a fresh FNV-1a 64-bit hasher.
    pub const fn new() -> Self {
        Self { state: Self::OFFSET, non_finite_count: 0 }
    }

    /// Feed raw bytes into the hash.
    pub fn bytes(&mut self, data: &[u8]) {
        for &b in data {
            self.state ^= u64::from(b);
            self.state = self.state.wrapping_mul(Self::PRIME);
        }
    }

    /// Feed a `u8`.
    pub fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }

    /// Feed a `bool`.
    pub fn bool(&mut self, v: bool) {
        self.u8(u8::from(v));
    }

    /// Feed a `u32` in little-endian order.
    pub fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }

    /// Feed a `u64` in little-endian order.
    pub fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    /// Feed a canonicalized `f32`: `-0.0` normalizes to `+0.0`, while non-finite values keep their
    /// bit patterns and increment `non_finite_count` so physics explosions are never hidden.
    pub fn f32(&mut self, v: f32) {
        if !v.is_finite() {
            self.non_finite_count += 1;
            self.bytes(&v.to_bits().to_le_bytes());
            return;
        }
        let bits = if v == 0.0 { 0.0f32.to_bits() } else { v.to_bits() };
        self.bytes(&bits.to_le_bytes());
    }

    /// Feed a 2D vector.
    pub fn vec2(&mut self, v: [f32; 2]) {
        self.f32(v[0]);
        self.f32(v[1]);
    }

    /// Feed a 3D vector.
    pub fn vec3(&mut self, v: [f32; 3]) {
        self.f32(v[0]);
        self.f32(v[1]);
        self.f32(v[2]);
    }

    /// Feed a quaternion `[x, y, z, w]` without hiding sign flips.
    pub fn quat(&mut self, q: [f32; 4]) {
        self.f32(q[0]);
        self.f32(q[1]);
        self.f32(q[2]);
        self.f32(q[3]);
    }

    /// Finish hashing and return `(hash, non_finite_count)`.
    pub const fn finish(self) -> (u64, u64) {
        (self.state, self.non_finite_count)
    }
}

/// Normalize `-0.0` and non-finite floats strictly for JSON output (JSON cannot encode NaN/Inf).
pub fn json_f32(v: f32) -> f32 {
    if !v.is_finite() || v == 0.0 { 0.0 } else { v }
}

/// Format a 64-bit hash as lowercase 16-digit hex.
pub fn hex64(h: u64) -> String {
    format!("{h:016x}")
}

/// Fold a tick hash into a running chain hash so transient divergence between checkpoints is caught.
pub fn chain_hash(rolling: u64, tick: u64, tick_hash: u64) -> u64 {
    let mut h = StateHasher::new();
    h.u64(rolling);
    h.u64(tick);
    h.u64(tick_hash);
    h.finish().0
}

/// Metadata identifying the exact target, profile, and feature configuration of a run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BuildInfo {
    /// Human-readable run label (for example `native-release-default`).
    pub label: String,
    /// `std::env::consts::ARCH`.
    pub arch: String,
    /// `std::env::consts::OS`.
    pub os: String,
    /// Target pointer width in bits.
    pub pointer_width: u32,
    /// `true` when built with debug assertions (debug profile).
    pub debug_assertions: bool,
    /// `true` when `enhanced-determinism` feature is enabled on this crate.
    pub enhanced_determinism: bool,
    /// Compile-time target SIMD features detected via `cfg!(target_feature = ...)`.
    pub target_features: Vec<String>,
    /// Actual Cargo feature graph captured externally via `cargo tree -e features`.
    pub feature_graph: Option<FeatureGraph>,
}

/// Real Cargo feature graph of Rapier, Parry, and supporting math crates for this build.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeatureGraph {
    /// Command used to collect the graph.
    pub command: String,
    /// Per-crate feature lines captured from `cargo tree -e features`.
    pub crates: BTreeMap<String, Vec<String>>,
    /// Raw text output for auditing.
    pub raw: String,
}

/// Complete JSON output of one benchmark run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchReport {
    /// Schema version (`1`).
    pub schema_version: u32,
    /// Build and platform metadata.
    pub build: BuildInfo,
    /// Number of ticks run per fixture.
    pub ticks: u64,
    /// Checkpoint cadence in ticks.
    pub checkpoint_every: u64,
    /// Fixed timestep in seconds.
    pub dt: f32,
    /// Deterministic seed used across fixtures.
    pub seed: u64,
    /// Whether an in-process repeat was performed and matched bit-for-bit.
    pub in_process_repeat_match: Option<bool>,
    /// Per-fixture benchmark results in fixed order.
    pub fixtures: Vec<FixtureReport>,
}

/// Canonical position and linear velocity of one tracked body/character at a checkpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodySnapshot {
    /// `[x, y, z]` world position (`z = 0.0` for 2D).
    pub pos: [f32; 3],
    /// `[vx, vy, vz]` linear velocity (`vz = 0.0` for 2D).
    pub vel: [f32; 3],
}

/// Snapshot recorded at a checkpoint tick (every 100 ticks and always on the final tick).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Checkpoint {
    /// 1-indexed simulation tick number.
    pub tick: u64,
    /// Canonical state hash at this tick.
    pub hash: String,
    /// Chain hash over every tick `1..=tick` so transient divergence is never missed.
    pub rolling_hash: String,
    /// Canonical body positions and linear velocities at this tick.
    pub bodies: Vec<BodySnapshot>,
}

/// Step-time distribution summary for a fixture.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StepStats {
    /// Number of measured step durations.
    pub samples: usize,
    /// 50th percentile step duration in microseconds.
    pub p50_us: f64,
    /// 95th percentile step duration in microseconds.
    pub p95_us: f64,
    /// 99th percentile step duration in microseconds.
    pub p99_us: f64,
    /// Arithmetic mean step duration in microseconds.
    pub mean_us: f64,
    /// Maximum single step duration in microseconds.
    pub max_us: f64,
    /// Sum of all measured step durations in milliseconds.
    pub total_step_ms: f64,
    /// End-to-end fixture wall time (including setup and hashing) in milliseconds.
    pub wall_ms: f64,
}

impl StepStats {
    /// Compute percentile statistics from raw nanosecond step samples.
    pub fn from_samples_ns(mut samples: Vec<u64>, wall_ms: f64) -> Self {
        if samples.is_empty() {
            return Self { samples: 0, p50_us: 0.0, p95_us: 0.0, p99_us: 0.0, mean_us: 0.0, max_us: 0.0, total_step_ms: 0.0, wall_ms };
        }
        let sum_ns: u128 = samples.iter().map(|&v| u128::from(v)).sum();
        samples.sort_unstable();
        let n = samples.len();
        let pct = |num: usize, den: usize| -> f64 {
            let idx = (num * (n - 1)) / den;
            samples[idx] as f64 / 1_000.0
        };
        Self {
            samples: n,
            p50_us: pct(50, 100),
            p95_us: pct(95, 100),
            p99_us: pct(99, 100),
            mean_us: (sum_ns as f64 / n as f64) / 1_000.0,
            max_us: samples[n - 1] as f64 / 1_000.0,
            total_step_ms: sum_ns as f64 / 1_000_000.0,
            wall_ms,
        }
    }
}

/// Comparison summary embedded into a fixture report when `--reference` is passed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FixtureDiff {
    /// Name of the fixture.
    pub fixture: String,
    /// Dimension (`2` or `3`).
    pub dim: u8,
    /// World units per metre (`32.0` for 2D default pixel scale, `1.0` for 3D).
    pub length_unit: f32,
    /// Whether hashes and rolling hashes matched bit-for-bit across all compared ticks.
    pub exact_match: bool,
    /// Granularity in ticks of `first_diff_tick` (`1` when both runs saved `tick_hashes`, otherwise `checkpoint_every`).
    pub diff_granularity_ticks: u64,
    /// First tick where the state hash (or rolling hash) differed from reference, if any.
    pub first_diff_tick: Option<u64>,
    /// Largest Euclidean position difference (world units) across all shared checkpoints.
    pub max_pos_diff: f64,
    /// Tick at which `max_pos_diff` occurred.
    pub max_pos_diff_tick: u64,
    /// Body index at which `max_pos_diff` occurred.
    pub max_pos_diff_body: usize,
    /// Largest Euclidean linear velocity difference (world units/s) across all shared checkpoints.
    pub max_vel_diff: f64,
    /// Tick at which `max_vel_diff` occurred.
    pub max_vel_diff_tick: u64,
    /// Body index at which `max_vel_diff` occurred.
    pub max_vel_diff_body: usize,
    /// Largest position difference at the final tick.
    pub final_pos_diff: f64,
    /// Largest velocity difference at the final tick.
    pub final_vel_diff: f64,
    /// Reference final hash.
    pub ref_final_hash: String,
    /// Candidate final hash.
    pub cand_final_hash: String,
    /// Reference final rolling hash.
    pub ref_final_rolling_hash: String,
    /// Candidate final rolling hash.
    pub cand_final_rolling_hash: String,
    /// Candidate p50 divided by reference p50 (if reference > 0).
    pub p50_ratio: Option<f64>,
    /// Candidate p95 divided by reference p95 (if reference > 0).
    pub p95_ratio: Option<f64>,
    /// Candidate p99 divided by reference p99 (if reference > 0).
    pub p99_ratio: Option<f64>,
    /// Candidate total step ms divided by reference total step ms (if reference > 0).
    pub total_step_ratio: Option<f64>,
}

/// Result of running one deterministic fixture.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FixtureReport {
    /// Stable fixture identifier.
    pub name: String,
    /// Physics dimension (`2` or `3`).
    pub dim: u8,
    /// Fixture category (`stack`, `pile`, `joint`, `character`, `one_way`, `events`, `explosion`, `predicted_character`).
    pub category: String,
    /// Total ticks simulated.
    pub ticks: u64,
    /// Fixed timestep used (seconds).
    pub dt: f32,
    /// World units per metre.
    pub length_unit: f32,
    /// Number of tracked dynamic bodies/characters hashed per tick.
    pub body_count: usize,
    /// Final tick canonical state hash (16-char lowercase hex).
    pub final_hash: String,
    /// Final rolling chain hash across all ticks `1..=ticks`.
    pub final_rolling_hash: String,
    /// Number of non-finite floats observed during canonical hashing (`0` for healthy runs).
    pub non_finite_count: u64,
    /// Total fixture events/interactions observed (sanity check that fixtures stayed active).
    pub event_count: u64,
    /// Measured step duration statistics.
    pub step_stats: StepStats,
    /// Checkpoint snapshots recorded every `checkpoint_every` ticks (and final tick).
    pub checkpoints: Vec<Checkpoint>,
    /// Optional per-tick state hashes (16-char hex) when `--all-ticks` is requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tick_hashes: Option<Vec<String>>,
    /// Comparison against `--reference`, if supplied during the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<FixtureDiff>,
}

/// Output of the `compare` command across two benchmark JSON reports.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompareReport {
    /// Reference run label.
    pub reference_label: String,
    /// Candidate run label.
    pub candidate_label: String,
    /// Reference target description.
    pub reference_target: String,
    /// Candidate target description.
    pub candidate_target: String,
    /// Whether every shared fixture matched bit-for-bit.
    pub all_exact_match: bool,
    /// Fixtures present only in the reference file.
    pub only_in_reference: Vec<String>,
    /// Fixtures present only in the candidate file.
    pub only_in_candidate: Vec<String>,
    /// Per-fixture comparisons.
    pub fixtures: Vec<FixtureDiff>,
}

fn dist3(a: [f32; 3], b: [f32; 3]) -> f64 {
    let dx = f64::from(a[0]) - f64::from(b[0]);
    let dy = f64::from(a[1]) - f64::from(b[1]);
    let dz = f64::from(a[2]) - f64::from(b[2]);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn ratio(cand: f64, reference: f64) -> Option<f64> {
    if reference > 0.0 { Some(cand / reference) } else { None }
}

/// Compare two fixture reports and produce exact or checkpoint-granularity divergence metrics.
pub fn compare_fixture(reference: &FixtureReport, candidate: &FixtureReport) -> FixtureDiff {
    let mut diff_granularity_ticks = reference.ticks.min(candidate.ticks);
    let mut first_diff_tick: Option<u64> = None;

    if let (Some(rh), Some(ch)) = (&reference.tick_hashes, &candidate.tick_hashes) {
        diff_granularity_ticks = 1;
        for (i, (a, b)) in rh.iter().zip(ch.iter()).enumerate() {
            if a != b {
                first_diff_tick = Some(i as u64 + 1);
                break;
            }
        }
        if first_diff_tick.is_none() && rh.len() != ch.len() {
            first_diff_tick = Some(rh.len().min(ch.len()) as u64 + 1);
        }
    } else {
        if let (Some(rc0), Some(rc1)) = (reference.checkpoints.first(), reference.checkpoints.get(1)) {
            diff_granularity_ticks = rc1.tick.saturating_sub(rc0.tick).max(1);
        }
        let cand_map: BTreeMap<u64, &Checkpoint> = candidate.checkpoints.iter().map(|c| (c.tick, c)).collect();
        for rc in &reference.checkpoints {
            if let Some(cc) = cand_map.get(&rc.tick)
                && (rc.hash != cc.hash || rc.rolling_hash != cc.rolling_hash)
            {
                first_diff_tick = Some(rc.tick);
                break;
            }
        }
    }

    let mut max_pos_diff = 0.0_f64;
    let mut max_pos_diff_tick = 0_u64;
    let mut max_pos_diff_body = 0_usize;
    let mut max_vel_diff = 0.0_f64;
    let mut max_vel_diff_tick = 0_u64;
    let mut max_vel_diff_body = 0_usize;
    let mut final_pos_diff = 0.0_f64;
    let mut final_vel_diff = 0.0_f64;

    let cand_map: BTreeMap<u64, &Checkpoint> = candidate.checkpoints.iter().map(|c| (c.tick, c)).collect();
    let last_shared_tick = reference.checkpoints.iter().filter(|rc| cand_map.contains_key(&rc.tick)).map(|rc| rc.tick).max();

    for rc in &reference.checkpoints {
        let Some(cc) = cand_map.get(&rc.tick) else { continue };
        let is_final = Some(rc.tick) == last_shared_tick;
        for (idx, (rb, cb)) in rc.bodies.iter().zip(cc.bodies.iter()).enumerate() {
            let pd = dist3(rb.pos, cb.pos);
            let vd = dist3(rb.vel, cb.vel);
            if pd > max_pos_diff {
                max_pos_diff = pd;
                max_pos_diff_tick = rc.tick;
                max_pos_diff_body = idx;
            }
            if vd > max_vel_diff {
                max_vel_diff = vd;
                max_vel_diff_tick = rc.tick;
                max_vel_diff_body = idx;
            }
            if is_final {
                final_pos_diff = final_pos_diff.max(pd);
                final_vel_diff = final_vel_diff.max(vd);
            }
        }
    }

    let exact_match = first_diff_tick.is_none()
        && reference.final_hash == candidate.final_hash
        && reference.final_rolling_hash == candidate.final_rolling_hash
        && reference.ticks == candidate.ticks
        && reference.body_count == candidate.body_count;

    FixtureDiff {
        fixture: reference.name.clone(),
        dim: reference.dim,
        length_unit: reference.length_unit,
        exact_match,
        diff_granularity_ticks,
        first_diff_tick,
        max_pos_diff,
        max_pos_diff_tick,
        max_pos_diff_body,
        max_vel_diff,
        max_vel_diff_tick,
        max_vel_diff_body,
        final_pos_diff,
        final_vel_diff,
        ref_final_hash: reference.final_hash.clone(),
        cand_final_hash: candidate.final_hash.clone(),
        ref_final_rolling_hash: reference.final_rolling_hash.clone(),
        cand_final_rolling_hash: candidate.final_rolling_hash.clone(),
        p50_ratio: ratio(candidate.step_stats.p50_us, reference.step_stats.p50_us),
        p95_ratio: ratio(candidate.step_stats.p95_us, reference.step_stats.p95_us),
        p99_ratio: ratio(candidate.step_stats.p99_us, reference.step_stats.p99_us),
        total_step_ratio: ratio(candidate.step_stats.total_step_ms, reference.step_stats.total_step_ms),
    }
}

/// Compare two complete benchmark reports.
pub fn compare_reports(reference: &BenchReport, candidate: &BenchReport) -> CompareReport {
    let ref_map: BTreeMap<&str, &FixtureReport> = reference.fixtures.iter().map(|f| (f.name.as_str(), f)).collect();
    let cand_map: BTreeMap<&str, &FixtureReport> = candidate.fixtures.iter().map(|f| (f.name.as_str(), f)).collect();

    let mut only_in_reference = Vec::new();
    let mut only_in_candidate = Vec::new();
    let mut fixtures = Vec::new();

    for f in &reference.fixtures {
        match cand_map.get(f.name.as_str()) {
            Some(c) => fixtures.push(compare_fixture(f, c)),
            None => only_in_reference.push(f.name.clone()),
        }
    }
    for f in &candidate.fixtures {
        if !ref_map.contains_key(f.name.as_str()) {
            only_in_candidate.push(f.name.clone());
        }
    }

    let all_exact_match = only_in_reference.is_empty() && only_in_candidate.is_empty() && fixtures.iter().all(|f| f.exact_match);

    CompareReport {
        reference_label: reference.build.label.clone(),
        candidate_label: candidate.build.label.clone(),
        reference_target: format!(
            "{}-{} ({})",
            reference.build.arch,
            reference.build.os,
            if reference.build.debug_assertions { "debug" } else { "release" }
        ),
        candidate_target: format!(
            "{}-{} ({})",
            candidate.build.arch,
            candidate.build.os,
            if candidate.build.debug_assertions { "debug" } else { "release" }
        ),
        all_exact_match,
        only_in_reference,
        only_in_candidate,
        fixtures,
    }
}

/// Collect compile-time target features known at build time.
pub fn detected_target_features() -> Vec<String> {
    let mut out = Vec::new();
    if cfg!(target_feature = "sse2") {
        out.push("sse2".into());
    }
    if cfg!(target_feature = "sse4.1") {
        out.push("sse4.1".into());
    }
    if cfg!(target_feature = "avx") {
        out.push("avx".into());
    }
    if cfg!(target_feature = "avx2") {
        out.push("avx2".into());
    }
    if cfg!(target_feature = "fma") {
        out.push("fma".into());
    }
    if cfg!(target_feature = "neon") {
        out.push("neon".into());
    }
    if cfg!(target_feature = "simd128") {
        out.push("simd128".into());
    }
    out
}

/// Helper managing rolling hash, checkpoint collection, and timing for one fixture loop.
pub struct FixtureRecorder {
    name: String,
    dim: u8,
    category: String,
    ticks: u64,
    checkpoint_every: u64,
    length_unit: f32,
    body_count: usize,
    rolling_hash: u64,
    last_hash: u64,
    non_finite_count: u64,
    event_count: u64,
    step_ns: Vec<u64>,
    checkpoints: Vec<Checkpoint>,
    tick_hashes: Option<Vec<String>>,
}

impl FixtureRecorder {
    /// Start recording a new fixture run.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: &str,
        dim: u8,
        category: &str,
        ticks: u64,
        checkpoint_every: u64,
        length_unit: f32,
        body_count: usize,
        all_ticks: bool,
    ) -> Self {
        let step_cap = ticks as usize;
        let cp_every = checkpoint_every.max(1);
        let cp_cap = (ticks / cp_every) as usize + 2;
        Self {
            name: name.to_string(),
            dim,
            category: category.to_string(),
            ticks,
            checkpoint_every: cp_every,
            length_unit,
            body_count,
            rolling_hash: 0,
            last_hash: 0,
            non_finite_count: 0,
            event_count: 0,
            step_ns: Vec::with_capacity(step_cap),
            checkpoints: Vec::with_capacity(cp_cap),
            tick_hashes: all_ticks.then(|| Vec::with_capacity(step_cap)),
        }
    }

    /// Record one completed simulation tick.
    pub fn record_tick(
        &mut self,
        tick: u64,
        step_duration_ns: u64,
        hasher: StateHasher,
        events_this_tick: u64,
        snapshot_fn: impl FnOnce() -> Vec<BodySnapshot>,
    ) {
        let (tick_hash, non_finite) = hasher.finish();
        self.non_finite_count += non_finite;
        self.event_count += events_this_tick;
        self.rolling_hash = chain_hash(self.rolling_hash, tick, tick_hash);
        self.last_hash = tick_hash;
        self.step_ns.push(step_duration_ns);
        if let Some(th) = &mut self.tick_hashes {
            th.push(hex64(tick_hash));
        }
        if tick.is_multiple_of(self.checkpoint_every) || tick == self.ticks {
            self.checkpoints.push(Checkpoint {
                tick,
                hash: hex64(tick_hash),
                rolling_hash: hex64(self.rolling_hash),
                bodies: snapshot_fn(),
            });
        }
    }

    /// Finalize into a serializable [`FixtureReport`].
    pub fn finish(self, wall_ms: f64) -> FixtureReport {
        FixtureReport {
            name: self.name,
            dim: self.dim,
            category: self.category,
            ticks: self.ticks,
            dt: DT,
            length_unit: self.length_unit,
            body_count: self.body_count,
            final_hash: hex64(self.last_hash),
            final_rolling_hash: hex64(self.rolling_hash),
            non_finite_count: self.non_finite_count,
            event_count: self.event_count,
            step_stats: StepStats::from_samples_ns(self.step_ns, wall_ms),
            checkpoints: self.checkpoints,
            tick_hashes: self.tick_hashes,
            diff: None,
        }
    }
}
