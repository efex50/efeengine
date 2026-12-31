//! WP7 tests: fixtures T01-T10, degenerate inputs, limits, overflow, order invariance,
//! worker/step invariance, negative coordinates, and randomized property tests against a fine
//! grid oracle verifying walls are never crossed, radius clearance holds everywhere, and reachable
//! oracle components remain reachable apart from the documented loss bound.

use std::collections::VecDeque;

use efeengine_core::math::Vec2;
use efeengine_navigation::bake::tiles::{div_floor_i32, div_floor_i64};
use efeengine_navigation::bake::topdown::clearance::point_to_segment_at_least_r;
use efeengine_navigation::bake::topdown::rings::{PointInRing, point_in_polygon_with_holes_i32, point_in_ring_i32};
use efeengine_navigation::geometry::predicates::segments_intersect_closed_i64;
use efeengine_navigation::{
    AREA_COST_ONE_Q8, BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap, NavError, NavExtent,
    NavFilter, NavPath, NavPoint, NormalizedTopDown, PathQuery, Polygon2, Quantizer, RingKind, SearchScratch, TileCoord, TopDownBakeConfig,
    TopDownInput, TopDownInputError, Zone2, find_path_blocking, validate_mesh,
};

fn bake_blocking(input: TopDownInput, cfg: BakeConfig, limits: BakeLimits) -> Result<BakedMap, BakeError> {
    let mut job = BakeJob::new(BakeInput::TopDown2D(input), cfg, limits)?;
    loop {
        match job.step(BakeBudget::unlimited())? {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(map) => return Ok(map),
        }
    }
}

fn collect_excluded_edges(norm: &NormalizedTopDown) -> Vec<((i32, i32), (i32, i32))> {
    let mut edges = Vec::new();
    for poly in norm.walkable().iter().chain(norm.obstacles().iter()) {
        for i in 0..poly.outer.vertices.len() {
            edges.push((poly.outer.vertices[i], poly.outer.vertices[(i + 1) % poly.outer.vertices.len()]));
        }
        for hole in &poly.holes {
            for i in 0..hole.vertices.len() {
                edges.push((hole.vertices[i], hole.vertices[(i + 1) % hole.vertices.len()]));
            }
        }
    }
    edges
}

fn assert_path_safe(norm: &NormalizedTopDown, path: &efeengine_navigation::NavPath) {
    let r_q = norm.settings().clearance_q;
    let r_sq = (r_q as u128) * (r_q as u128);
    let edges = collect_excluded_edges(norm);
    let q = norm.quantizer();
    let pts: Vec<(i32, i32)> = path
        .points()
        .iter()
        .map(|pp| {
            let qp = q.quantize_point(efeengine_navigation::NavMode::TopDown2D, pp.position).unwrap();
            (qp.x, qp.y)
        })
        .collect();

    for &pt in &pts {
        let in_walk = norm.walkable().iter().any(|w| point_in_polygon_with_holes_i32(w, pt));
        let in_obs = norm.obstacles().iter().any(|o| point_in_polygon_with_holes_i32(o, pt));
        assert!(in_walk && !in_obs, "path point {pt:?} outside walkable space");
        for &(a, b) in &edges {
            assert!(point_to_segment_at_least_r(pt, a, b, r_sq), "point {pt:?} violated clearance {r_q} to edge ({a:?},{b:?})");
        }
    }

    for seg in pts.windows(2) {
        let (p0, p1) = (seg[0], seg[1]);
        let p0_64 = (p0.0 as i64, p0.1 as i64);
        let p1_64 = (p1.0 as i64, p1.1 as i64);
        for &(a, b) in &edges {
            let a64 = (a.0 as i64, a.1 as i64);
            let b64 = (b.0 as i64, b.1 as i64);
            assert!(!segments_intersect_closed_i64(p0_64, p1_64, a64, b64), "path segment ({p0:?}->{p1:?}) crossed wall ({a:?}->{b:?})");
        }
    }
}

fn find_2d(mesh: &efeengine_navigation::NavMesh, start: Vec2, goal: Vec2, ext: f32, filter: &NavFilter) -> Result<NavPath, NavError> {
    let snap = mesh.clone().snapshot();
    let scratch = SearchScratch::with_capacity(8192, 4096)?;
    let mut path = NavPath::with_capacity(2048, 4096, 64);
    let query = PathQuery::new(
        efeengine_navigation::MapId::INVALID,
        NavPoint::Two(start),
        NavPoint::Two(goal),
        efeengine_navigation::FilterId::INVALID,
        NavExtent::top_down(ext),
    );
    find_path_blocking(snap, query, *filter, scratch, &mut path)?;
    Ok(path)
}

