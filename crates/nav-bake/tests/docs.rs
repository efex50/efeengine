//! Keeps the "3D source format" section of `docs/NAVIGATION.md` true: its example bakes, every
//! manifest field is named, the listed defaults and error messages are the ones of the code.

use efe_nav_bake::{ActionKindSource, LinkDirectionSource, NavSource, SurfaceRoleSource, bake_source, parse_source_ron};
use efeengine_navigation::{AssetLimits, BakeLimits, decode_navmesh};

fn section() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/NAVIGATION.md");
    let doc = std::fs::read_to_string(path).expect("read docs/NAVIGATION.md");
    let start = doc.find("## 3D source format (`efe-nav-bake`)").expect("section heading");
    let len = doc[start + 3..].find("\n## ").map_or(doc.len() - start, |at| at + 3);
    doc[start..start + len].to_owned()
}

fn example() -> String {
    let section = section();
    let marked = section.split_once("<!-- efe-nav-bake:ground3d-example -->\n```ron\n").expect("marked example").1;
    marked.split_once("\n```").expect("closing fence").0.to_owned()
}

fn bake_error(source: &str) -> String {
    match parse_source_ron(source).and_then(|s| bake_source(&s, BakeLimits::default(), &AssetLimits::default())) {
        Ok(_) => panic!("expected an error for {source}"),
        Err(err) => err.to_string(),
    }
}

#[test]
fn documented_example_bakes_with_polygons_in_both_areas_and_a_ladder() {
    let source = parse_source_ron(&example()).expect("parse the documented example");
    let bytes = bake_source(&source, BakeLimits::default(), &AssetLimits::default()).expect("bake the documented example");
    let mesh = decode_navmesh(&bytes, &AssetLimits::default()).expect("decode").mesh;
    assert!(mesh.region_count() > 0);
    assert_eq!(mesh.present_areas_mask(), 0b11);
    // One link in both directions.
    assert_eq!(mesh.action_count(), 2);
}

#[test]
fn every_manifest_field_and_name_is_documented() {
    let section = section();
    let mut source: NavSource = parse_source_ron(&example()).expect("parse");
    source.bounds = Some(efe_nav_bake::BoundsSource { min: (0.0, 0.0, 0.0), max: (1.0, 1.0, 1.0) });
    let written = ron::ser::to_string_pretty(&source, ron::ser::PrettyConfig::default()).expect("serialize");
    let mut fields: Vec<&str> = written
        .split(['\n', '(', ','])
        .filter_map(|part| part.split_once(':').map(|(name, _)| name.trim()))
        .filter(|name| !name.is_empty())
        .collect();
    fields.sort_unstable();
    fields.dedup();
    assert!(fields.len() > 30, "{fields:?}");
    for field in fields {
        assert!(section.contains(&format!("`{field}`")), "field `{field}` is not documented");
    }

    use ActionKindSource::{Custom, Door, Drop, DropThrough, Jump, Ladder, Lift, Step, Teleport};
    use SurfaceRoleSource::{Automatic, Excluded, Obstacle, Walkable};
    let names = [Step, Jump, Drop, DropThrough, Ladder, Door, Lift, Teleport, Custom]
        .map(|v| format!("{v:?}"))
        .into_iter()
        .chain([Automatic, Walkable, Obstacle, Excluded].map(|v| format!("{v:?}")))
        .chain([LinkDirectionSource::Forward, LinkDirectionSource::Both].map(|v| format!("{v:?}")));
    for name in names {
        assert!(section.contains(&format!("`{name}`")), "name `{name}` is not documented");
    }
}

#[test]
fn documented_defaults_are_the_defaults_of_the_parser() {
    let minimal = "(format_version: 1, mode: Ground3D, quantizer: (quanta_per_unit: 1024),
        ground: Some((radius: 0.35, height: 1.8, max_step: 0.35, cell_size: 0.125, cell_height: 0.03125)),
        triangles: [(a: (0.0, 0.0, 0.0), b: (0.0, 0.0, 1.0), c: (1.0, 0.0, 1.0), source_id: 1)],
        links3d: [(from: (0.0, 0.0, 0.0), to: (1.0, 0.0, 1.0), snap_extent: (horizontal: 1.0), kind: Jump)])";
    let source = parse_source_ron(minimal).expect("parse the minimal manifest");
    let g = source.ground.expect("ground");
    let t = source.triangles[0];
    let l = &source.links3d[0];
    let defaults = [
        ("mesh_area", source.mesh_area.to_string()),
        ("min_step_width", format!("{:?}", g.min_step_width)),
        ("max_slope_degrees", format!("{:?}", g.max_slope_degrees)),
        ("max_drop", format!("{:?}", g.max_drop)),
        ("skin", format!("{:?}", g.skin)),
        ("tile_cells", g.tile_cells.to_string()),
        ("max_spans_per_column", g.max_spans_per_column.to_string()),
        ("min_region_cells", g.min_region_cells.to_string()),
        ("max_vertices_per_region", g.max_vertices_per_region.to_string()),
        ("filter_hollow_islands", g.filter_hollow_islands.to_string()),
        ("detail_max_error", format!("{:?}", g.detail_max_error)),
        ("area", t.area.to_string()),
        ("role", format!("{:?}", t.role)),
        ("two_sided", t.two_sided.to_string()),
        ("id", l.id.to_string()),
        ("direction", format!("{:?}", l.direction)),
        ("required_capabilities", l.required_capabilities.to_string()),
        ("traversal_cost", l.traversal_cost.to_string()),
        ("user_tag", l.user_tag.to_string()),
        ("enabled", l.enabled.to_string()),
        ("initial_velocity", format!("{:?}", l.initial_velocity)),
        ("duration_ticks", l.duration_ticks.to_string()),
    ];
    let section = section();
    for (field, value) in defaults {
        let row = section.lines().find(|line| line.starts_with(&format!("| `{field}` |"))).unwrap_or_else(|| panic!("no row for {field}"));
        let default_cell = row.split('|').nth(3).map(str::trim);
        assert_eq!(default_cell, Some(format!("`{value}`").as_str()), "default of `{field}`");
    }
    assert_eq!((l.snap_extent.up, l.snap_extent.down), (0.0, 0.0));
    assert!(section.contains("`up` (`0.0`), `down` (`0.0`)"));
    assert_eq!(source.quantizer.origin, (0.0, 0.0, 0.0));
    assert!(section.replace('\n', " ").contains("`origin` (`(x, y, z)`, default `(0.0, 0.0, 0.0)`"));
}

