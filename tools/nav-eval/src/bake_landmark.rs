//! Staged `landmark` 0.2.0 baker measuring every pipeline stage independently.

use landmark::{
    CompactHeightfield, ContourSet, Heightfield, MESH_NULL_IDX, PolyMesh, PolyMeshDetail, RecastBuilder, RecastConfig, erode_walkable_area,
    rasterize_triangle,
};

use crate::alloc_track;
use crate::types::{BakeResult, BakeSpec, EvalMesh, MeshData, StageTiming, Timer};

/// Full staged bake using `landmark` with explicit `flag_merge_threshold = walkable_climb`.
pub fn bake_raw(mesh: &MeshData, spec: BakeSpec, use_monotone: bool) -> (BakeResult, Option<(PolyMesh, PolyMeshDetail)>) {
    alloc_track::reset();
    let Some((bmin, bmax)) = mesh.compute_aabb() else {
        return (BakeResult::err("empty mesh"), None);
    };
    let pad = f32::from(spec.border_size) * spec.cell_size;
    let bmin_v = [bmin[0] - pad, bmin[1], bmin[2] - pad];
    let bmax_v = [bmax[0] + pad, bmax[1] + spec.height, bmax[2] + pad];

    let walkable_radius = i32::from(spec.walkable_radius_cells());
    let walkable_height = i32::from(spec.walkable_height_cells());
    let walkable_climb = i32::from(spec.walkable_climb_cells());
    let min_region_area = i32::from(spec.min_region_size) * i32::from(spec.min_region_size);
    let merge_region_area = i32::from(spec.merge_region_size) * i32::from(spec.merge_region_size);

    let mut cfg = RecastConfig::default();
    cfg.cs = spec.cell_size;
    cfg.ch = spec.cell_height;
    cfg.walkable_slope_angle = spec.max_slope_deg;
    cfg.walkable_height = walkable_height;
    cfg.walkable_climb = walkable_climb;
    cfg.walkable_radius = walkable_radius;
    cfg.max_edge_len = i32::from(spec.max_edge_len());
    cfg.max_simplification_error = spec.max_simplification_error;
    cfg.min_region_area = min_region_area;
    cfg.merge_region_area = merge_region_area;
    cfg.max_vertices_per_polygon = i32::from(spec.max_verts_per_poly);
    cfg.detail_sample_dist = spec.detail_sample_dist;
    cfg.detail_sample_max_error = spec.detail_sample_max_error;
    cfg.border_size = i32::from(spec.border_size);
    cfg.calculate_grid_size(bmin_v.into(), bmax_v.into());
    if let Err(e) = cfg.validate() {
        return (BakeResult::err(format!("config validate: {e}")), None);
    }

    let mut stages = Vec::with_capacity(12);

    let t = Timer::start();
    let slope_thr = (spec.max_slope_deg * core::f32::consts::PI / 180.0).cos();
    let mut areas = vec![0u8; mesh.indices.len()];
    for (i, &[a, b, c]) in mesh.indices.iter().enumerate() {
        let v0 = mesh.vertices[a as usize];
        let v1 = mesh.vertices[b as usize];
        let v2 = mesh.vertices[c as usize];
        let e1 = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
        let e2 = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];
        let nx = e1[1] * e2[2] - e1[2] * e2[1];
        let ny = e1[2] * e2[0] - e1[0] * e2[2];
        let nz = e1[0] * e2[1] - e1[1] * e2[0];
        let len = (nx * nx + ny * ny + nz * nz).sqrt();
        if len >= f32::EPSILON && (ny / len) > slope_thr {
            areas[i] = 1;
        }
    }
    stages.push(StageTiming { name: "mark_walkable", micros: t.elapsed_us() });

    let t = Timer::start();
    let mut hf = Heightfield::new(cfg.width, cfg.height, cfg.bmin, cfg.bmax, cfg.cs, cfg.ch);
    stages.push(StageTiming { name: "hf_alloc", micros: t.elapsed_us() });

    let mut max_tri_micros = 0u64;
    let t = Timer::start();
    for (i, &[a, b, c]) in mesh.indices.iter().enumerate() {
        let v0 = mesh.vertices[a as usize].into();
        let v1 = mesh.vertices[b as usize].into();
        let v2 = mesh.vertices[c as usize].into();
        let tt = Timer::start();
        if let Err(e) = rasterize_triangle(&v0, &v1, &v2, areas[i], &mut hf, walkable_climb) {
            return (BakeResult::err(format!("rasterize: {e}")), None);
        }
        let el = tt.elapsed_us();
        if el > max_tri_micros {
            max_tri_micros = el;
        }
    }
    stages.push(StageTiming { name: "rasterize", micros: t.elapsed_us() });

    let t = Timer::start();
    if let Err(e) = hf.filter_low_hanging_walkable_obstacles(walkable_climb as i16) {
        return (BakeResult::err(format!("filter_low_hang: {e}")), None);
    }
    stages.push(StageTiming { name: "filter_low_hang", micros: t.elapsed_us() });

    let t = Timer::start();
    if let Err(e) = hf.filter_ledge_spans(walkable_height as i16, walkable_climb as i16) {
        return (BakeResult::err(format!("filter_ledge: {e}")), None);
    }
    stages.push(StageTiming { name: "filter_ledge", micros: t.elapsed_us() });

    let t = Timer::start();
    if let Err(e) = hf.filter_walkable_low_height_spans(walkable_height as i16) {
        return (BakeResult::err(format!("filter_low_height: {e}")), None);
    }
    stages.push(StageTiming { name: "filter_low_height", micros: t.elapsed_us() });

    let t = Timer::start();
    let mut chf = match CompactHeightfield::build_from_heightfield(&hf, walkable_height, walkable_climb) {
        Ok(c) => c,
        Err(e) => return (BakeResult::err(format!("into_compact: {e}")), None),
    };
    stages.push(StageTiming { name: "into_compact", micros: t.elapsed_us() });

    let t = Timer::start();
    if walkable_radius > 0
        && let Err(e) = erode_walkable_area(&mut chf, walkable_radius)
    {
        return (BakeResult::err(format!("erode: {e}")), None);
    }
    stages.push(StageTiming { name: "erode", micros: t.elapsed_us() });

    let t = Timer::start();
    if !use_monotone && let Err(e) = chf.build_distance_field() {
        return (BakeResult::err(format!("distance_field: {e}")), None);
    }
    stages.push(StageTiming { name: "distance_field", micros: t.elapsed_us() });

    let t = Timer::start();
    let reg_res = if use_monotone {
        chf.build_regions_monotone(cfg.border_size, min_region_area, merge_region_area)
    } else {
        chf.build_regions(cfg.border_size, min_region_area, merge_region_area)
    };
    if let Err(e) = reg_res {
        return (BakeResult::err(format!("build_regions: {e}")), None);
    }
    stages.push(StageTiming { name: "build_regions", micros: t.elapsed_us() });

    let t = Timer::start();
    let contours = match ContourSet::build_from_compact_heightfield(
        &chf,
        cfg.max_simplification_error,
        cfg.max_edge_len,
        min_region_area,
        merge_region_area,
    ) {
        Ok(c) => c,
        Err(e) => return (BakeResult::err(format!("build_contours: {e}")), None),
    };
    stages.push(StageTiming { name: "build_contours", micros: t.elapsed_us() });

    let t = Timer::start();
    let poly_mesh = match PolyMesh::build_from_contour_set(&contours, cfg.max_vertices_per_polygon as usize) {
        Ok(p) => p,
        Err(e) => return (BakeResult::err(format!("poly_mesh: {e}")), None),
    };
    stages.push(StageTiming { name: "poly_mesh", micros: t.elapsed_us() });

    let detail_sample_dist = if cfg.detail_sample_dist < 0.9 { 0.0 } else { cfg.cs * cfg.detail_sample_dist };
    let detail_sample_max_error = cfg.ch * cfg.detail_sample_max_error;
    let t = Timer::start();
    let detail_mesh = match PolyMeshDetail::build_from_poly_mesh(&poly_mesh, &chf, detail_sample_dist, detail_sample_max_error) {
        Ok(d) => d,
        Err(e) => return (BakeResult::err(format!("detail_mesh: {e}")), None),
    };
    stages.push(StageTiming { name: "detail_mesh", micros: t.elapsed_us() });

    let eval_mesh = normalize(&poly_mesh, &detail_mesh);
    let (peak_heap_bytes, alloc_count) = alloc_track::stats();
    let mut res = BakeResult {
        ok: true,
        error: None,
        stages,
        total_micros: 0,
        max_stage_name: "",
        max_stage_micros: 0,
        max_tri_micros,
        peak_heap_bytes,
        alloc_count,
        mesh: Some(eval_mesh),
    };
    res.finalize_stages();
    (res, Some((poly_mesh, detail_mesh)))
}

