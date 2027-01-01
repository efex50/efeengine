//! Hostile hand-calculated scenes testing the 3D ground navigation baker contract.

#[path = "fixtures/ground3d/mod.rs"]
mod fixture;

use std::f64::consts::TAU;

use efeengine_core::math::Vec3;
use efeengine_navigation::{
    AgentProfile, AssetLimits, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap, GroundBakeSettings,
    GroundInput, MAX_COORD_Q, NavBounds, NavExtent, NavFilter, NavMesh, NavMode, NavPoint, NearestQuery, QPoint, QUANTUM_METERS, Quantizer,
    SearchScratch, SurfaceRole, Triangle3, WorkBudget, encode_navmesh, nearest_point,
};
use fixture::judge::{Findings, judge_mesh, judge_scene};
use fixture::scenes::{Floor, Scene, Solid, SplitMix, Wall};
use fixture::{MeshBuilder, bake_ok, can_reach, has_region_near};

const EPS: f64 = 4.0 / 1024.0;

fn v3(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3::new(x, y, z)
}

fn default_settings() -> GroundBakeSettings {
    GroundBakeSettings::indoor_default().with_cell_sizes(0.125, 0.03125).with_tile_cells(16)
}

fn floor_rect(x0: f64, z0: f64, x1: f64, z1: f64, y: f64, top_ids: [u64; 2]) -> Floor {
    Floor { x0, z0, x1, z1, y, top_ids }
}

fn make_scene(name: &'static str, settings: GroundBakeSettings, tris: Vec<Triangle3>, floor: Floor) -> Scene {
    let tol_v = f64::from(settings.detail_max_error) + f64::from(settings.cell_height) + EPS;
    Scene {
        name,
        kind: 0,
        seed: 0,
        tris,
        settings,
        solids: Vec::new(),
        separated: Vec::new(),
        ledge_window: f64::from(settings.profile.max_step) + tol_v,
        floor,
    }
}

#[track_caller]
fn assert_clean(name: &str, found: &Findings) {
    assert!(found.violations.is_empty(), "{name}: {:?}\n{:#?}", found.totals, found.violations);
}

#[track_caller]
fn check(scene: &Scene) {
    assert_clean(scene.name, &judge_scene(scene));
}

/// Doubled quantized XZ area summed over all regions (matches `judge::area_q`).
fn area_q(baked: &BakedMap) -> i128 {
    let m = &baked.mesh;
    m.regions()
        .iter()
        .map(|r| {
            let v = m.region_vertices(r);
            (0..v.len())
                .map(|i| {
                    let (a, b) = (v[i], v[(i + 1) % v.len()]);
                    i128::from(a.x) * i128::from(b.z) - i128::from(b.x) * i128::from(a.z)
                })
                .sum::<i128>()
                .abs()
        })
        .sum()
}

/// Closed outward-facing prism whose top ring `(t0, t1, t2, t3)` has `+Y` normal.
fn add_prism(m: &mut MeshBuilder, bot: [Vec3; 4], top: [Vec3; 4]) {
    m.add_quad(top[0], top[1], top[2], top[3], 0);
    m.add_quad(bot[0], bot[3], bot[2], bot[1], 0);
    for i in 0..4 {
        let j = (i + 1) % 4;
        m.add_quad(bot[i], bot[j], top[j], top[i], 0);
    }
}

/// Closed outward-facing wedge rising along `+X` from `(x0, y_base)` to `(x1, y_top)`.
fn add_wedge_x(m: &mut MeshBuilder, x0: f32, x1: f32, z0: f32, z1: f32, y_base: f32, y_top: f32) {
    let (a, b, c, d) = (v3(x0, y_base, z0), v3(x0, y_base, z1), v3(x1, y_base, z1), v3(x1, y_base, z0));
    let (e, f) = (v3(x1, y_top, z1), v3(x1, y_top, z0));
    m.add_quad(a, b, e, f, 0);
    m.add_quad(b, a, d, c, 0);
    m.add_quad(c, d, f, e, 0);
    m.add_tri(a, f, d, 0);
    m.add_tri(b, c, e, 0);
}

fn bake_bounded(tris: Vec<Triangle3>, settings: GroundBakeSettings, bounds: NavBounds, budget: BakeBudget) -> BakedMap {
    let input = GroundInput::new(tris, settings).with_bounds(bounds);
    let cfg = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters()).with_input_revision(7);
    let mut job = BakeJob::new(BakeInput::Ground3D(input), cfg, BakeLimits::default()).expect("bounded job");
    loop {
        if let BakeProgress::Complete(map) = job.step(budget).expect("bounded step") {
            return map;
        }
    }
}

fn mesh_y_at(mesh: &NavMesh, p: Vec3, h: f32, v: f32) -> Option<f32> {
    let mut scratch = SearchScratch::with_capacity(256, 64).expect("scratch");
    let mut budget = WorkBudget::unlimited();
    let q = NearestQuery::new(NavPoint::Three(p), NavExtent { horizontal: h, up: v, down: v });
    nearest_point(mesh, &q, &NavFilter::all(), &mut scratch, &mut budget).expect("nearest ok").map(|l| l.point.as_three().expect("3d").y)
}