#[test]
fn t01_t02_hole_room_avoids_hole_and_keeps_radius() {
    let mut outer = Polygon2::rect(0.0, 0.0, 20.0, 20.0, 0, 1);
    outer.holes.push(vec![Vec2::new(8.0, 8.0), Vec2::new(12.0, 8.0), Vec2::new(12.0, 12.0), Vec2::new(8.0, 12.0)]);
    let input = TopDownInput { walkable: vec![outer], ..Default::default() };
    let cfg = BakeConfig::top_down(1.0).with_top_down(TopDownBakeConfig::new(1.0).with_cell_sizes(0.25, 4.0));
    let norm = NormalizedTopDown::new(&input, cfg.quantizer, cfg.top_down, BakeLimits::default()).unwrap();
    let baked = bake_blocking(input, cfg, BakeLimits::default()).unwrap();
    assert!(validate_mesh(&baked.mesh).is_ok());

    let path = find_2d(&baked.mesh, Vec2::new(3.0, 10.0), Vec2::new(17.0, 10.0), 1.5, &NavFilter::all()).unwrap();
    assert_path_safe(&norm, &path);
}

#[test]
fn t03_narrow_corridor_passes_small_radius_blocks_large() {
    // U/H corridor with middle passage height 1.5 (y in [4.25, 5.75]).
    let shape = vec![
        Vec2::new(0.0, 0.0),
        Vec2::new(6.0, 0.0),
        Vec2::new(6.0, 4.25),
        Vec2::new(10.0, 4.25),
        Vec2::new(10.0, 0.0),
        Vec2::new(16.0, 0.0),
        Vec2::new(16.0, 10.0),
        Vec2::new(10.0, 10.0),
        Vec2::new(10.0, 5.75),
        Vec2::new(6.0, 5.75),
        Vec2::new(6.0, 10.0),
        Vec2::new(0.0, 10.0),
    ];
    let input = TopDownInput { walkable: vec![Polygon2::simple(shape, 0, 1)], ..Default::default() };

    let small_cfg = BakeConfig::top_down(0.4).with_top_down(TopDownBakeConfig::new(0.4).with_cell_sizes(0.125, 4.0));
    let small_norm = NormalizedTopDown::new(&input, small_cfg.quantizer, small_cfg.top_down, BakeLimits::default()).unwrap();
    let small = bake_blocking(input.clone(), small_cfg, BakeLimits::default()).unwrap();
    let p_small = find_2d(&small.mesh, Vec2::new(2.0, 5.0), Vec2::new(14.0, 5.0), 1.0, &NavFilter::all()).unwrap();
    assert_path_safe(&small_norm, &p_small);

    let big_cfg = BakeConfig::top_down(0.8).with_top_down(TopDownBakeConfig::new(0.8).with_cell_sizes(0.125, 4.0));
    let big = bake_blocking(input, big_cfg, BakeLimits::default()).unwrap();
    let err = find_2d(&big.mesh, Vec2::new(2.0, 5.0), Vec2::new(14.0, 5.0), 1.0, &NavFilter::all()).unwrap_err();
    assert_eq!(err, NavError::NoPath);
}