pub fn bake(mesh: &MeshData, spec: BakeSpec) -> BakeResult {
    bake_raw(mesh, spec, false).0
}

/// High-level `RecastBuilder::build_mesh` test (uses landmark's hardcoded merge threshold = 1).
pub fn bake_high_level(mesh: &MeshData, spec: BakeSpec) -> Result<EvalMesh, String> {
    let Some((bmin, bmax)) = mesh.compute_aabb() else {
        return Err("empty mesh".into());
    };
    let mut cfg = RecastConfig::default();
    cfg.cs = spec.cell_size;
    cfg.ch = spec.cell_height;
    cfg.walkable_slope_angle = spec.max_slope_deg;
    cfg.walkable_height = i32::from(spec.walkable_height_cells());
    cfg.walkable_climb = i32::from(spec.walkable_climb_cells());
    cfg.walkable_radius = i32::from(spec.walkable_radius_cells());
    cfg.max_edge_len = i32::from(spec.max_edge_len());
    cfg.max_simplification_error = spec.max_simplification_error;
    cfg.min_region_area = i32::from(spec.min_region_size) * i32::from(spec.min_region_size);
    cfg.merge_region_area = i32::from(spec.merge_region_size) * i32::from(spec.merge_region_size);
    cfg.max_vertices_per_polygon = i32::from(spec.max_verts_per_poly);
    cfg.detail_sample_dist = spec.detail_sample_dist;
    cfg.detail_sample_max_error = spec.detail_sample_max_error;
    cfg.calculate_grid_size(bmin.into(), [bmax[0], bmax[1] + spec.height, bmax[2]].into());
    let (verts, indices) = mesh.to_flat_f32_and_i32();
    let builder = RecastBuilder::new(cfg);
    let (pm, dm) = builder.build_mesh(&verts, &indices).map_err(|e| format!("{e}"))?;
    Ok(normalize(&pm, &dm))
}

