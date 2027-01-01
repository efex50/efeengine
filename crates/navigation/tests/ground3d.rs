//! Integration tests for WP6 3D ground navigation baking: section 18.3 fixtures (G01-G12),
//! small platforms, hollow-solid filtering, height detail, roles/flags, bad inputs, limits,
//! budget/worker determinism, cancellation, `.efnav` round-trip, and standing-clearance oracle.

use std::sync::Arc;

use efeengine_core::math::{Mat4, Vec3};
use efeengine_navigation::{
    ActionKind, AgentProfile, AssetLimits, BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeLimits, BakeProgress,
    BakeSchedulerConfig, BuildStatus, GroundBakeSettings, GroundInput, GroundInputError, LinkDirection, LinkSpec, NavBounds, NavBuilds,
    NavConfig, NavExtent, NavFilter, NavMode, NavPoint, Navigation, NearestQuery, NormalizedGround3D, Quantizer, SearchScratch,
    SurfaceRole, Triangle3, WorkBudget, decode_navmesh, encode_navmesh, nearest_point,
};

#[path = "fixtures/ground3d/mod.rs"]
mod fixture;
use fixture::{MeshBuilder, assert_agent_stands_everywhere, bake_ok, bake_with_budget, can_reach, has_region_near};

#[test]
fn g01_flat_obstacles_and_hollow_island_filter() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 20.0, 20.0, 0.0, 0.25);
    m.add_box(4.0, 0.0, 4.0, 6.0, 2.5, 6.0);
    m.add_box(10.0, 0.0, 8.0, 13.0, 2.5, 11.0);
    m.add_box(14.0, 0.0, 3.0, 16.0, 2.5, 7.0);

    let settings = GroundBakeSettings::indoor_default();
    let baked = bake_ok(m.tris.clone(), settings);
    assert_agent_stands_everywhere(&baked, &m.tris, settings);

    // All interior corners reachable.
    assert!(can_reach(&baked.mesh, Vec3::new(1.0, 0.0, 1.0), Vec3::new(19.0, 0.0, 19.0)));
    assert!(can_reach(&baked.mesh, Vec3::new(1.0, 0.0, 19.0), Vec3::new(19.0, 0.0, 1.0)));
    // Closed hollow box interiors MUST be filtered out (no walkable floor at y=0 inside the box).
    assert!(!has_region_near(&baked.mesh, Vec3::new(11.5, 0.0, 9.5), 0.2, 0.4));
    assert!(!has_region_near(&baked.mesh, Vec3::new(5.0, 0.0, 5.0), 0.1, 0.4));
    assert!(!has_region_near(&baked.mesh, Vec3::new(15.0, 0.0, 5.0), 0.1, 0.4));
}

#[test]
fn g02_g03_narrow_doors() {
    let widths = [0.60f32, 0.70, 0.80, 1.00, 1.20];
    let mut m = MeshBuilder::new();
    let chamber_w = 4.0;
    let total_w = chamber_w * widths.len() as f32;
    m.add_floor_slab(0.0, 0.0, total_w, 8.0, 0.0, 0.25);
    for (i, &dw) in widths.iter().enumerate() {
        let x0 = i as f32 * chamber_w;
        let x1 = x0 + chamber_w;
        let cx = f32::midpoint(x0, x1);
        let dx0 = cx - 0.5 * dw;
        let dx1 = cx + 0.5 * dw;
        m.add_box(x0, 0.0, 4.0, x0 + 0.3, 2.6, 8.0);
        m.add_box(x0, 0.0, 4.0, dx0, 2.6, 4.6);
        m.add_box(dx1, 0.0, 4.0, x1, 2.6, 4.6);
        m.add_box(dx0, 2.2, 4.0, dx1, 2.6, 4.6);
    }
    m.add_box(total_w - 0.3, 0.0, 4.0, total_w, 2.6, 8.0);

    let settings = GroundBakeSettings::indoor_default();
    let baked = bake_ok(m.tris.clone(), settings);
    assert_agent_stands_everywhere(&baked, &m.tris, settings);

    let expected = [false, false, false, true, true];
    for (i, (&dw, &exp)) in widths.iter().zip(expected.iter()).enumerate() {
        let cx = i as f32 * chamber_w + 2.0;
        let ok = can_reach(&baked.mesh, Vec3::new(cx, 0.0, 1.5), Vec3::new(cx, 0.0, 6.5));
        assert_eq!(ok, exp, "door width {dw}m expected open={exp}, got {ok}");
    }
}