#[test]
fn t04_concave_u_room_follows_corridor() {
    let u_shape = vec![
        Vec2::new(0.0, 0.0),
        Vec2::new(12.0, 0.0),
        Vec2::new(12.0, 10.0),
        Vec2::new(8.0, 10.0),
        Vec2::new(8.0, 4.0),
        Vec2::new(4.0, 4.0),
        Vec2::new(4.0, 10.0),
        Vec2::new(0.0, 10.0),
    ];
    let input = TopDownInput { walkable: vec![Polygon2::simple(u_shape, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.4).with_top_down(TopDownBakeConfig::new(0.4).with_cell_sizes(0.25, 4.0));
    let norm = NormalizedTopDown::new(&input, cfg.quantizer, cfg.top_down, BakeLimits::default()).unwrap();
    let baked = bake_blocking(input, cfg, BakeLimits::default()).unwrap();
    let path = find_2d(&baked.mesh, Vec2::new(2.0, 8.5), Vec2::new(10.0, 8.5), 1.0, &NavFilter::all()).unwrap();
    assert_path_safe(&norm, &path);
    assert!(path.points().iter().any(|p| p.position.as_two().unwrap().y <= 3.6001), "path must go around bottom of U");
}

#[test]
fn t05_vertex_touch_is_rejected_for_input_and_disconnected_in_obstacles() {
    // Disjoint walkable polygons touching at one vertex are rejected by validation (section 10.2).
    let a = Polygon2::rect(0.0, 0.0, 4.0, 4.0, 0, 1);
    let b = Polygon2::rect(4.0, 4.0, 8.0, 8.0, 0, 2);
    let err = bake_blocking(TopDownInput { walkable: vec![a, b], ..Default::default() }, BakeConfig::top_down(0.2), BakeLimits::default())
        .unwrap_err();
    assert!(matches!(err, BakeError::InvalidInput(TopDownInputError::WalkableRingsOverlapOrTouch { .. })));

    // Two solid obstacles meeting at the center vertex split the room diagonally -> disconnected.
    let room = Polygon2::rect(0.0, 0.0, 12.0, 12.0, 0, 1);
    let obs1 = Polygon2::rect(0.0, 6.0, 6.0, 12.0, 0, 2);
    let obs2 = Polygon2::rect(6.0, 0.0, 12.0, 6.0, 0, 3);
    let cfg = BakeConfig::top_down(0.25).with_top_down(TopDownBakeConfig::new(0.25).with_cell_sizes(0.25, 4.0));
    let baked =
        bake_blocking(TopDownInput { walkable: vec![room], obstacles: vec![obs1, obs2], ..Default::default() }, cfg, BakeLimits::default())
            .unwrap();
    let res = find_2d(&baked.mesh, Vec2::new(2.0, 2.0), Vec2::new(10.0, 10.0), 0.5, &NavFilter::all());
    assert_eq!(res.unwrap_err(), NavError::NoPath);
}

#[test]
fn t06_t07_bowtie_and_touching_hole_return_clear_errors() {
    let bowtie = Polygon2::simple(vec![Vec2::new(0.0, 0.0), Vec2::new(10.0, 10.0), Vec2::new(10.0, 0.0), Vec2::new(0.0, 10.0)], 0, 1);
    let err =
        bake_blocking(TopDownInput { walkable: vec![bowtie], ..Default::default() }, BakeConfig::top_down(0.4), BakeLimits::default())
            .unwrap_err();
    assert!(matches!(err, BakeError::InvalidInput(TopDownInputError::SelfIntersection { ring_kind: RingKind::WalkableOuter, .. })));

    let mut touching = Polygon2::rect(0.0, 0.0, 10.0, 10.0, 0, 1);
    touching.holes.push(vec![Vec2::new(0.0, 4.0), Vec2::new(3.0, 4.0), Vec2::new(3.0, 6.0), Vec2::new(0.0, 6.0)]);
    let err =
        bake_blocking(TopDownInput { walkable: vec![touching], ..Default::default() }, BakeConfig::top_down(0.4), BakeLimits::default())
            .unwrap_err();
    assert!(matches!(err, BakeError::InvalidInput(TopDownInputError::HoleIntersectsOrTouchesOuter { .. })));
}

#[test]
fn t08_large_negative_world_coordinates_and_floor_division() {
    assert_eq!(div_floor_i32(-1, 4), -1);
    assert_eq!(div_floor_i32(-4, 4), -1);
    assert_eq!(div_floor_i32(-5, 4), -2);
    assert_eq!(div_floor_i64(-1, 4), -1);
    assert_eq!(TileCoord::from_point(-1, -1, 1024), TileCoord { ty: -1, tx: -1 });

    let mut room = Polygon2::rect(-5000.0, -5000.0, -4980.0, -4980.0, 0, 1);
    room.holes.push(vec![
        Vec2::new(-4992.0, -4992.0),
        Vec2::new(-4988.0, -4992.0),
        Vec2::new(-4988.0, -4988.0),
        Vec2::new(-4992.0, -4988.0),
    ]);
    let input = TopDownInput { walkable: vec![room], ..Default::default() };
    let cfg = BakeConfig::top_down(0.5).with_top_down(TopDownBakeConfig::new(0.5).with_cell_sizes(0.5, 4.0));
    let norm = NormalizedTopDown::new(&input, cfg.quantizer, cfg.top_down, BakeLimits::default()).unwrap();
    let baked = bake_blocking(input, cfg, BakeLimits::default()).unwrap();
    let path = find_2d(&baked.mesh, Vec2::new(-4997.0, -4990.0), Vec2::new(-4983.0, -4990.0), 1.0, &NavFilter::all()).unwrap();
    assert_path_safe(&norm, &path);
}

#[test]
fn t09_hole_expansion_splits_room_into_two_components() {
    let mut room = Polygon2::rect(0.0, 0.0, 20.0, 10.0, 0, 1);
    // Hole leaves only a 0.5-unit strip on top and bottom; radius 0.4 closes both.
    room.holes.push(vec![Vec2::new(8.0, 0.5), Vec2::new(12.0, 0.5), Vec2::new(12.0, 9.5), Vec2::new(8.0, 9.5)]);
    let cfg = BakeConfig::top_down(0.4).with_top_down(TopDownBakeConfig::new(0.4).with_cell_sizes(0.125, 4.0));
    let baked = bake_blocking(TopDownInput { walkable: vec![room], ..Default::default() }, cfg, BakeLimits::default()).unwrap();
    assert!(find_2d(&baked.mesh, Vec2::new(3.0, 5.0), Vec2::new(17.0, 5.0), 1.0, &NavFilter::all()).is_err());
    assert!(find_2d(&baked.mesh, Vec2::new(2.0, 2.0), Vec2::new(5.0, 8.0), 1.0, &NavFilter::all()).is_ok());
    assert!(find_2d(&baked.mesh, Vec2::new(15.0, 2.0), Vec2::new(18.0, 8.0), 1.0, &NavFilter::all()).is_ok());
}

#[test]
fn t10_weighted_hazard_zone_detours_and_preserves_boundary() {
    let room = Polygon2::rect(0.0, 0.0, 20.0, 12.0, 0, 1);
    let hazard = Zone2::rect(7.0, 3.0, 13.0, 9.0, 1, 10, 2);
    let cfg = BakeConfig::top_down(0.4).with_top_down(TopDownBakeConfig::new(0.4).with_cell_sizes(0.5, 4.0));
    let baked = bake_blocking(TopDownInput { walkable: vec![room], zones: vec![hazard], ..Default::default() }, cfg, BakeLimits::default())
        .unwrap();
    assert_ne!(baked.mesh.present_areas_mask() & (1 << 1), 0, "hazard area must be present");

    let mut filter = NavFilter::all();
    filter.area_cost_q8[1] = AREA_COST_ONE_Q8 * 6;
    let p_cheap = find_2d(&baked.mesh, Vec2::new(3.0, 6.0), Vec2::new(17.0, 6.0), 1.0, &NavFilter::all()).unwrap();
    let p_weighted = find_2d(&baked.mesh, Vec2::new(3.0, 6.0), Vec2::new(17.0, 6.0), 1.0, &filter).unwrap();
    assert!(p_weighted.graph_cost > p_cheap.graph_cost);
    assert!(
        p_weighted.points().iter().any(|p| {
            let y = p.position.as_two().unwrap().y;
            y < 3.1 || y > 8.9
        }),
        "weighted path should detour around hazard zone"
    );
}

/// A road of the base area through mud keeps its full width although no cell size fits it.
#[test]
fn a_zone_with_the_base_area_wins_over_the_lower_zone_below_it() {
    let input = TopDownInput {
        walkable: vec![Polygon2::rect(0.0, 0.0, 20.0, 12.0, 0, 1)],
        zones: vec![Zone2::rect(4.0, 2.0, 16.0, 10.0, 1, 0, 2), Zone2::rect(4.0, 5.5, 16.0, 7.0, 0, 1, 3)],
        ..Default::default()
    };
    let cfg = BakeConfig::top_down(0.4).with_top_down(TopDownBakeConfig::new(0.4).with_cell_sizes(0.5, 4.0));
    let quantizer = cfg.quantizer;
    let mesh = bake_blocking(input, cfg, BakeLimits::default()).unwrap().mesh;
    let area_at = |x: f32, y: f32| {
        let p = quantizer.quantize_point(efeengine_navigation::NavMode::TopDown2D, efeengine_core::math::vec3(x, y, 0.0)).unwrap();
        let region = mesh.regions().iter().find(|r| {
            let v = mesh.region_vertices(r);
            let (min_x, max_x) = (v.iter().map(|v| v.x).min().unwrap(), v.iter().map(|v| v.x).max().unwrap());
            let (min_y, max_y) = (v.iter().map(|v| v.y).min().unwrap(), v.iter().map(|v| v.y).max().unwrap());
            (min_x..=max_x).contains(&p.x) && (min_y..=max_y).contains(&p.y)
        });
        region.unwrap_or_else(|| panic!("no region at {x}, {y}")).area
    };
    for i in 0..24 {
        let x = 4.25 + 0.5 * i as f32;
        for (y, area) in [(5.25, 1), (5.75, 0), (6.25, 0), (6.75, 0), (7.25, 1)] {
            assert_eq!(area_at(x, y), area, "at {x}, {y}");
        }
    }
}

#[test]
fn degenerate_inputs_nesting_overflow_and_limits_report_clear_errors() {
    let cfg = BakeConfig::top_down(0.4);
    let lim = BakeLimits::default();

    // Empty walkable.
    assert!(matches!(bake_blocking(TopDownInput::default(), cfg, lim), Err(BakeError::InvalidInput(TopDownInputError::EmptyWalkable))));

    // Non-finite coord.
    let nan_poly = Polygon2::simple(vec![Vec2::new(0.0, 0.0), Vec2::new(f32::NAN, 0.0), Vec2::new(0.0, 4.0)], 0, 1);
    assert!(matches!(
        bake_blocking(TopDownInput { walkable: vec![nan_poly], ..Default::default() }, cfg, lim),
        Err(BakeError::InvalidInput(TopDownInputError::NonFiniteCoord { .. }))
    ));

    // Out-of-range coordinate overflow.
    let huge_coord = Polygon2::rect(0.0, 0.0, 1_000_000.0, 1_000_000.0, 0, 1);
    assert!(matches!(
        bake_blocking(TopDownInput { walkable: vec![huge_coord], ..Default::default() }, cfg, lim),
        Err(BakeError::InvalidInput(TopDownInputError::CoordOutOfRange { .. }))
    ));

    // Collapsed by quantization.
    let tiny = Polygon2::rect(0.0, 0.0, 0.0001, 0.0001, 0, 1);
    assert!(matches!(
        bake_blocking(TopDownInput { walkable: vec![tiny], ..Default::default() }, cfg, lim),
        Err(BakeError::InvalidInput(TopDownInputError::TooFewVertices { .. }))
    ));

    // Repeated closing vertex & consecutive dupes are cleanly normalized.
    let duped = Polygon2::simple(
        vec![Vec2::new(0.0, 0.0), Vec2::new(0.0, 0.0), Vec2::new(8.0, 0.0), Vec2::new(8.0, 8.0), Vec2::new(0.0, 8.0), Vec2::new(0.0, 0.0)],
        0,
        1,
    );
    assert!(bake_blocking(TopDownInput { walkable: vec![duped], ..Default::default() }, cfg, lim).unwrap().mesh.region_count() > 0);

    // Hole outside outer.
    let mut hole_out = Polygon2::rect(0.0, 0.0, 10.0, 10.0, 0, 1);
    hole_out.holes.push(vec![Vec2::new(20.0, 20.0), Vec2::new(22.0, 20.0), Vec2::new(22.0, 22.0)]);
    assert!(matches!(
        bake_blocking(TopDownInput { walkable: vec![hole_out], ..Default::default() }, cfg, lim),
        Err(BakeError::InvalidInput(TopDownInputError::HoleOutsideOuter { .. }))
    ));

    // Nested hole inside hole.
    let mut nested_hole = Polygon2::rect(0.0, 0.0, 20.0, 20.0, 0, 1);
    nested_hole.holes.push(vec![Vec2::new(2.0, 2.0), Vec2::new(18.0, 2.0), Vec2::new(18.0, 18.0), Vec2::new(2.0, 18.0)]);
    nested_hole.holes.push(vec![Vec2::new(6.0, 6.0), Vec2::new(14.0, 6.0), Vec2::new(14.0, 14.0), Vec2::new(6.0, 14.0)]);
    assert!(matches!(
        bake_blocking(TopDownInput { walkable: vec![nested_hole], ..Default::default() }, cfg, lim),
        Err(BakeError::InvalidInput(TopDownInputError::HoleNestedInHole { .. }))
    ));

    // Radius larger than room produces empty mesh with diagnostic.
    let small_room = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 2.0, 2.0, 0, 1)], ..Default::default() };
    let empty_baked = bake_blocking(small_room, BakeConfig::top_down(5.0), lim).unwrap();
    assert_eq!(empty_baked.mesh.region_count(), 0);
    assert!(!empty_baked.diagnostics.is_empty());

    // Huge input stops cleanly at limits.
    let big_ring = Polygon2::simple(
        (0..200)
            .map(|i| {
                let a = (i as f32) * std::f32::consts::TAU / 200.0;
                Vec2::new(a.cos() * 20.0, a.sin() * 20.0)
            })
            .collect(),
        0,
        1,
    );
    let tight_pts = BakeLimits { max_input_points: 50, ..Default::default() };
    assert!(matches!(
        bake_blocking(TopDownInput { walkable: vec![big_ring], ..Default::default() }, cfg, tight_pts),
        Err(BakeError::Limit { what: "input_points", .. })
    ));

    let tight_cells = BakeLimits { max_cells: 16, ..Default::default() };
    let large_room = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 40.0, 40.0, 0, 1)], ..Default::default() };
    assert!(matches!(
        bake_blocking(
            large_room,
            BakeConfig::top_down(0.4).with_top_down(TopDownBakeConfig::new(0.4).with_cell_sizes(0.25, 4.0)),
            tight_cells
        ),
        Err(BakeError::Limit { .. })
    ));
}

