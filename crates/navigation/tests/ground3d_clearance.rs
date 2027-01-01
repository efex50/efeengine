//! Clearance, step and height rules of the 3D ground baker: stairs, beams over a riser, ramp
//! seams, sloped ceilings, floors near walls and extreme radii. Built scenes also go to the judge.

#[path = "fixtures/ground3d/mod.rs"]
mod fixture;

use efeengine_core::math::Vec3;
use efeengine_navigation::{
    AgentProfile, BakeBudget, BakeError, BakeLimits, BakedMap, GroundBakeSettings, NavMode, SourceFlags, Triangle3,
};
use fixture::judge::{judge_mesh, judge_scene};
use fixture::scenes::{Floor, Scene, Solid};
use fixture::{MeshBuilder, bake_ok, bake_with_budget, can_reach, has_region_near};

/// A scene for the judge. `floor` is `[x0, z0, x1, z1]` of the base floor at height 0, whose top is
/// the first quad of `tris`. `chained` widens the ledge window for stairs and ramps.
fn scene(tris: Vec<Triangle3>, settings: GroundBakeSettings, floor: [f64; 4], chained: bool, solids: Vec<Solid>) -> Scene {
    let p = settings.profile;
    let slack = if chained { 1.2 * (f64::from(p.radius) + f64::from(p.skin) + 2.0 * f64::from(settings.cell_size)) } else { 0.0 };
    let tol = f64::from(settings.detail_max_error) + f64::from(settings.cell_height) + 4.0 / 1024.0;
    Scene {
        name: "built",
        kind: 0,
        seed: 0,
        tris,
        settings,
        solids,
        separated: Vec::new(),
        ledge_window: f64::from(p.max_step) + slack + tol,
        floor: Floor { x0: floor[0], z0: floor[1], x1: floor[2], z1: floor[3], y: 0.0, top_ids: [1, 2] },
    }
}

#[track_caller]
fn judge_clean(scene: &Scene) {
    let found = judge_scene(scene);
    assert!(found.violations.is_empty(), "{:?}\n{:#?}", found.totals, &found.violations[..found.violations.len().min(8)]);
}

/// Turn `p` around the Y axis.
fn turned(p: Vec3, yaw: f32) -> Vec3 {
    let (sin, cos) = yaw.sin_cos();
    Vec3::new(p.x * cos - p.z * sin, p.y, p.x * sin + p.z * cos)
}

/// Append `part`, turned by `yaw`, to `mesh`.
fn append(mesh: &mut MeshBuilder, part: MeshBuilder, yaw: f32) {
    for t in part.tris {
        mesh.add_tri(turned(t.a, yaw), turned(t.b, yaw), turned(t.c, yaw), t.area);
    }
}

/// A closed prism over `[x0, x1] x [z0, z1]`: its top goes from `top0` at `z0` to `top1` at `z1`, its
/// bottom from `bottom0` to `bottom1`.
#[allow(clippy::too_many_arguments)]
fn prism(m: &mut MeshBuilder, x: [f32; 2], z: [f32; 2], bottom: [f32; 2], top: [f32; 2]) {
    let ([x0, x1], [z0, z1]) = (x, z);
    let (a, b) = (Vec3::new(x0, bottom[0], z0), Vec3::new(x1, bottom[0], z0));
    let (c, d) = (Vec3::new(x1, bottom[1], z1), Vec3::new(x0, bottom[1], z1));
    let (e, f) = (Vec3::new(x0, top[0], z0), Vec3::new(x1, top[0], z0));
    let (g, h) = (Vec3::new(x1, top[1], z1), Vec3::new(x0, top[1], z1));
    m.add_quad(e, h, g, f, 0);
    m.add_quad(d, a, b, c, 0);
    m.add_quad(d, c, g, h, 0);
    m.add_quad(b, a, e, f, 0);
    m.add_quad(c, b, f, g, 0);
    m.add_quad(a, d, h, e, 0);
}

fn default_settings() -> GroundBakeSettings {
    GroundBakeSettings::new(AgentProfile::ground_default()).with_tile_cells(16)
}

