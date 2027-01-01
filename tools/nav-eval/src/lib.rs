//! Standalone evaluation harness for third-party 3D navmesh bakers (WP2).

// Standalone offline evaluation tool (excluded from workspace); reads /proc/self/status and Instant directly.
#![allow(unexpected_cfgs, clippy::disallowed_methods)]

#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod alloc_track;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod bad_input;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod bake_landmark;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod bake_ours;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod bake_rerecast;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod cases;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod checks;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod convert;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod diff;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod fixtures;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark, target_arch = "wasm32")))]
pub mod perf;
#[cfg(not(any(eval_only_none, eval_only_rerecast, eval_only_landmark)))]
pub mod types;

/// Minimal wasm size-measurement exports (selected via `--cfg eval_only_*`).
#[cfg(eval_only_none)]
#[unsafe(no_mangle)]
pub extern "C" fn eval_probe(n: u32) -> u32 {
    n.wrapping_mul(3).wrapping_add(1)
}

#[cfg(eval_only_rerecast)]
#[unsafe(no_mangle)]
pub extern "C" fn eval_probe(n: u32) -> u32 {
    let mut tm = rerecast::TriMesh::default();
    let s = n as f32;
    tm.vertices.push([0.0, 0.0, 0.0].into());
    tm.vertices.push([0.0, 0.0, s].into());
    tm.vertices.push([s, 0.0, 0.0].into());
    tm.indices.push([0u32, 1, 2].into());
    tm.area_types.push(rerecast::AreaType::NOT_WALKABLE);
    tm.mark_walkable_triangles(45.0_f32.to_radians());
    let aabb = tm.compute_aabb().unwrap_or_default();
    let Ok(mut hf) = (rerecast::HeightfieldBuilder { aabb, cell_size: 0.25, cell_height: 0.125 }).build() else {
        return 0;
    };
    if hf.rasterize_triangles(&tm, 2).is_err() {
        return 0;
    }
    hf.filter_low_hanging_walkable_obstacles(2);
    hf.filter_ledge_spans(8, 2);
    hf.filter_walkable_low_height_spans(8);
    let Ok(mut chf) = hf.into_compact(8, 2) else { return 0 };
    chf.erode_walkable_area(2);
    chf.build_distance_field();
    if chf.build_regions(0, 8, 20).is_err() {
        return 0;
    }
    let cs = chf.build_contours(1.3, 12, rerecast::BuildContoursFlags::default());
    let Ok(pm) = cs.into_polygon_mesh(6) else { return 0 };
    let dm = match rerecast::DetailNavmesh::new(&pm, &chf, 1.5, 0.125) {
        Ok(d) => d,
    };
    pm.polygon_count() as u32 + dm.triangles.len() as u32
}

#[cfg(eval_only_landmark)]
#[unsafe(no_mangle)]
pub extern "C" fn eval_probe(n: u32) -> u32 {
    let s = n as f32;
    let verts = [0.0, 0.0, 0.0, 0.0, 0.0, s, s, 0.0, 0.0];
    let idx = [0i32, 1, 2];
    let mut cfg = landmark::RecastConfig::default();
    cfg.cs = 0.25;
    cfg.ch = 0.125;
    cfg.walkable_height = 8;
    cfg.walkable_climb = 2;
    cfg.walkable_radius = 2;
    cfg.calculate_grid_size([0.0, 0.0, 0.0].into(), [s, 2.0, s].into());
    let builder = landmark::RecastBuilder::new(cfg);
    match builder.build_mesh(&verts, &idx) {
        Ok((pm, dm)) => pm.poly_count() as u32 + dm.tri_count() as u32,
        Err(_) => 0,
    }
}

/// Wasm32 parity exports running the exact same fixture code as native (`baker`: 0 = rerecast, 1 = landmark).
#[cfg(all(target_arch = "wasm32", not(any(eval_only_none, eval_only_rerecast, eval_only_landmark))))]
mod wasm_exports {
    use std::sync::atomic::{AtomicU32, Ordering};

    static LAST_POLYS: AtomicU32 = AtomicU32::new(0);
    static LAST_VERTS: AtomicU32 = AtomicU32::new(0);
    static LAST_OK: AtomicU32 = AtomicU32::new(0);

    #[unsafe(no_mangle)]
    pub extern "C" fn eval_parity_hash(baker: u32, fixture_id: u32) -> u64 {
        let Some((_, mesh)) = crate::fixtures::parity_fixture(fixture_id) else {
            LAST_OK.store(0, Ordering::Relaxed);
            return 0;
        };
        let spec = crate::types::BakeSpec::indoor();
        let res = if baker == 0 { crate::bake_rerecast::bake(&mesh, spec) } else { crate::bake_landmark::bake(&mesh, spec) };
        if let Some(m) = res.mesh {
            LAST_POLYS.store(m.polys.len() as u32, Ordering::Relaxed);
            LAST_VERTS.store(m.vertices.len() as u32, Ordering::Relaxed);
            LAST_OK.store(1, Ordering::Relaxed);
            m.canonical_hash()
        } else {
            LAST_POLYS.store(0, Ordering::Relaxed);
            LAST_VERTS.store(0, Ordering::Relaxed);
            LAST_OK.store(0, Ordering::Relaxed);
            0
        }
    }