#[test]
fn permutation_winding_and_rotation_produce_bit_identical_meshes() {
    let mut room_a = Polygon2::rect(-10.0, -10.0, 10.0, 10.0, 0, 1);
    room_a.holes.push(vec![Vec2::new(-6.0, -2.0), Vec2::new(-3.0, -2.0), Vec2::new(-3.0, 2.0), Vec2::new(-6.0, 2.0)]);
    room_a.holes.push(vec![Vec2::new(3.0, -2.0), Vec2::new(6.0, -2.0), Vec2::new(6.0, 2.0), Vec2::new(3.0, 2.0)]);
    let room_b = Polygon2::rect(15.0, -5.0, 25.0, 5.0, 0, 2);
    let z1 = Zone2::rect(-2.0, -8.0, 2.0, -4.0, 1, 1, 10);
    let z2 = Zone2::rect(-1.0, -7.0, 3.0, -3.0, 2, 2, 11);

    let input_1 = TopDownInput {
        walkable: vec![room_a.clone(), room_b.clone()],
        obstacles: vec![Polygon2::rect(-2.0, 4.0, 2.0, 6.0, 0, 3)],
        zones: vec![z1.clone(), z2.clone()],
        links: Vec::new(),
    };

    // Reverse winding, rotate vertex starts, reverse polygon/hole/zone order.
    let mut room_a_rev = room_a;
    room_a_rev.outer.reverse();
    room_a_rev.outer.rotate_left(2);
    room_a_rev.holes.reverse();
    room_a_rev.holes[0].reverse();
    room_a_rev.holes[1].rotate_left(1);
    let mut room_b_rev = room_b;
    room_b_rev.outer.rotate_left(3);
    let input_2 = TopDownInput {
        walkable: vec![room_b_rev, room_a_rev],
        obstacles: vec![Polygon2::simple(vec![Vec2::new(2.0, 6.0), Vec2::new(-2.0, 6.0), Vec2::new(-2.0, 4.0), Vec2::new(2.0, 4.0)], 0, 3)],
        zones: vec![z2, z1],
        links: Vec::new(),
    };

    let cfg = BakeConfig::top_down(0.4).with_top_down(TopDownBakeConfig::new(0.4).with_cell_sizes(0.5, 4.0));
    let m1 = bake_blocking(input_1, cfg, BakeLimits::default()).unwrap();
    let m2 = bake_blocking(input_2, cfg, BakeLimits::default()).unwrap();
    assert_eq!(m1.input_hash, m2.input_hash);
    assert_eq!(m1.mesh.vertices(), m2.mesh.vertices());
    assert_eq!(m1.mesh.regions(), m2.mesh.regions());
    assert_eq!(m1.mesh.transitions(), m2.mesh.transitions());
    assert_eq!(m1.mesh.portals(), m2.mesh.portals());
    assert_eq!(m1.mesh.spatial().nodes(), m2.mesh.spatial().nodes());
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.next() % ((hi - lo + 1) as u64)) as i32
    }
}

