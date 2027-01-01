//! Native CLI entry point for `physics-bench`.
//!
//! Subcommands:
//! - `physics-bench list`
//! - `physics-bench run [options]`
//! - `physics-bench compare <reference.json> <candidate.json> [--out <diff.json>]`

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    if let Err(err) = native::run_cli() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::fs;
    use std::path::Path;

    use physics_bench::{
        BenchReport, DEFAULT_CHECKPOINT_EVERY, DEFAULT_SEED, DEFAULT_TICKS, FeatureGraph, RunOptions, all_fixture_names, compare_reports,
        default_label, parse_feature_graph, run_suite,
    };

    fn usage() -> &'static str {
        "usage:
  physics-bench list
  physics-bench run [--ticks N] [--checkpoint-every N] [--seed HEX_OR_DEC] [--fixture NAME]...
                    [--label LABEL] [--out PATH] [--reference PATH] [--repeat-in-process]
                    [--all-ticks] [--feature-graph-file PATH] [--feature-graph-cmd CMD]
  physics-bench compare <reference.json> <candidate.json> [--out PATH]"
    }

    fn parse_u64(val: &str, name: &str) -> Result<u64, String> {
        if let Some(hex) = val.strip_prefix("0x").or_else(|| val.strip_prefix("0X")) {
            u64::from_str_radix(hex, 16).map_err(|e| format!("invalid {name} `{val}`: {e}"))
        } else {
            val.parse::<u64>().map_err(|e| format!("invalid {name} `{val}`: {e}"))
        }
    }

    fn read_json<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
        serde_json::from_str(&text).map_err(|e| format!("failed to parse `{path}`: {e}"))
    }

    fn write_json<T: serde::Serialize>(path: &str, value: &T) -> Result<(), String> {
        if let Some(parent) = Path::new(path).parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
        }
        let text = serde_json::to_string(value).map_err(|e| format!("failed to serialize JSON: {e}"))?;
        fs::write(path, text).map_err(|e| format!("failed to write `{path}`: {e}"))
    }

    fn print_summary(report: &BenchReport) {
        println!(
            "run={} arch={} os={} profile={} enhanced={} ticks={} repeat_match={:?}",
            report.build.label,
            report.build.arch,
            report.build.os,
            if report.build.debug_assertions { "debug" } else { "release" },
            report.build.enhanced_determinism,
            report.ticks,
            report.in_process_repeat_match,
        );
        for f in &report.fixtures {
            let diff_str = match &f.diff {
                Some(d) => format!(
                    " match={} first_diff={:?} max_pos={:.3e} max_vel={:.3e}",
                    d.exact_match, d.first_diff_tick, d.max_pos_diff, d.max_vel_diff
                ),
                None => String::new(),
            };
            println!(
                "  {:<28} hash={} roll={} ev={:<5} nf={} p50={:7.2}us p95={:7.2}us p99={:7.2}us total={:7.2}ms{}",
                f.name,
                f.final_hash,
                f.final_rolling_hash,
                f.event_count,
                f.non_finite_count,
                f.step_stats.p50_us,
                f.step_stats.p95_us,
                f.step_stats.p99_us,
                f.step_stats.total_step_ms,
                diff_str
            );
        }
    }

    pub fn run_cli() -> Result<(), String> {
        let mut args = std::env::args().skip(1);
        let Some(cmd) = args.next() else {
            return Err(usage().to_string());
        };
        match cmd.as_str() {
            "list" => {
                for name in all_fixture_names() {
                    println!("{name}");
                }
                Ok(())
            }
            "run" => cmd_run(args.collect()),
            "compare" => cmd_compare(args.collect()),
            "-h" | "--help" | "help" => {
                println!("{}", usage());
                Ok(())
            }
            other => Err(format!("unknown subcommand `{other}`\n{}", usage())),
        }
    }

    fn cmd_run(args: Vec<String>) -> Result<(), String> {
        let mut opts = RunOptions {
            label: default_label(),
            ticks: DEFAULT_TICKS,
            checkpoint_every: DEFAULT_CHECKPOINT_EVERY,
            seed: DEFAULT_SEED,
            fixtures: Vec::new(),
            all_ticks: false,
            feature_graph: None,
            reference: None,
        };
        let mut out_path: Option<String> = None;
        let mut repeat_in_process = false;
        let mut feature_graph_file: Option<String> = None;
        let mut feature_graph_cmd: Option<String> = None;
        let mut reference_path: Option<String> = None;

        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            let mut next_val = || -> Result<String, String> {
                i += 1;
                args.get(i).cloned().ok_or_else(|| format!("missing value for `{arg}`"))
            };
            match arg {
                "--ticks" => opts.ticks = parse_u64(&next_val()?, "--ticks")?,
                "--checkpoint-every" => opts.checkpoint_every = parse_u64(&next_val()?, "--checkpoint-every")?.max(1),
                "--seed" => opts.seed = parse_u64(&next_val()?, "--seed")?,
                "--fixture" => opts.fixtures.push(next_val()?),
                "--label" => opts.label = next_val()?,
                "--out" => out_path = Some(next_val()?),
                "--reference" => reference_path = Some(next_val()?),
                "--repeat-in-process" => repeat_in_process = true,
                "--all-ticks" => opts.all_ticks = true,
                "--feature-graph-file" => feature_graph_file = Some(next_val()?),
                "--feature-graph-cmd" => feature_graph_cmd = Some(next_val()?),
                other => return Err(format!("unknown flag `{other}`\n{}", usage())),
            }
            i += 1;
        }

        if let Some(path) = feature_graph_file {
            let raw = fs::read_to_string(&path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
            let fg: FeatureGraph = if let Ok(parsed) = serde_json::from_str(&raw) {
                parsed
            } else {
                parse_feature_graph(feature_graph_cmd.unwrap_or_else(|| "cargo tree -e features".to_string()), raw)
            };
            opts.feature_graph = Some(fg);
        }
        if let Some(ref_path) = reference_path {
            opts.reference = Some(read_json(&ref_path)?);
        }

        let mut report = run_suite(&opts)?;
        if repeat_in_process {
            let report2 = run_suite(&opts)?;
            let cmp = compare_reports(&report, &report2);
            report.in_process_repeat_match = Some(cmp.all_exact_match);
            if !cmp.all_exact_match {
                eprintln!("in-process repeat mismatch:");
                for d in cmp.fixtures.iter().filter(|f| !f.exact_match) {
                    eprintln!(
                        "  {} first_diff={:?} max_pos={:.3e} max_vel={:.3e}",
                        d.fixture, d.first_diff_tick, d.max_pos_diff, d.max_vel_diff
                    );
                }
            }
        }
        print_summary(&report);
        if let Some(path) = out_path {
            write_json(&path, &report)?;
            println!("wrote {path}");
        }
        Ok(())
    }

    fn cmd_compare(args: Vec<String>) -> Result<(), String> {
        let mut positional = Vec::new();
        let mut out_path: Option<String> = None;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--out" => {
                    i += 1;
                    out_path = Some(args.get(i).cloned().ok_or("missing value for `--out`")?);
                }
                other => positional.push(other.to_string()),
            }
            i += 1;
        }
        if positional.len() != 2 {
            return Err(format!("compare expects <reference.json> <candidate.json>\n{}", usage()));
        }
        let reference: BenchReport = read_json(&positional[0])?;
        let candidate: BenchReport = read_json(&positional[1])?;
        let cmp = compare_reports(&reference, &candidate);

        println!(
            "compare: {} [{}] vs {} [{}] => all_exact_match={}",
            cmp.reference_label, cmp.reference_target, cmp.candidate_label, cmp.candidate_target, cmp.all_exact_match
        );
        if !cmp.only_in_reference.is_empty() {
            println!("  only_in_reference: {}", cmp.only_in_reference.join(", "));
        }
        if !cmp.only_in_candidate.is_empty() {
            println!("  only_in_candidate: {}", cmp.only_in_candidate.join(", "));
        }
        for d in &cmp.fixtures {
            let p50r = d.p50_ratio.map_or_else(|| "-".to_string(), |r| format!("{r:.3}x"));
            let p95r = d.p95_ratio.map_or_else(|| "-".to_string(), |r| format!("{r:.3}x"));
            let totr = d.total_step_ratio.map_or_else(|| "-".to_string(), |r| format!("{r:.3}x"));
            println!(
                "  {:<28} match={:<5} first_diff={:<6} (g={}) max_pos={:.3e} max_vel={:.3e} p50={} p95={} tot={}",
                d.fixture,
                d.exact_match,
                d.first_diff_tick.map_or_else(|| "-".to_string(), |t| t.to_string()),
                d.diff_granularity_ticks,
                d.max_pos_diff,
                d.max_vel_diff,
                p50r,
                p95r,
                totr
            );
        }
        if let Some(path) = out_path {
            write_json(&path, &cmp)?;
            println!("wrote {path}");
        }
        Ok(())
    }
}