#[test]
fn hostile_01_spiral_stairs() {
    // Hand calc: r=0.36, h=1.82 (1.80 + 2*0.01 skin), max_step=0.35, min_step_width=0.15, cs=0.125 => loss=0.714 m.
    // 8x8 m base floor (y=0) + pillar [3.5, 4.5]^2 (corner r=0.707 m). 16 wedge steps (22.5 deg each, r in [0.45, 3.80],
    // rise 0.20 m <= 0.35 m, thickness 0.20 m, top 0.20..3.20 m) turn 360 deg + 45 deg top landing (0..45 deg, y=[3.0, 3.2]).
    // At R=2.30 m: pillar gap >= 1.59 m, rim gap 1.50 m (> 0.714 m), arc tread 0.903 m >> 0.15 m; at 11.25 deg, step 0
    // (y=0.20) and top landing (y=3.20, bottom 3.00) stack with 2.80 m headroom (> 1.82 m) and 3.20 m over base floor.
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.0);
    m.add_box(3.5, -0.1, 3.5, 4.5, 4.5, 4.5);
    let (cx, cz, r_in, r_out, step_angle) = (4.0_f64, 4.0_f64, 0.45_f64, 3.80_f64, TAU / 16.0);
    let ring = |a0: f64, a1: f64, y: f32| -> [Vec3; 4] {
        let pt = |r: f64, a: f64| v3((cx + r * a.cos()) as f32, y, (cz + r * a.sin()) as f32);
        [pt(r_in, a0), pt(r_in, a1), pt(r_out, a1), pt(r_out, a0)]
    };
    for i in 0..16 {
        let (a0, a1) = (i as f64 * step_angle, (i + 1) as f64 * step_angle);
        add_prism(&mut m, ring(a0, a1, i as f32 * 0.2), ring(a0, a1, (i + 1) as f32 * 0.2));
    }
    for i in 0..2 {
        let (a0, a1) = (i as f64 * step_angle, (i + 1) as f64 * step_angle);
        add_prism(&mut m, ring(a0, a1, 3.0), ring(a0, a1, 3.2));
    }
    let settings = default_settings();
    let mut s = make_scene("spiral_stairs", settings, m.tris, floor_rect(0.0, 0.0, 8.0, 8.0, 0.0, [1, 2]));
    s.solids.push(Solid::axis_box([3.5, -0.1, 3.5], [4.5, 4.5, 4.5]));
    let baked = bake_ok(s.tris.clone(), settings);
    let at = |deg: f64, y: f32| v3((cx + 2.3 * deg.to_radians().cos()) as f32, y, (cz + 2.3 * deg.to_radians().sin()) as f32);
    let (p_base, p_low, p_high) = (at(-22.5, 0.0), at(11.25, 0.2), at(11.25, 3.2));
    for p in [p_base, p_low, p_high] {
        assert!(has_region_near(&baked.mesh, p, 0.2, 0.2));
    }
    assert!(!has_region_near(&baked.mesh, v3(4.0, 0.0, 4.0), 0.15, 0.2));
    assert!(can_reach(&baked.mesh, p_base, p_high) && can_reach(&baked.mesh, p_low, p_high));
    check(&s);
}

#[test]
fn hostile_02_two_floors_hole_and_ramp() {
    // Hand calc: r=0.36, h=1.82 (1.80 + 2*0.01 skin), cs=0.125 => loss=0.714 m, clearance_q=1.84375 m < 2.0 m gap.
    // Lower/upper floors [0, 8]^2 at y=0 and y=2; upper hole [2.5, 5.5] x [1, 5]; ramp x in [2.5, 5.5], z=2..5 rising 0..2
    // (33.69 deg < 45 deg, starts 1.0 m > loss past z=1 hole edge, center x=4 is 1.5 m > loss from hole sides).
    // Both floors connect via the ramp, stack at (1.25, *, 6.8), and hole center (4, 2, 3) has no upper floor mesh.
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.0);
    for (x0, z0, x1, z1) in [(0.0, 0.0, 8.0, 1.0), (0.0, 5.0, 8.0, 8.0), (0.0, 1.0, 2.5, 5.0), (5.5, 1.0, 8.0, 5.0)] {
        m.add_floor_slab(x0, z0, x1, z1, 2.0, 0.0);
    }
    m.add_ramp_z(2.5, 5.5, 2.0, 5.0, 0.0, 2.0);
    let settings = default_settings();
    let s = make_scene("two_floors_hole_ramp", settings, m.tris, floor_rect(0.0, 0.0, 8.0, 8.0, 0.0, [1, 2]));
    let baked = bake_ok(s.tris.clone(), settings);
    let (p_low_a, p_low_b, p_up_b, p_up_top) = (v3(1.25, 0.0, 1.25), v3(1.25, 0.0, 6.8), v3(1.25, 2.0, 6.8), v3(4.0, 2.0, 6.8));
    assert!(has_region_near(&baked.mesh, p_low_b, 0.15, 0.15) && has_region_near(&baked.mesh, p_up_b, 0.15, 0.15));
    assert!(!has_region_near(&baked.mesh, v3(4.0, 2.0, 3.0), 0.15, 0.2));
    assert!(
        can_reach(&baked.mesh, p_low_a, p_up_top) && can_reach(&baked.mesh, p_low_a, p_low_b) && can_reach(&baked.mesh, p_low_b, p_up_b)
    );
    check(&s);
}

#[test]
fn hostile_03_random_200_tris_vs_two_tris() {
    // Hand calc: 6x6 m flat square [0, 6]^2 at y=0, r=0.36, cs=0.125 => loss=0.714 m; interior [0.72, 5.28]^2.
    // 10x10 jittered grid (s=0.6 m, interior jitter e <= 0.08 => s^2 - 6*s*e = 0.072 > 0, every quad convex +Y)
    // + random diagonals = 200 shared-vertex tris. Same reachability and exact same covered area as 2 tris.
    let mut rng = SplitMix(0x5A3E_1234);
    let mut pts = [[Vec3::ZERO; 11]; 11];
    for (ix, row) in pts.iter_mut().enumerate() {
        for (iz, cell) in row.iter_mut().enumerate() {
            let (mut x, mut z) = (ix as f64 * 0.6, iz as f64 * 0.6);
            if (1..10).contains(&ix) && (1..10).contains(&iz) {
                x += rng.range(-0.08, 0.08);
                z += rng.range(-0.08, 0.08);
            }
            *cell = v3(x as f32, 0.0, z as f32);
        }
    }
    let mut m_many = MeshBuilder::new();
    for ix in 0..10 {
        for iz in 0..10 {
            let (a, b, c, d) = (pts[ix][iz], pts[ix][iz + 1], pts[ix + 1][iz + 1], pts[ix + 1][iz]);
            if rng.below(2) == 0 {
                m_many.add_tri(a, b, c, 0);
                m_many.add_tri(a, c, d, 0);
            } else {
                m_many.add_tri(a, b, d, 0);
                m_many.add_tri(b, c, d, 0);
            }
        }
    }
    assert_eq!(m_many.tris.len(), 200);
    let mut m_two = MeshBuilder::new();
    m_two.add_floor_slab(0.0, 0.0, 6.0, 6.0, 0.0, 0.0);

    let settings = default_settings();
    let s_many = make_scene("random_200_tris", settings, m_many.tris, floor_rect(0.0, 0.0, 6.0, 6.0, 0.0, [0, 0]));
    let s_two = make_scene("plain_2_tris", settings, m_two.tris, floor_rect(0.0, 0.0, 6.0, 6.0, 0.0, [1, 2]));
    let (b_many, b_two) = (bake_ok(s_many.tris.clone(), settings), bake_ok(s_two.tris.clone(), settings));
    assert!(b_two.mesh.region_count() > 0);
    assert_eq!(area_q(&b_many), area_q(&b_two), "200-tri floor must cover the same area as 2-tri floor");
    let corners = [v3(1.0, 0.0, 1.0), v3(5.0, 0.0, 5.0), v3(1.0, 0.0, 5.0), v3(5.0, 0.0, 1.0)];
    for &a in &corners {
        for &b in &corners {
            assert!(can_reach(&b_many.mesh, a, b) && can_reach(&b_two.mesh, a, b));
        }
    }
    assert!(has_region_near(&b_many.mesh, v3(3.0, 0.0, 3.0), 0.15, 0.15));
    check(&s_many);
    check(&s_two);
}

