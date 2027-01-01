//! Integration tests for `efe-nav-bake`: library helpers and CLI binary covering `bake`,
//! `inspect`, `validate`, `check` (fresh and stale) and hostile/unsupported inputs.

use std::path::PathBuf;
use std::process::Command;

use efe_nav_bake::{bake_source, check_source_against_asset, inspect_asset, parse_source_ron, validate_asset};
use efeengine_navigation::{AssetLimits, BakeLimits};

fn demo_navsrc_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/navigation/assets/navigation/topdown-room.navsrc")
}

fn demo_efnav_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/navigation/assets/navigation/topdown-room.efnav")
}

fn temp_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("efe_nav_bake_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir.join(name)
}

#[test]
fn library_bake_inspect_validate_and_check_roundtrip() {
    let text = std::fs::read_to_string(demo_navsrc_path()).expect("read demo navsrc");
    let source = parse_source_ron(&text).expect("parse demo navsrc");
    let bytes = bake_source(&source, BakeLimits::default(), &AssetLimits::default()).expect("bake demo navsrc");

    // Deterministic output.
    let bytes2 = bake_source(&source, BakeLimits::default(), &AssetLimits::default()).expect("re-bake");
    assert_eq!(bytes, bytes2);

    let inspect = inspect_asset(&bytes, &AssetLimits::default()).expect("inspect");
    assert!(inspect.contains("format: .efnav v1.0"));
    assert!(inspect.contains("mode: TopDown2D"));
    assert!(inspect.contains("ACTN") && inspect.contains("EDGE") && inspect.contains("PROF"));
    assert!(inspect.contains("PRTL") && inspect.contains("REGN") && inspect.contains("VERT"));

    let valid = validate_asset(&bytes, &AssetLimits::default()).expect("validate");
    assert!(valid.contains("valid .efnav"));

    check_source_against_asset(&source, &bytes, BakeLimits::default(), &AssetLimits::default()).expect("check matches");

    // Mutate radius -> source hash changes -> check must report stale asset.
    let mut stale_source = source;
    stale_source.top_down.as_mut().unwrap().radius = 0.6;
    assert!(check_source_against_asset(&stale_source, &bytes, BakeLimits::default(), &AssetLimits::default()).is_err());

    // Hostile asset rejected.
    let mut bad = bytes;
    bad[10] ^= 0xFF;
    assert!(validate_asset(&bad, &AssetLimits::default()).is_err());
    assert!(inspect_asset(&bad, &AssetLimits::default()).is_err());
}

#[test]
fn unsupported_version_and_mode_are_refused() {
    let bad_ver = "(format_version: 2, mode: TopDown2D, quantizer: (quanta_per_unit: 1024), top_down: None)";
    assert!(parse_source_ron(bad_ver).is_err());

    let bad_mode = "(format_version: 1, mode: Ground3D, quantizer: (quanta_per_unit: 1024), top_down: None)";
    let src = parse_source_ron(bad_mode).unwrap();
    assert!(bake_source(&src, BakeLimits::default(), &AssetLimits::default()).is_err());
}

