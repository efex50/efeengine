//! Seam & tiling tests (G13) for WP6 3D ground navigation baking.

use efeengine_core::math::Vec3;
use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, GroundBakeSettings, GroundInput, NavExtent, NavFilter, NavPath,
    NavPoint, PathOutcome, PathQuery, Quantizer, SearchScratch, TransitionKind, Triangle3, find_path_blocking, validate_mesh,
};

fn add_box(tris: &mut Vec<Triangle3>, id: &mut u64, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32) {
    let mut q = |a, b, c, d| {
        *id += 1;
        tris.push(Triangle3::new(a, b, c, 0, *id));
        *id += 1;
        tris.push(Triangle3::new(a, c, d, 0, *id));
    };
    q(Vec3::new(x0, y1, z0), Vec3::new(x0, y1, z1), Vec3::new(x1, y1, z1), Vec3::new(x1, y1, z0));
    q(Vec3::new(x0, y0, z1), Vec3::new(x0, y0, z0), Vec3::new(x1, y0, z0), Vec3::new(x1, y0, z1));
    q(Vec3::new(x0, y0, z1), Vec3::new(x1, y0, z1), Vec3::new(x1, y1, z1), Vec3::new(x0, y1, z1));
    q(Vec3::new(x1, y0, z0), Vec3::new(x0, y0, z0), Vec3::new(x0, y1, z0), Vec3::new(x1, y1, z0));
    q(Vec3::new(x1, y0, z1), Vec3::new(x1, y0, z0), Vec3::new(x1, y1, z0), Vec3::new(x1, y1, z1));
    q(Vec3::new(x0, y0, z0), Vec3::new(x0, y0, z1), Vec3::new(x0, y1, z1), Vec3::new(x0, y1, z0));
}

fn diagonal_corridor_tris() -> Vec<Triangle3> {
    let mut tris = Vec::new();
    let mut id = 0u64;
    add_box(&mut tris, &mut id, 0.0, -0.25, 0.0, 16.0, 0.0, 16.0);
    for i in 0..8 {
        let s = i as f32 * 2.0;
        if s + 4.0 < 16.0 {
            add_box(&mut tris, &mut id, s, 0.0, s + 3.5, s + 2.0, 2.5, 16.0);
            add_box(&mut tris, &mut id, s + 3.5, 0.0, s, 16.0, 2.5, s + 2.0);
        }
    }
    tris
}

fn bake(tris: Vec<Triangle3>, tile_cells: u16) -> efeengine_navigation::BakedMap {
    let settings = GroundBakeSettings::indoor_default().with_tile_cells(tile_cells);
    let cfg = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters());
    let mut job = BakeJob::new(BakeInput::Ground3D(GroundInput::new(tris, settings)), cfg, BakeLimits::default()).unwrap();
    loop {
        match job.step(BakeBudget::unlimited()).unwrap() {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(map) => return map,
        }
    }
}

#[test]
fn g13_diagonal_corridor_seam_reciprocal_and_tiled_equals_untiled() {
    let tris = diagonal_corridor_tris();
    // tile_cells = 64 at cs = 0.125 puts the seam exactly at x = 8.0 and z = 8.0!
    let tiled = bake(tris.clone(), 64);
    let untiled = bake(tris, 0);

    validate_mesh(&tiled.mesh).expect("tiled mesh valid");
    validate_mesh(&untiled.mesh).expect("untiled mesh valid");

    // Verify cross-tile portals exist and every single one has an exact reciprocal.
    let mut cross_tile_portals = 0usize;
    for t in tiled.mesh.transitions() {
        if t.kind != TransitionKind::Portal {
            continue;
        }
        let p = tiled.mesh.portals()[t.portal_or_action as usize];
        assert_ne!(p.reciprocal, u32::MAX, "unpaired portal across seam");
        let rt = tiled.mesh.transitions()[p.reciprocal as usize];
        let rp = tiled.mesh.portals()[rt.portal_or_action as usize];
        assert_eq!(rp.left, p.right);
        assert_eq!(rp.right, p.left);
        if tiled.mesh.regions()[t.from as usize].tile != tiled.mesh.regions()[t.to as usize].tile {
            cross_tile_portals += 1;
        }
    }
    assert!(cross_tile_portals >= 2, "expected reciprocal portals across x=8 / z=8 diagonal seam, got {cross_tile_portals}");

    // Path across the diagonal seam works identically on both tiled and untiled meshes.
    let ext = NavExtent { horizontal: 1.0, up: 0.5, down: 0.5 };
    let run_path = |mesh: &efeengine_navigation::NavMesh, a: Vec3, b: Vec3| -> Option<f32> {
        let q = PathQuery::new(mesh.map_id(), NavPoint::Three(a), NavPoint::Three(b), efeengine_navigation::FilterId::INVALID, ext);
        let scratch = SearchScratch::with_capacity(16_384, 2048).unwrap();
        let mut path = NavPath::with_capacity(2048, 4096, 64);
        find_path_blocking(mesh.clone().snapshot(), q, NavFilter::all(), scratch, &mut path).ok()?;
        (path.outcome == PathOutcome::Complete).then_some(path.length)
    };
    let len_tiled = run_path(&tiled.mesh, Vec3::new(1.5, 0.0, 1.5), Vec3::new(14.5, 0.0, 14.5)).expect("tiled diagonal path");
    let len_untiled = run_path(&untiled.mesh, Vec3::new(1.5, 0.0, 1.5), Vec3::new(14.5, 0.0, 14.5)).expect("untiled diagonal path");
    assert!((len_tiled - len_untiled).abs() <= 0.15, "tiled len={len_tiled} vs untiled len={len_untiled}");

    // Every sample pair across the diagonal corridor has identical connectivity tiled vs untiled.
    let pts = [
        Vec3::new(1.5, 0.0, 1.5),
        Vec3::new(5.5, 0.0, 5.5),
        Vec3::new(8.5, 0.0, 8.5),
        Vec3::new(11.5, 0.0, 11.5),
        Vec3::new(14.5, 0.0, 14.5),
    ];
    for &a in &pts {
        for &b in &pts {
            let rt = run_path(&tiled.mesh, a, b).is_some();
            let ru = run_path(&untiled.mesh, a, b).is_some();
            assert_eq!(rt, ru, "connectivity mismatch between tiled and untiled for {a:?} -> {b:?}");
        }
    }
}

#[test]
fn negative_coordinates_tile_seam_connects_cleanly() {
    let mut tris = Vec::new();
    let mut id = 0u64;
    add_box(&mut tris, &mut id, -8.0, -0.25, -8.0, 8.0, 0.0, 8.0);
    let tiled = bake(tris.clone(), 32);
    let untiled = bake(tris, 0);
    validate_mesh(&tiled.mesh).unwrap();
    validate_mesh(&untiled.mesh).unwrap();
    let ext = NavExtent::uniform(1.0);
    let q = PathQuery::new(
        tiled.mesh.map_id(),
        NavPoint::Three(Vec3::new(-6.0, 0.0, -6.0)),
        NavPoint::Three(Vec3::new(6.0, 0.0, 6.0)),
        efeengine_navigation::FilterId::INVALID,
        ext,
    );
    let mut path = NavPath::with_capacity(2048, 4096, 64);
    find_path_blocking(tiled.mesh.clone().snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(16_384, 2048).unwrap(), &mut path)
        .unwrap();
    assert_eq!(path.outcome, PathOutcome::Complete);
}
