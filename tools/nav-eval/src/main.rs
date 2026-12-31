//! Native runner printing measured WP2 baker evaluation tables.

// Standalone offline evaluation CLI (excluded from workspace); reads CLI args directly.
#![allow(clippy::disallowed_methods)]

use nav_eval::alloc_track;
use nav_eval::bad_input;
use nav_eval::bake_landmark;
use nav_eval::bake_rerecast;
use nav_eval::checks;
use nav_eval::convert;
use nav_eval::fixtures;
use nav_eval::types::{BakeResult, BakeSpec, MeshData};

fn fmt_mb(bytes: usize) -> String {
    format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
}

fn fmt_ms(micros: u64) -> String {
    format!("{:.3}", micros as f64 / 1000.0)
}

fn print_result(baker: &str, name: &str, r: &BakeResult, extra: &str) {
    if !r.ok {
        println!("| {baker} | {name} | ERR | {} | - | - | - | - | {extra} |", r.error.as_deref().unwrap_or(""));
        return;
    }
    let m = r.mesh.as_ref().unwrap();
    println!(
        "| {baker} | {name} | ok | {} ms | {} ms ({}) | {} µs | {} | {} | p={} v={} dtri={} h={:016x} {extra} |",
        fmt_ms(r.total_micros),
        fmt_ms(r.max_stage_micros),
        r.max_stage_name,
        r.max_tri_micros,
        fmt_mb(r.peak_heap_bytes),
        r.alloc_count,
        m.polys.len(),
        m.vertices.len(),
        m.detail_tri_count,
        m.canonical_hash(),
    );
}

fn print_stages(label: &str, r: &BakeResult) {
    if !r.ok {
        return;
    }
    print!("  stages[{label}]: ");
    for s in &r.stages {
        print!("{}={}ms ", s.name, fmt_ms(s.micros));
    }
    println!("(max_tri={}µs)", r.max_tri_micros);
}

