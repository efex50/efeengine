#![allow(dead_code)]
//! Deterministic seeded scene builders and summary statistics for WP15 performance benchmarks.

use std::f32::consts::FRAC_PI_4;

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    ActionKind, AgentProfile, BakeConfig, GroundBakeSettings, GroundInput, LinkDirection, LinkSpec, NavExtent, NavGraphBuilder, NavMesh,
    NavMode, NavPoint, PlatformBakeConfig, PlatformInput, PlatformLadder, PlatformLimits, PlatformProfile, PlatformSolid,
    PlatformSurfaceInput, PlatformZone, PlatformZoneEffect, Polygon2, Quantizer, RegionId, SurfaceRole, TopDownBakeConfig, TopDownInput,
    TransitionSpec, Triangle3,
};

/// Simple deterministic SplitMix64 PRNG.
#[derive(Clone, Copy, Debug)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    pub fn f32_01(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }
}

/// Summary distribution over nanosecond samples.
#[derive(Clone, Copy, Debug)]
pub struct Dist {
    pub count: usize,
    pub median_us: f64,
    pub p95_us: f64,
    pub p99_us: f64,
    pub max_us: f64,
    pub total_ms: f64,
}

impl Dist {
    pub fn from_nanos(mut samples: Vec<u64>) -> Self {
        assert!(!samples.is_empty());
        samples.sort_unstable();
        let n = samples.len();
        let sum: u128 = samples.iter().map(|&v| u128::from(v)).sum();
        let q = |num: usize, den: usize| {
            let idx = (n * num).div_ceil(den).saturating_sub(1).min(n - 1);
            samples[idx] as f64 / 1000.0
        };
        Self {
            count: n,
            median_us: q(1, 2),
            p95_us: q(95, 100),
            p99_us: q(99, 100),
            max_us: samples[n - 1] as f64 / 1000.0,
            total_ms: sum as f64 / 1_000_000.0,
        }
    }

    pub fn fmt_line(&self, label: &str) -> String {
        format!(
            "{label}: n={} median={:.2}us p95={:.2}us p99={:.2}us max={:.2}us total={:.2}ms",
            self.count, self.median_us, self.p95_us, self.p99_us, self.max_us, self.total_ms
        )
    }
}

/// Scene 1: 32 independent 16-region waypoint chains (512 regions total).
/// Returns `(mesh, 128 query pairs of 8 transitions)`.
pub fn straight_corridors_mesh() -> (NavMesh, Vec<(NavPoint, NavPoint)>) {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35));
    let mut pairs = Vec::with_capacity(128);
    for c in 0..32usize {
        let y = c as f32 * 4.0;
        let mut ids = Vec::with_capacity(16);
        for s in 0..16usize {
            ids.push(b.add_waypoint(NavPoint::Two(Vec2::new(s as f32 * 2.0, y)), 0).unwrap());
        }
        for w in ids.windows(2) {
            b.connect_both(w[0], w[1], TransitionSpec::waypoint_edge()).unwrap();
        }
        for q in 0..4usize {
            let start_s = q * 2;
            let goal_s = start_s + 8;
            pairs.push((NavPoint::Two(Vec2::new(start_s as f32 * 2.0, y)), NavPoint::Two(Vec2::new(goal_s as f32 * 2.0, y))));
        }
    }
    (b.build().unwrap(), pairs)
}

/// Scene 2: 100 x 100 m open floor split into a 10 x 10 grid of convex quad regions.
pub fn open_floor_mesh() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35));
    let n = 10usize;
    let step = 10.0f32;
    for iz in 0..n {
        for ix in 0..n {
            let x0 = ix as f32 * step;
            let y0 = iz as f32 * step;
            let x1 = x0 + step;
            let y1 = y0 + step;
            let verts = [
                NavPoint::Two(Vec2::new(x0, y0)),
                NavPoint::Two(Vec2::new(x1, y0)),
                NavPoint::Two(Vec2::new(x1, y1)),
                NavPoint::Two(Vec2::new(x0, y1)),
            ];
            b.add_polygon(&verts, 0).unwrap();
        }
    }
    b.connect_shared_edges().unwrap();
    b.build().unwrap()
}