#[test]
fn g04_low_ceiling_standing_vs_crouching() {
    let heights = [1.40f32, 1.60, 1.79, 2.00];
    let mut m = MeshBuilder::new();
    let chamber_w = 4.0;
    let total_w = chamber_w * heights.len() as f32;
    m.add_floor_slab(0.0, 0.0, total_w, 8.0, 0.0, 0.25);
    for (i, &dh) in heights.iter().enumerate() {
        let x0 = i as f32 * chamber_w;
        let x1 = x0 + chamber_w;
        let dx0 = x0 + 1.0;
        let dx1 = x0 + 3.0;
        m.add_box(x0, 0.0, 4.0, x0 + 0.3, 3.0, 8.0);
        m.add_box(x0, 0.0, 4.0, dx0, 3.0, 4.6);
        m.add_box(dx1, 0.0, 4.0, x1, 3.0, 4.6);
        m.add_box(dx0, dh, 4.0, dx1, 3.0, 4.6);
    }
    m.add_box(total_w - 0.3, 0.0, 4.0, total_w, 3.0, 8.0);

    let standing = GroundBakeSettings::indoor_default();
    let baked_s = bake_ok(m.tris.clone(), standing);
    assert_agent_stands_everywhere(&baked_s, &m.tris, standing);
    for (i, (&dh, &exp)) in heights.iter().zip([false, false, false, true].iter()).enumerate() {
        let cx = i as f32 * chamber_w + 2.0;
        assert_eq!(can_reach(&baked_s.mesh, Vec3::new(cx, 0.0, 1.5), Vec3::new(cx, 0.0, 6.5)), exp, "standing headroom {dh}m");
    }

    let mut crouch_p = AgentProfile::ground_default();
    crouch_p.height = 1.40;
    let crouching = GroundBakeSettings::new(crouch_p);
    let baked_c = bake_ok(m.tris.clone(), crouching);
    assert_agent_stands_everywhere(&baked_c, &m.tris, crouching);
    // 1.60m headroom is accepted when crouching (1.40 + 0.01 = 1.41 <= 1.60).
    assert!(can_reach(&baked_c.mesh, Vec3::new(6.0, 0.0, 1.5), Vec3::new(6.0, 0.0, 6.5)));
    assert!(!can_reach(&baked_c.mesh, Vec3::new(2.0, 0.0, 1.5), Vec3::new(2.0, 0.0, 6.5)));
}

#[test]
fn g05_ramps_slope_from_real_normal() {
    let angles = [30.0f32, 40.0, 44.0, 46.0, 50.0, 55.0];
    let run = 4.0;
    let mut m = MeshBuilder::new();
    for (i, &deg) in angles.iter().enumerate() {
        let x0 = i as f32 * 5.0;
        let x1 = x0 + 3.0;
        let rise = run * deg.to_radians().tan();
        m.add_floor_slab(x0, 0.0, x1, 3.0, 0.0, 0.25);
        m.add_ramp_z(x0, x1, 3.0, 3.0 + run, 0.0, rise);
        m.add_floor_slab(x0, 3.0 + run, x1, 3.0 + run + 3.0, rise, 0.25);
    }

    let settings = GroundBakeSettings::indoor_default();
    let baked = bake_ok(m.tris.clone(), settings);
    assert_agent_stands_everywhere(&baked, &m.tris, settings);

    for (i, (&deg, &exp)) in angles.iter().zip([true, true, true, false, false, false].iter()).enumerate() {
        let cx = i as f32 * 5.0 + 1.5;
        let rise = run * deg.to_radians().tan();
        let ok = can_reach(&baked.mesh, Vec3::new(cx, 0.0, 1.5), Vec3::new(cx, rise, 8.5));
        assert_eq!(ok, exp, "slope {deg}° expected walkable={exp}, got {ok}");
    }
}