/// A floor with a flight of 8 steps and a platform, turned by `yaw`; returns a point on the floor
/// before the flight and one on the platform.
fn stair_scene(rise: f32, tread: f32, yaw: f32) -> (Scene, Vec3, Vec3) {
    const STEPS: usize = 8;
    let mut m = MeshBuilder::new();
    m.add_floor_slab(-6.0, -6.0, 6.0, 6.0, 0.0, 0.3);
    let mut flight = MeshBuilder::new();
    let start = -1.5;
    for i in 0..STEPS {
        let z = start + i as f32 * tread;
        flight.add_box(-1.0, 0.0, z, 1.0, (i + 1) as f32 * rise, z + tread);
    }
    let end = start + STEPS as f32 * tread;
    let top = STEPS as f32 * rise;
    flight.add_box(-1.0, 0.0, end, 1.0, top, end + 1.5);
    append(&mut m, flight, yaw);
    let low = turned(Vec3::new(0.0, 0.0, start - 1.5), yaw);
    let high = turned(Vec3::new(0.0, top, end + 0.75), yaw);
    (scene(m.tris, default_settings(), [-6.0, -6.0, 6.0, 6.0], true, Vec::new()), low, high)
}

#[test]
fn walkable_stairs_connect_at_any_yaw() {
    for (rise, tread) in [(0.25, 0.30), (0.18, 0.28)] {
        for degrees in [0.0f32, 30.0, 45.0] {
            let (s, low, high) = stair_scene(rise, tread, degrees.to_radians());
            let baked = bake_ok(s.tris.clone(), s.settings);
            assert!(can_reach(&baked.mesh, low, high), "rise {rise} tread {tread} yaw {degrees}");
            judge_clean(&s);
        }
    }
}

#[test]
fn a_steep_flight_is_not_climbed() {
    let (s, low, high) = stair_scene(0.33, 0.15, 0.0);
    let baked = bake_ok(s.tris.clone(), s.settings);
    assert!(has_region_near(&baked.mesh, low, 0.1, 0.1));
    assert!(!can_reach(&baked.mesh, low, high));
    judge_clean(&s);
}

#[test]
fn a_beam_over_a_riser_needs_headroom_from_the_upper_floor() {
    for (underside, open) in [(1.95f32, false), (2.25, true)] {
        let mut m = MeshBuilder::new();
        m.add_floor_slab(0.0, 0.0, 3.0, 3.0, 0.0, 0.3);
        m.add_box(0.0, -0.3, 3.0, 3.0, 0.3, 6.0);
        m.add_box(0.0, underside, 2.95, 3.0, underside + 0.1, 3.05);
        let s = scene(m.tris, default_settings(), [0.0, 0.0, 3.0, 3.0], true, Vec::new());
        let baked = bake_ok(s.tris.clone(), s.settings);
        let (low, high) = (Vec3::new(1.5, 0.0, 1.0), Vec3::new(1.5, 0.3, 5.0));
        assert!(has_region_near(&baked.mesh, low, 0.1, 0.1) && has_region_near(&baked.mesh, high, 0.1, 0.1));
        assert_eq!(can_reach(&baked.mesh, low, high), open, "beam at {underside}");
        judge_clean(&s);
    }
}

#[test]
fn ramps_link_only_where_their_surfaces_meet() {
    let slope = 20.0f32.to_radians().tan();
    let mut profile = AgentProfile::ground_default();
    profile.max_step = 0.0;
    // At this cell size a 0.1 m step across the seam is below the height a 45 degree slope may gain.
    let settings = GroundBakeSettings::new(profile).with_cell_sizes(0.25, 0.03125);
    for gap in [0.1f32, 0.0] {
        let mut m = MeshBuilder::new();
        let middle = 2.0 * slope;
        prism(&mut m, [0.0, 2.0], [0.0, 2.0], [-0.2, -0.2], [0.0, middle]);
        prism(&mut m, [0.0, 2.0], [2.0, 4.0], [-0.2, -0.2], [middle + gap, 2.0 * middle + gap]);
        let baked = bake_ok(m.tris.clone(), settings);
        let (a, b) = (Vec3::new(1.0, slope, 1.0), Vec3::new(1.0, 3.0 * slope + gap, 3.0));
        assert!(has_region_near(&baked.mesh, a, 0.1, 0.2) && has_region_near(&baked.mesh, b, 0.1, 0.2), "gap {gap}");
        assert_eq!(can_reach(&baked.mesh, a, b), gap == 0.0, "gap {gap}");
    }
}

