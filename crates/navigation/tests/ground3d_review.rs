//! Ground baker regressions for limits, canonicalization and hostile boundary geometry.

#[path = "fixtures/ground3d/mod.rs"]
mod fixture;

use efeengine_core::math::Vec3;
use efeengine_navigation::{
    ActionKind, AssetLimits, BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeLimits, BakeProgress, BakeStage,
    GroundBakeSettings, GroundInput, LinkDirection, LinkSpec, NavBounds, NavExtent, NavPoint, NormalizedGround3D, Quantizer,
    decode_navmesh, encode_navmesh, encode_normalized_ground3d,
};
use fixture::{MeshBuilder, bake_ok, can_reach, has_region_near};

#[test]
fn canonical_hash_orders_unassigned_links_by_every_field() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.0);
    let mut input = GroundInput::new(m.tris, GroundBakeSettings::indoor_default());
    input.links.push(LinkSpec {
        id: 0,
        from: NavPoint::Three(Vec3::new(1.0, 0.0, 1.0)),
        to: NavPoint::Three(Vec3::new(3.0, 0.0, 3.0)),
        snap_extent: NavExtent::uniform(1.0),
        direction: LinkDirection::Forward,
        kind: ActionKind::Jump,
        required_capabilities: 0,
        traversal_cost: 1,
        area: 0,
        initial_velocity: None,
        duration_ticks: 10,
        user_tag: 3,
        enabled: true,
    });
    input.links.push(LinkSpec { traversal_cost: 2, enabled: false, ..input.links[0] });
    let normalize = |input: &GroundInput| NormalizedGround3D::new(input, Quantizer::meters(), BakeLimits::default()).unwrap();
    let a = normalize(&input);
    input.links.reverse();
    let b = normalize(&input);
    assert_eq!(a.input_hash(), b.input_hash());
    assert_eq!(a.input_hash(), *blake3::hash(&encode_normalized_ground3d(&a)).as_bytes());
}

#[test]
fn effective_profile_round_trips_at_minimum_height() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.0);
    let mut settings = GroundBakeSettings::indoor_default();
    settings.profile.radius = 0.35;
    settings.profile.height = 0.7;
    let baked = bake_ok(m.tris, settings);
    let bytes = encode_navmesh(&baked, &AssetLimits::default()).unwrap();
    decode_navmesh(&bytes, &AssetLimits::default()).unwrap();
}

#[test]
fn normalization_limit_is_checked_in_constructor() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.0);
    let input = GroundInput::new(m.tris, GroundBakeSettings::indoor_default());
    let limits = BakeLimits { max_scratch_bytes: 1, ..BakeLimits::default() };
    assert!(matches!(
        BakeJob::new(BakeInput::Ground3D(input), BakeConfig::top_down(0.35), limits),
        Err(BakeError::Limit { what: "scratch_bytes", .. })
    ));
}

#[test]
fn quantized_coordinate_corners_and_partial_bounds() {
    let quantizer = Quantizer::meters();
    let corner = efeengine_navigation::units::MAX_COORD_Q as f32 / quantizer.quanta_per_unit() as f32;
    for negative in [false, true] {
        let (lo, hi) = if negative { (-corner, -corner + 4.0) } else { (corner - 4.0, corner) };
        let mut m = MeshBuilder::new();
        m.add_floor_slab(lo, lo, hi, hi, 0.0, 0.0);
        let settings = GroundBakeSettings::indoor_default().with_cell_sizes(0.19, 0.03125).with_tile_cells(16);
        let baked = bake_ok(m.tris, settings);
        assert!(baked.mesh.region_count() > 0);
        for &v in baked.mesh.vertices() {
            assert!(v.is_in_range(efeengine_navigation::NavMode::Ground3D));
        }
    }
    let mut m = MeshBuilder::new();
    m.add_floor_slab(-1.0, -1.0, 4.0, 4.0, 0.0, 0.0);
    let settings = GroundBakeSettings::indoor_default().with_cell_sizes(0.5, 0.03125);
    let bounds = NavBounds { min: NavPoint::Three(Vec3::new(0.25, -1.0, 0.25)), max: NavPoint::Three(Vec3::new(2.75, 1.0, 2.75)) };
    let mut job = BakeJob::new(
        BakeInput::Ground3D(GroundInput::new(m.tris, settings).with_bounds(bounds)),
        BakeConfig::top_down(0.35),
        BakeLimits::default(),
    )
    .unwrap();
    let BakeProgress::Complete(baked) = job.step(BakeBudget::unlimited()).unwrap() else { panic!("unlimited bake yielded") };
    for &v in baked.mesh.vertices() {
        let v = baked.mesh.quantizer().dequantize_point(efeengine_navigation::NavMode::Ground3D, v).as_three().unwrap();
        assert!((0.25..=2.75).contains(&v.x) && (0.25..=2.75).contains(&v.z));
    }
}

