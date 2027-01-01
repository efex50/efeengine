//! Differential comparison runner: our `ground3d` baker vs `rerecast 1.0.0` on all fixtures.

#![allow(clippy::disallowed_methods)]

use std::fmt::Write as _;

use nav_eval::bake_ours;
use nav_eval::bake_rerecast;
use nav_eval::cases;
use nav_eval::checks;
use nav_eval::diff::{self, Rng, Side};
use nav_eval::types::EvalMesh;

/// Sample points taken from each of the two meshes.
const POINTS_PER_MESH: usize = 20;

fn fmt_ms(micros: u64) -> String {
    format!("{:.3}", micros as f64 / 1000.0)
}

fn fmt_point(p: [f32; 3]) -> String {
    format!("({:.2}, {:.2}, {:.2})", p[0], p[1], p[2])
}

fn differences(name: &str, rr: &EvalMesh, ours: &EvalMesh) -> String {
    let mut out = format!("\n### `{name}`\n\n");
    let cells = diff::cell_diff(rr, ours);
    let _ = writeln!(
        out,
        "Cells: {:.2} m² only in rerecast, {:.2} m² only in ours, {} clusters.",
        cells.only_a,
        cells.only_b,
        cells.clusters.len()
    );
    for (i, c) in cells.clusters.iter().take(5).enumerate() {
        let who = if c.side == Side::A { "rerecast" } else { "ours" };
        let _ = writeln!(
            out,
            "{}. only {who}: {:.2} m², centre {}, x {:.2}..{:.2}, y {:.2}..{:.2}, z {:.2}..{:.2}",
            i + 1,
            c.area,
            fmt_point(c.centre),
            c.min[0],
            c.max[0],
            c.min[1],
            c.max[1],
            c.min[2],
            c.max[2],
        );
    }
    let found = diff::connectivity(rr, ours, POINTS_PER_MESH, &mut Rng(0x6E61_7665_7661_6C00));
    let _ = writeln!(
        out,
        "Connectivity: {} points, {} of {} pairs differ; points without a polygon: rerecast {}, ours {}.",
        found.points,
        found.differing.len(),
        found.points * found.points.saturating_sub(1) / 2,
        found.missing_a.len(),
        found.missing_b.len(),
    );
    for d in found.differing.iter().take(3) {
        let _ = writeln!(out, "- {} to {}: rerecast={}, ours={}", fmt_point(d.from), fmt_point(d.to), d.in_a, d.in_b);
    }
    for (who, missing) in [("rerecast", &found.missing_a), ("ours", &found.missing_b)] {
        for p in missing.iter().take(3) {
            let _ = writeln!(out, "- no polygon of {who} near {}", fmt_point(*p));
        }
    }
    out
}

fn main() {
    println!(
        "| Fixture | Baker | Polys | Area (m²) | ΔArea % | Comps | Total (ms) | Longest step (µs) | Steps | Wall/Ceil Viol | Max H Err (m) | Semantic |"
    );
    println!("|---|---|---:|---:|---:|---:|---:|---:|---:|---|---:|---|");
    let mut details = String::new();

    for case in cases::compare_cases() {
        let (name, mesh, spec) = (case.name, &case.mesh, case.spec);
        let rr = bake_rerecast::bake(mesh, spec);
        let (ours, max_step_us, steps) = bake_ours::bake_with_step(mesh, spec, 256, case.max_cells, case.max_scratch);
        let (_, max_step1_us, _) = bake_ours::bake_with_step(mesh, spec, 1, case.max_cells, case.max_scratch);

        if let Some(ref m) = rr.mesh {
            let area = bake_ours::walkable_area_xz(m);
            let comps = bake_ours::component_count(m);
            let clr = checks::check_clearance(m, mesh, spec);
            let sem = checks::check_fixture(name, m).join(", ");
            println!(
                "| `{name}` | rerecast | {} | {:.2} | - | {comps} | {} | {} ({}) | 1 | {}/{} | {:.3} | {sem} |",
                m.polys.len(),
                area,
                fmt_ms(rr.total_micros),
                rr.max_stage_micros,
                rr.max_stage_name,
                clr.wall_violations,
                clr.ceiling_violations,
                clr.max_height_err,
            );
        } else {
            println!("| `{name}` | rerecast | ERR | - | - | - | {} | - | - | - | - | {:?} |", fmt_ms(rr.total_micros), rr.error);
        }

        if let Some(ref m) = ours.mesh {
            let area = bake_ours::walkable_area_xz(m);
            let delta = rr
                .mesh
                .as_ref()
                .map(bake_ours::walkable_area_xz)
                .filter(|&a| a > 0.0)
                .map_or_else(|| "-".to_owned(), |a| format!("{:+.2}", (area - a) / a * 100.0));
            let comps = bake_ours::component_count(m);
            let clr = checks::check_clearance(m, mesh, spec);
            let sem = checks::check_fixture(name, m).join(", ");
            println!(
                "| `{name}` | ours | {} | {:.2} | {delta} | {comps} | {} | {max_step_us} (b1={max_step1_us}) | {steps} | {}/{} | {:.3} | {sem} |",
                m.polys.len(),
                area,
                fmt_ms(ours.total_micros),
                clr.wall_violations,
                clr.ceiling_violations,
                clr.max_height_err,
            );
        } else {
            println!(
                "| `{name}` | ours | ERR | - | - | - | {} | {max_step_us} | {steps} | - | - | {:?} |",
                fmt_ms(ours.total_micros),
                ours.error
            );
        }

        match (&rr.mesh, &ours.mesh) {
            (Some(rr), Some(ours)) => details.push_str(&differences(name, rr, ours)),
            _ => {
                let _ = writeln!(details, "\n### `{name}`\n\nNot compared: a baker failed.");
            }
        }
    }

    println!("\n## Differences (cells of {} m, same floor within {} m; points as (x, y, z))", diff::CELL_M, diff::TOLERANCE_M);
    print!("{details}");
}
