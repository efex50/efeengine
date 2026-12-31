//! Bad-input and panic-safety probes run under `catch_unwind` on native builds.

use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::bake_landmark;
use crate::bake_rerecast;
use crate::types::{BakeSpec, MeshData};

#[derive(Clone, Debug)]
pub struct BadInputOutcome {
    pub case: &'static str,
    pub rerecast: String,
    pub landmark: String,
}

fn run_rerecast(mesh: &MeshData, spec: BakeSpec, aabb: Option<([f32; 3], [f32; 3])>) -> String {
    match catch_unwind(AssertUnwindSafe(|| bake_rerecast::bake_raw(mesh, spec, aabb).0)) {
        Ok(res) if res.ok => {
            let m = res.mesh.as_ref().unwrap();
            format!("Ok(polys={}, verts={})", m.polys.len(), m.vertices.len())
        }
        Ok(res) => format!("Err({})", res.error.unwrap_or_default()),
        Err(p) => format!("PANIC({})", panic_msg(p)),
    }
}

fn run_landmark(mesh: &MeshData, spec: BakeSpec) -> String {
    match catch_unwind(AssertUnwindSafe(|| bake_landmark::bake(mesh, spec))) {
        Ok(res) if res.ok => {
            let m = res.mesh.as_ref().unwrap();
            format!("Ok(polys={}, verts={})", m.polys.len(), m.vertices.len())
        }
        Ok(res) => format!("Err({})", res.error.unwrap_or_default()),
        Err(p) => format!("PANIC({})", panic_msg(p)),
    }
}

fn panic_msg(p: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic".into()
    }
}