#[test]
fn g06_g07_g09_steps_curb_and_staircase() {
    let mut m = MeshBuilder::new();
    // Lane 0: 20-step staircase (0.25m rise, 0.40m tread)
    m.add_floor_slab(0.0, 0.0, 3.0, 3.0, 0.0, 0.25);
    m.add_staircase_z(0.0, 3.0, 3.0, 0.0, 20, 0.25, 0.40);
    m.add_floor_slab(0.0, 11.0, 3.0, 14.0, 5.0, 0.25);
    // Lane 1: single 0.25m step (accepted)
    m.add_floor_slab(5.0, 0.0, 8.0, 3.0, 0.0, 0.25);
    m.add_floor_slab(5.0, 3.0, 8.0, 6.0, 0.25, 0.50);
    // Lane 2: single 0.45m step (blocked for max_step = 0.35m)
    m.add_floor_slab(10.0, 0.0, 13.0, 3.0, 0.0, 0.25);
    m.add_floor_slab(10.0, 3.0, 13.0, 6.0, 0.45, 0.70);
    // Lane 3: narrow 0.05m curb (0.25m tall) across z in [4.0, 4.05] (G07: blocked!)
    m.add_floor_slab(15.0, 0.0, 18.0, 8.0, 0.0, 0.25);
    m.add_box(15.0, 0.0, 4.0, 18.0, 0.25, 4.05);

    let settings = GroundBakeSettings::indoor_default();
    let baked = bake_ok(m.tris.clone(), settings);
    assert_agent_stands_everywhere(&baked, &m.tris, settings);

    assert!(can_reach(&baked.mesh, Vec3::new(1.5, 0.0, 1.5), Vec3::new(1.5, 5.0, 12.5)), "G09 20-step staircase");
    assert!(can_reach(&baked.mesh, Vec3::new(6.5, 0.0, 1.5), Vec3::new(6.5, 0.25, 4.5)), "G06 0.25m step");
    assert!(!can_reach(&baked.mesh, Vec3::new(11.5, 0.0, 1.5), Vec3::new(11.5, 0.45, 4.5)), "G06 0.45m step");
    assert!(!can_reach(&baked.mesh, Vec3::new(16.5, 0.0, 1.5), Vec3::new(16.5, 0.0, 6.5)), "G07 0.05m narrow curb");
}

#[test]
fn g08_bridge_over_floor_distinct_layers() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 12.0, 12.0, 0.0, 0.25);
    m.add_floor_slab(2.0, 4.0, 10.0, 8.0, 4.0, 0.25);

    let settings = GroundBakeSettings::indoor_default();
    let baked = bake_ok(m.tris.clone(), settings);
    assert_agent_stands_everywhere(&baked, &m.tris, settings);

    assert!(has_region_near(&baked.mesh, Vec3::new(6.0, 0.0, 6.0), 0.3, 0.4));
    assert!(has_region_near(&baked.mesh, Vec3::new(6.0, 4.0, 6.0), 0.3, 0.4));
    assert!(!can_reach(&baked.mesh, Vec3::new(6.0, 0.0, 6.0), Vec3::new(6.0, 4.0, 6.0)));
}

