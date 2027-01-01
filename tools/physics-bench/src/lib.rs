//! Determinism and performance benchmark suite (package C5) for `efeengine-physics2d`,
//! `efeengine-physics3d`, and `efeengine-net-physics`.
//!
//! Runs identically natively and on `wasm32-unknown-unknown` (Node via `wasm-bindgen`).

pub mod fixtures_2d;
pub mod fixtures_3d;
pub mod runner;
pub mod schema;

pub use runner::{RunOptions, all_fixture_names, build_info, default_label, parse_feature_graph, run_suite};
pub use schema::{
    BenchReport, BodySnapshot, BuildInfo, Checkpoint, CompareReport, DEFAULT_CHECKPOINT_EVERY, DEFAULT_SEED, DEFAULT_TICKS, DT,
    FeatureGraph, FixtureDiff, FixtureReport, StepStats, compare_fixture, compare_reports,
};

/// Browser/Node wasm32 entry point returning the complete benchmark report as JSON.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn run_bench_json(
    ticks: u32,
    checkpoint_every: u32,
    seed_lo: u32,
    seed_hi: u32,
    fixture_csv: &str,
    label: &str,
    all_ticks: bool,
    feature_graph_json: &str,
) -> String {
    let seed = u64::from(seed_lo) | (u64::from(seed_hi) << 32);
    let fixtures: Vec<String> = fixture_csv.split(',').map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned).collect();
    let feature_graph: Option<FeatureGraph> =
        if feature_graph_json.trim().is_empty() { None } else { serde_json::from_str(feature_graph_json).ok() };
    let opts = RunOptions {
        label: if label.trim().is_empty() { default_label() } else { label.to_string() },
        ticks: u64::from(ticks),
        checkpoint_every: u64::from(checkpoint_every.max(1)),
        seed,
        fixtures,
        all_ticks,
        feature_graph,
        reference: None,
    };
    match run_suite(&opts) {
        Ok(report) => serde_json::to_string(&report).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}")),
        Err(e) => serde_json::json!({ "error": e }).to_string(),
    }
}

/// Return a comma-separated list of all fixture names on wasm32.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn list_fixtures_csv() -> String {
    all_fixture_names().join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_run_produces_identical_hashes_twice() {
        let opts = RunOptions {
            label: "unit-test".to_string(),
            ticks: 120,
            checkpoint_every: 40,
            seed: DEFAULT_SEED,
            fixtures: Vec::new(),
            all_ticks: true,
            feature_graph: None,
            reference: None,
        };
        let run1 = run_suite(&opts).expect("first short run");
        let run2 = run_suite(&opts).expect("second short run");
        let cmp = compare_reports(&run1, &run2);

        assert_eq!(run1.fixtures.len(), all_fixture_names().len());
        for f in &run1.fixtures {
            assert_eq!(f.non_finite_count, 0, "fixture {} produced non-finite values", f.name);
            assert!(f.checkpoints.iter().any(|c| c.tick == 120), "fixture {} missing final checkpoint at tick 120", f.name);
            assert!(f.tick_hashes.as_ref().is_some_and(|h| h.len() == 120), "fixture {} missing per-tick hashes", f.name);
        }
        assert!(
            cmp.all_exact_match,
            "short run diverged within one process: {:?}",
            cmp.fixtures.iter().filter(|f| !f.exact_match).collect::<Vec<_>>()
        );
    }

    #[test]
    fn compare_reports_detects_hash_and_position_diff() {
        let opts = RunOptions {
            label: "cmp-test".to_string(),
            ticks: 60,
            checkpoint_every: 30,
            seed: DEFAULT_SEED,
            fixtures: vec!["resting_stack_2d".to_string()],
            all_ticks: true,
            feature_graph: None,
            reference: None,
        };
        let run1 = run_suite(&opts).expect("reference run");
        let mut run2 = run1.clone();
        if let Some(hashes) = &mut run2.fixtures[0].tick_hashes {
            hashes[19] = "0000000000000000".to_string();
        }
        run2.fixtures[0].checkpoints[0].bodies[0].pos[1] += 0.25;
        run2.fixtures[0].checkpoints[0].bodies[0].vel[0] -= 0.5;
        run2.fixtures[0].final_hash = "deadbeefdeadbeef".to_string();

        let cmp = compare_reports(&run1, &run2);
        assert!(!cmp.all_exact_match);
        let d = &cmp.fixtures[0];
        assert_eq!(d.diff_granularity_ticks, 1);
        assert_eq!(d.first_diff_tick, Some(20));
        assert!((d.max_pos_diff - 0.25).abs() < 1e-6);
        assert!((d.max_vel_diff - 0.5).abs() < 1e-6);
    }
}