/// Scene 3: 10,000-region (100 x 100) grid maze with seeded blocked cells and unreachable pockets.
/// Returns `(mesh, blocked_cells, open_cells, unreachable_seed_cell)`.
pub fn maze_10k_mesh(seed: u64) -> (NavMesh, Vec<Vec2>, Vec2) {
    let mut rng = Rng(seed);
    let n = 100usize;
    let cell = 2.0f32;
    let mut blocked = vec![false; n * n];
    // Deterministic obstacles leaving corridors open (~22% walls) plus an isolated 3x3 pocket at corner.
    for z in 1..(n - 1) {
        for x in 1..(n - 1) {
            if (x % 2 == 1 && z % 2 == 1 && rng.f32_01() < 0.75) || rng.f32_01() < 0.10 {
                blocked[z * n + x] = true;
            }
        }
    }
    // Keep main spawn/start cell (0,0) and (50,50) open; wall off corner (98..100, 98..100).
    blocked[0] = false;
    blocked[50 * n + 50] = false;
    blocked[97 * n + 97] = true;
    blocked[97 * n + 98] = true;
    blocked[97 * n + 99] = true;
    blocked[98 * n + 97] = true;
    blocked[99 * n + 97] = true;
    blocked[98 * n + 98] = false;
    blocked[99 * n + 99] = false;

    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35));
    let mut grid_ids: Vec<RegionId> = Vec::with_capacity(n * n);
    let mut open_pts = Vec::with_capacity(n * n);
    for z in 0..n {
        for x in 0..n {
            let x0 = x as f32 * cell;
            let y0 = z as f32 * cell;
            let verts = [
                NavPoint::Two(Vec2::new(x0, y0)),
                NavPoint::Two(Vec2::new(x0 + cell, y0)),
                NavPoint::Two(Vec2::new(x0 + cell, y0 + cell)),
                NavPoint::Two(Vec2::new(x0, y0 + cell)),
            ];
            let id = b.add_polygon(&verts, 0).unwrap();
            grid_ids.push(id);
            if !blocked[z * n + x] && (x < 98 || z < 98) {
                open_pts.push(Vec2::new(x0 + 1.0, y0 + 1.0));
            }
        }
    }
    for z in 0..n {
        for x in 0..n {
            if blocked[z * n + x] {
                continue;
            }
            let u = grid_ids[z * n + x];
            if x + 1 < n && !blocked[z * n + (x + 1)] {
                let v = grid_ids[z * n + (x + 1)];
                b.connect_both(u, v, TransitionSpec::shared_edge()).unwrap();
            }
            if z + 1 < n && !blocked[(z + 1) * n + x] {
                let v = grid_ids[(z + 1) * n + x];
                b.connect_both(u, v, TransitionSpec::shared_edge()).unwrap();
            }
        }
    }
    let unreachable = Vec2::new(99.0 * cell + 1.0, 99.0 * cell + 1.0);
    (b.build().unwrap(), open_pts, unreachable)
}

/// Scene 6: 50 door-linked corridors + 20 blocker regions for 256 following agents.
/// Returns `(mesh, door_link_ids)`.
pub const DOOR_ROWS: usize = 50;
/// Distance of two rows; neighbors touch, so an agent can go around through another row.
pub const DOOR_ROW: f32 = 3.0;