#[test]
fn g10_g11_transformed_and_mirrored_geometry() {
    let mut base = MeshBuilder::new();
    base.add_floor_slab(0.0, 0.0, 6.0, 6.0, 0.0, 0.25);
    base.add_box(2.0, 0.0, 2.0, 3.0, 2.0, 3.0);

    let xf = Mat4::from_translation(Vec3::new(4.0, 1.0, -2.0)) * Mat4::from_scale(Vec3::new(2.0, 1.0, 2.0));
    let mut world_eq = Vec::new();
    let mut mirrored = Vec::new();
    let mirror = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
    for t in &base.tris {
        world_eq.push(Triangle3 { a: xf.transform_point3(t.a), b: xf.transform_point3(t.b), c: xf.transform_point3(t.c), ..*t });
        // Negative determinant: reverse winding so outward normals stay `+Y` up.
        mirrored.push(Triangle3 {
            a: mirror.transform_point3(t.a),
            b: mirror.transform_point3(t.c),
            c: mirror.transform_point3(t.b),
            ..*t
        });
    }

    let settings = GroundBakeSettings::indoor_default();
    let baked_xf = bake_ok(world_eq.clone(), settings);
    assert_agent_stands_everywhere(&baked_xf, &world_eq, settings);
    assert!(can_reach(&baked_xf.mesh, Vec3::new(5.0, 1.0, -1.0), Vec3::new(15.0, 1.0, 9.0)));

    let baked_mir = bake_ok(mirrored.clone(), settings);
    assert_agent_stands_everywhere(&baked_mir, &mirrored, settings);
    assert!(can_reach(&baked_mir.mesh, Vec3::new(-1.0, 0.0, 1.0), Vec3::new(-5.0, 0.0, 5.0)));
}

#[test]
fn g12_heightfield_increasing_along_plus_z() {
    let mut m = MeshBuilder::new();
    let nx = 8;
    let nz = 12;
    let step = 1.0f32;
    let y_at = |x: f32, z: f32| -> f32 { z * 0.35 + (x * 0.3).sin() * 0.1 };
    for iz in 0..nz {
        for ix in 0..nx {
            let x0 = ix as f32 * step;
            let x1 = x0 + step;
            let z0 = iz as f32 * step;
            let z1 = z0 + step;
            let a = Vec3::new(x0, y_at(x0, z0), z0);
            let b = Vec3::new(x0, y_at(x0, z1), z1);
            let c = Vec3::new(x1, y_at(x1, z1), z1);
            let d = Vec3::new(x1, y_at(x1, z0), z0);
            m.add_quad(a, b, c, d, 0);
        }
    }

    let settings = GroundBakeSettings::indoor_default().with_detail_max_error(0.05);
    let baked = bake_ok(m.tris.clone(), settings);
    assert_agent_stands_everywhere(&baked, &m.tris, settings);
    assert!(can_reach(&baked.mesh, Vec3::new(4.0, y_at(4.0, 1.5), 1.5), Vec3::new(4.0, y_at(4.0, 10.5), 10.5)));

    // Verify detail height tracking along the rising +Z terrain.
    let mut scratch = SearchScratch::with_capacity(256, 64).unwrap();
    for z in [2.0f32, 4.0, 6.0, 8.0, 10.0] {
        let true_y = y_at(4.0, z);
        let mut budget = WorkBudget::unlimited();
        let loc = nearest_point(
            &baked.mesh,
            &NearestQuery::new(NavPoint::Three(Vec3::new(4.0, true_y, z)), NavExtent::uniform(1.0)),
            &NavFilter::all(),
            &mut scratch,
            &mut budget,
        )
        .expect("nearest ok")
        .expect("heightfield sample");
        let got_y = loc.point.as_three().unwrap().y;
        assert!((got_y - true_y).abs() <= 0.08, "z={z}: got_y={got_y:.3}, true_y={true_y:.3}");
    }
}