pub fn run_all() -> Vec<BadInputOutcome> {
    let indoor = BakeSpec::indoor();
    let mut out = Vec::new();

    // 1. Empty mesh
    let empty = MeshData::default();
    out.push(BadInputOutcome { case: "empty", rerecast: run_rerecast(&empty, indoor, None), landmark: run_landmark(&empty, indoor) });

    // 2. Degenerate triangles (zero area, collinear, duplicate indices)
    let mut degen = MeshData::default();
    degen.add_tri([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    degen.add_tri([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]);
    degen.vertices.push([5.0, 0.0, 5.0]);
    let last = degen.vertices.len() as u32 - 1;
    degen.indices.push([last, last, last]);
    out.push(BadInputOutcome { case: "degenerate", rerecast: run_rerecast(&degen, indoor, None), landmark: run_landmark(&degen, indoor) });

    // 3. NaN vertex
    let mut nan_m = MeshData::default();
    nan_m.add_tri([0.0, f32::NAN, 0.0], [0.0, 0.0, 4.0], [4.0, 0.0, 0.0]);
    out.push(BadInputOutcome { case: "nan_vertex", rerecast: run_rerecast(&nan_m, indoor, None), landmark: run_landmark(&nan_m, indoor) });

    // 4. Infinity vertex
    let mut inf_m = MeshData::default();
    inf_m.add_tri([0.0, 0.0, 0.0], [f32::INFINITY, 0.0, 4.0], [4.0, 0.0, 0.0]);
    out.push(BadInputOutcome { case: "inf_vertex", rerecast: run_rerecast(&inf_m, indoor, None), landmark: run_landmark(&inf_m, indoor) });

    // 5. Huge offset (small 8 x 8 m floor at x,z = 1_000_000)
    let mut offset = MeshData::default();
    offset.add_floor_slab(1_000_000.0, 1_000_000.0, 1_000_008.0, 1_000_008.0, 0.0, 0.25);
    out.push(BadInputOutcome {
        case: "huge_offset_1e6",
        rerecast: run_rerecast(&offset, indoor, None),
        landmark: run_landmark(&offset, indoor),
    });

    // 6. Extreme coords (1e30 span) — rerecast checks usize overflow; landmark unchecked `width*height` wraps in release.
    let mut extreme = MeshData::default();
    extreme.add_tri([0.0, 0.0, 0.0], [0.0, 0.0, 1e30], [1e30, 0.0, 0.0]);
    out.push(BadInputOutcome {
        case: "extreme_1e30",
        rerecast: run_rerecast(&extreme, indoor, None),
        landmark: "SKIPPED (Heightfield::new has unchecked (width*height) as usize -> i32 overflow/OOM)".into(),
    });

    // 7. Huge span 1e6 x 1e6 (would allocate terabytes in both crates without external guard)
    out.push(BadInputOutcome {
        case: "huge_span_1e6",
        rerecast: "SKIPPED (4e6*4e6 = 1.6e13 cols fits usize -> OOM/abort in HeightfieldBuilder::build)".into(),
        landmark: "SKIPPED (Heightfield::new unchecked vec![SPAN_NULL; num_cells] -> i32 overflow/OOM)".into(),
    });

    // 8. Width > u16::MAX on a thin strip (70_000 * 0.25 = 17_500 m x 0.25 m -> only ~70k cells, ~1 MiB)
    let mut strip = MeshData::default();
    strip.add_floor_slab(0.0, 0.0, 17_500.0, 0.25, 0.0, 0.25);
    let mut strip_spec = BakeSpec::terrain();
    strip_spec.min_region_size = 1;
    out.push(BadInputOutcome {
        case: "width_gt_u16_max",
        rerecast: run_rerecast(&strip, strip_spec, None),
        landmark: run_landmark(&strip, strip_spec),
    });

    // 9. Out-of-bounds triangle index (include one valid tri so AABB is non-empty for landmark)
    let mut oob = MeshData::default();
    oob.add_tri([0.0, 0.0, 0.0], [0.0, 0.0, 4.0], [4.0, 0.0, 0.0]);
    oob.indices.push([0, 1, 99]);
    let lm_oob_hl = match catch_unwind(AssertUnwindSafe(|| bake_landmark::bake_high_level(&oob, indoor))) {
        Ok(Ok(m)) => format!("Ok(polys={})", m.polys.len()),
        Ok(Err(e)) => format!("Err({e})"),
        Err(p) => format!("PANIC({})", panic_msg(p)),
    };
    out.push(BadInputOutcome { case: "oob_index", rerecast: run_rerecast(&oob, indoor, None), landmark: lm_oob_hl });

    // 10. Zero cell_size
    let mut zero_cs = indoor;
    zero_cs.cell_size = 0.0;
    let mut floor = MeshData::default();
    floor.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.25);
    out.push(BadInputOutcome {
        case: "zero_cell_size",
        rerecast: run_rerecast(&floor, zero_cs, None),
        landmark: run_landmark(&floor, zero_cs),
    });

    // 11. Negative cell_size
    let mut neg_cs = indoor;
    neg_cs.cell_size = -0.25;
    out.push(BadInputOutcome {
        case: "neg_cell_size",
        rerecast: run_rerecast(&floor, neg_cs, None),
        landmark: run_landmark(&floor, neg_cs),
    });

    // 12. Inverted AABB passed to rerecast (landmark recomputes AABB from mesh)
    out.push(BadInputOutcome {
        case: "inverted_aabb",
        rerecast: run_rerecast(&floor, indoor, Some(([10.0, 0.0, 10.0], [0.0, 1.0, 0.0]))),
        landmark: "N/A (RecastConfig::calculate_grid_size returns negative width -> Err(InvalidGridSize))".into(),
    });

    // 13. Very tall geometry (y = 0..2500 at ch = 0.03125 -> 80_000 height voxels > u16::MAX)
    let mut tall = MeshData::default();
    tall.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.25);
    tall.add_floor_slab(0.0, 0.0, 4.0, 4.0, 2500.0, 0.25);
    out.push(BadInputOutcome {
        case: "height_gt_u16_max",
        rerecast: run_rerecast(&tall, indoor, None),
        landmark: run_landmark(&tall, indoor),
    });

    out
}