/// 50 rows of three rooms. The left and the middle room of a row are joined by a door only, the
/// middle and the right one by their edge, and every room is open to the one above and below.
pub fn door_churn_mesh() -> (NavMesh, Vec<u64>) {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35));
    let mut door_ids = Vec::with_capacity(DOOR_ROWS);
    for row in 0..DOOR_ROWS {
        let (y0, y1) = (row as f32 * DOOR_ROW, (row + 1) as f32 * DOOR_ROW);
        for (x0, x1) in [(0.0, 11.5), (12.5, 24.0), (24.0, 36.0)] {
            let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| NavPoint::Two(Vec2::new(x, y)));
            b.add_polygon(&corners, 0).unwrap();
        }
        let y = f32::midpoint(y0, y1);
        let id = (row + 1) as u64;
        door_ids.push(id);
        b.add_link(LinkSpec {
            id,
            from: NavPoint::Two(Vec2::new(11.0, y)),
            to: NavPoint::Two(Vec2::new(13.0, y)),
            snap_extent: NavExtent::top_down(0.1),
            direction: LinkDirection::Both,
            kind: ActionKind::Door,
            required_capabilities: 0,
            area: 0,
            traversal_cost: 2000,
            user_tag: 0,
            enabled: true,
            initial_velocity: None,
            duration_ticks: 0,
        })
        .unwrap();
    }
    b.connect_shared_edges().unwrap();
    (b.build().unwrap(), door_ids)
}

fn push_quad(tris: &mut Vec<Triangle3>, a: Vec3, b: Vec3, c: Vec3, d: Vec3, role: SurfaceRole) {
    tris.push(Triangle3::new(a, b, c, 0, 0).with_role(role));
    tris.push(Triangle3::new(a, c, d, 0, 0).with_role(role));
}

fn push_box(tris: &mut Vec<Triangle3>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32, role: SurfaceRole) {
    let p = |x, y, z| Vec3::new(x, y, z);
    // Top (+Y), bottom (-Y), and four sides (CCW outward).
    push_quad(tris, p(x0, y1, z0), p(x0, y1, z1), p(x1, y1, z1), p(x1, y1, z0), role);
    push_quad(tris, p(x0, y0, z1), p(x0, y0, z0), p(x1, y0, z0), p(x1, y0, z1), role);
    push_quad(tris, p(x0, y0, z0), p(x0, y1, z0), p(x1, y1, z0), p(x1, y0, z0), role);
    push_quad(tris, p(x1, y0, z1), p(x1, y1, z1), p(x0, y1, z1), p(x0, y0, z1), role);
    push_quad(tris, p(x0, y0, z1), p(x0, y1, z1), p(x0, y1, z0), p(x0, y0, z0), role);
    push_quad(tris, p(x1, y0, z0), p(x1, y1, z0), p(x1, y1, z1), p(x1, y0, z1), role);
}

fn push_ramp_z(tris: &mut Vec<Triangle3>, x0: f32, x1: f32, z0: f32, z1: f32, y0: f32, y1: f32) {
    push_quad(tris, Vec3::new(x0, y0, z0), Vec3::new(x0, y1, z1), Vec3::new(x1, y1, z1), Vec3::new(x1, y0, z0), SurfaceRole::Automatic);
}

/// Scene 4: 5-floor stacked warehouse with ramps, stairs, mezzanines and low ceilings.
pub fn stacked_warehouse_input() -> (GroundInput, BakeConfig) {
    let mut tris = Vec::new();
    let w = 24.0f32;
    let d = 24.0f32;
    let fh = 3.2f32;
    for f in 0..5 {
        let y = f as f32 * fh;
        push_box(&mut tris, 0.0, y - 0.2, 0.0, w, y, d, SurfaceRole::Automatic);
        // Columns.
        for ix in 0..3 {
            for iz in 0..3 {
                let cx = 5.0 + ix as f32 * 7.0;
                let cz = 5.0 + iz as f32 * 7.0;
                push_box(&mut tris, cx, y, cz, cx + 0.6, y + fh - 0.2, cz + 0.6, SurfaceRole::Obstacle);
            }
        }
        // Low-ceiling beam hanging below floor above.
        if f < 4 {
            push_box(&mut tris, 10.0, y + 1.5, 4.0, 14.0, y + 2.4, 5.0, SurfaceRole::Obstacle);
            // Ramp joining floor f -> f+1.
            push_ramp_z(&mut tris, 1.0, 3.0, 2.0, 10.0, y, y + fh);
            // Staircase joining floor f -> f+1 on the opposite side.
            let steps = 12;
            for s in 0..steps {
                let sy0 = y + (s as f32 / steps as f32) * fh;
                let sy1 = y + ((s + 1) as f32 / steps as f32) * fh;
                let sz0 = 2.0 + s as f32 * 0.6;
                push_box(&mut tris, w - 3.0, sy0 - 0.1, sz0, w - 1.0, sy1, sz0 + 0.6, SurfaceRole::Automatic);
            }
            // Mezzanine ledge halfway up.
            push_box(&mut tris, 8.0, y + 1.6 - 0.15, 16.0, 18.0, y + 1.6, 22.0, SurfaceRole::Automatic);
        }
    }
    let profile = AgentProfile { radius: 0.35, height: 1.8, max_step: 0.35, ..AgentProfile::ground_default() };
    let settings = GroundBakeSettings::new(profile).with_cell_sizes(0.25, 0.125);
    let cfg = BakeConfig::top_down(0.35);
    (GroundInput::new(tris, settings), cfg)
}

