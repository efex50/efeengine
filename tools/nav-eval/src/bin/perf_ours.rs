//! Performance runner of our `ground3d` baker: total times, single work units and memory.
//!
//! `perf_ours [--runs N] [--only FIXTURE]`

#![allow(clippy::disallowed_methods)]

use std::fmt::Write as _;
use std::process::ExitCode;

use efeengine_navigation::BakeBudget;
use nav_eval::cases::{self, Case};
use nav_eval::perf::{self, MemoryPass, Prepared, SlowSteps, Step, UnitPass, Watch};

const MAX_CELLS: usize = 4_194_304;
const MAX_SCRATCH: u64 = 256 * 1024 * 1024;
/// A fixture that hits `MAX_SCRATCH` is measured again with this limit, so that it still has numbers.
const RETRY_SCRATCH: u64 = 4 * MAX_SCRATCH;
const MEMORY_GOAL: u64 = 128 * 1024 * 1024;
const TIME_GOAL_MS: f64 = 5_000.0;
const MIB: f64 = 1024.0 * 1024.0;

struct Run {
    unlimited_ms: f64,
    budget_ms: f64,
    budget_steps: u64,
    units: UnitPass,
    memory: MemoryPass,
}

#[derive(Default)]
struct Report {
    time: String,
    units: String,
    memory: String,
    stages: String,
    slowest: String,
    above: String,
}

/// `median (min..max)`.
fn spread(values: impl IntoIterator<Item = f64>, decimals: usize) -> String {
    let mut v: Vec<f64> = values.into_iter().collect();
    v.sort_by(f64::total_cmp);
    let median = 0.5 * (v[(v.len() - 1) / 2] + v[v.len() / 2]);
    format!("{median:.decimals$} ({:.decimals$}..{:.decimals$})", v[0], v[v.len() - 1])
}

fn us(ns: u64) -> f64 {
    ns as f64 / 1000.0
}

fn measure(case: &Case, runs: usize, max_scratch: u64) -> Result<(Vec<Run>, Vec<Watch>, u64), String> {
    let prepared = Prepared::new(&case.mesh, case.spec, MAX_CELLS, max_scratch);
    let mut out = Vec::with_capacity(runs);
    let mut slow = SlowSteps::default();
    let mut watch = Vec::new();
    for run in 0..runs {
        let (unlimited, _) = prepared.total(BakeBudget::unlimited())?;
        let (budget, budget_steps) = prepared.total(BakeBudget::work(256))?;
        let units = if run == 0 {
            let units = prepared.units(|s| slow.add(s))?;
            watch = slow.watch_list();
            units
        } else {
            let mut cursor = 0;
            prepared.units(|s: Step| perf::observe(&mut watch, &mut cursor, s))?
        };
        let memory = perf::memory_pass(&case.mesh, case.spec, MAX_CELLS, max_scratch)?;
        let (unlimited_ms, budget_ms) = (unlimited.as_secs_f64() * 1e3, budget.as_secs_f64() * 1e3);
        out.push(Run { unlimited_ms, budget_ms, budget_steps, units, memory });
    }
    if runs == 1 {
        // A single run has no minimum to take, so the watched steps get one more pass.
        let mut cursor = 0;
        prepared.units(|s: Step| perf::observe(&mut watch, &mut cursor, s))?;
    }
    if out.iter().any(|r| r.units.hist.count() != out[0].units.hist.count()) {
        return Err("the number of single-unit steps differs between runs".to_owned());
    }
    Ok((out, watch, slow.suspects_dropped))
}