#[test]
fn small_platforms_kept_by_default_and_filtered_when_requested() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 2.0, 2.0, 2.0, 0.25);

    let keep = GroundBakeSettings::indoor_default().with_min_region_cells(0);
    let baked_keep = bake_ok(m.tris.clone(), keep);
    assert!(baked_keep.mesh.region_count() > 0, "small platform must be kept by default");
    assert_agent_stands_everywhere(&baked_keep, &m.tris, keep);

    let drop_small = GroundBakeSettings::indoor_default().with_min_region_cells(500);
    let baked_drop = bake_ok(m.tris, drop_small);
    assert_eq!(baked_drop.mesh.region_count(), 0);
}

#[test]
fn height_above_u16_max_preserves_both_storeys() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 6.0, 6.0, 0.0, 0.25);
    m.add_floor_slab(0.0, 0.0, 6.0, 6.0, 2500.0, 0.25);

    let settings = GroundBakeSettings::indoor_default();
    let baked = bake_ok(m.tris.clone(), settings);
    assert_agent_stands_everywhere(&baked, &m.tris, settings);
    assert!(has_region_near(&baked.mesh, Vec3::new(3.0, 0.0, 3.0), 0.3, 0.5), "lower storey");
    assert!(has_region_near(&baked.mesh, Vec3::new(3.0, 2500.0, 3.0), 0.3, 0.5), "upper storey at y=2500");
}

#[test]
fn roles_two_sided_areas_links_and_tri_limit() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 10.0, 10.0, 0.0, 0.25);
    // Excluded wall should NOT block walking.
    let mut wall = MeshBuilder::new();
    wall.add_box(4.5, 0.0, 0.0, 5.5, 2.5, 10.0);
    for mut t in wall.tris {
        t.role = SurfaceRole::Excluded;
        m.tris.push(t);
    }
    // Upside-down floating platform marked TWO_SIDED should become walkable.
    m.tris.push(Triangle3::new(Vec3::new(12.0, 2.0, 0.0), Vec3::new(16.0, 2.0, 0.0), Vec3::new(16.0, 2.0, 4.0), 2, 999).two_sided());
    m.tris.push(Triangle3::new(Vec3::new(12.0, 2.0, 0.0), Vec3::new(16.0, 2.0, 4.0), Vec3::new(12.0, 2.0, 4.0), 2, 1000).two_sided());

    // Obstacle-role flat patch at z in [7, 10] blocks walking there.
    let mut obs = MeshBuilder::new();
    obs.add_floor_slab(0.0, 7.0, 10.0, 10.0, 0.05, 0.0);
    for mut t in obs.tris {
        t.role = SurfaceRole::Obstacle;
        m.tris.push(t);
    }

    let settings = GroundBakeSettings::indoor_default().with_max_vertices_per_region(3);
    let link = LinkSpec {
        id: 42,
        from: NavPoint::Three(Vec3::new(8.0, 0.0, 2.0)),
        to: NavPoint::Three(Vec3::new(14.0, 2.0, 2.0)),
        snap_extent: NavExtent::uniform(1.5),
        direction: LinkDirection::Both,
        kind: ActionKind::Jump,
        required_capabilities: 0,
        area: 0,
        traversal_cost: 1000,
        user_tag: 7,
        enabled: true,
        initial_velocity: Some(NavPoint::Three(Vec3::new(2.0, 5.0, 0.0))),
        duration_ticks: 20,
    };
    let input = GroundInput::new(m.tris.clone(), settings).with_links(vec![link]);
    let cfg = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters());
    let mut job = BakeJob::new(BakeInput::Ground3D(input), cfg, BakeLimits::default()).unwrap();
    let baked = loop {
        match job.step(BakeBudget::unlimited()).unwrap() {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(map) => break map,
        }
    };
    assert_agent_stands_everywhere(&baked, &m.tris, settings);
    assert!(can_reach(&baked.mesh, Vec3::new(1.5, 0.0, 2.0), Vec3::new(8.5, 0.0, 2.0)), "excluded wall ignored");
    assert!(can_reach(&baked.mesh, Vec3::new(1.5, 0.0, 2.0), Vec3::new(14.0, 2.0, 2.0)), "jump link connects two-sided platform");
    assert!(!has_region_near(&baked.mesh, Vec3::new(5.0, 0.0, 8.5), 0.2, 0.4), "obstacle patch blocks walking");
}