#[test]
fn hostile_04_t_junction_floors() {
    // Hand calc: 6x6 m floor [0, 6]^2 at y=0 split into 8 non-matching quads along x=2.0 (tile seam), x=3.05
    // (off-grid), z=3.1 (off-grid), and x=4.6 with zero gap. Loss=0.714 m; interior [0.72, 5.28]^2 must have no crack,
    // cover every T-junction, connect opposite corners, and match the 2-tri covered area.
    let mut m = MeshBuilder::new();
    let xm = 3.05_f32;
    for (x0, z0, x1, z1) in [
        (0.0, 0.0, 2.0, 6.0),
        (2.0, 0.0, xm, 1.3),
        (2.0, 1.3, xm, 2.7),
        (2.0, 2.7, xm, 4.1),
        (2.0, 4.1, xm, 6.0),
        (xm, 0.0, 6.0, 3.1),
        (xm, 3.1, 4.6, 6.0),
        (4.6, 3.1, 6.0, 6.0),
    ] {
        m.add_floor_slab(x0, z0, x1, z1, 0.0, 0.0);
    }
    let mut m_ref = MeshBuilder::new();
    m_ref.add_floor_slab(0.0, 0.0, 6.0, 6.0, 0.0, 0.0);
    let settings = default_settings();
    let s = make_scene("t_junction_floors", settings, m.tris, floor_rect(0.0, 0.0, 6.0, 6.0, 0.0, [0, 0]));
    let (baked, baked_ref) = (bake_ok(s.tris.clone(), settings), bake_ok(m_ref.tris, settings));
    assert_eq!(area_q(&baked), area_q(&baked_ref), "T-junctions must not open any crack");
    for p in [v3(2.0, 0.0, 2.7), v3(xm, 0.0, 2.7), v3(xm, 0.0, 3.1), v3(4.6, 0.0, 3.1)] {
        assert!(has_region_near(&baked.mesh, p, 0.1, 0.1), "missing region at T-junction {p:?}");
    }
    assert!(can_reach(&baked.mesh, v3(1.0, 0.0, 1.0), v3(5.0, 0.0, 5.0)));
    assert!(can_reach(&baked.mesh, v3(1.0, 0.0, 5.0), v3(5.0, 0.0, 1.0)));
    check(&s);
}

#[test]
fn hostile_05_coplanar_duplicated_floors() {
    // Hand calc: 6x6 m quad [0, 6]^2 at y=0 repeated 3 times with (area=5, id=1..2), (area=2, id=100..101),
    // (area=7, id=10..11). Loss=0.714 m; interior [0.72, 5.28]^2 walkable. Smallest area id (2) wins despite largest
    // source id, and all 6 triangle orders produce identical encoded bytes.
    let quad_with = |area: u8, id0: u64| -> [Triangle3; 2] {
        let (a, b, c, d) = (v3(0.0, 0.0, 0.0), v3(0.0, 0.0, 6.0), v3(6.0, 0.0, 6.0), v3(6.0, 0.0, 0.0));
        [Triangle3::new(a, b, c, area, id0), Triangle3::new(a, c, d, area, id0 + 1)]
    };
    let copies = [quad_with(5, 1), quad_with(2, 100), quad_with(7, 10)];
    let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    let settings = default_settings();
    let mut first_bytes: Option<Vec<u8>> = None;
    for ord in orders {
        let tris: Vec<Triangle3> = ord.into_iter().flat_map(|i| copies[i]).collect();
        let baked = bake_ok(tris, settings);
        assert!(baked.mesh.region_count() > 0 && baked.mesh.regions().iter().all(|r| r.area == 2));
        assert!(has_region_near(&baked.mesh, v3(3.0, 0.0, 3.0), 0.15, 0.15));
        assert!(can_reach(&baked.mesh, v3(1.0, 0.0, 1.0), v3(5.0, 0.0, 5.0)));
        let bytes = encode_navmesh(&baked, &AssetLimits::default()).expect("encode");
        if let Some(ref expected) = first_bytes {
            assert_eq!(&bytes, expected, "order {ord:?} changed encoded mesh");
        } else {
            first_bytes = Some(bytes);
        }
    }
    let tris: Vec<Triangle3> = orders[0].into_iter().flat_map(|i| copies[i]).collect();
    check(&make_scene("coplanar_dup_floors", settings, tris, floor_rect(0.0, 0.0, 6.0, 6.0, 0.0, [0, 0])));
}