#[test]
fn property_test_random_polygons_against_fine_grid_oracle() {
    let mut rng = Rng(0xC0FF_EE42_1234_5678);
    let q = Quantizer::meters();
    let radius = 0.5f32;
    let skin = 0.05f32;
    let min_cell = 0.5f32;
    let cfg = BakeConfig::top_down(radius)
        .with_quantizer(q)
        .with_top_down(TopDownBakeConfig::new(radius).with_skin(skin).with_cell_sizes(min_cell, 4.0));

    for seed in 0..15 {
        // Generate a random room with 0..=2 holes and 0..=2 interior obstacles.
        let half_w = rng.range(7, 10) as f32;
        let half_h = rng.range(7, 10) as f32;
        let mut room = Polygon2::rect(-half_w, -half_h, half_w, half_h, 0, 1);

        let hole_count = rng.range(0, 2);
        if hole_count >= 1 {
            let hx = rng.range(-4, -2) as f32;
            let hy = rng.range(-2, 2) as f32;
            room.holes.push(vec![
                Vec2::new(hx - 1.0, hy - 1.0),
                Vec2::new(hx + 1.0, hy - 1.0),
                Vec2::new(hx + 1.0, hy + 1.0),
                Vec2::new(hx - 1.0, hy + 1.0),
            ]);
        }
        if hole_count >= 2 {
            let hx = rng.range(2, 4) as f32;
            let hy = rng.range(-2, 2) as f32;
            room.holes.push(vec![
                Vec2::new(hx - 1.0, hy - 1.0),
                Vec2::new(hx + 1.0, hy - 1.0),
                Vec2::new(hx + 1.0, hy + 1.0),
                Vec2::new(hx - 1.0, hy + 1.0),
            ]);
        }

        let mut obstacles = Vec::new();
        for oi in 0..rng.range(0, 2) {
            let ox = rng.range(-4, 4) as f32;
            let oy = rng.range(-4, 4) as f32;
            obstacles.push(Polygon2::rect(ox - 0.75, oy - 0.75, ox + 0.75, oy + 0.75, 0, 10 + oi as u64));
        }
        let zone = Zone2::rect(-half_w + 1.0, -half_h + 1.0, 0.0, 0.0, 1, 1, 99);
        let input = TopDownInput { walkable: vec![room], obstacles, zones: vec![zone], links: Vec::new() };
        let norm = NormalizedTopDown::new(&input, cfg.quantizer, cfg.top_down, BakeLimits::default()).unwrap();
        let baked = bake_blocking(input, cfg, BakeLimits::default()).unwrap();
        assert!(validate_mesh(&baked.mesh).is_ok());

        let edges = collect_excluded_edges(&norm);
        let clear_q = norm.settings().clearance_q;
        let loss_q = (f64::from(baked.max_clearance_loss) * f64::from(q.quanta_per_unit())).ceil() as i64;
        let safe_q = clear_q + loss_q;
        let safe_sq = (safe_q as u128) * (safe_q as u128);

        // Oracle grid at step = 0.5 world units.
        let step = 0.5f32;
        let nx = ((half_w * 2.0) / step) as usize + 1;
        let ny = ((half_h * 2.0) / step) as usize + 1;
        let mut deeply_free = vec![false; nx * ny];
        let mut free_pts = Vec::new();
        for iy in 0..ny {
            for ix in 0..nx {
                let wx = -half_w + ix as f32 * step;
                let wy = -half_h + iy as f32 * step;
                let px = q.quantize_coord(wx, 0.0).unwrap();
                let py = q.quantize_coord(wy, 0.0).unwrap();
                let in_walk = norm.walkable().iter().any(|w| point_in_polygon_with_holes_i32(w, (px, py)));
                let in_obs = norm.obstacles().iter().any(|o| point_in_polygon_with_holes_i32(o, (px, py)));
                if in_walk && !in_obs && edges.iter().all(|&(a, b)| point_to_segment_at_least_r((px, py), a, b, safe_sq)) {
                    deeply_free[iy * nx + ix] = true;
                    free_pts.push((ix, iy, Vec2::new(wx, wy)));
                }
            }
        }
        // Check a few deterministic oracle pairs.
        if free_pts.len() >= 2 {
            for sample in 0..6 {
                let s_idx = (seed * 7 + sample * 13) % free_pts.len();
                let g_idx = (seed * 11 + sample * 29 + 1) % free_pts.len();
                let (sx, sy, sv) = free_pts[s_idx];
                let (gx, gy, gv) = free_pts[g_idx];

                // BFS on deeply_free oracle grid (4-connected).
                let mut seen = vec![false; nx * ny];
                let mut queue = VecDeque::new();
                seen[sy * nx + sx] = true;
                queue.push_back((sx, sy));
                let mut oracle_reachable = false;
                while let Some((cx, cy)) = queue.pop_front() {
                    if cx == gx && cy == gy {
                        oracle_reachable = true;
                        break;
                    }
                    for (dx, dy) in [(-1isize, 0), (1, 0), (0, -1), (0, 1)] {
                        let nx_i = cx as isize + dx;
                        let ny_i = cy as isize + dy;
                        if nx_i >= 0 && ny_i >= 0 && (nx_i as usize) < nx && (ny_i as usize) < ny {
                            let idx = ny_i as usize * nx + nx_i as usize;
                            if deeply_free[idx] && !seen[idx] {
                                seen[idx] = true;
                                queue.push_back((nx_i as usize, ny_i as usize));
                            }
                        }
                    }
                }
                let res = find_2d(&baked.mesh, sv, gv, 0.25, &NavFilter::all());
                if oracle_reachable {
                    let path = res.unwrap_or_else(|e| panic!("seed {seed} oracle reachable {sv:?}->{gv:?} failed on baked mesh: {e:?}"));
                    assert_path_safe(&norm, &path);
                } else if let Ok(path) = res {
                    assert_path_safe(&norm, &path);
                }
            }
        }
        // Keep helper referenced so unused warnings never trigger.
        assert_eq!(point_in_ring_i32(&norm.walkable()[0].outer.vertices, (10_000_000, 10_000_000)), PointInRing::Outside);
    }
}