fn report(out: &mut Report, name: &str, case: &Case, runs: &[Run], watch: &[Watch], dropped: u64, timer_ns: f64) {
    let first = &runs[0];
    let steps = first.units.hist.count();
    let total_max = runs.iter().map(|r| r.unlimited_ms.max(r.budget_ms)).fold(0.0, f64::max);
    let _ = writeln!(
        out.time,
        "| `{name}` | {} | {} | {} | {} | {} | {} |",
        case.mesh.indices.len(),
        first.memory.polygons,
        spread(runs.iter().map(|r| r.unlimited_ms), 1),
        spread(runs.iter().map(|r| r.budget_ms), 1),
        first.budget_steps,
        if total_max <= TIME_GOAL_MS { "yes" } else { "NO" },
    );

    let quantile = |q: f64| spread(runs.iter().map(|r| r.units.hist.quantile_us(q)), 0);
    let honest = watch.iter().map(|w| w.min_ns).max().unwrap_or(0);
    let _ = writeln!(
        out.units,
        "| `{name}` | {steps} | {} | {} | {} | {} | {} | {:.1} | {} | {} | {} |",
        quantile(0.5),
        quantile(0.95),
        quantile(0.99),
        quantile(0.999),
        spread(runs.iter().map(|r| us(r.units.hist.max_ns())), 0),
        us(honest),
        spread(runs.iter().map(|r| r.units.hist.sum_ns() as f64 / 1e6), 1),
        spread(runs.iter().map(|r| (r.units.hist.sum_ns() as f64 - timer_ns * r.units.hist.count() as f64) / 1e6), 1),
        spread(runs.iter().map(|r| us(r.units.new_ns)), 0),
    );

    let peak_heap = runs.iter().map(|r| r.memory.peak_heap).max().unwrap_or(0);
    let peak_estimate = runs.iter().map(|r| r.memory.peak_estimate).max().unwrap_or(0);
    let _ = writeln!(
        out.memory,
        "| `{name}` | {} | {} | {} | {} | {} | {} | {} |",
        spread(runs.iter().map(|r| r.memory.peak_heap as f64 / MIB), 1),
        spread(runs.iter().map(|r| r.memory.peak_estimate as f64 / MIB), 1),
        first.memory.peak_step,
        spread(runs.iter().map(|r| r.memory.allocations as f64), 0),
        spread(runs.iter().map(|r| r.memory.largest_allocation as f64 / MIB), 2),
        spread(runs.iter().map(|r| r.memory.cancel_and_drop.as_secs_f64() * 1e6), 0),
        if (peak_heap as u64).max(peak_estimate) <= MEMORY_GOAL { "yes" } else { "NO" },
    );

    for stage in 0..perf::STAGES.len() {
        if first.units.stages[stage].steps == 0 {
            continue;
        }
        let maxima: Vec<String> = runs.iter().map(|r| format!("{:.0}", us(r.units.stages[stage].max_ns))).collect();
        let min_max = runs.iter().map(|r| r.units.stages[stage].max_ns).min().unwrap_or(0);
        let over = |i: usize| spread(runs.iter().map(|r| r.units.stages[stage].over[i] as f64), 0);
        let _ = writeln!(
            out.stages,
            "| `{name}` | {} | {} | {} | {:.0} | {} | {} | {} |",
            perf::stage_label(stage),
            first.units.stages[stage].steps,
            maxima.join(" / "),
            us(min_max),
            over(0),
            over(1),
            over(2),
        );
    }

    let mut slowest: Vec<&Watch> = watch.iter().filter(|w| w.slowest).collect();
    slowest.sort_by_key(|w| std::cmp::Reverse((w.min_ns, w.first_ns)));
    for w in slowest {
        let _ = writeln!(
            out.slowest,
            "| `{name}` | {} | {} | {:.0} | {:.1} |",
            w.index,
            perf::stage_label(w.stage),
            us(w.first_ns),
            us(w.min_ns)
        );
    }

    let mut above: Vec<&Watch> = watch.iter().filter(|w| w.min_ns > perf::SUSPECT_NS).collect();
    above.sort_by_key(|w| std::cmp::Reverse(w.min_ns));
    for w in above.iter().take(40) {
        let _ = writeln!(out.above, "| `{name}` | {} | {} | {:.0} |", w.index, perf::stage_label(w.stage), us(w.min_ns));
    }
    if above.len() > 40 {
        let _ = writeln!(out.above, "| `{name}` | {} more steps above 100 µs | | |", above.len() - 40);
    }
    if dropped > 0 {
        let _ = writeln!(out.above, "| `{name}` | {dropped} slow steps of run 1 were not measured again | | |");
    }
}

