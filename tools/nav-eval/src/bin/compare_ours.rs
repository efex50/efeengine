//! Differential comparison runner: our `ground3d` baker vs `rerecast 1.0.0` on all fixtures.

#![allow(clippy::disallowed_methods)]

use nav_eval::bake_ours;
use nav_eval::bake_rerecast;
use nav_eval::checks;
use nav_eval::fixtures;
use nav_eval::types::BakeSpec;

fn fmt_ms(micros: u64) -> String {
    format!("{:.3}", micros as f64 / 1000.0)
}

fn main() {
    let indoor = BakeSpec::indoor();
    let terr_spec = BakeSpec::terrain();
    let t64 = fixtures::terrain(64.0, 1.0);
    let diag = fixtures::tile_diagonal_corridor();
    let path_tile = fixtures::pathological_tile();
    let huge_tri = fixtures::huge_single_tri();

    let cases = vec![
        ("flat_obstacles", fixtures::flat_obstacles(), indoor, 262_144usize, 64 * 1024 * 1024u64),
        ("slopes", fixtures::slopes(), indoor, 262_144, 64 * 1024 * 1024),
        ("stairs", fixtures::stairs(), indoor, 262_144, 64 * 1024 * 1024),
        ("two_storeys", fixtures::two_storeys(), indoor, 262_144, 64 * 1024 * 1024),
        ("two_storeys_unconnected", fixtures::two_storeys_unconnected(), indoor, 262_144, 64 * 1024 * 1024),
        ("low_ceiling", fixtures::low_ceiling(), indoor, 262_144, 64 * 1024 * 1024),
        ("narrow_doors", fixtures::narrow_doors(), indoor, 262_144, 64 * 1024 * 1024),
        ("tile_diagonal_corridor", diag, indoor, 262_144, 64 * 1024 * 1024),
        ("pathological_tile_8m", path_tile, indoor, 262_144, 64 * 1024 * 1024),
        ("terrain_64m_cs0.25", t64, terr_spec, 262_144, 64 * 1024 * 1024),
        ("huge_single_tri_100m", huge_tri, terr_spec, 512_000, 128 * 1024 * 1024),
    ];

    println!("| Fixture | Baker | Polys | Area (m²) | Comps | Total (ms) | Longest step (µs) | Steps | Wall/Ceil Viol | Max H Err (m) | Semantic |");
    println!("|---|---|---:|---:|---:|---:|---:|---:|---|---:|---|");

    for (name, mesh, spec, max_cells, max_scratch) in &cases {
        let rr = bake_rerecast::bake(mesh, *spec);
        let (ours, max_step_us, steps) = bake_ours::bake_with_step(mesh, *spec, 256, *max_cells, *max_scratch);
        let (_, max_step1_us, _) = bake_ours::bake_with_step(mesh, *spec, 1, *max_cells, *max_scratch);

        if let Some(ref m) = rr.mesh {
            let area = bake_ours::walkable_area_xz(m);
            let comps = bake_ours::component_count(m);
            let clr = checks::check_clearance(m, mesh, *spec);
            let sem = checks::check_fixture(name, m).join(", ");
            println!(
                "| `{name}` | rerecast | {} | {:.2} | {comps} | {} | {} ({}) | 1 | {}/{} | {:.3} | {sem} |",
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
            println!("| `{name}` | rerecast | ERR | - | - | {} | - | - | - | - | {:?} |", fmt_ms(rr.total_micros), rr.error);
        }

        if let Some(ref m) = ours.mesh {
            let area = bake_ours::walkable_area_xz(m);
            let comps = bake_ours::component_count(m);
            let clr = checks::check_clearance(m, mesh, *spec);
            let sem = checks::check_fixture(name, m).join(", ");
            println!(
                "| `{name}` | ours | {} | {:.2} | {comps} | {} | {max_step_us} (b1={max_step1_us}) | {steps} | {}/{} | {:.3} | {sem} |",
                m.polys.len(),
                area,
                fmt_ms(ours.total_micros),
                clr.wall_violations,
                clr.ceiling_violations,
                clr.max_height_err,
            );
        } else {
            println!("| `{name}` | ours | ERR | - | - | {} | {max_step_us} | {steps} | - | - | {:?} |", fmt_ms(ours.total_micros), ours.error);
        }
    }
}
