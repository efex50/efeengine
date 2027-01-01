//! Adapter and differential evaluation runner for our own `efeengine-navigation` `ground3d` baker.

use std::time::Instant;

use efeengine_core::math::Vec3;
use efeengine_navigation::{
    AgentProfile, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, GroundBakeSettings, GroundInput, NavMode,
    Quantizer, TransitionKind, Triangle3, validate_mesh,
};

use crate::types::{BakeResult, BakeSpec, EvalMesh, MeshData, StageTiming};

/// Convert evaluation `MeshData` into our `Triangle3` slice.
pub fn to_triangles(mesh: &MeshData) -> Vec<Triangle3> {
    mesh.indices
        .iter()
        .enumerate()
        .map(|(i, &[a, b, c])| {
            let va = mesh.vertices[a as usize];
            let vb = mesh.vertices[b as usize];
            let vc = mesh.vertices[c as usize];
            Triangle3::new(Vec3::from_array(va), Vec3::from_array(vb), Vec3::from_array(vc), 0, (i + 1) as u64)
        })
        .collect()
}

/// Convert `BakeSpec` into `GroundBakeSettings`.
pub fn to_settings(spec: BakeSpec) -> GroundBakeSettings {
    let profile = AgentProfile {
        radius: spec.radius,
        height: spec.height,
        max_step: spec.max_step,
        min_step_width: 0.15,
        max_slope_radians: spec.max_slope_deg.to_radians(),
        max_drop: 1.0,
        skin: 0.01,
    };
    GroundBakeSettings::new(profile).with_cell_sizes(spec.cell_size, spec.cell_height).with_tile_cells(64).with_detail_max_error(0.0625)
}

/// Job configuration used by every `nav-eval` bake.
pub fn to_config(spec: BakeSpec) -> BakeConfig {
    BakeConfig::top_down(spec.radius).with_quantizer(Quantizer::meters())
}

/// Job limits for `triangles` input triangles.
pub fn to_limits(triangles: usize, max_cells: usize, max_scratch: u64) -> BakeLimits {
    BakeLimits {
        max_input_points: triangles.saturating_mul(3).max(32_768),
        max_cells,
        max_scratch_bytes: max_scratch,
        ..Default::default()
    }
}

/// Convert our baked `NavMesh` into `EvalMesh` so `checks.rs` evaluates both bakers identically.
pub fn navmesh_to_eval(nav: &efeengine_navigation::NavMesh) -> EvalMesh {
    let q = nav.quantizer();
    let mut vertices = Vec::with_capacity(nav.vertices().len());
    let mut polys = Vec::with_capacity(nav.regions().len());
    let mut neighbors = Vec::with_capacity(nav.regions().len());
    let mut extra_links = Vec::with_capacity(nav.regions().len());
    let mut regions = Vec::with_capacity(nav.regions().len());
    let mut areas = Vec::with_capacity(nav.regions().len());

    let mut bmin = [f32::MAX; 3];
    let mut bmax = [f32::MIN; 3];

    for r in nav.regions() {
        let rv = nav.region_vertices(r);
        let mut poly = Vec::with_capacity(rv.len());
        for &qp in rv {
            let v = q.dequantize_point(NavMode::Ground3D, qp).as_three().unwrap().to_array();
            for k in 0..3 {
                bmin[k] = bmin[k].min(v[k]);
                bmax[k] = bmax[k].max(v[k]);
            }
            poly.push(vertices.len());
            vertices.push(v);
        }
        let mut nb = vec![None; rv.len()];
        let mut extra = Vec::new();
        for t in nav.region_transitions(r) {
            if t.kind == TransitionKind::Portal {
                let pe = nav.portals()[t.portal_or_action as usize];
                let ei = usize::from(pe.edge_index);
                match nb.get_mut(ei) {
                    Some(slot @ None) => *slot = Some(t.to as usize),
                    _ => extra.push(t.to as usize),
                }
            }
        }
        polys.push(poly);
        neighbors.push(nb);
        extra_links.push(extra);
        regions.push(r.tile);
        areas.push(r.area);
    }

    if nav.regions().is_empty() {
        bmin = [0.0; 3];
        bmax = [0.0; 3];
    }

    EvalMesh {
        vertices,
        raw_vertices: Vec::new(),
        polys,
        neighbors,
        extra_links,
        areas,
        regions,
        max_verts_per_poly: 8,
        bmin,
        bmax,
        cs: 0.0,
        ch: 0.0,
        border_size: 0,
        detail_vert_count: 0,
        detail_tri_count: 0,
    }
}