#[test]
fn hostile_06_floor_cracks_narrow_and_wide() {
    // Hand calc: slabs at y=0, z in [0, 6]: [0, 2.49], [2.51, 5.0], [6.0, 8.0] (8x6 m). Loss=0.714 m.
    // 0.02 m crack [2.49, 2.51] straddles cell line x=2.50 => walkable across; 1.00 m crack [5, 6] (> 2*r=0.72) => blocked.
    // Centers (1.25, 0, 3), (3.75, 0, 3), (7.0, 0, 3) are >= 1.0 m > loss from outer edges and wide crack.
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 2.49, 6.0, 0.0, 0.0);
    m.add_floor_slab(2.51, 0.0, 5.0, 6.0, 0.0, 0.0);
    m.add_floor_slab(6.0, 0.0, 8.0, 6.0, 0.0, 0.0);
    let settings = default_settings();
    let mut s = make_scene("floor_cracks", settings, m.tris, floor_rect(0.0, 0.0, 5.0, 6.0, 0.0, [1, 2]));
    s.separated.push(Wall { point: [5.5, 0.0, 3.0], normal: [1.0, 0.0, 0.0] });
    let baked = bake_ok(s.tris.clone(), settings);
    let (p_left, p_mid, p_right) = (v3(1.25, 0.0, 3.0), v3(3.75, 0.0, 3.0), v3(7.0, 0.0, 3.0));
    for p in [p_left, p_mid, p_right, v3(2.5, 0.0, 3.0)] {
        assert!(has_region_near(&baked.mesh, p, 0.15, 0.15));
    }
    assert!(!has_region_near(&baked.mesh, v3(5.5, 0.0, 3.0), 0.15, 0.15));
    assert!(can_reach(&baked.mesh, p_left, p_mid) && !can_reach(&baked.mesh, p_mid, p_right));
    check(&s);
}

#[test]
fn hostile_07_quantum_thin_wall_and_zigzag_wall() {
    // Hand calc: floor [0, 8] x [0.5, 5.5] at y=0; walls span z in [0, 6] (0.5 m past floor ends), y in [0, 2.55].
    // Wall 1: box x in [2.5, 2.5 + 1/1024] (1 quantum, exact in f32). Wall 2: closed two-sided zigzag of 3 slanted
    // quads x = 5.35 <-> 5.65 over y = 0, 0.85, 1.70, 2.55 (70.6 deg > 45 deg). Loss=0.714 m; chamber centers
    // (1.25, 3.9, 6.85) are >= 1.15 m from walls/ledges: each has mesh, no path crosses either wall.
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.5, 8.0, 5.5, 0.0, 0.0);
    m.add_box(2.5, 0.0, 0.0, 2.5 + 1.0_f32 / 1024.0, 2.5, 6.0);
    let zig = [(5.35_f32, 0.0_f32), (5.65, 0.85), (5.35, 1.70), (5.65, 2.55)];
    let start = m.tris.len();
    for w in zig.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        m.add_quad(v3(x0, y0, 0.0), v3(x0, y0, 6.0), v3(x1, y1, 6.0), v3(x1, y1, 0.0), 0);
    }
    for t in &mut m.tris[start..] {
        *t = t.two_sided();
    }
    let settings = default_settings();
    let mut s = make_scene("thin_and_zigzag_walls", settings, m.tris, floor_rect(0.0, 0.5, 8.0, 5.5, 0.0, [1, 2]));
    s.separated.push(Wall { point: [2.5, 0.0, 3.0], normal: [1.0, 0.0, 0.0] });
    s.separated.push(Wall { point: [5.5, 0.0, 3.0], normal: [1.0, 0.0, 0.0] });
    let baked = bake_ok(s.tris.clone(), settings);
    let (p_left, p_mid, p_right) = (v3(1.25, 0.0, 3.0), v3(3.9, 0.0, 3.0), v3(6.85, 0.0, 3.0));
    for p in [p_left, p_mid, p_right] {
        assert!(has_region_near(&baked.mesh, p, 0.15, 0.15));
    }
    assert!(!can_reach(&baked.mesh, p_left, p_mid) && !can_reach(&baked.mesh, p_mid, p_right) && !can_reach(&baked.mesh, p_left, p_right));
    check(&s);
}

#[test]
fn hostile_08_extreme_agent_profiles() {
    // Hand calc (cs=0.125, ch=0.03125):
    // (a) height==2*radius: r=0.41, h=0.82 (0.80 + 2*0.01 skin, clearance_q=0.84375), loss=0.764 m; passes y=1.0 ceiling, blocked by y=0.65.
    // (b) max_step=0: loss=0.714 m; 0.05 m plate at x in [2.5, 3.5] > 0 => (1.25, 0, 3) cannot reach (4.75, 0, 3).
    // (c) max_slope=0: 9.46 deg ramp (rise 0.50 over 3.0 m, cos=0.986 < 1) is non-walkable; flat ends stay split.
    let base = default_settings();

    let mut pa = AgentProfile::ground_default();
    (pa.radius, pa.height) = (0.40, 0.80);
    let sa_cfg = GroundBakeSettings::new(pa).with_cell_sizes(0.125, 0.03125).with_tile_cells(16);
    let mut ma = MeshBuilder::new();
    ma.add_floor_slab(0.0, 0.0, 6.0, 6.0, 0.0, 0.0);
    ma.add_box(0.0, 1.0, 2.4, 3.8, 1.2, 3.6);
    ma.add_box(4.2, 0.65, 0.0, 6.0, 1.0, 6.0);
    let mut sa = make_scene("height_eq_2r", sa_cfg, ma.tris, floor_rect(0.0, 0.0, 6.0, 6.0, 0.0, [1, 2]));
    sa.solids.push(Solid::axis_box([0.0, 1.0, 2.4], [3.8, 1.2, 3.6]));
    sa.solids.push(Solid::axis_box([4.2, 0.65, 0.0], [6.0, 1.0, 6.0]));
    let ba = bake_ok(sa.tris.clone(), sa_cfg);
    assert!(can_reach(&ba.mesh, v3(1.9, 0.0, 1.2), v3(1.9, 0.0, 4.8)));
    assert!(!has_region_near(&ba.mesh, v3(5.1, 0.0, 3.0), 0.15, 0.15));
    check(&sa);

    let mut sb_cfg = base;
    sb_cfg.profile.max_step = 0.0;
    let mut mb = MeshBuilder::new();
    mb.add_floor_slab(0.0, 0.0, 6.0, 6.0, 0.0, 0.0);
    mb.add_box(2.5, 0.0, 0.0, 3.5, 0.05, 6.0);
    let mut sb = make_scene("max_step_zero", sb_cfg, mb.tris, floor_rect(0.0, 0.0, 6.0, 6.0, 0.0, [1, 2]));
    sb.separated.push(Wall { point: [3.0, 0.0, 3.0], normal: [1.0, 0.0, 0.0] });
    let bb = bake_ok(sb.tris.clone(), sb_cfg);
    assert!(has_region_near(&bb.mesh, v3(1.25, 0.0, 3.0), 0.15, 0.15) && has_region_near(&bb.mesh, v3(4.75, 0.0, 3.0), 0.15, 0.15));
    assert!(!can_reach(&bb.mesh, v3(1.25, 0.0, 3.0), v3(4.75, 0.0, 3.0)));
    check(&sb);

    let mut sc_cfg = base;
    sc_cfg.profile.max_slope_radians = 0.0;
    let mut mc = MeshBuilder::new();
    mc.add_floor_slab(0.0, 0.0, 2.5, 4.0, 0.0, 0.0);
    mc.add_quad(v3(2.5, 0.0, 0.0), v3(2.5, 0.0, 4.0), v3(5.5, 0.5, 4.0), v3(5.5, 0.5, 0.0), 0);
    mc.add_floor_slab(5.5, 0.0, 8.0, 4.0, 0.5, 0.0);
    let mut sc = make_scene("max_slope_zero", sc_cfg, mc.tris, floor_rect(0.0, 0.0, 2.5, 4.0, 0.0, [1, 2]));
    sc.separated.push(Wall { point: [4.0, 0.0, 2.0], normal: [1.0, 0.0, 0.0] });
    let bc = bake_ok(sc.tris.clone(), sc_cfg);
    assert!(has_region_near(&bc.mesh, v3(1.25, 0.0, 2.0), 0.15, 0.15) && has_region_near(&bc.mesh, v3(6.75, 0.5, 2.0), 0.15, 0.15));
    assert!(!has_region_near(&bc.mesh, v3(4.0, 0.25, 2.0), 0.2, 0.2));
    assert!(!can_reach(&bc.mesh, v3(1.25, 0.0, 2.0), v3(6.75, 0.5, 2.0)));
    check(&sc);
}