#[test]
fn a_ceiling_parallel_to_a_ramp() {
    let rise = 2.0 * 40.0f32.to_radians().tan();
    for (gap, open) in [(1.85f32, false), (2.6, true)] {
        let mut m = MeshBuilder::new();
        m.add_floor_slab(0.0, -2.0, 3.0, 0.0, 0.0, 0.3);
        prism(&mut m, [0.0, 3.0], [0.0, 2.0], [-0.3, -0.3], [0.0, rise]);
        m.add_box(0.0, -0.3, 2.0, 3.0, rise, 4.0);
        prism(&mut m, [0.0, 3.0], [0.0, 2.0], [gap, rise + gap], [gap + 0.2, rise + gap + 0.2]);
        let s = scene(m.tris, default_settings(), [0.0, -2.0, 3.0, 0.0], true, Vec::new());
        let baked = bake_ok(s.tris.clone(), s.settings);
        let (low, high) = (Vec3::new(1.5, 0.0, -1.0), Vec3::new(1.5, rise, 3.0));
        assert_eq!(can_reach(&baked.mesh, low, high), open, "gap {gap}");
        judge_clean(&s);
    }
}

#[test]
fn stair_polygons_keep_the_tread_heights() {
    let (rise, tread) = (0.25, 0.30);
    let (s, _, _) = stair_scene(rise, tread, 0.0);
    let baked = bake_ok(s.tris.clone(), s.settings);
    let q = baked.mesh.quantizer();
    let mut seen = [false; 9];
    for &v in baked.mesh.vertices() {
        let y = q.dequantize_point(NavMode::Ground3D, v).as_three().expect("3d").y;
        let step = (y / rise).round().clamp(0.0, 8.0);
        assert!((y - step * rise).abs() <= 2.0 / 1024.0, "vertex height {y}");
        seen[step as usize] = true;
    }
    assert!(seen.iter().all(|&s| s), "{seen:?}");
}

#[test]
fn extreme_radius_to_cell_ratios_end_cleanly() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 1.0, 1.0, 0.0, 0.0);
    let bake = |radius: f32, cell: f32, limits: BakeLimits| {
        let mut profile = AgentProfile::ground_default();
        profile.radius = radius;
        profile.height = (2.0 * radius).max(profile.height);
        let settings = GroundBakeSettings::new(profile).with_cell_sizes(cell, 0.03125);
        bake_with_budget(m.tris.clone(), settings, limits, BakeBudget::unlimited())
    };
    let empty_or_limit = |result: Result<BakedMap, BakeError>| match result {
        Ok(map) => assert_eq!(map.mesh.region_count(), 0),
        Err(e) => assert!(matches!(e, BakeError::Limit { .. }), "{e:?}"),
    };
    empty_or_limit(bake(2.0, 0.01, BakeLimits::default()));
    // The tables of the disc alone pass the scratch limit here.
    let huge = bake(100_000.0, 0.01, BakeLimits { max_scratch_bytes: 16 << 20, ..BakeLimits::default() });
    assert!(matches!(huge, Err(BakeError::Limit { what: "scratch_bytes", .. })), "{:?}", huge.map(|m| m.mesh.region_count()));
}