fn run_quality_fixture(name: &str, mesh: &MeshData, spec: BakeSpec) {
    let rr = bake_rerecast::bake(mesh, spec);
    let lm = bake_landmark::bake(mesh, spec);
    print_result("rerecast", name, &rr, "");
    print_result("landmark", name, &lm, "");
    if let Some(ref m) = rr.mesh {
        let clr = checks::check_clearance(m, mesh, spec);
        let top = checks::check_topology(m);
        let sem = checks::check_fixture(name, m);
        println!(
            "  check[rerecast/{name}]: samples={} unsup={} wall={} ceil={} max_h_err={:.3} max_wall_pen={:.3} max_ceil_int={:.3} worst={:?}",
            clr.samples,
            clr.unsupported,
            clr.wall_violations,
            clr.ceiling_violations,
            clr.max_height_err,
            clr.max_wall_penetration,
            clr.max_ceiling_intrusion,
            clr.worst_sample
        );
        println!(
            "  topo [rerecast/{name}]: ccw={} cw={} degen={} non_conv={} >8={} edges={} recip_ok={} recip_bad={} end_bad={} y_spread={:.3}",
            top.ccw_xz_neg_count,
            top.cw_xz_neg_count,
            top.degenerate_count,
            top.non_convex_count,
            top.over_8_verts,
            top.neighbor_edges,
            top.reciprocal_ok,
            top.reciprocal_mismatch,
            top.edge_endpoint_mismatch,
            top.max_y_spread
        );
        if !sem.is_empty() {
            println!("  sem  [rerecast/{name}]: {}", sem.join(", "));
        }
    }
    if let Some(ref m) = lm.mesh {
        let clr = checks::check_clearance(m, mesh, spec);
        let top = checks::check_topology(m);
        let sem = checks::check_fixture(name, m);
        println!(
            "  check[landmark/{name}]: samples={} unsup={} wall={} ceil={} max_h_err={:.3} max_wall_pen={:.3} max_ceil_int={:.3} worst={:?}",
            clr.samples,
            clr.unsupported,
            clr.wall_violations,
            clr.ceiling_violations,
            clr.max_height_err,
            clr.max_wall_penetration,
            clr.max_ceiling_intrusion,
            clr.worst_sample
        );
        println!(
            "  topo [landmark/{name}]: ccw={} cw={} degen={} non_conv={} >8={} edges={} recip_ok={} recip_bad={} end_bad={} y_spread={:.3}",
            top.ccw_xz_neg_count,
            top.cw_xz_neg_count,
            top.degenerate_count,
            top.non_convex_count,
            top.over_8_verts,
            top.neighbor_edges,
            top.reciprocal_ok,
            top.reciprocal_mismatch,
            top.edge_endpoint_mismatch,
            top.max_y_spread
        );
        if !sem.is_empty() {
            println!("  sem  [landmark/{name}]: {}", sem.join(", "));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let skip_big = args.iter().any(|a| a == "--quick");

    let indoor = BakeSpec::indoor();
    println!("=== 1. Functional & Correctness Fixtures (cs=0.125, ch=0.03125, r=0.35, h=1.80, step=0.35, slope=45°) ===");
    println!("| baker | fixture | status | total | max stage | max tri | peak heap | allocs | summary |");
    for id in 0..6 {
        let (name, mesh) = fixtures::parity_fixture(id).unwrap();
        run_quality_fixture(name, &mesh, indoor);
    }
    let u2 = fixtures::two_storeys_unconnected();
    run_quality_fixture("two_storeys_unconnected", &u2, indoor);

    println!("\n=== 1b. Landmark RecastBuilder::build_mesh (hardcoded flag_merge_threshold=1) on stairs ===");
    let stairs_m = fixtures::stairs();
    match bake_landmark::bake_high_level(&stairs_m, indoor) {
        Ok(m) => println!("  sem  [landmark_hl/stairs]: polys={} {}", m.polys.len(), checks::check_fixture("stairs", &m).join(", ")),
        Err(e) => println!("  landmark_hl/stairs ERR: {e}"),
    }

    println!("\n=== 1c. Landmark Monotone Region Comparison (flat_obstacles, two_storeys) ===");
    for name in ["flat_obstacles", "two_storeys"] {
        let m = if name == "flat_obstacles" { fixtures::flat_obstacles() } else { fixtures::two_storeys() };
        let (r, _) = bake_landmark::bake_raw(&m, indoor, true);
        print_result("landmark_mono", name, &r, "");
        if let Some(ref em) = r.mesh {
            println!("  sem  [landmark_mono/{name}]: {}", checks::check_fixture(name, em).join(", "));
        }
    }

    println!("\n=== 2. Determinism (3 repeated runs per fixture) ===");
    for id in 0..6 {
        let (name, mesh) = fixtures::parity_fixture(id).unwrap();
        let rr_h: Vec<u64> = (0..3).map(|_| bake_rerecast::bake(&mesh, indoor).mesh.unwrap().canonical_hash()).collect();
        let lm_h: Vec<u64> = (0..3).map(|_| bake_landmark::bake(&mesh, indoor).mesh.unwrap().canonical_hash()).collect();
        let rr_same = rr_h.windows(2).all(|w| w[0] == w[1]);
        let lm_same = lm_h.windows(2).all(|w| w[0] == w[1]);
        println!("  {name}: rerecast={rr_same} ({:016x}), landmark={lm_same} ({:016x})", rr_h[0], lm_h[0]);
    }

    println!("\n=== 3. Scaling, Single Tile & Pathological Fixtures ===");
    let terr_spec = BakeSpec::terrain();
    let t64 = fixtures::terrain(64.0, 1.0);
    let t128 = fixtures::terrain(128.0, 1.0);
    let path_tile = fixtures::pathological_tile();
    let huge_tri = fixtures::huge_single_tri();

    for (name, mesh, spec) in [
        ("terrain_64m_cs0.25", &t64, terr_spec),
        ("terrain_128m_cs0.25", &t128, terr_spec),
        ("pathological_tile_8m", &path_tile, indoor),
        ("huge_single_tri_100m", &huge_tri, terr_spec),
    ] {
        println!("-- {name}: verts={} tris={} --", mesh.vertices.len(), mesh.indices.len());
        let rr = bake_rerecast::bake(mesh, spec);
        print_result("rerecast", name, &rr, "");
        print_stages(&format!("rerecast/{name}"), &rr);
        let lm = bake_landmark::bake(mesh, spec);
        print_result("landmark", name, &lm, "");
        print_stages(&format!("landmark/{name}"), &lm);
    }

    if !skip_big {
        let t256 = fixtures::terrain(256.0, 1.0);
        println!("-- terrain_256m_cs0.25: verts={} tris={} --", t256.vertices.len(), t256.indices.len());
        let rr = bake_rerecast::bake(&t256, terr_spec);
        print_result("rerecast", "terrain_256m_cs0.25", &rr, "");
        print_stages("rerecast/terrain_256m", &rr);
        let lm = bake_landmark::bake(&t256, terr_spec);
        print_result("landmark", "terrain_256m_cs0.25", &lm, "");
        print_stages("landmark/terrain_256m", &lm);
    }

    println!("\n=== 4. Tiled Border Baking & Seam Check (diagonal corridor x=8.0) ===");
    let diag = fixtures::tile_diagonal_corridor();
    let mut tile_spec = indoor;
    tile_spec.border_size = tile_spec.walkable_radius_cells() + 3;
    let (rr_l, _) = bake_rerecast::bake_raw(&diag, tile_spec, Some(([0.0, -0.25, 0.0], [8.0, 2.5, 16.0])));
    let (rr_r, _) = bake_rerecast::bake_raw(&diag, tile_spec, Some(([8.0, -0.25, 0.0], [16.0, 2.5, 16.0])));
    print_result("rerecast", "diag_tile_L", &rr_l, "");
    print_result("rerecast", "diag_tile_R", &rr_r, "");
    if let (Some(lm), Some(rm)) = (&rr_l.mesh, &rr_r.mesh) {
        let (lc, rc, mc) = checks::check_tile_seam(lm, rm, 8.0, 0.05);
        println!("  seam[rerecast, x=8.0, border={}]: left_edges={lc} right_edges={rc} matched={mc}", tile_spec.border_size);
        for (side, m) in [("L", lm), ("R", rm)] {
            let mut edges = Vec::new();
            for poly in &m.polys {
                for i in 0..poly.len() {
                    let a = m.vertices[poly[i]];
                    let b = m.vertices[poly[(i + 1) % poly.len()]];
                    if (a[0] - 8.0).abs() <= 0.05 && (b[0] - 8.0).abs() <= 0.05 {
                        edges.push((a[2].min(b[2]), a[2].max(b[2]), a[1], b[1]));
                    }
                }
            }
            edges.sort_by(|a, b| a.0.total_cmp(&b.0));
            println!("  seam_{side}_edges: {edges:?}");
        }
    }
    print_stages("rerecast/diag_tile_L", &rr_l);

    println!("\n=== 4b. Diagnostics: flat_obstacles boxes, rerecast vs landmark diff, huge_offset_1e6 ===");
    let fo = fixtures::flat_obstacles();
    let fo_rr = bake_rerecast::bake(&fo, indoor).mesh.unwrap();
    let fo_lm = bake_landmark::bake(&fo, indoor).mesh.unwrap();
    for (label, bx, bz) in [("box0", 5.0, 5.0), ("box1", 11.5, 9.5), ("box2", 15.0, 5.0)] {
        if let Some(pi) = checks::find_poly_at(&fo_rr, bx, bz, -0.5, 0.5) {
            let vs: Vec<[f32; 3]> = fo_rr.polys[pi].iter().map(|&vi| fo_rr.vertices[vi]).collect();
            println!("  fo_rr {label} ({bx},{bz}) matched poly {pi}: {vs:?}");
        }
    }
    let vdiffs = fo_rr.vertices.iter().zip(&fo_lm.vertices).filter(|(a, b)| a != b).count();
    let pdiffs = fo_rr.polys.iter().zip(&fo_lm.polys).filter(|(a, b)| a != b).count();
    let ndiffs = fo_rr.neighbors.iter().zip(&fo_lm.neighbors).filter(|(a, b)| a != b).count();
    let adiffs = fo_rr.areas.iter().zip(&fo_lm.areas).filter(|(a, b)| a != b).count();
    let rdiffs = fo_rr.regions.iter().zip(&fo_lm.regions).filter(|(a, b)| a != b).count();
    println!("  fo rerecast-vs-landmark diffs: verts={vdiffs} polys={pdiffs} nbs={ndiffs} areas={adiffs} regs={rdiffs}");
    if let Some((i, (a, b))) = fo_rr.areas.iter().zip(&fo_lm.areas).enumerate().find(|(_, (a, b))| a != b) {
        println!("  first area diff at poly {i}: rerecast={a} landmark={b}");
    }
    if let Some((i, (a, b))) = fo_rr.regions.iter().zip(&fo_lm.regions).enumerate().find(|(_, (a, b))| a != b) {
        println!("  first region diff at poly {i}: rerecast={a} landmark={b}");
    }
    let mut off = MeshData::default();
    off.add_floor_slab(1_000_000.0, 1_000_000.0, 1_000_008.0, 1_000_008.0, 0.0, 0.25);
    if let Some(m) = bake_rerecast::bake(&off, indoor).mesh {
        println!("  huge_offset_1e6 rerecast bmin={:?} bmax={:?} sample_v0={:?}", m.bmin, m.bmax, m.vertices.first());
    }
    let mut tall = MeshData::default();
    tall.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.25);
    tall.add_floor_slab(0.0, 0.0, 4.0, 4.0, 2500.0, 0.25);
    if let Some(m) = bake_rerecast::bake(&tall, indoor).mesh {
        println!("  height_gt_u16_max rerecast verts={:?}", m.vertices);
    }

    println!("\n=== 5. NavMesh Conversion & validate_mesh ===");
    for (label, cs, ch) in [("pow2_0.125", 0.125, 0.03125), ("dec_0.10", 0.10, 0.05), ("dec_0.30", 0.30, 0.10)] {
        let mut s = indoor;
        s.cell_size = cs;
        s.cell_height = ch;
        let flat = fixtures::flat_obstacles();
        let st = fixtures::two_storeys();
        let sl = fixtures::slopes();
        for (fname, fmesh) in [("flat_obstacles", &flat), ("two_storeys", &st), ("slopes", &sl)] {
            if let Some(m) = bake_rerecast::bake(fmesh, s).mesh {
                for rev in [false, true] {
                    let c = convert::convert_and_validate(&m, s, rev);
                    if !rev || label == "pow2_0.125" {
                        println!(
                            "  rerecast/{fname}/{label} rev={rev}: polys={}/{} (rej={}, {:?}) portals={}/{} (rej={}, {:?}) build={} valid={} err={:?}",
                            c.polys_added,
                            c.total_polys,
                            c.polys_rejected,
                            c.first_poly_err,
                            c.portals_added,
                            c.portals_attempted,
                            c.portals_rejected,
                            c.first_portal_err,
                            c.build_ok,
                            c.validate_ok,
                            c.final_err
                        );
                    }
                }
            }
            if label == "pow2_0.125"
                && let Some(m) = bake_landmark::bake(fmesh, s).mesh
            {
                let c = convert::convert_and_validate(&m, s, false);
                println!(
                    "  landmark/{fname}/{label} rev=false: polys={}/{} (rej={}, {:?}) portals={}/{} (rej={}, {:?}) build={} valid={} err={:?}",
                    c.polys_added,
                    c.total_polys,
                    c.polys_rejected,
                    c.first_poly_err,
                    c.portals_added,
                    c.portals_attempted,
                    c.portals_rejected,
                    c.first_portal_err,
                    c.build_ok,
                    c.validate_ok,
                    c.final_err
                );
            }
        }
    }
    if let Some(m) = bake_rerecast::bake(&t64, terr_spec).mesh {
        let c = convert::convert_and_validate(&m, terr_spec, false);
        println!(
            "  rerecast/terrain_64m/cs0.25 rev=false: polys={}/{} (rej={}, {:?}) portals={}/{} (rej={}, {:?}) build={} valid={} err={:?}",
            c.polys_added,
            c.total_polys,
            c.polys_rejected,
            c.first_poly_err,
            c.portals_added,
            c.portals_attempted,
            c.portals_rejected,
            c.first_portal_err,
            c.build_ok,
            c.validate_ok,
            c.final_err
        );
    }

    println!("\n=== 6. Bad Input / Panic Probes ===");
    for r in bad_input::run_all() {
        println!("| {} | {} | {} |", r.case, r.rerecast, r.landmark);
    }

    println!("\n=== 7. Process Peak RSS ===");
    match alloc_track::vm_hwm_bytes() {
        Some(b) => println!("VmHWM = {}", fmt_mb(b)),
        None => println!("VmHWM unavailable"),
    }
}