#[test]
fn hostile_09_sloped_ceiling_wedge_room() {
    // Hand calc: 8x6 m floor [0, 8] x [0, 6] at y=0; downward-facing ceiling y(x) = 4.0 - 0.5*x (26.57 deg).
    // r=0.36, h=1.81, cs=0.125 => loss=0.714 m. Top dome center (x, 1.45) hits ceiling when
    // (4.0 - 0.5*x - 1.45) / sqrt(1.25) = 0.36 => x_max = 4.295 m (y_ceil=1.8525 m; y_ceil=1.81 at x=4.38).
    // Safe side x <= 3.54 m (x=1.5, 3.0) is walkable; low side x >= 4.7 m (x=4.8, 6.5) is empty; all v.x <= 4.5.
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 6.0, 0.0, 0.0);
    m.add_quad(v3(0.0, 4.0, 0.0), v3(8.0, 0.0, 0.0), v3(8.0, 0.0, 6.0), v3(0.0, 4.0, 6.0), 0);
    let settings = default_settings();
    let s = make_scene("sloped_ceiling_wedge", settings, m.tris, floor_rect(0.0, 0.0, 8.0, 6.0, 0.0, [1, 2]));
    let baked = bake_ok(s.tris.clone(), settings);
    assert!(has_region_near(&baked.mesh, v3(1.5, 0.0, 3.0), 0.15, 0.15) && has_region_near(&baked.mesh, v3(3.0, 0.0, 3.0), 0.15, 0.15));
    assert!(can_reach(&baked.mesh, v3(1.5, 0.0, 1.5), v3(3.0, 0.0, 4.5)));
    assert!(!has_region_near(&baked.mesh, v3(4.8, 0.0, 3.0), 0.15, 0.15) && !has_region_near(&baked.mesh, v3(6.5, 0.0, 3.0), 0.15, 0.15));
    let q = baked.mesh.quantizer();
    for &qp in baked.mesh.vertices() {
        let v = q.dequantize_point(NavMode::Ground3D, qp).as_three().expect("3d");
        assert!(v.x <= 4.5, "vertex {v:?} intrudes under sloped ceiling (x_max = 4.295 m)");
    }
    check(&s);
}

#[test]
fn hostile_10_ramp_ending_in_step() {
    // Hand calc: 8x4 m corridor: left floor [0, 2] at y=0, closed ramp wedge [2, 4] rising 0 -> rise, right floor
    // [4, 8] at y=0. r=0.36, max_step=0.35 (climb_q 0.34375), cs=0.125 => loss=0.714 m.
    // Case A (0.30 m, 8.53 deg): 0.30 <= 0.34375, tread >= 2 m => (1, 0, 2) reaches (6, 0, 2).
    // Case B (0.50 m, 14.04 deg): 0.50 > 0.35 => (1, 0, 2) reaches ramp (2.75, 0.1875, 2) (1.25 m > loss from drop),
    // but neither reaches (6, 0, 2).
    let settings = default_settings();
    let build = |rise: f32| {
        let mut m = MeshBuilder::new();
        m.add_floor_slab(4.0, 0.0, 8.0, 4.0, 0.0, 0.0); // source ids 1, 2 for coverage check
        m.add_floor_slab(0.0, 0.0, 2.0, 4.0, 0.0, 0.0);
        add_wedge_x(&mut m, 2.0, 4.0, 0.0, 4.0, 0.0, rise);
        m.tris
    };
    let sa = make_scene("ramp_step_030", settings, build(0.30), floor_rect(4.0, 0.0, 8.0, 4.0, 0.0, [1, 2]));
    let ba = bake_ok(sa.tris.clone(), settings);
    assert!(has_region_near(&ba.mesh, v3(3.0, 0.15, 2.0), 0.15, 0.15));
    assert!(can_reach(&ba.mesh, v3(1.0, 0.0, 2.0), v3(6.0, 0.0, 2.0)));
    check(&sa);

    let mut sb = make_scene("ramp_step_050", settings, build(0.50), floor_rect(4.0, 0.0, 8.0, 4.0, 0.0, [1, 2]));
    sb.separated.push(Wall { point: [4.0, 0.0, 2.0], normal: [1.0, 0.0, 0.0] });
    let bb = bake_ok(sb.tris.clone(), settings);
    let (p_left, p_ramp, p_right) = (v3(1.0, 0.0, 2.0), v3(2.75, 0.1875, 2.0), v3(6.0, 0.0, 2.0));
    for p in [p_left, p_ramp, p_right] {
        assert!(has_region_near(&bb.mesh, p, 0.15, 0.15));
    }
    assert!(can_reach(&bb.mesh, p_left, p_ramp) && !can_reach(&bb.mesh, p_left, p_right) && !can_reach(&bb.mesh, p_ramp, p_right));
    check(&sb);
}

