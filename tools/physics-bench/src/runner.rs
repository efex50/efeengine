//! Benchmark runner orchestrating all 2D, 3D, and predicted-character fixtures.

use std::collections::BTreeMap;

use crate::fixtures_2d::{FIXTURE_NAMES_2D, run_fixture_2d};
use crate::fixtures_3d::{FIXTURE_NAMES_3D, run_fixture_3d};
use crate::schema::{
    BenchReport, BuildInfo, DEFAULT_CHECKPOINT_EVERY, DEFAULT_SEED, DEFAULT_TICKS, DT, FeatureGraph, FixtureReport, compare_fixture,
    detected_target_features,
};

/// Configuration for executing a physics determinism benchmark run.
#[derive(Clone, Debug)]
pub struct RunOptions {
    /// Human-readable label written into `build.label`.
    pub label: String,
    /// Number of ticks per fixture.
    pub ticks: u64,
    /// Checkpoint cadence in ticks.
    pub checkpoint_every: u64,
    /// Deterministic PRNG seed.
    pub seed: u64,
    /// Optional substring/exact fixture filter list (`empty` = run all fixtures).
    pub fixtures: Vec<String>,
    /// Store per-tick state hashes for exact `first_diff_tick` resolution.
    pub all_ticks: bool,
    /// Optional real Cargo feature graph captured externally via `cargo tree -e features`.
    pub feature_graph: Option<FeatureGraph>,
    /// Optional reference report to diff each fixture against inline.
    pub reference: Option<BenchReport>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            label: default_label(),
            ticks: DEFAULT_TICKS,
            checkpoint_every: DEFAULT_CHECKPOINT_EVERY,
            seed: DEFAULT_SEED,
            fixtures: Vec::new(),
            all_ticks: false,
            feature_graph: None,
            reference: None,
        }
    }
}

/// Default label derived from target, profile, and feature flags.
pub fn default_label() -> String {
    let profile = if cfg!(debug_assertions) { "debug" } else { "release" };
    let det = if cfg!(feature = "enhanced-determinism") { "enhanced" } else { "default" };
    let simd = if cfg!(target_feature = "simd128") { "-simd128" } else { "" };
    format!("{}-{}-{}-{}{}", std::env::consts::ARCH, std::env::consts::OS, profile, det, simd)
}

/// All registered fixture names in stable execution order.
pub fn all_fixture_names() -> Vec<&'static str> {
    let mut out = Vec::with_capacity(FIXTURE_NAMES_2D.len() + FIXTURE_NAMES_3D.len());
    out.extend_from_slice(FIXTURE_NAMES_2D);
    out.extend_from_slice(FIXTURE_NAMES_3D);
    out
}

/// Collect runtime/compile-time metadata describing the current binary.
pub fn build_info(label: String, feature_graph: Option<FeatureGraph>) -> BuildInfo {
    BuildInfo {
        label,
        arch: std::env::consts::ARCH.to_string(),
        os: std::env::consts::OS.to_string(),
        pointer_width: if cfg!(target_pointer_width = "64") { 64 } else { 32 },
        debug_assertions: cfg!(debug_assertions),
        enhanced_determinism: cfg!(feature = "enhanced-determinism"),
        target_features: detected_target_features(),
        feature_graph,
    }
}

/// Execute the selected fixtures and return a complete [`BenchReport`].
pub fn run_suite(opts: &RunOptions) -> Result<BenchReport, String> {
    let names = all_fixture_names();
    let selected: Vec<&'static str> = if opts.fixtures.is_empty() {
        names
    } else {
        let mut chosen = Vec::new();
        for want in &opts.fixtures {
            if let Some(&found) = names.iter().find(|&&n| n == want.as_str()) {
                if !chosen.contains(&found) {
                    chosen.push(found);
                }
            } else {
                return Err(format!("unknown fixture `{want}`; available: {}", names.join(", ")));
            }
        }
        chosen
    };

    let ref_map: BTreeMap<&str, &FixtureReport> =
        opts.reference.as_ref().map(|r| r.fixtures.iter().map(|f| (f.name.as_str(), f)).collect()).unwrap_or_default();

    let mut fixtures = Vec::with_capacity(selected.len());
    for name in selected {
        let mut report = run_fixture_2d(name, opts.ticks, opts.checkpoint_every, opts.seed, opts.all_ticks)
            .or_else(|| run_fixture_3d(name, opts.ticks, opts.checkpoint_every, opts.seed, opts.all_ticks))
            .ok_or_else(|| format!("fixture `{name}` was not dispatched"))?;
        if let Some(ref_fx) = ref_map.get(name) {
            report.diff = Some(compare_fixture(ref_fx, &report));
        }
        fixtures.push(report);
    }

    Ok(BenchReport {
        schema_version: 1,
        build: build_info(opts.label.clone(), opts.feature_graph.clone()),
        ticks: opts.ticks,
        checkpoint_every: opts.checkpoint_every.max(1),
        dt: DT,
        seed: opts.seed,
        in_process_repeat_match: None,
        fixtures,
    })
}

/// Parse raw `cargo tree -e features` text into a structured [`FeatureGraph`].
pub fn parse_feature_graph(command: String, raw: String) -> FeatureGraph {
    let mut crates: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim().trim_start_matches(['├', '└', '│', '─', ' ']);
        if let Some(rest) = trimmed.strip_prefix("(*)") {
            let _ = rest;
            continue;
        }
        for target in ["rapier2d", "rapier3d", "parry2d", "parry3d", "simba", "glamx", "wide", "libm", "indexmap"] {
            let prefix = format!("{target} v");
            if let Some(pos) = trimmed.find(&prefix) {
                let entry = trimmed[pos..].trim_end_matches(" (*)").to_string();
                let list = crates.entry(target.to_string()).or_default();
                if !list.contains(&entry) {
                    list.push(entry);
                }
            }
        }
    }
    FeatureGraph { command, crates, raw }
}