#[test]
fn thin_walls_on_and_off_tile_borders_block_in_both_windings() {
    for wall_x in [1.9375, 2.0, 2.0625] {
        for reverse in [false, true] {
            let mut m = MeshBuilder::new();
            m.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.0);
            let wall = [Vec3::new(wall_x, 0.0, 0.0), Vec3::new(wall_x, 3.0, 0.0), Vec3::new(wall_x, 3.0, 4.0), Vec3::new(wall_x, 0.0, 4.0)];
            let [a, b, c, d] = if reverse { [wall[3], wall[2], wall[1], wall[0]] } else { wall };
            m.add_quad(a, b, c, d, 0);
            let baked = bake_ok(m.tris, GroundBakeSettings::indoor_default().with_tile_cells(16));
            let a = Vec3::new(1.0, 0.0, 2.0);
            let b = Vec3::new(3.0, 0.0, 2.0);
            assert!(has_region_near(&baked.mesh, a, 0.1, 0.1));
            assert!(has_region_near(&baked.mesh, b, 0.1, 0.1));
            assert!(!can_reach(&baked.mesh, a, b), "x={wall_x}, reversed={reverse}");
        }
    }
}

#[test]
fn headroom_at_effective_limit_is_walkable() {
    let mut settings = GroundBakeSettings::indoor_default();
    settings.profile.height = 1.75;
    settings.profile.skin = 0.03125;
    // The capsule controller keeps `skin` under the feet and above the head: `1.75 + 2 * 0.03125 = 1.8125`.
    for (height, expected) in [(1.78125, false), (1.8125, true)] {
        let mut m = MeshBuilder::new();
        m.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.0);
        m.add_box(0.0, height, 0.0, 4.0, height + 0.25, 4.0);
        let baked = bake_ok(m.tris, settings);
        assert_eq!(has_region_near(&baked.mesh, Vec3::new(2.0, 0.0, 2.0), 0.1, 0.1), expected);
    }
}

#[test]
fn cancellation_at_each_step_and_work_limit() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 5.0, 5.0, 0.0, 0.0);
    for _ in 0..31 {
        m.add_tri(Vec3::new(1.1, 0.0, 1.1), Vec3::new(1.1, 0.0, 1.2), Vec3::new(1.2, 0.0, 1.1), 0);
    }
    let settings = GroundBakeSettings::indoor_default().with_cell_sizes(0.5, 0.03125).with_tile_cells(2);
    let make_job = || {
        BakeJob::new(BakeInput::Ground3D(GroundInput::new(m.tris.clone(), settings)), BakeConfig::top_down(0.35), BakeLimits::default())
            .unwrap()
    };
    let mut stages = Vec::new();
    let budget = BakeBudget::work(1);
    for cancel_after in 0..3500 {
        let mut job = make_job();
        let mut done = false;
        for _ in 0..cancel_after {
            let before = job.stats().total_work;
            done = matches!(job.step(budget).unwrap(), BakeProgress::Complete(_));
            assert!(job.stats().total_work - before <= budget.max_work);
            if done {
                break;
            }
        }
        if done {
            assert!(stages.contains(&BakeStage::Normalize));
            assert!(stages.contains(&BakeStage::Hash));
            assert!(stages.contains(&BakeStage::Generate));
            assert!(stages.contains(&BakeStage::Merge));
            assert!(stages.contains(&BakeStage::Assemble));
            assert!(stages.contains(&BakeStage::SpatialIndex));
            assert!(stages.contains(&BakeStage::Validate));
            return;
        }
        stages.push(job.stats().stage);
        job.cancel();
        assert_eq!(job.stats().stage, BakeStage::Cancelled);
        assert_eq!(job.stats().scratch_bytes_estimate, 0);
        assert!(matches!(job.step(budget), Err(BakeError::Cancelled)));
    }
    panic!("small fixture did not finish");
}