#[test]
fn hostile_11_large_coordinates_near_quantum_limit() {
    // Hand calc: MAX_COORD_Q = 2^28 = 268_435_456, QUANTUM_METERS = 1024 => valid range [-262_144, +262_144] m.
    // 6x6 m floor [0, 6]^2 with box [2, 3.5]^2; cs=0.125, tile_cells=16 => 2.0 m tiles. Offsets (+-100_000)^3 and
    // (+262_128, 0, -262_134) are exact multiples of 2.0 m (exact in f32 where 1 ULP <= 1/64 m, >= 10 m inside limit)
    // and must give the exact origin mesh shifted by (dx_q, dy_q, dz_q) quanta.
    let settings = default_settings();
    let max_m = MAX_COORD_Q / QUANTUM_METERS as i32;
    let build = |off: Vec3| -> Scene {
        let mut m = MeshBuilder::new();
        m.add_floor_slab(off.x, off.z, off.x + 6.0, off.z + 6.0, off.y, 0.0);
        m.add_box(off.x + 2.0, off.y - 0.1, off.z + 2.0, off.x + 3.5, off.y + 2.0, off.z + 3.5);
        let (ox, oy, oz) = (f64::from(off.x), f64::from(off.y), f64::from(off.z));
        let mut s = make_scene("large_coords", settings, m.tris, floor_rect(ox, oz, ox + 6.0, oz + 6.0, oy, [1, 2]));
        s.solids.push(Solid::axis_box([ox + 2.0, oy - 0.1, oz + 2.0], [ox + 3.5, oy + 2.0, oz + 3.5]));
        s
    };
    let base_scene = build(Vec3::ZERO);
    let base = bake_ok(base_scene.tris.clone(), settings);
    check(&base_scene);

    let qpu = i64::from(QUANTUM_METERS);
    let offsets =
        [v3(100_000.0, 100_000.0, 100_000.0), v3(-100_000.0, -100_000.0, -100_000.0), v3((max_m - 16) as f32, 0.0, (-max_m + 10) as f32)];
    for off in offsets {
        let s = build(off);
        let shifted = bake_ok(s.tris.clone(), settings);
        let (dx_q, dy_q, dz_q) = (
            (f64::from(off.x).round() as i64 * qpu) as i32,
            (f64::from(off.y).round() as i64 * qpu) as i32,
            (f64::from(off.z).round() as i64 * qpu) as i32,
        );
        assert_eq!(shifted.mesh.region_count(), base.mesh.region_count(), "regions at {off:?}");
        assert_eq!(shifted.mesh.transition_count(), base.mesh.transition_count(), "transitions at {off:?}");
        assert_eq!(shifted.mesh.vertices().len(), base.mesh.vertices().len(), "vertices at {off:?}");
        for (&a, &b) in base.mesh.vertices().iter().zip(shifted.mesh.vertices()) {
            assert_eq!(b, QPoint::new(a.x + dx_q, a.y + dy_q, a.z + dz_q), "shift mismatch at {off:?}");
        }
        assert!(can_reach(&shifted.mesh, v3(off.x + 1.0, off.y, off.z + 1.0), v3(off.x + 5.0, off.y, off.z + 5.0)));
        assert!(!has_region_near(&shifted.mesh, v3(off.x + 2.75, off.y, off.z + 2.75), 0.15, 0.2));
        check(&s);
    }
}

#[test]
fn hostile_12_explicit_bounds_cut_room_wall_ramp() {
    // Hand calc: 8x8 m scene: left room [0, 4.3] x [0, 8] (y=0), wall [4.3, 4.5] x [0, 8] (y=[0, 2.5]),
    // right entry [4.5, 8] x [0, 1], ramp [4.5, 8] x [1, 7] (y=0..2, 18.43 deg), upper [4.5, 8] x [7, 8].
    // Bounds [1, -0.5, 0.5]..[7, 3, 5.5] cut all room sides, both wall ends, and ramp (z=5.5 => y=1.5). Loss=0.714 m;
    // all vertices stay in bounds, left (2.65, 0, 3) and ramp (5.75, *, 2..4) are >= 1.25 m clear, wall stays closed.
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 4.3, 8.0, 0.0, 0.0);
    m.add_box(4.3, -0.1, 0.0, 4.5, 2.5, 8.0);
    m.add_floor_slab(4.5, 0.0, 8.0, 1.0, 0.0, 0.0);
    m.add_ramp_z(4.5, 8.0, 1.0, 7.0, 0.0, 2.0);
    m.add_floor_slab(4.5, 7.0, 8.0, 8.0, 2.0, 0.0);

    let settings = default_settings();
    let bounds = NavBounds { min: NavPoint::Three(v3(1.0, -0.5, 0.5)), max: NavPoint::Three(v3(7.0, 3.0, 5.5)) };
    let baked = bake_bounded(m.tris.clone(), settings, bounds, BakeBudget::unlimited());
    let q = baked.mesh.quantizer();
    for &qp in baked.mesh.vertices() {
        let v = q.dequantize_point(NavMode::Ground3D, qp).as_three().expect("3d");
        assert!((1.0..=7.0).contains(&v.x) && (-0.5..=3.0).contains(&v.y) && (0.5..=5.5).contains(&v.z), "out of bounds: {v:?}");
    }
    let (p_left, p_ramp_lo, p_ramp_hi) = (v3(2.65, 0.0, 3.0), v3(5.75, 1.0 / 3.0, 2.0), v3(5.75, 1.0, 4.0));
    assert!(has_region_near(&baked.mesh, p_left, 0.15, 0.15));
    assert!(has_region_near(&baked.mesh, p_ramp_lo, 0.15, 0.2) && has_region_near(&baked.mesh, p_ramp_hi, 0.15, 0.2));
    assert!(!has_region_near(&baked.mesh, v3(0.5, 0.0, 3.0), 0.2, 0.2) && !has_region_near(&baked.mesh, v3(6.0, 2.0, 7.5), 0.2, 0.2));
    assert!(can_reach(&baked.mesh, p_ramp_lo, p_ramp_hi));
    assert!(!can_reach(&baked.mesh, p_left, p_ramp_lo) && !can_reach(&baked.mesh, p_left, p_ramp_hi));

    // Scene has no `bounds` field, so run `judge_mesh` directly plus bounded tiling/determinism checks.
    let mut s = make_scene("explicit_bounds", settings, m.tris.clone(), floor_rect(1.0, 0.5, 4.3, 5.5, 0.0, [1, 2]));
    s.solids.push(Solid::axis_box([4.3, -0.1, 0.0], [4.5, 2.5, 8.0]));
    s.separated.push(Wall { point: [4.4, 0.0, 3.0], normal: [1.0, 0.0, 0.0] });
    let mut found = Findings::default();
    judge_mesh(&s, &baked, &mut found);
    assert_clean(s.name, &found);

    let untiled = bake_bounded(m.tris.clone(), settings.with_tile_cells(0), bounds, BakeBudget::unlimited());
    assert_eq!(area_q(&baked), area_q(&untiled), "bounded tiling changed area");
    let stepped = bake_bounded(m.tris.clone(), settings, bounds, BakeBudget::work(1));
    let mut rev = m.tris;
    rev.reverse();
    let reordered = bake_bounded(rev, settings, bounds, BakeBudget::unlimited());
    let enc = |b: &BakedMap| encode_navmesh(b, &AssetLimits::default()).expect("encode");
    assert_eq!(enc(&baked), enc(&stepped), "work budget changed bounded mesh");
    assert_eq!(enc(&baked), enc(&reordered), "triangle order changed bounded mesh");
}