fn normalize(pm: &PolyMesh, dm: &PolyMeshDetail) -> EvalMesh {
    let bmin = pm.bmin();
    let bmax = pm.bmax();
    let cs = pm.cs();
    let ch = pm.ch();
    let raw_verts = pm.verts();
    let nverts = pm.vert_count();
    let mut raw_vertices = Vec::with_capacity(nverts);
    let mut vertices = Vec::with_capacity(nverts);
    for i in 0..nverts {
        let rx = raw_verts[i * 3];
        let ry = raw_verts[i * 3 + 1];
        let rz = raw_verts[i * 3 + 2];
        raw_vertices.push([rx, ry, rz]);
        vertices.push([bmin.x + f32::from(rx) * cs, bmin.y + f32::from(ry) * ch, bmin.z + f32::from(rz) * cs]);
    }
    let nvp = pm.max_verts_per_poly();
    let npolys = pm.poly_count();
    let raw_polys = pm.polys();
    let mut polys = Vec::with_capacity(npolys);
    let mut neighbors = Vec::with_capacity(npolys);
    for i in 0..npolys {
        let base = i * nvp * 2;
        let mut pv = Vec::new();
        let mut pn = Vec::new();
        for j in 0..nvp {
            let vi = raw_polys[base + j];
            if vi == MESH_NULL_IDX {
                break;
            }
            pv.push(usize::from(vi));
            let nb = raw_polys[base + nvp + j];
            pn.push(if nb == MESH_NULL_IDX { None } else { Some(usize::from(nb)) });
        }
        polys.push(pv);
        neighbors.push(pn);
    }
    EvalMesh {
        vertices,
        raw_vertices,
        polys,
        neighbors,
        extra_links: Vec::new(),
        areas: pm.areas()[..npolys].to_vec(),
        regions: pm.regs()[..npolys].iter().map(|&r| u32::from(r)).collect(),
        max_verts_per_poly: nvp,
        bmin: [bmin.x, bmin.y, bmin.z],
        bmax: [bmax.x, bmax.y, bmax.z],
        cs,
        ch,
        border_size: pm.border_size().max(0) as u16,
        detail_vert_count: dm.vert_count(),
        detail_tri_count: dm.tri_count(),
    }
}
