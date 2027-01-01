//! The committed 3D sample (`ground3d-two-floors`): the `.efnav` must be what the CLI bakes from its
//! source today, and a path must lead from the ground floor over the stairs to the upper floor.

use std::path::PathBuf;
use std::process::Command;

use efe_nav_bake::{bake_source, parse_source_ron};
use efeengine_core::math::Vec3;
use efeengine_navigation::{
    AssetLimits, BakeLimits, BakedMap, FilterId, NavExtent, NavFilter, NavMode, NavPath, NavPoint, PathOutcome, PathQuery, SearchScratch,
    decode_navmesh, find_path_blocking,
};

const SOURCE: &str = "examples/navigation/assets/navigation/ground3d-two-floors.navsrc";
const ASSET: &str = "examples/navigation/assets/navigation/ground3d-two-floors.efnav";

fn repo_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(relative)
}

#[test]
fn committed_asset_matches_a_fresh_cli_bake() {
    let dir = std::env::temp_dir().join(format!("efe_nav_bake_sample3d_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let out_path = dir.join("fresh.efnav");
    let out = Command::new(env!("CARGO_BIN_EXE_efe-nav-bake"))
        .arg("bake")
        .arg(repo_path(SOURCE))
        .arg("--output")
        .arg(&out_path)
        .output()
        .expect("run efe-nav-bake");
    assert!(out.status.success(), "bake stderr: {}", String::from_utf8_lossy(&out.stderr));
    let fresh = std::fs::read(&out_path).expect("read fresh asset");
    let committed = std::fs::read(repo_path(ASSET)).expect("read committed asset");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        fresh == committed,
        "{ASSET} is out of date. Update it from the repository root with:\n\
         cargo run -p efe-nav-bake -- bake {SOURCE} --output {ASSET}"
    );
}

#[test]
fn committed_asset_has_a_path_over_the_stairs_between_the_floors() {
    let source = parse_source_ron(&std::fs::read_to_string(repo_path(SOURCE)).expect("read source")).expect("parse source");
    assert!(source.triangles.len() + source.indices.len() < 200, "the sample must stay small enough to read");

    let bytes = std::fs::read(repo_path(ASSET)).expect("read committed asset");
    let baked = decode_navmesh(&bytes, &AssetLimits::default()).expect("decode committed asset");
    assert_eq!(baked.mode, NavMode::Ground3D);

    let search = |baked: &BakedMap, from: Vec3, to: Vec3| {
        let query = PathQuery::new(
            baked.mesh.map_id(),
            NavPoint::Three(from),
            NavPoint::Three(to),
            FilterId::INVALID,
            NavExtent { horizontal: 0.25, up: 0.25, down: 0.25 },
        );
        let scratch = SearchScratch::with_capacity(4096, 512).expect("scratch");
        let mut path = NavPath::with_capacity(512, 512, 16);
        find_path_blocking(baked.mesh.clone().snapshot(), query, NavFilter::all(), scratch, &mut path).map(|_| path)
    };

    // The same (x, z) on both floors: the way between them is over the stairs, far longer than the
    // 2.5 m of height difference.
    let below = Vec3::new(1.0, 0.0, 3.0);
    let above = Vec3::new(1.0, 2.5, 3.0);
    for (from, to) in [(below, above), (above, below)] {
        let found = search(&baked, from, to).expect("path query");
        assert_eq!(found.outcome, PathOutcome::Complete, "{from:?} -> {to:?}");
        assert!(found.length > 10.0, "length {}", found.length);
        let points: Vec<Vec3> = found.points().iter().map(|p| p.position.as_three().expect("3D point")).collect();
        assert!((points[0].y - from.y).abs() < 0.1, "{points:?}");
        assert!((points[points.len() - 1].y - to.y).abs() < 0.1, "{points:?}");
        // The path passes both ends of the flight (x 3.0..6.375, z 0..1.5). How many points lie in
        // between is up to path smoothing.
        let on_flight = |p: &&Vec3| p.z < 1.5 && p.x > 2.5 && p.x < 6.5;
        assert!(points.iter().filter(on_flight).any(|p| p.y > 2.4 && p.x < 3.5), "{points:?}");
        assert!(points.iter().filter(on_flight).any(|p| p.y < 0.3 && p.x > 5.9), "{points:?}");
    }

    // Without the treads (all but the first four triangles, which are the two floors) the floors
    // are not connected, so the path above really uses the stairs.
    let mut no_stairs = source;
    no_stairs.indices.truncate(4);
    let bytes = bake_source(&no_stairs, BakeLimits::default(), &AssetLimits::default()).expect("bake without stairs");
    let baked = decode_navmesh(&bytes, &AssetLimits::default()).expect("decode without stairs");
    let found = search(&baked, below, above);
    assert!(!found.as_ref().is_ok_and(|p| p.outcome == PathOutcome::Complete), "{found:?}");
}