#[test]
fn hostile_13_corner_touching_wall_and_four_tile_pillar() {
    // Hand calc: 8x8 m floor [0, 8]^2 at y=0, cs=0.125, tile_cells=16 => tile corners every 2.0 m; loss=0.714 m.
    // Two-sided diamond wall in x=2.0 touches y=0 only at vertex (2, 0, 6) (other corners at y=0.8, 1.6 < 1.81).
    // Pillar [3.75, 4.25]^2 (y=[-0.1, 2.5]) sits centered on the exact corner (4, 4) of four tiles.
    // Wall-to-pillar gap = 2.09 m > 2*loss; outer corners connect while wall vertex and pillar center stay empty.
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.0);
    let start = m.tris.len();
    m.add_quad(v3(2.0, 0.0, 6.0), v3(2.0, 0.8, 5.4), v3(2.0, 1.6, 6.0), v3(2.0, 0.8, 6.6), 0);
    for t in &mut m.tris[start..] {
        *t = t.two_sided();
    }
    m.add_box(3.75, -0.1, 3.75, 4.25, 2.5, 4.25);
    let settings = default_settings();
    let mut s = make_scene("corner_wall_and_tile_pillar", settings, m.tris, floor_rect(0.0, 0.0, 8.0, 8.0, 0.0, [1, 2]));
    s.solids.push(Solid::axis_box([3.75, -0.1, 3.75], [4.25, 2.5, 4.25]));
    let baked = bake_ok(s.tris.clone(), settings);
    for blocked in [v3(2.0, 0.0, 6.0), v3(2.0, 0.0, 5.7), v3(4.0, 0.0, 4.0)] {
        assert!(!has_region_near(&baked.mesh, blocked, 0.15, 0.15));
    }
    let pts = [v3(1.2, 0.0, 1.2), v3(6.5, 0.0, 1.2), v3(6.5, 0.0, 6.5), v3(3.8, 0.0, 6.5)];
    for &p in &pts {
        assert!(has_region_near(&baked.mesh, p, 0.15, 0.15));
    }
    assert!(can_reach(&baked.mesh, pts[0], pts[2]) && can_reach(&baked.mesh, pts[1], pts[3]));
    check(&s);
}

#[test]
fn hostile_14_roles_and_two_sided_floor_from_below() {
    // Hand calc: 8x8 m floor [0, 8]^2 at y=0, r=0.36, h=1.81, cs=0.125 => loss=0.714 m.
    // Obstacle patch [0.5, 2.5] x [1, 3] at y=0.05 blocks (1.5, 0, 2); Obstacle plate [5.5, 7.5] x [1, 3] at y=1.0
    // blocks both under (1.0 < 1.81) and on top (6.5, 1, 2). Excluded wall [0, 8] x [3.8, 4.2] is ignored so the 3.0 m
    // center corridor links (4, 0, 1.5) -> (4, 0, 6.5). Downward-wound (-Y) TWO_SIDED floor [1, 7] x [5.5, 7.5] at
    // y=2.5 leaves 2.5 m headroom below and is walkable on top at (4, 2.5, 6.5) (1.0 m > loss from edges).
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.0);
    let obs_start = m.tris.len();
    m.add_floor_slab(0.5, 1.0, 2.5, 3.0, 0.05, 0.0);
    m.add_floor_slab(5.5, 1.0, 7.5, 3.0, 1.0, 0.0);
    for t in &mut m.tris[obs_start..] {
        *t = t.with_role(SurfaceRole::Obstacle);
    }
    let excl_start = m.tris.len();
    m.add_box(0.0, 0.0, 3.8, 8.0, 2.5, 4.2);
    for t in &mut m.tris[excl_start..] {
        *t = t.with_role(SurfaceRole::Excluded);
    }
    let ts_start = m.tris.len();
    m.add_quad(v3(1.0, 2.5, 5.5), v3(7.0, 2.5, 5.5), v3(7.0, 2.5, 7.5), v3(1.0, 2.5, 7.5), 0);
    for t in &mut m.tris[ts_start..] {
        *t = t.two_sided();
    }
    let settings = default_settings();
    let s = make_scene("roles_and_two_sided", settings, m.tris, floor_rect(0.0, 0.0, 8.0, 8.0, 0.0, [1, 2]));
    let baked = bake_ok(s.tris.clone(), settings);
    assert!(!has_region_near(&baked.mesh, v3(1.5, 0.0, 2.0), 0.15, 0.25));
    assert!(!has_region_near(&baked.mesh, v3(6.5, 0.0, 2.0), 0.15, 0.2) && !has_region_near(&baked.mesh, v3(6.5, 1.0, 2.0), 0.15, 0.2));
    for p in [v3(4.0, 0.0, 4.0), v3(4.0, 0.0, 6.5), v3(4.0, 2.5, 6.5)] {
        assert!(has_region_near(&baked.mesh, p, 0.15, 0.15));
    }
    assert!(can_reach(&baked.mesh, v3(4.0, 0.0, 1.5), v3(4.0, 0.0, 6.5)));
    assert!(!can_reach(&baked.mesh, v3(4.0, 0.0, 6.5), v3(4.0, 2.5, 6.5)));
    check(&s);
}