#[test]
fn floor_around_a_wall_end_and_a_pillar() {
    for k in 0..8 {
        let yaw = k as f32 * std::f32::consts::PI / 8.0;
        let mut m = MeshBuilder::new();
        m.add_floor_slab(-3.0, -3.0, 3.0, 3.0, 0.0, 0.3);
        let mut part = MeshBuilder::new();
        // A one-sided wall from beyond the rim to the middle: one half of the floor sees its back.
        let v = |x, y| Vec3::new(x, y, 0.0);
        part.add_quad(v(0.0, 0.0), v(5.0, 0.0), v(5.0, 2.5), v(0.0, 2.5), 0);
        part.add_box(-1.6, 0.0, -1.6, -1.2, 2.5, -1.2);
        append(&mut m, part, yaw);
        let s = scene(m.tris, default_settings(), [-3.0, -3.0, 3.0, 3.0], false, Vec::new());
        judge_clean(&s);
    }
}

#[test]
fn an_upper_floor_sheet_without_walls_keeps_the_floor_below() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.0);
    m.add_floor_slab(-1.0, -1.0, 5.0, 5.0, 3.0, 0.0);
    let baked = bake_ok(m.tris, default_settings());
    assert!(has_region_near(&baked.mesh, Vec3::new(2.0, 0.0, 2.0), 0.1, 0.1));
}

#[test]
fn a_room_with_front_facing_walls_and_a_one_sided_roof_stays() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 4.0, 4.0, 0.0, 0.0);
    // The roof faces up, so a line from the floor leaves one face more than it enters.
    m.add_floor_slab(0.0, 0.0, 4.0, 4.0, 3.0, 0.0);
    let v = Vec3::new;
    // Four walls facing into the room.
    m.add_quad(v(0.0, 0.0, 4.0), v(0.0, 0.0, 0.0), v(0.0, 3.0, 0.0), v(0.0, 3.0, 4.0), 0);
    m.add_quad(v(4.0, 0.0, 0.0), v(4.0, 0.0, 4.0), v(4.0, 3.0, 4.0), v(4.0, 3.0, 0.0), 0);
    m.add_quad(v(0.0, 0.0, 0.0), v(4.0, 0.0, 0.0), v(4.0, 3.0, 0.0), v(0.0, 3.0, 0.0), 0);
    m.add_quad(v(4.0, 0.0, 4.0), v(0.0, 0.0, 4.0), v(0.0, 3.0, 4.0), v(4.0, 3.0, 4.0), 0);
    assert!(m.tris.iter().all(|t| !t.flags.contains(SourceFlags::TWO_SIDED)));
    for (a, b) in [(4, 6), (6, 8), (8, 10), (10, 12)] {
        for t in &m.tris[a..b] {
            let n = (t.b - t.a).cross(t.c - t.a);
            assert!(n.dot(Vec3::new(2.0, 1.5, 2.0) - t.a) > 0.0, "wall must face inward");
        }
    }
    let baked = bake_ok(m.tris, default_settings());
    assert!(has_region_near(&baked.mesh, Vec3::new(2.0, 0.0, 2.0), 0.1, 0.1));
}

#[test]
fn a_solid_hanging_over_the_floor_edge_has_no_floor_inside() {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 6.0, 6.0, 0.0, 0.3);
    m.add_box(4.0, 0.0, 2.0, 7.5, 2.5, 4.0);
    let solid = Solid::axis_box([4.0, 0.0, 2.0], [7.5, 2.5, 4.0]);
    let s = scene(m.tris, default_settings(), [0.0, 0.0, 6.0, 6.0], false, vec![solid]);
    let baked = bake_ok(s.tris.clone(), s.settings);
    assert!(!has_region_near(&baked.mesh, Vec3::new(5.0, 0.0, 3.0), 0.1, 0.4));
    let mut found = fixture::judge::Findings::default();
    judge_mesh(&s, &baked, &mut found);
    assert!(found.violations.is_empty(), "{:?}", found.totals);
}