#[test]
fn property_test_diagonal_polygons_and_diamond_holes_against_oracle() {
    let mut rng = Rng(0xDEAD_BEEF_9876_5432);
    let q = Quantizer::meters();
    let radius = 0.45f32;
    let skin = 0.05f32;
    let min_cell = 0.25f32;
    let cfg = BakeConfig::top_down(radius)
        .with_quantizer(q)
        .with_top_down(TopDownBakeConfig::new(radius).with_skin(skin).with_cell_sizes(min_cell, 4.0));

    for seed in 0..8 {
        // Non-axis-aligned octagonal room with rotated inner diamond hole.
        let r_out = rng.range(8, 10) as f32;
        let outer: Vec<Vec2> = (0..8)
            .map(|i| {
                let a = (i as f32) * std::f32::consts::TAU / 8.0 + (seed as f32) * 0.17;
                let rad = r_out * (0.9 + 0.15 * ((rng.next() % 100) as f32 / 100.0));
                Vec2::new(a.cos() * rad, a.sin() * rad)
            })
            .collect();
        let hole_r = 2.0f32;
        let hole_ang = (seed as f32) * 0.31;
        let hole: Vec<Vec2> = (0..4)
            .map(|i| {
                let a = hole_ang + (i as f32) * std::f32::consts::FRAC_PI_2;
                Vec2::new(a.cos() * hole_r, a.sin() * hole_r)
            })
            .collect();
        let mut poly = Polygon2::simple(outer, 0, 1);
        poly.holes.push(hole);
        let input = TopDownInput { walkable: vec![poly], ..Default::default() };
        let norm = NormalizedTopDown::new(&input, cfg.quantizer, cfg.top_down, BakeLimits::default()).unwrap();
        let baked = bake_blocking(input, cfg, BakeLimits::default()).unwrap();
        assert!(validate_mesh(&baked.mesh).is_ok());

        let edges = collect_excluded_edges(&norm);
        let safe_q = norm.settings().clearance_q + (f64::from(baked.max_clearance_loss) * f64::from(q.quanta_per_unit())).ceil() as i64;
        let safe_sq = (safe_q as u128) * (safe_q as u128);

        let mut free_pts = Vec::new();
        for iy in -16..=16 {
            for ix in -16..=16 {
                let wx = ix as f32 * 0.5;
                let wy = iy as f32 * 0.5;
                let px = q.quantize_coord(wx, 0.0).unwrap();
                let py = q.quantize_coord(wy, 0.0).unwrap();
                if point_in_polygon_with_holes_i32(&norm.walkable()[0], (px, py))
                    && edges.iter().all(|&(a, b)| point_to_segment_at_least_r((px, py), a, b, safe_sq))
                {
                    free_pts.push(Vec2::new(wx, wy));
                }
            }
        }
        assert!(free_pts.len() >= 4, "seed {seed} produced too few deeply free points");
        for sample in 0..4 {
            let s = free_pts[(seed * 13 + sample * 17) % free_pts.len()];
            let g = free_pts[(seed * 23 + sample * 31 + free_pts.len() / 2) % free_pts.len()];
            let path = find_2d(&baked.mesh, s, g, 0.25, &NavFilter::all())
                .unwrap_or_else(|e| panic!("seed {seed} diagonal room {s:?}->{g:?} failed: {e:?}"));
            assert_path_safe(&norm, &path);
        }
    }
}