#[test]
fn real_enclosed_room_is_kept_while_closed_box_is_filtered() {
    let mut m = MeshBuilder::new();
    // Real room: floor slab + roof slab (has downward `-Y` face) + 4 thick wall boxes (inner faces point inward).
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.25);
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 3.0, 0.25);
    m.add_box(-0.5, 0.0, -0.5, 0.0, 3.0, 8.5);
    m.add_box(8.0, 0.0, -0.5, 8.5, 3.0, 8.5);
    m.add_box(0.0, 0.0, -0.5, 8.0, 3.0, 0.0);
    m.add_box(0.0, 0.0, 8.0, 8.0, 3.0, 8.5);
    // Solid pillar box inside the room.
    m.add_box(3.0, 0.0, 3.0, 5.0, 2.5, 5.0);

    let settings = GroundBakeSettings::indoor_default();
    let baked = bake_ok(m.tris.clone(), settings);
    assert_agent_stands_everywhere(&baked, &m.tris, settings);
    assert!(can_reach(&baked.mesh, Vec3::new(1.5, 0.0, 1.5), Vec3::new(6.5, 0.0, 6.5)), "enclosed room kept");
    assert!(!has_region_near(&baked.mesh, Vec3::new(4.0, 0.0, 4.0), 0.1, 0.4), "solid pillar interior filtered");
}

#[test]
fn bad_inputs_and_limits_fail_cleanly_without_panic() {
    let s = GroundBakeSettings::indoor_default();
    // Empty triangles
    assert!(matches!(
        bake_with_budget(vec![], s, BakeLimits::default(), BakeBudget::unlimited()),
        Err(BakeError::InvalidGroundInput(GroundInputError::EmptyTriangles))
    ));
    // NaN / Inf vertices
    let nan_tri = vec![Triangle3::new(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 1.0), 0, 1)];
    assert!(matches!(
        bake_with_budget(nan_tri, s, BakeLimits::default(), BakeBudget::unlimited()),
        Err(BakeError::InvalidGroundInput(GroundInputError::NonFiniteCoord { .. }))
    ));
    let inf_tri = vec![Triangle3::new(Vec3::new(f32::INFINITY, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 1.0), 0, 1)];
    assert!(matches!(
        bake_with_budget(inf_tri, s, BakeLimits::default(), BakeBudget::unlimited()),
        Err(BakeError::InvalidGroundInput(GroundInputError::NonFiniteCoord { .. }))
    ));
    // Extreme 1e30 coordinate
    let ext_tri = vec![Triangle3::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(1e30, 0.0, 0.0), Vec3::new(0.0, 0.0, 1.0), 0, 1)];
    assert!(matches!(
        bake_with_budget(ext_tri, s, BakeLimits::default(), BakeBudget::unlimited()),
        Err(BakeError::InvalidGroundInput(GroundInputError::CoordOutOfRange { .. }))
    ));
    // Invalid area id
    let area_tri = vec![Triangle3::new(Vec3::ZERO, Vec3::new(0.0, 0.0, 2.0), Vec3::new(2.0, 0.0, 0.0), 255, 1)];
    assert!(matches!(
        bake_with_budget(area_tri, s, BakeLimits::default(), BakeBudget::unlimited()),
        Err(BakeError::InvalidGroundInput(GroundInputError::InvalidArea { area: 255, .. }))
    ));
    // Huge span 1e6 rejected before allocation
    let mut huge_m = MeshBuilder::new();
    huge_m.add_floor_slab(0.0, 0.0, 1e4, 1e4, 0.0, 0.0);
    assert!(matches!(bake_with_budget(huge_m.tris, s, BakeLimits::default(), BakeBudget::unlimited()), Err(BakeError::Limit { .. })));

    let ok_tri = {
        let mut m = MeshBuilder::new();
        m.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.0);
        m.tris
    };
    // Zero / negative cell sizes
    assert!(bake_with_budget(ok_tri.clone(), s.with_cell_sizes(0.0, 0.03125), BakeLimits::default(), BakeBudget::unlimited()).is_err());
    assert!(bake_with_budget(ok_tri.clone(), s.with_cell_sizes(-0.25, 0.03125), BakeLimits::default(), BakeBudget::unlimited()).is_err());
    assert!(bake_with_budget(ok_tri.clone(), s.with_cell_sizes(0.125, 0.0), BakeLimits::default(), BakeBudget::unlimited()).is_err());
    assert!(bake_with_budget(ok_tri.clone(), s.with_max_vertices_per_region(2), BakeLimits::default(), BakeBudget::unlimited()).is_err());
    assert!(bake_with_budget(ok_tri.clone(), s.with_max_vertices_per_region(9), BakeLimits::default(), BakeBudget::unlimited()).is_err());
    // Inverted bounds
    let bad_bounds = GroundInput::new(ok_tri.clone(), s)
        .with_bounds(NavBounds { min: NavPoint::Three(Vec3::new(5.0, 0.0, 0.0)), max: NavPoint::Three(Vec3::new(1.0, 0.0, 5.0)) });
    assert!(BakeJob::new(BakeInput::Ground3D(bad_bounds), BakeConfig::top_down(0.35), BakeLimits::default()).is_err());
    // Tight input points cap
    assert!(matches!(
        bake_with_budget(ok_tri, s, BakeLimits { max_input_points: 2, ..Default::default() }, BakeBudget::unlimited()),
        Err(BakeError::Limit { what: "input_points", .. })
    ));
}