/// Scene 5: Platform tower with 500 walkable intervals, 100 ladders and varied jump/blocked zones.
pub fn platform_tower_input() -> (PlatformInput, BakeConfig) {
    let mut surfaces = Vec::with_capacity(500);
    let mut solids = Vec::with_capacity(500);
    let mut zones = Vec::with_capacity(140);
    let cols = 10usize;
    for i in 0..500usize {
        let col = i % cols;
        let row = i / cols;
        let x0 = col as f32 * 5.0 + if row % 2 == 1 { 2.0 } else { 0.0 };
        let x1 = x0 + 3.0;
        let y = row as f32 * 3.0;
        let id = (i + 1) as u64;
        surfaces.push(PlatformSurfaceInput::solid(Vec2::new(x0, y), Vec2::new(x1, y), 0, id));
        solids.push(PlatformSolid::rect(x0, y - 0.4, x1, y, 0, id));
        if i % 15 == 0 {
            zones.push(PlatformZone {
                id: 5000 + i as u64,
                min: Vec2::new(x0, y - 0.1),
                max: Vec2::new(x0 + 0.8, y + 1.5),
                priority: 1,
                effect: PlatformZoneEffect::ForbiddenTakeoff,
            });
        }
    }
    for l in 0..100usize {
        let row = l % 49;
        let col = (l * 3) % cols;
        let x = col as f32 * 5.0 + 1.5 + if row % 2 == 1 { 2.0 } else { 0.0 };
        let y0 = row as f32 * 3.0;
        let y1 = y0 + 3.0;
        zones.push(PlatformZone {
            id: 10_000 + l as u64,
            min: Vec2::new(x - 0.5, y0),
            max: Vec2::new(x + 0.5, y1 + 1.0),
            priority: 1,
            effect: PlatformZoneEffect::Ladder(PlatformLadder {
                id: 1000 + l as u64,
                bottom: Vec2::new(x, y0),
                top: Vec2::new(x, y1),
                half_width: 0.4,
                direction: LinkDirection::Both,
                required_capabilities: 0,
            }),
        });
    }
    let mut profile = PlatformProfile::default_meters();
    profile.fixed_dt = 1.0 / 60.0;
    profile.max_slope_radians = FRAC_PI_4;
    let pb = PlatformBakeConfig {
        profile,
        length_unit: 1.0,
        samples_per_interval: 4,
        max_links_per_pair: 2,
        limits: PlatformLimits { max_candidates: 1_000_000, ..PlatformLimits::default() },
    };
    let cfg = BakeConfig::platformer(pb).with_quantizer(Quantizer::meters());
    (PlatformInput { surfaces, solids, zones, ..Default::default() }, cfg)
}