#[test]
fn cli_binary_bake_inspect_validate_check_and_stale_exit_codes() {
    let bin = env!("CARGO_BIN_EXE_efe-nav-bake");
    let src_path = demo_navsrc_path();
    let out_path = temp_file("cli_roundtrip.efnav");
    let stale_src_path = temp_file("stale.navsrc");

    let out = Command::new(bin).args(["bake", src_path.to_str().unwrap(), "--output", out_path.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "bake stderr: {}", String::from_utf8_lossy(&out.stderr));

    let out = Command::new(bin).args(["inspect", out_path.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "inspect stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("format: .efnav v1.0"));

    let out = Command::new(bin).args(["validate", out_path.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "validate stderr: {}", String::from_utf8_lossy(&out.stderr));

    let out = Command::new(bin).args(["check", src_path.to_str().unwrap(), "--asset", out_path.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "check stderr: {}", String::from_utf8_lossy(&out.stderr));

    // Check against modified manifest must exit non-zero.
    let stale_text = std::fs::read_to_string(&src_path).unwrap().replace("radius: 0.45", "radius: 0.55");
    std::fs::write(&stale_src_path, stale_text).unwrap();
    let out = Command::new(bin).args(["check", stale_src_path.to_str().unwrap(), "--asset", out_path.to_str().unwrap()]).output().unwrap();
    assert!(!out.status.success(), "stale check must fail");
    assert!(String::from_utf8_lossy(&out.stderr).contains("stale asset"));

    // Committed demo asset must match committed demo .navsrc bit-for-bit.
    if demo_efnav_path().exists() {
        let out =
            Command::new(bin).args(["check", src_path.to_str().unwrap(), "--asset", demo_efnav_path().to_str().unwrap()]).output().unwrap();
        assert!(out.status.success(), "demo check stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(std::fs::read(&out_path).unwrap(), std::fs::read(demo_efnav_path()).unwrap());
    }

    let _ = std::fs::remove_file(&out_path);
    let _ = std::fs::remove_file(&stale_src_path);
}

#[test]
fn ground3d_inline_triangles_and_indexed_mesh_roundtrip() {
    let ron_text = r"(
        format_version: 1,
        mode: Ground3D,
        quantizer: (quanta_per_unit: 1024),
        ground: Some((
            radius: 0.35,
            height: 1.80,
            max_step: 0.35,
            cell_size: 0.125,
            cell_height: 0.03125,
            tile_cells: 64,
        )),
        triangles: [
            (a: (0.0, 0.0, 0.0), b: (0.0, 0.0, 6.0), c: (6.0, 0.0, 6.0), area: 0, source_id: 1),
            (a: (0.0, 0.0, 0.0), b: (6.0, 0.0, 6.0), c: (6.0, 0.0, 0.0), area: 0, source_id: 2),
        ],
        vertices: [
            (0.0, 4.0, 0.0),
            (0.0, 4.0, 6.0),
            (6.0, 4.0, 6.0),
            (6.0, 4.0, 0.0),
        ],
        indices: [(0, 1, 2), (0, 2, 3)],
        mesh_area: 1,
    )";
    let source = parse_source_ron(ron_text).expect("parse ground3d navsrc");
    let bytes = bake_source(&source, BakeLimits::default(), &AssetLimits::default()).expect("bake ground3d");
    let bytes2 = bake_source(&source, BakeLimits::default(), &AssetLimits::default()).expect("re-bake ground3d");
    assert_eq!(bytes, bytes2);

    let inspect = inspect_asset(&bytes, &AssetLimits::default()).expect("inspect ground3d");
    assert!(inspect.contains("mode: Ground3D"), "inspect: {inspect}");
    assert!(validate_asset(&bytes, &AssetLimits::default()).expect("validate ground3d").contains("mode=Ground3D"));
    check_source_against_asset(&source, &bytes, BakeLimits::default(), &AssetLimits::default()).expect("check matches");

    let mut stale = source;
    stale.ground.as_mut().unwrap().cell_size = 0.25;
    assert!(check_source_against_asset(&stale, &bytes, BakeLimits::default(), &AssetLimits::default()).is_err());

    // Out-of-bounds index must fail cleanly.
    let bad_idx = r"(
        format_version: 1,
        mode: Ground3D,
        quantizer: (quanta_per_unit: 1024),
        ground: Some((radius: 0.35, height: 1.80, max_step: 0.35, cell_size: 0.125, cell_height: 0.03125)),
        vertices: [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)],
        indices: [(0, 1, 99)],
    )";
    let bad_src = parse_source_ron(bad_idx).unwrap();
    assert!(bake_source(&bad_src, BakeLimits::default(), &AssetLimits::default()).is_err());

    // Platform2D needs its own settings.
    let plat = "(format_version: 1, mode: Platform2D, quantizer: (quanta_per_unit: 1024))";
    let plat_src = parse_source_ron(plat).unwrap();
    assert!(bake_source(&plat_src, BakeLimits::default(), &AssetLimits::default()).is_err());
}

#[test]
fn platformer_navsrc_roundtrip_preserves_plnk_fields() {
    let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../navigation/tests/fixtures/platformer/sample.navsrc");
    let text = std::fs::read_to_string(&sample).expect("read platformer sample.navsrc");
    let source = parse_source_ron(&text).expect("parse platformer navsrc");
    let bytes = bake_source(&source, BakeLimits::default(), &AssetLimits::default()).expect("bake platformer navsrc");

    let inspect = inspect_asset(&bytes, &AssetLimits::default()).expect("inspect");
    assert!(inspect.contains("mode: Platform2D"));
    assert!(inspect.contains("PLNK"));
    validate_asset(&bytes, &AssetLimits::default()).expect("validate");
    check_source_against_asset(&source, &bytes, BakeLimits::default(), &AssetLimits::default()).expect("check");

    let decoded = efeengine_navigation::decode_navmesh(&bytes, &AssetLimits::default()).expect("decode");
    assert!(decoded.mesh.actions().iter().any(|a| a.kind == efeengine_navigation::ActionKind::Jump && a.initial_velocity.is_some()));
    assert!(decoded.mesh.actions().iter().any(|a| a.kind == efeengine_navigation::ActionKind::DropThrough && a.support_id == 3));
    assert!(decoded.mesh.actions().iter().any(|a| a.kind == efeengine_navigation::ActionKind::Ladder && a.link_id == 77));
}
