//! Staged `rerecast` 1.0.0 baker measuring every pipeline stage independently.

use rerecast::{Aabb3d, BuildContoursFlags, DetailNavmesh, HeightfieldBuilder, PolygonNavmesh, TriMesh};

use crate::alloc_track;
use crate::types::{BakeResult, BakeSpec, EvalMesh, MeshData, StageTiming, Timer};

/// Build a `rerecast::TriMesh` from neutral `MeshData`.
pub fn to_trimesh(mesh: &MeshData) -> TriMesh {
    let mut tm = TriMesh::default();
    tm.vertices = mesh.vertices.iter().map(|&v| v.into()).collect();
    tm.indices = mesh.indices.iter().map(|&t| t.into()).collect();
    tm.area_types = vec![rerecast::AreaType::NOT_WALKABLE; tm.indices.len()];
    tm
}

/// Full staged bake returning both the raw `rerecast` meshes and normalized `EvalMesh`.
pub fn bake_raw(
    mesh: &MeshData,
    spec: BakeSpec,
    override_aabb: Option<([f32; 3], [f32; 3])>,
) -> (BakeResult, Option<(PolygonNavmesh, DetailNavmesh)>) {
    alloc_track::reset();
    let Some((bmin, bmax)) = override_aabb.or_else(|| mesh.compute_aabb()) else {
        return (BakeResult::err("empty mesh"), None);
    };
    // Pad AABB vertically by walkable_height so top floors keep headroom and horizontally by border.
    let pad = f32::from(spec.border_size) * spec.cell_size;
    let aabb =
        Aabb3d { min: [bmin[0] - pad, bmin[1], bmin[2] - pad].into(), max: [bmax[0] + pad, bmax[1] + spec.height, bmax[2] + pad].into() };

    let walkable_radius = spec.walkable_radius_cells();
    let walkable_height = spec.walkable_height_cells();
    let walkable_climb = spec.walkable_climb_cells();
    let max_edge_len = spec.max_edge_len();
    let min_region_area = spec.min_region_size * spec.min_region_size;
    let merge_region_area = spec.merge_region_size * spec.merge_region_size;
    let detail_sample_dist = if spec.detail_sample_dist < 0.9 { 0.0 } else { spec.cell_size * spec.detail_sample_dist };
    let detail_sample_max_error = spec.cell_height * spec.detail_sample_max_error;

    let mut stages = Vec::with_capacity(12);

    let t = Timer::start();
    let mut tm = to_trimesh(mesh);
    tm.mark_walkable_triangles(spec.max_slope_deg.to_radians());
    stages.push(StageTiming { name: "mark_walkable", micros: t.elapsed_us() });

    let t = Timer::start();
    let mut hf = match (HeightfieldBuilder { aabb, cell_size: spec.cell_size, cell_height: spec.cell_height }).build() {
        Ok(h) => h,
        Err(e) => return (BakeResult::err(format!("heightfield build: {e}")), None),
    };
    stages.push(StageTiming { name: "hf_alloc", micros: t.elapsed_us() });

    let mut max_tri_micros = 0u64;
    let t = Timer::start();
    for (i, idx) in tm.indices.iter().enumerate() {
        let tri = [tm.vertices[idx.x as usize], tm.vertices[idx.y as usize], tm.vertices[idx.z as usize]];
        let tt = Timer::start();
        if let Err(e) = hf.rasterize_triangle(tri, tm.area_types[i], walkable_climb) {
            return (BakeResult::err(format!("rasterize: {e}")), None);
        }
        let el = tt.elapsed_us();
        if el > max_tri_micros {
            max_tri_micros = el;
        }
    }
    stages.push(StageTiming { name: "rasterize", micros: t.elapsed_us() });

    let t = Timer::start();
    hf.filter_low_hanging_walkable_obstacles(walkable_climb);
    stages.push(StageTiming { name: "filter_low_hang", micros: t.elapsed_us() });

    let t = Timer::start();
    hf.filter_ledge_spans(walkable_height, walkable_climb);
    stages.push(StageTiming { name: "filter_ledge", micros: t.elapsed_us() });

    let t = Timer::start();
    hf.filter_walkable_low_height_spans(walkable_height);
    stages.push(StageTiming { name: "filter_low_height", micros: t.elapsed_us() });

    let t = Timer::start();
    let mut chf = match hf.into_compact(walkable_height, walkable_climb) {
        Ok(c) => c,
        Err(e) => return (BakeResult::err(format!("into_compact: {e}")), None),
    };
    stages.push(StageTiming { name: "into_compact", micros: t.elapsed_us() });

    let t = Timer::start();
    chf.erode_walkable_area(walkable_radius);
    stages.push(StageTiming { name: "erode", micros: t.elapsed_us() });

    let t = Timer::start();
    chf.build_distance_field();
    stages.push(StageTiming { name: "distance_field", micros: t.elapsed_us() });

    let t = Timer::start();
    if let Err(e) = chf.build_regions(spec.border_size, min_region_area, merge_region_area) {
        return (BakeResult::err(format!("build_regions: {e}")), None);
    }
    stages.push(StageTiming { name: "build_regions", micros: t.elapsed_us() });

    let t = Timer::start();
    let contours = chf.build_contours(spec.max_simplification_error, max_edge_len, BuildContoursFlags::default());
    stages.push(StageTiming { name: "build_contours", micros: t.elapsed_us() });

    let t = Timer::start();
    let poly_mesh = match contours.into_polygon_mesh(spec.max_verts_per_poly) {
        Ok(p) => p,
        Err(e) => return (BakeResult::err(format!("into_polygon_mesh: {e}")), None),
    };
    stages.push(StageTiming { name: "poly_mesh", micros: t.elapsed_us() });

    let t = Timer::start();
    let detail_mesh = match DetailNavmesh::new(&poly_mesh, &chf, detail_sample_dist, detail_sample_max_error) {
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
    bake_raw(mesh, spec, None).0
}

fn normalize(pm: &PolygonNavmesh, dm: &DetailNavmesh) -> EvalMesh {
    let orig = pm.aabb.min;
    let cs = pm.cell_size;
    let ch = pm.cell_height;
    let raw_vertices: Vec<[u16; 3]> = pm.vertices.iter().map(|v| [v.x, v.y, v.z]).collect();
    let vertices: Vec<[f32; 3]> =
        pm.vertices.iter().map(|v| [orig.x + f32::from(v.x) * cs, orig.y + f32::from(v.y) * ch, orig.z + f32::from(v.z) * cs]).collect();
    let nvp = usize::from(pm.max_vertices_per_polygon);
    let npolys = pm.polygon_count();
    let mut polys = Vec::with_capacity(npolys);
    let mut neighbors = Vec::with_capacity(npolys);
    for i in 0..npolys {
        let p = &pm.polygons[i * nvp..(i + 1) * nvp];
        let nb = &pm.polygon_neighbors[i * nvp..(i + 1) * nvp];
        let mut pv = Vec::new();
        let mut pn = Vec::new();
        for j in 0..nvp {
            if p[j] == PolygonNavmesh::NO_INDEX {
                break;
            }
            pv.push(usize::from(p[j]));
            pn.push(if nb[j] == PolygonNavmesh::NO_CONNECTION { None } else { Some(usize::from(nb[j])) });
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
        areas: pm.areas.iter().map(|a| a.0).collect(),
        regions: pm.regions.iter().map(|r| u32::from(r.bits())).collect(),
        max_verts_per_poly: nvp,
        bmin: [pm.aabb.min.x, pm.aabb.min.y, pm.aabb.min.z],
        bmax: [pm.aabb.max.x, pm.aabb.max.y, pm.aabb.max.z],
        cs,
        ch,
        border_size: pm.border_size,
        detail_vert_count: dm.vertices.len(),
        detail_tri_count: dm.triangles.len(),
    }
}