/// Scene 7a: Pathological 3D bake (huge triangle, overlapping quads, dense narrow spans).
pub fn pathological_ground_input() -> (GroundInput, BakeConfig) {
    let mut tris = Vec::new();
    // Huge single triangle spanning 512 m.
    tris.push(Triangle3::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 512.0), Vec3::new(512.0, 0.0, 0.0), 0, 0));
    // 64 tightly overlapping slabs in a 4x4 m patch.
    for k in 0..64usize {
        let y = 0.05 * k as f32;
        push_quad(
            &mut tris,
            Vec3::new(8.0, y, 8.0),
            Vec3::new(8.0, y, 12.0),
            Vec3::new(12.0, y, 12.0),
            Vec3::new(12.0, y, 8.0),
            SurfaceRole::Automatic,
        );
    }
    // Dense narrow vertical ribs.
    for i in 0..40usize {
        let x = 16.0 + i as f32 * 0.25;
        push_box(&mut tris, x, 0.0, 8.0, x + 0.08, 2.0, 14.0, SurfaceRole::Obstacle);
    }
    let settings = GroundBakeSettings::new(AgentProfile::ground_default()).with_cell_sizes(0.25, 0.125);
    (GroundInput::new(tris, settings), BakeConfig::top_down(0.35))
}

/// Scene 7b: Pathological top-down 2D bake (long ring edges with many colinear segments & holes).
pub fn pathological_topdown_input() -> (TopDownInput, BakeConfig) {
    let mut outer = Vec::new();
    let mut holes = Vec::new();
    let side = 200.0f32;
    let segs = 128;
    for i in 0..segs {
        outer.push(Vec2::new((i as f32 / segs as f32) * side, 0.0));
    }
    for i in 0..segs {
        outer.push(Vec2::new(side, (i as f32 / segs as f32) * side));
    }
    for i in 0..segs {
        outer.push(Vec2::new(side - (i as f32 / segs as f32) * side, side));
    }
    for i in 0..segs {
        outer.push(Vec2::new(0.0, side - (i as f32 / segs as f32) * side));
    }
    for h in 0..16usize {
        let x = 20.0 + (h % 4) as f32 * 40.0;
        let y = 20.0 + (h / 4) as f32 * 40.0;
        holes.push(vec![Vec2::new(x, y), Vec2::new(x, y + 6.0), Vec2::new(x + 6.0, y + 6.0), Vec2::new(x + 6.0, y)]);
    }
    let poly = Polygon2 { outer, holes, area: 0, source_id: 1 };
    let td = TopDownBakeConfig::new(0.35).with_cell_sizes(0.5, 16.0);
    (TopDownInput { walkable: vec![poly], ..Default::default() }, BakeConfig::top_down(0.35).with_top_down(td))
}

/// Rolling terrain `size x size` m with pillars every 16 m (used for large carve & 256 m offline tests).
pub fn terrain_ground_input(size: usize, quad_m: f32) -> (GroundInput, BakeConfig) {
    let fsize = size as f32;
    let height = |x: f32, z: f32| (x * 0.08).sin() * (z * 0.06).cos() * 2.0 + ((x + z) * 0.04).sin() * 1.2;
    let pt = |x: f32, z: f32| Vec3::new(x, height(x, z), z);
    let cells = (fsize / quad_m) as usize;
    let mut tris = Vec::with_capacity(cells * cells * 2 + 1024);
    for iz in 0..cells {
        for ix in 0..cells {
            let x = ix as f32 * quad_m;
            let z = iz as f32 * quad_m;
            push_quad(&mut tris, pt(x, z), pt(x, z + quad_m), pt(x + quad_m, z + quad_m), pt(x + quad_m, z), SurfaceRole::Automatic);
        }
    }
    let mut gx = 8.0f32;
    while gx + 2.0 < fsize {
        let mut gz = 8.0f32;
        while gz + 2.0 < fsize {
            let y = height(gx + 1.0, gz + 1.0);
            push_box(&mut tris, gx, y - 0.5, gz, gx + 2.0, y + 3.0, gz + 2.0, SurfaceRole::Obstacle);
            gz += 16.0;
        }
        gx += 16.0;
    }
    let profile = AgentProfile { radius: 0.35, height: 1.8, max_step: 0.35, ..AgentProfile::ground_default() };
    let settings = GroundBakeSettings::new(profile).with_cell_sizes(0.25, 0.125);
    (GroundInput::new(tris, settings), BakeConfig::top_down(0.35))
}