#[test]
fn hostile_15_cell_larger_than_radius_and_zero_detail_error() {
    // Hand calc: r=0.20+0.01=0.21, cs=0.25 (> radius), ch=0.03125, detail_max_error=0.0, tile_cells=8.
    // Loss = 0.21 + 2*sqrt(2)*0.25 = 0.917 m; vertical tol = 0.03125 m. 8x6 m floor: flat [0, 5] x [0, 6] with
    // off-grid pillar [2.2, 2.8] x [2.7, 3.3], plus ramp [5, 8] x [0, 6] rising 0 -> 0.75 (14.04 deg).
    // Points (1.1, 0, 1.35/4.65) and ramp midpoint (6.5, 0.375, 3) are >= 1.1 m > 0.917 m clear; ramp y stays
    // within 0.035 m of 0.375, and vertices stay >= r - EPS inside [0, 8] x [0, 6].
    let mut profile = AgentProfile::ground_default();
    profile.radius = 0.20;
    let settings = GroundBakeSettings::new(profile).with_cell_sizes(0.25, 0.03125).with_detail_max_error(0.0).with_tile_cells(8);
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 5.0, 6.0, 0.0, 0.0);
    m.add_box(2.2, -0.1, 2.7, 2.8, 2.0, 3.3);
    m.add_quad(v3(5.0, 0.0, 0.0), v3(5.0, 0.0, 6.0), v3(8.0, 0.75, 6.0), v3(8.0, 0.75, 0.0), 0);
    let mut s = make_scene("coarse_cell_zero_detail", settings, m.tris, floor_rect(0.0, 0.0, 5.0, 6.0, 0.0, [1, 2]));
    s.solids.push(Solid::axis_box([2.2, -0.1, 2.7], [2.8, 2.0, 3.3]));
    let baked = bake_ok(s.tris.clone(), settings);
    let (p_sw, p_nw, p_ramp) = (v3(1.1, 0.0, 1.35), v3(1.1, 0.0, 4.65), v3(6.5, 0.375, 3.0));
    for p in [p_sw, p_nw, p_ramp] {
        assert!(has_region_near(&baked.mesh, p, 0.25, 0.1));
    }
    assert!(!has_region_near(&baked.mesh, v3(2.5, 0.0, 3.0), 0.15, 0.2));
    assert!(can_reach(&baked.mesh, p_sw, p_ramp) && can_reach(&baked.mesh, p_nw, p_ramp));
    let y = mesh_y_at(&baked.mesh, p_ramp, 0.25, 0.2).expect("ramp point");
    assert!((y - 0.375).abs() <= 0.035, "detail_max_error=0 height at ramp midpoint: got {y}, expected 0.375");
    let q = baked.mesh.quantizer();
    let margin = 0.21_f32 - 4.0 / 1024.0;
    for &qp in baked.mesh.vertices() {
        let v = q.dequantize_point(NavMode::Ground3D, qp).as_three().expect("3d");
        assert!((margin..=8.0 - margin).contains(&v.x) && (margin..=6.0 - margin).contains(&v.z), "un-eroded ledge vertex {v:?}");
    }
    check(&s);
}

#[test]
fn hostile_16_gap_over_a_cell_line_with_coarse_cells() {
    // Hand calc: r=0.20, cs=0.25. Slabs [0, 3 - g/2] and [3 + g/2, 6] x [0, 4], so the gap g lies on the cell line x=3 and
    // leaves support in both cells. g=0.40 is as wide as the agent's diameter: it falls in, at equal heights and with the
    // right slab 0.01 m higher. g=0.16: the capsule sinks by 0.2 - sqrt(0.2^2 - 0.08^2) = 0.017 m and walks over.
    // (1.5, 0, 2) and (4.5, *, 2) are 1.3 m from the gap, more than the loss of 0.917 m.
    let mut profile = AgentProfile::ground_default();
    profile.radius = 0.20;
    let settings = GroundBakeSettings::new(profile).with_cell_sizes(0.25, 0.03125).with_tile_cells(8);
    for (gap, dy, open) in [(0.40_f32, 0.0_f32, false), (0.40, 0.01, false), (0.16, 0.0, true), (0.16, 0.01, true)] {
        let mut m = MeshBuilder::new();
        m.add_floor_slab(0.0, 0.0, 3.0 - gap / 2.0, 4.0, 0.0, 0.0);
        m.add_floor_slab(3.0 + gap / 2.0, 0.0, 6.0, 4.0, dy, 0.0);
        let s = make_scene("gap_on_cell_line", settings, m.tris, floor_rect(0.0, 0.0, 2.8, 4.0, 0.0, [1, 2]));
        let baked = bake_ok(s.tris.clone(), settings);
        let (a, b) = (v3(1.5, 0.0, 2.0), v3(4.5, dy, 2.0));
        assert!(has_region_near(&baked.mesh, a, 0.15, 0.15) && has_region_near(&baked.mesh, b, 0.15, 0.15));
        assert_eq!(can_reach(&baked.mesh, a, b), open, "gap {gap}, height difference {dy}");
        check(&s);
    }
}