#[test]
fn documented_error_messages_are_the_ones_of_the_code() {
    const GROUND: &str = "radius: 0.35, height: 1.8, max_step: 0.35, cell_size: 0.125, cell_height: 0.03125";
    const FLOOR: &str = "triangles: [(a: (0.0, 0.0, 0.0), b: (0.0, 0.0, 6.0), c: (6.0, 0.0, 6.0), source_id: 1)]";
    let manifest = |ground: &str, rest: &str| {
        format!("(format_version: 1, mode: Ground3D, quantizer: (quanta_per_unit: 1024), ground: Some(({ground})), {rest})")
    };
    let ground = |from: &str, to: &str| {
        assert!(GROUND.contains(from));
        manifest(&GROUND.replace(from, to), FLOOR)
    };
    let extra = |field: &str| manifest(&format!("{GROUND}, {field}"), FLOOR);
    let floor = |from: &str, to: &str| {
        assert!(FLOOR.contains(from));
        manifest(GROUND, &FLOOR.replace(from, to))
    };
    let link = |from: &str, to: &str, more: &str| {
        format!("(from: {from}, to: {to}, snap_extent: (horizontal: 0.5, up: 0.5, down: 0.5), kind: Jump{more})")
    };
    let links = |list: &[String]| manifest(GROUND, &format!("{FLOOR}, links3d: [{}]", list.join(", ")));
    // Two places on the one floor triangle and one far away.
    let (near, other, far) = ("(1.0, 0.0, 5.0)", "(4.5, 0.0, 5.0)", "(50.0, 0.0, 5.0)");

    let cases = [
        manifest(GROUND, FLOOR).replace("format_version: 1", "format_version: 2"),
        "(format_version: 1, mode: Ground3D, quantizer: (quanta_per_unit: 1024))".to_owned(),
        manifest(GROUND, "vertices: [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (1.0, 0.0, 1.0)], indices: [(0, 1, 99)]"),
        manifest(GROUND, FLOOR).replace("quanta_per_unit: 1024", "quanta_per_unit: 1000"),
        ground("radius: 0.35", "radius: 0.0"),
        ground("cell_size: 0.125", "cell_size: 0.0"),
        ground("cell_size: 0.125", "cell_size: 0.0001"),
        ground("cell_size: 0.125", "cell_size: 100.0"),
        extra("max_spans_per_column: 65"),
        extra("max_vertices_per_region: 2"),
        extra("detail_max_error: -1.0"),
        manifest(GROUND, "triangles: []"),
        floor("source_id: 1", "area: 32, source_id: 1"),
        floor("a: (0.0,", "a: (NaN,"),
        floor("a: (0.0,", "a: (1e9,"),
        manifest(GROUND, &format!("{FLOOR}, bounds: Some((min: (1.0, 0.0, 0.0), max: (0.0, 1.0, 1.0)))")),
        links(&[link(far, other, "")]),
        links(&[link(near, near, "")]),
        links(&[link(near, other, ", id: 5"), link(near, other, ", id: 5")]),
        links(&[link(near, other, ", area: 32")]),
        links(&[link(near, other, "").replace("horizontal: 0.5", "horizontal: -0.5")]),
    ];
    let section = section();
    for source in &cases {
        let message = bake_error(source);
        assert!(section.contains(&format!("| `{message}` |")), "not documented: {message}\nfor {source}");
    }
    assert_eq!(
        section
            .lines()
            .filter(|l| l.starts_with("| `unsupported ") || l.starts_with("| `failed ") || l.starts_with("| `bake failed"))
            .count(),
        cases.len()
    );
}