/// Run our `ground3d` baker with the given cooperative step budget and measure total and worst step time.
pub fn bake_with_step(mesh: &MeshData, spec: BakeSpec, step_work: u64, max_cells: usize, max_scratch: u64) -> (BakeResult, u64, usize) {
    let tris = to_triangles(mesh);
    let settings = to_settings(spec);
    let limits = to_limits(tris.len(), max_cells, max_scratch);
    let input = GroundInput::new(tris, settings);
    let cfg = to_config(spec);

    let t0 = Instant::now();
    let mut job = match BakeJob::new(BakeInput::Ground3D(input), cfg, limits) {
        Ok(j) => j,
        Err(e) => {
            return (
                BakeResult {
                    ok: false,
                    error: Some(e.to_string()),
                    mesh: None,
                    total_micros: t0.elapsed().as_micros() as u64,
                    stages: Vec::new(),
                    max_stage_name: "new",
                    max_stage_micros: t0.elapsed().as_micros() as u64,
                    max_tri_micros: 0,
                    peak_heap_bytes: 0,
                    alloc_count: 0,
                },
                0,
                0,
            );
        }
    };

    let mut max_step_micros = 0u64;
    let mut steps = 0usize;
    let mut max_stage_name = "step";
    let mut last_stage = job.stats().stage;

    let baked = loop {
        let s0 = Instant::now();
        let res = job.step(BakeBudget::work(step_work));
        let dt = s0.elapsed().as_micros() as u64;
        steps += 1;
        if dt > max_step_micros {
            max_step_micros = dt;
            max_stage_name = stage_name(last_stage);
        }
        match res {
            Ok(BakeProgress::Pending(st)) => {
                last_stage = st.stage;
            }
            Ok(BakeProgress::Complete(map)) => break map,
            Err(e) => {
                return (
                    BakeResult {
                        ok: false,
                        error: Some(e.to_string()),
                        mesh: None,
                        total_micros: t0.elapsed().as_micros() as u64,
                        stages: Vec::new(),
                        max_stage_name,
                        max_stage_micros: max_step_micros,
                        max_tri_micros: 0,
                        peak_heap_bytes: 0,
                        alloc_count: 0,
                    },
                    max_step_micros,
                    steps,
                );
            }
        }
    };

    let total_micros = t0.elapsed().as_micros() as u64;
    let valid = validate_mesh(&baked.mesh).is_ok();
    let mut eval = navmesh_to_eval(&baked.mesh);
    eval.cs = spec.cell_size;
    eval.ch = spec.cell_height;

    let mut res = BakeResult {
        ok: valid,
        error: if valid { None } else { Some("validate_mesh failed".to_owned()) },
        mesh: Some(eval),
        total_micros,
        stages: vec![StageTiming { name: "max_step", micros: max_step_micros }],
        max_stage_name,
        max_stage_micros: max_step_micros,
        max_tri_micros: max_step_micros,
        peak_heap_bytes: 0,
        alloc_count: steps as u64,
    };
    if !valid {
        res.mesh = None;
    }
    (res, max_step_micros, steps)
}

/// Exact sum of horizontal XZ polygon areas across an `EvalMesh`.
pub fn walkable_area_xz(m: &EvalMesh) -> f64 {
    let mut sum = 0.0f64;
    for poly in &m.polys {
        if poly.len() < 3 {
            continue;
        }
        let a = m.vertices[poly[0]];
        for i in 1..(poly.len() - 1) {
            let b = m.vertices[poly[i]];
            let c = m.vertices[poly[i + 1]];
            let ux = f64::from(b[0]) - f64::from(a[0]);
            let uz = f64::from(b[2]) - f64::from(a[2]);
            let vx = f64::from(c[0]) - f64::from(a[0]);
            let vz = f64::from(c[2]) - f64::from(a[2]);
            sum += 0.5 * (ux * vz - uz * vx).abs();
        }
    }
    sum
}

/// Number of connected components across an `EvalMesh` polygon graph.
pub fn component_count(m: &EvalMesh) -> usize {
    crate::checks::component_labels(m).iter().max().map_or(0, |&last| last + 1)
}

/// Short name of a bake stage.
pub fn stage_name(s: efeengine_navigation::BakeStage) -> &'static str {
    match s {
        efeengine_navigation::BakeStage::Normalize => "normalize",
        efeengine_navigation::BakeStage::Hash => "hash",
        efeengine_navigation::BakeStage::SpatialIndex => "spatial",
        efeengine_navigation::BakeStage::Generate => "generate",
        efeengine_navigation::BakeStage::Merge => "merge",
        efeengine_navigation::BakeStage::Assemble => "assemble",
        efeengine_navigation::BakeStage::Validate => "validate",
        efeengine_navigation::BakeStage::Done => "done",
        efeengine_navigation::BakeStage::Cancelled => "cancelled",
    }
}