#[test]
fn budget_invariance_worker_parity_cancel_permutation_and_efnav_roundtrip() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.25);
    m.add_box(3.0, 0.0, 3.0, 4.5, 2.5, 4.5);
    let settings = GroundBakeSettings::indoor_default().with_tile_cells(32);

    let full = bake_with_budget(m.tris.clone(), settings, BakeLimits::default(), BakeBudget::unlimited()).unwrap();
    let step1 = bake_with_budget(m.tris.clone(), settings, BakeLimits::default(), BakeBudget::work(1)).unwrap();
    let step17 = bake_with_budget(m.tris.clone(), settings, BakeLimits::default(), BakeBudget::work(17)).unwrap();
    assert_eq!(full.input_hash, step1.input_hash);
    assert_eq!(full.input_hash, step17.input_hash);
    assert_eq!(full.mesh.vertices(), step1.mesh.vertices());
    assert_eq!(full.mesh.regions(), step1.mesh.regions());
    assert_eq!(full.mesh.transitions(), step1.mesh.transitions());
    assert_eq!(full.mesh.portals(), step1.mesh.portals());
    assert_eq!(full.mesh.vertices(), step17.mesh.vertices());

    // Permuted triangle order + rotated vertices produce identical hash and mesh.
    let mut rev: Vec<Triangle3> = m.tris.iter().rev().map(|t| Triangle3 { a: t.b, b: t.c, c: t.a, ..*t }).collect();
    let perm = bake_with_budget(rev.clone(), settings, BakeLimits::default(), BakeBudget::unlimited()).unwrap();
    rev.rotate_left(1);
    let norm = NormalizedGround3D::new(&GroundInput::new(rev, settings), Quantizer::meters(), BakeLimits::default()).unwrap();
    assert_eq!(full.input_hash, perm.input_hash);
    assert_eq!(full.input_hash, norm.input_hash());
    assert_eq!(full.mesh.regions(), perm.mesh.regions());
    assert_eq!(full.mesh.vertices(), perm.mesh.vertices());

    // Worker vs cooperative parity via NavBuilds.
    let worker_res = {
        let mut nav = Navigation::new(NavConfig::default());
        let mut builds = NavBuilds::new(BakeSchedulerConfig { use_workers: true, ..Default::default() });
        let cfg = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters());
        let id = builds
            .request_bake(
                efeengine_navigation::BakeRequest::detached(BakeInput::NormalizedGround3D(Arc::clone(&norm)), cfg, BakeLimits::default())
                    .unwrap(),
            )
            .unwrap();
        loop {
            builds.advance(&mut nav);
            match builds.status(id).unwrap() {
                BuildStatus::ReadyToPublish { .. } | BuildStatus::Published { .. } => {
                    break builds.take_result(id).unwrap();
                }
                BuildStatus::Failed(e) => panic!("worker bake failed: {e}"),
                _ => std::thread::yield_now(),
            }
        }
    };
    assert_eq!(full.input_hash, worker_res.input_hash);
    assert_eq!(full.mesh.regions(), worker_res.mesh.regions());
    assert_eq!(full.mesh.vertices(), worker_res.mesh.vertices());

    // Cancellation works cleanly at multiple step counts.
    for cancel_after in [0usize, 1, 5, 50, 200] {
        let cfg = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters());
        let mut job = BakeJob::new(BakeInput::Ground3D(GroundInput::new(m.tris.clone(), settings)), cfg, BakeLimits::default()).unwrap();
        let mut finished = false;
        for _ in 0..cancel_after {
            if matches!(job.step(BakeBudget::work(5)).unwrap(), BakeProgress::Complete(_)) {
                finished = true;
                break;
            }
        }
        if !finished {
            job.cancel();
            assert!(matches!(job.step(BakeBudget::work(1)), Err(BakeError::Cancelled)));
        }
    }

    // `.efnav` v1.0 binary round-trip preserves everything bit-for-bit.
    let bytes = encode_navmesh(&full, &AssetLimits::default()).expect("encode ground3d efnav");
    let decoded = decode_navmesh(&bytes, &AssetLimits::default()).expect("decode ground3d efnav");
    assert_eq!(decoded.mode, NavMode::Ground3D);
    assert_eq!(decoded.input_hash, full.input_hash);
    assert_eq!(decoded.max_clearance_loss.to_bits(), full.max_clearance_loss.to_bits());
    assert_eq!(decoded.mesh.profile(), full.mesh.profile());
    assert_eq!(decoded.mesh.regions(), full.mesh.regions());
    assert_eq!(decoded.mesh.vertices(), full.mesh.vertices());
    assert_eq!(decoded.mesh.transitions(), full.mesh.transitions());
    assert_eq!(decoded.mesh.portals(), full.mesh.portals());
}

#[test]
fn huge_single_triangle_yields_step_by_step() {
    // 20 x 20 m single triangle at cs = 0.25 m -> 3,200+ raster steps from ONE triangle.
    let tris = vec![Triangle3::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 20.0), Vec3::new(20.0, 0.0, 0.0), 0, 1)];
    let settings = GroundBakeSettings::indoor_default().with_cell_sizes(0.25, 0.0625).with_tile_cells(0);
    let cfg = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters());
    let mut job = BakeJob::new(BakeInput::Ground3D(GroundInput::new(tris, settings)), cfg, BakeLimits::default()).unwrap();

    let mut steps = 0usize;
    let baked = loop {
        steps += 1;
        match job.step(BakeBudget::work(64)).unwrap() {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(map) => break map,
        }
        assert!(steps < 5000, "huge single triangle did not finish in bounded steps");
    };
    assert!(steps > 20, "expected single large triangle to yield across many steps, got {steps}");
    assert!(baked.mesh.region_count() > 0);
}