    /// Bake the reference scene of our baker: 1 when input hash and asset bytes equal the native
    /// ones, 0 when they differ, 2 on an error.
    #[unsafe(no_mangle)]
    pub extern "C" fn eval_ground3d_reference() -> u32 {
        use efeengine_navigation::bake::ground3d::reference::{REFERENCE_HASHES, reference_hashes};
        reference_hashes().map_or(2, |hashes| u32::from(hashes == REFERENCE_HASHES))
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn eval_last_polys() -> u32 {
        LAST_POLYS.load(Ordering::Relaxed)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn eval_last_verts() -> u32 {
        LAST_VERTS.load(Ordering::Relaxed)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn eval_last_ok() -> u32 {
        LAST_OK.load(Ordering::Relaxed)
    }
}

#[cfg(all(test, not(any(eval_only_none, eval_only_rerecast, eval_only_landmark))))]
mod tests {
    use crate::bake_landmark;
    use crate::bake_rerecast;
    use crate::checks;
    use crate::convert;
    use crate::fixtures;
    use crate::types::BakeSpec;

    #[test]
    fn rerecast_and_landmark_pass_core_semantics_and_determinism() {
        let spec = BakeSpec::indoor();
        for id in 0..6 {
            let (name, mesh) = fixtures::parity_fixture(id).unwrap();
            let r1 = bake_rerecast::bake(&mesh, spec).mesh.unwrap();
            let r2 = bake_rerecast::bake(&mesh, spec).mesh.unwrap();
            assert_eq!(r1.canonical_hash(), r2.canonical_hash(), "rerecast nondeterministic on {name}");
            let l1 = bake_landmark::bake(&mesh, spec).mesh.unwrap();
            let l2 = bake_landmark::bake(&mesh, spec).mesh.unwrap();
            assert_eq!(l1.canonical_hash(), l2.canonical_hash(), "landmark nondeterministic on {name}");
            let clr = checks::check_clearance(&r1, &mesh, spec);
            assert_eq!(clr.unsupported, 0, "{name} unsupported");
            assert_eq!(clr.wall_violations, 0, "{name} wall violations");
            assert_eq!(clr.ceiling_violations, 0, "{name} ceiling violations");
            let top = checks::check_topology(&r1);
            assert_eq!(top.cw_xz_neg_count, 0, "{name} CW poly");
            assert_eq!(top.reciprocal_mismatch, 0, "{name} reciprocal mismatch");
            assert_eq!(top.edge_endpoint_mismatch, 0, "{name} endpoint mismatch");
        }
    }

    #[test]
    fn storeys_connected_only_by_stairs_and_convert_validates() {
        let spec = BakeSpec::indoor();
        let mesh = fixtures::two_storeys();
        let rr = bake_rerecast::bake(&mesh, spec).mesh.unwrap();
        let sem = checks::check_fixture("two_storeys", &rr);
        assert!(sem.iter().any(|s| s == "storeys_connected=true"), "{sem:?}");
        assert!(sem.iter().any(|s| s == "connected_without_stairs=false"), "{sem:?}");
        let conv = convert::convert_and_validate(&rr, spec, false);
        assert_eq!(conv.polys_rejected, 0);
        assert_eq!(conv.portals_rejected, 0);
        assert!(conv.build_ok && conv.validate_ok, "{conv:?}");
        let conv_rev = convert::convert_and_validate(&rr, spec, true);
        assert_eq!(conv_rev.polys_added, 0);
    }

    #[test]
    fn slope_door_and_headroom_limits_enforced() {
        let spec = BakeSpec::indoor();
        let slopes = bake_rerecast::bake(&fixtures::slopes(), spec).mesh.unwrap();
        let s_sem = checks::check_fixture("slopes", &slopes);
        assert!(s_sem.contains(&"slope_44deg=true".to_string()));
        assert!(s_sem.contains(&"slope_46deg=false".to_string()));

        let low = bake_rerecast::bake(&fixtures::low_ceiling(), spec).mesh.unwrap();
        let l_sem = checks::check_fixture("low_ceiling", &low);
        assert!(l_sem.contains(&"door_h_1.79m=false".to_string()));
        assert!(l_sem.contains(&"door_h_2.00m=true".to_string()));

        let narrow = bake_rerecast::bake(&fixtures::narrow_doors(), spec).mesh.unwrap();
        let n_sem = checks::check_fixture("narrow_doors", &narrow);
        assert!(n_sem.contains(&"door_w_0.60m=false".to_string()));
        assert!(n_sem.contains(&"door_w_1.00m=true".to_string()));

        let uncon = bake_rerecast::bake(&fixtures::two_storeys_unconnected(), spec).mesh.unwrap();
        let u_sem = checks::check_fixture("two_storeys_unconnected", &uncon);
        assert!(u_sem.contains(&"has_ground=true has_bridge=true leaked=false".to_string()));
    }
}