/// Without any step height a ramp is still entered from a flat floor and left onto one.
#[test]
fn ramps_join_flat_floors_without_a_step_height() {
    let mut profile = AgentProfile::ground_default();
    profile.max_step = 0.0;
    for (degrees, cell) in [(1.0f32, 0.1f32), (20.0, 0.125), (30.0, 0.25), (44.0, 0.125), (44.0, 0.1)] {
        let settings = GroundBakeSettings::new(profile).with_cell_sizes(cell, 0.03125).with_tile_cells(16);
        for yaw in [0.0f32, 0.4] {
            let rise = 2.5 * degrees.to_radians().tan();
            let mut part = MeshBuilder::new();
            part.add_floor_slab(-1.5, -3.0, 1.5, 0.0, 0.0, 0.3);
            prism(&mut part, [-1.5, 1.5], [0.0, 2.5], [-0.3, -0.3], [0.0, rise]);
            part.add_floor_slab(-1.5, 2.5, 1.5, 5.5, rise, 0.3);
            let mut m = MeshBuilder::new();
            append(&mut m, part, yaw);
            let baked = bake_ok(m.tris, settings);
            let (low, high) = (turned(Vec3::new(0.0, 0.0, -1.5), yaw), turned(Vec3::new(0.0, rise, 4.0), yaw));
            assert!(can_reach(&baked.mesh, low, high), "{degrees} degrees, cell {cell}, yaw {yaw}");
        }
    }
}

/// A wedge one cell long: its high side is a step of 0.08 m, although its height range in the cell
/// starts at the floor.
#[test]
fn a_step_hidden_in_one_sloped_cell_is_not_walked() {
    let mut profile = AgentProfile::ground_default();
    for (max_step, open) in [(0.0f32, false), (0.1, true)] {
        profile.max_step = max_step;
        let settings = GroundBakeSettings::new(profile).with_cell_sizes(0.25, 0.03125).with_tile_cells(16);
        for top in [[0.08f32, 0.0], [0.0, 0.08]] {
            let mut m = MeshBuilder::new();
            m.add_floor_slab(-2.0, -2.0, 2.0, 2.0, 0.0, 0.3);
            prism(&mut m, [-2.0, 2.0], [0.0, 0.25], [-0.1, -0.1], top);
            let baked = bake_ok(m.tris, settings);
            let (a, b) = (Vec3::new(0.0, 0.0, -1.25), Vec3::new(0.0, 0.0, 1.25));
            assert!(has_region_near(&baked.mesh, a, 0.1, 0.1) && has_region_near(&baked.mesh, b, 0.1, 0.1));
            assert_eq!(can_reach(&baked.mesh, a, b), open, "max_step {max_step}, top {top:?}");
        }
    }
}

/// A ramp standing on a floor is linked in both directions wherever it lies on the grid.
#[test]
fn a_ramp_on_a_floor_is_linked_both_ways_at_every_grid_offset() {
    let (mut bad, mut n) = (Vec::new(), 0);
    for max_step in [0.35f32, 0.0] {
        for (degrees, cell) in [(20.0f32, 0.125f32), (40.0, 0.25)] {
            for yaw in [0.0f32, 0.4] {
                for i in 0..24 {
                    let mut profile = AgentProfile::ground_default();
                    profile.max_step = max_step;
                    let settings = GroundBakeSettings::new(profile).with_cell_sizes(cell, 0.03125).with_tile_cells(16);
                    let shift = cell * i as f32 / 24.0;
                    let rise = 2.5 * degrees.to_radians().tan();
                    let mut part = MeshBuilder::new();
                    part.add_floor_slab(-2.5, -3.0, 2.5, 6.0, 0.0, 0.3);
                    prism(&mut part, [-1.5, 1.5], [shift, 2.5 + shift], [0.0, 0.0], [0.0, rise]);
                    part.add_floor_slab(-1.5, 2.5 + shift, 1.5, 5.5, rise, 0.3);
                    let mut m = MeshBuilder::new();
                    append(&mut m, part, yaw);
                    let baked = bake_ok(m.tris, settings);
                    let (low, high) = (turned(Vec3::new(0.0, 0.0, -1.5), yaw), turned(Vec3::new(0.0, rise, 4.0), yaw));
                    n += 1;
                    if !can_reach(&baked.mesh, low, high) || !can_reach(&baked.mesh, high, low) {
                        bad.push((max_step, degrees, cell, yaw, i));
                    }
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} of {n}: {bad:?}", bad.len());
}