#[test]
fn cell_span_and_output_caps_reject_before_publication() {
    let mut stacked = MeshBuilder::new();
    for y in [0.0, 3.0, 6.0] {
        stacked.add_floor_slab(0.0, 0.0, 4.0, 4.0, y, 0.0);
    }
    let settings = GroundBakeSettings::indoor_default().with_cell_sizes(0.25, 0.03125).with_tile_cells(4);
    let with_caps = |settings, limits| fixture::bake_with_budget(stacked.tris.clone(), settings, limits, BakeBudget::work(17));
    let span_limit = GroundBakeSettings { max_spans_per_column: 2, ..settings };
    assert!(matches!(with_caps(span_limit, BakeLimits::default()), Err(BakeError::Limit { what: "spans_per_column", .. })));
    for (what, limits) in [
        ("grid_cells", BakeLimits { max_cells: 4, ..BakeLimits::default() }),
        ("regions", BakeLimits { max_regions: 1, ..BakeLimits::default() }),
        ("vertices", BakeLimits { max_vertices: 3, ..BakeLimits::default() }),
        ("transitions", BakeLimits { max_transitions: 1, ..BakeLimits::default() }),
    ] {
        assert!(matches!(with_caps(settings, limits), Err(BakeError::Limit { what: actual, .. }) if what == actual), "{what}");
    }
}

#[test]
fn radius_respects_unaligned_drop_without_eroding_a_walkable_step() {
    let settings = GroundBakeSettings::indoor_default().with_cell_sizes(0.25, 0.03125).with_tile_cells(8);
    let drop_x = 3.55;
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, drop_x, 6.0, 0.0, 0.0);
    let ledge = bake_ok(m.tris.clone(), settings);
    let q = ledge.mesh.quantizer();
    for &p in ledge.mesh.vertices() {
        let x = q.dequantize_point(efeengine_navigation::NavMode::Ground3D, p).as_three().unwrap().x;
        assert!(x <= drop_x - settings.profile.radius, "mesh extends to {x} before ledge at {drop_x}");
    }
    m.add_floor_slab(drop_x, 0.0, 7.0, 6.0, 0.25, 0.0);
    let step = bake_ok(m.tris, settings);
    assert!(can_reach(&step.mesh, Vec3::new(1.0, 0.0, 3.0), Vec3::new(6.0, 0.25, 3.0)));
}

#[test]
fn unknown_triangle_flags_are_rejected() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 2.0, 2.0, 0.0, 0.0);
    m.tris[0].flags = efeengine_navigation::SourceFlags(0x80);
    let result = fixture::bake_with_budget(m.tris, GroundBakeSettings::indoor_default(), BakeLimits::default(), BakeBudget::work(1));
    assert!(matches!(
        result,
        Err(BakeError::InvalidGroundInput(efeengine_navigation::GroundInputError::InvalidFlags { tri_index: 0, bits: 0x80 }))
    ));
}

#[test]
fn authored_door_link_preserves_enabled_state() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 3.0, 3.0, 0.0, 0.0);
    m.add_floor_slab(4.0, 0.0, 7.0, 3.0, 0.0, 0.0);
    let from = Vec3::new(2.0, 0.0, 1.5);
    let to = Vec3::new(5.0, 0.0, 1.5);
    for enabled in [false, true] {
        let link = LinkSpec {
            id: 42,
            from: NavPoint::Three(from),
            to: NavPoint::Three(to),
            snap_extent: NavExtent::uniform(0.25),
            direction: LinkDirection::Both,
            kind: ActionKind::Door,
            required_capabilities: 0,
            traversal_cost: 1,
            area: 0,
            initial_velocity: None,
            duration_ticks: 1,
            user_tag: 0,
            enabled,
        };
        let input = GroundInput::new(m.tris.clone(), GroundBakeSettings::indoor_default()).with_links(vec![link]);
        let mut job = BakeJob::new(BakeInput::Ground3D(input), BakeConfig::top_down(0.35), BakeLimits::default()).unwrap();
        let BakeProgress::Complete(baked) = job.step(BakeBudget::unlimited()).unwrap() else { panic!("unlimited bake yielded") };
        assert_eq!(can_reach(&baked.mesh, from, to), enabled);
    }
}