fn main() -> ExitCode {
    let mut runs = 3usize;
    let mut only = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--runs", Some(v)) if v.parse::<usize>().is_ok_and(|n| n > 0) => runs = v.parse().unwrap_or(runs),
            ("--only", Some(v)) => only = Some(v),
            _ => {
                eprintln!("usage: perf_ours [--runs N] [--only FIXTURE]");
                return ExitCode::FAILURE;
            }
        }
    }
    let cases = cases::perf_cases();
    if let Some(name) = &only
        && !cases.iter().any(|c| c.name == name)
    {
        let names: Vec<&str> = cases.iter().map(|c| c.name).collect();
        eprintln!("unknown fixture {name}; fixtures: {}", names.join(", "));
        return ExitCode::FAILURE;
    }

    let timer_ns = perf::timer_cost_ns();
    let mut out = Report::default();
    let mut failed = false;
    for case in cases.iter().filter(|c| only.as_ref().is_none_or(|n| c.name == n)) {
        eprintln!("measuring {}", case.name);
        let mut name = case.name.to_owned();
        let mut result = measure(case, runs, MAX_SCRATCH);
        if let Err(e) = &result
            && e.contains("limit exceeded")
        {
            let _ = writeln!(out.time, "| `{name}` | ERR at {} MiB: {e} | | | | | |", MAX_SCRATCH >> 20);
            name = format!("{name} (max_scratch {} MiB)", RETRY_SCRATCH >> 20);
            result = measure(case, runs, RETRY_SCRATCH);
        }
        match result {
            Ok((measured, watch, dropped)) => report(&mut out, &name, case, &measured, &watch, dropped, timer_ns),
            Err(e) => {
                failed = true;
                let _ = writeln!(out.time, "| `{name}` | ERR: {e} | | | | | |");
            }
        }
    }

    println!("# ground3d performance: {runs} runs, median (min..max); Instant pair costs {timer_ns:.0} ns");
    println!(
        "Limits: max_cells {MAX_CELLS}, max_scratch {} MiB. Goals: peak <= {} MiB, total <= {} s.",
        MAX_SCRATCH >> 20,
        MEMORY_GOAL >> 20,
        TIME_GOAL_MS / 1000.0
    );
    println!("\n## Total time (unlimited budget and work(256))\n");
    println!("| Fixture | Triangles | Polys | Unlimited (ms) | work(256) (ms) | work(256) steps | total <= 5 s |");
    println!("|---|---:|---:|---:|---:|---:|---|");
    print!("{}", out.time);
    println!("\n## Single work units (work(1), times in µs; quantiles are 1 µs bucket upper edges)\n");
    println!(
        "| Fixture | Steps | p50 | p95 | p99 | p99.9 | max | longest op (min over runs) | sum with timer (ms) | sum without timer (ms) | BakeJob::new |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    print!("{}", out.units);
    println!("\n## Memory and cancel\n");
    println!(
        "| Fixture | Peak heap (MiB) | Peak estimate (MiB) | at work unit | Allocations | Largest alloc (MiB) | cancel+drop (µs) | peak <= 128 MiB |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---|");
    print!("{}", out.memory);
    println!("\n## Per stage (µs)\n");
    println!("| Fixture | Stage | Steps | max of each run | min over runs of max | > 50 µs | > 100 µs | > 250 µs |");
    println!("|---|---|---:|---:|---:|---:|---:|---:|");
    print!("{}", out.stages);
    println!("\n## The {} slowest steps of run 1, minimum over all runs (µs)\n", perf::SLOWEST);
    println!("| Fixture | Step | Stage | run 1 | min over runs |");
    println!("|---|---:|---|---:|---:|");
    print!("{}", out.slowest);
    println!("\n## Every step above 100 µs in all runs\n");
    println!("| Fixture | Step | Stage | min over runs (µs) |");
    println!("|---|---:|---|---:|");
    if out.above.is_empty() {
        println!("| none | | | |");
    }
    print!("{}", out.above);
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
