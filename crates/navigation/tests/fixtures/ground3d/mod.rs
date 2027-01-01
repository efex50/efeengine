//! Shared scene geometry, bake and clearance checks for ground navigation integration tests.

#![allow(dead_code)]

pub mod judge;
pub mod judge_geom;
pub mod scenes;

use efeengine_core::math::Vec3;
use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap, GroundBakeSettings, GroundInput, NavExtent,
    NavFilter, NavMode, NavPath, NavPoint, NearestQuery, PathOutcome, PathQuery, Quantizer, SearchScratch, SourceFlags, SurfaceRole,
    TransitionKind, Triangle3, WorkBudget, find_path_blocking, nearest_point, validate_mesh,
};

pub struct MeshBuilder {
    pub tris: Vec<Triangle3>,
    next_id: u64,
}

impl MeshBuilder {
    pub fn new() -> Self {
        Self { tris: Vec::new(), next_id: 1 }
    }

    pub fn add_tri(&mut self, a: Vec3, b: Vec3, c: Vec3, area: u8) {
        let id = self.next_id;
        self.next_id += 1;
        self.tris.push(Triangle3::new(a, b, c, area, id));
    }

    pub fn add_quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, area: u8) {
        self.add_tri(a, b, c, area);
        self.add_tri(a, c, d, area);
    }

    pub fn add_floor_slab(&mut self, x0: f32, z0: f32, x1: f32, z1: f32, y_top: f32, thickness: f32) {
        if thickness <= 0.0 {
            self.add_quad(Vec3::new(x0, y_top, z0), Vec3::new(x0, y_top, z1), Vec3::new(x1, y_top, z1), Vec3::new(x1, y_top, z0), 0);
        } else {
            self.add_box(x0, y_top - thickness, z0, x1, y_top, z1);
        }
    }

    pub fn add_box(&mut self, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32) {
        // +Y top
        self.add_quad(Vec3::new(x0, y1, z0), Vec3::new(x0, y1, z1), Vec3::new(x1, y1, z1), Vec3::new(x1, y1, z0), 0);
        // -Y bottom
        self.add_quad(Vec3::new(x0, y0, z1), Vec3::new(x0, y0, z0), Vec3::new(x1, y0, z0), Vec3::new(x1, y0, z1), 0);
        // +Z
        self.add_quad(Vec3::new(x0, y0, z1), Vec3::new(x1, y0, z1), Vec3::new(x1, y1, z1), Vec3::new(x0, y1, z1), 0);
        // -Z
        self.add_quad(Vec3::new(x1, y0, z0), Vec3::new(x0, y0, z0), Vec3::new(x0, y1, z0), Vec3::new(x1, y1, z0), 0);
        // +X
        self.add_quad(Vec3::new(x1, y0, z1), Vec3::new(x1, y0, z0), Vec3::new(x1, y1, z0), Vec3::new(x1, y1, z1), 0);
        // -X
        self.add_quad(Vec3::new(x0, y0, z0), Vec3::new(x0, y0, z1), Vec3::new(x0, y1, z1), Vec3::new(x0, y1, z0), 0);
    }

    pub fn add_ramp_z(&mut self, x0: f32, x1: f32, z0: f32, z1: f32, y0: f32, y1: f32) {
        self.add_quad(Vec3::new(x0, y0, z0), Vec3::new(x0, y1, z1), Vec3::new(x1, y1, z1), Vec3::new(x1, y0, z0), 0);
    }

    pub fn add_staircase_z(&mut self, x0: f32, x1: f32, z_start: f32, y_start: f32, steps: usize, rise: f32, tread: f32) {
        for i in 0..steps {
            let z0 = z_start + i as f32 * tread;
            let z1 = z0 + tread;
            let y1 = y_start + (i + 1) as f32 * rise;
            self.add_box(x0, y_start - 0.1, z0, x1, y1, z1);
        }
    }
}

pub fn bake_ok(tris: Vec<Triangle3>, settings: GroundBakeSettings) -> BakedMap {
    bake_with_budget(tris, settings, BakeLimits::default(), BakeBudget::unlimited()).expect("bake should succeed")
}

pub fn bake_with_budget(
    tris: Vec<Triangle3>,
    settings: GroundBakeSettings,
    limits: BakeLimits,
    budget: BakeBudget,
) -> Result<BakedMap, BakeError> {
    let input = GroundInput::new(tris, settings);
    let cfg = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters()).with_input_revision(7);
    let mut job = BakeJob::new(BakeInput::Ground3D(input), cfg, limits)?;
    loop {
        match job.step(budget)? {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(map) => return Ok(map),
        }
    }
}

pub fn can_reach(mesh: &efeengine_navigation::NavMesh, a: Vec3, b: Vec3) -> bool {
    let snap = mesh.clone().snapshot();
    let q = PathQuery::new(
        mesh.map_id(),
        NavPoint::Three(a),
        NavPoint::Three(b),
        efeengine_navigation::FilterId::INVALID,
        NavExtent { horizontal: 0.6, up: 0.8, down: 0.8 },
    );
    let scratch = SearchScratch::with_capacity(16_384, 2048).unwrap();
    let mut path = NavPath::with_capacity(2048, 4096, 64);
    find_path_blocking(snap, q, NavFilter::all(), scratch, &mut path).is_ok() && path.outcome == PathOutcome::Complete
}

pub fn has_region_near(mesh: &efeengine_navigation::NavMesh, p: Vec3, h: f32, v: f32) -> bool {
    let mut scratch = SearchScratch::with_capacity(256, 64).unwrap();
    let mut budget = WorkBudget::unlimited();
    matches!(
        nearest_point(
            mesh,
            &NearestQuery::new(NavPoint::Three(p), NavExtent { horizontal: h, up: v, down: v }),
            &NavFilter::all(),
            &mut scratch,
            &mut budget,
        ),
        Ok(Some(_))
    )
}

/// Self-check oracle: verify an agent matching `profile` has upward-facing support and zero wall
/// or ceiling intrusion at every sampled point across the entire emitted mesh.
pub fn assert_agent_stands_everywhere(baked: &BakedMap, tris: &[Triangle3], settings: GroundBakeSettings) {
    let mesh = &baked.mesh;
    validate_mesh(mesh).expect("validate_mesh must pass");
    let q = mesh.quantizer();
    let p = settings.profile;
    let cos_max = p.max_slope_radians.cos();
    let support_tol = p.max_step.max(settings.cell_height * 4.0) + 0.05;
    let wall_margin = p.radius - (settings.cell_size * 0.5 + 0.02);

    // Every emitted polygon must be <= max_vertices_per_region and <= 8.
    for r in mesh.regions() {
        assert!(usize::from(r.vertex_count) <= usize::from(settings.max_vertices_per_region));
        assert!(usize::from(r.vertex_count) <= 8);
    }
    // Every ordinary portal must have a reciprocal portal.
    for t in mesh.transitions() {
        if t.kind == TransitionKind::Portal {
            let pe = mesh.portals()[t.portal_or_action as usize];
            assert_ne!(pe.reciprocal, u32::MAX, "portal missing reciprocal");
        }
    }

    let mut samples = 0usize;
    for r in mesh.regions() {
        let verts: Vec<Vec3> =
            mesh.region_vertices(r).iter().map(|&qp| q.dequantize_point(NavMode::Ground3D, qp).as_three().expect("3d")).collect();
        let centroid = verts.iter().copied().fold(Vec3::ZERO, |acc, v| acc + v) / (verts.len() as f32);
        let mut pts = Vec::with_capacity(verts.len() + 1);
        pts.push(centroid);
        for &v in &verts {
            pts.push(centroid + (v - centroid) * 0.7);
        }

        for s in pts {
            samples += 1;
            // 1. Find upward-facing walkable support triangle directly beneath/at `(s.x, s.z)`.
            let mut best_y: Option<f32> = None;
            for tri in tris {
                if tri.role == SurfaceRole::Excluded || tri.role == SurfaceRole::Obstacle {
                    continue;
                }
                let mut n = (tri.b - tri.a).cross(tri.c - tri.a);
                let len = n.length();
                if len <= 1e-8 {
                    continue;
                }
                n /= len;
                if tri.flags.contains(SourceFlags::TWO_SIDED) && n.y < 0.0 {
                    n = -n;
                }
                if n.y < cos_max - 1e-3 {
                    continue;
                }
                if let Some(ty) = sample_tri_y_xz(tri.a, tri.b, tri.c, s.x, s.z)
                    && (ty - s.y).abs() <= support_tol
                    && best_y.is_none_or(|by| (ty - s.y).abs() < (by - s.y).abs())
                {
                    best_y = Some(ty);
                }
            }
            let support_y = best_y.unwrap_or_else(|| panic!("unsupported sample at {s:?} in region {}", r.id));

            // 2. Check wall and ceiling intrusion against non-excluded triangles.
            let body_lo = support_y + p.max_step + 0.03;
            let body_hi = support_y + p.height - 0.03;
            for tri in tris {
                if tri.role == SurfaceRole::Excluded {
                    continue;
                }
                // Ceiling check above `(s.x, s.z)`.
                if let Some(cy) = sample_tri_y_xz(tri.a, tri.b, tri.c, s.x, s.z) {
                    assert!(
                        cy <= support_y + p.max_step + 0.05 || cy >= support_y + p.height - 0.02,
                        "ceiling intrusion at {s:?} (support={support_y:.3}, ceil={cy:.3}, h={:.3})",
                        p.height,
                    );
                }
                // Wall intrusion in horizontal XZ against clipped triangle edges inside `[body_lo, body_hi]`.
                if let Some(d_xz) = tri_xz_dist_in_y_band(tri.a, tri.b, tri.c, s.x, s.z, body_lo, body_hi)
                    && d_xz < wall_margin
                {
                    panic!("wall intrusion at {s:?} (d_xz={d_xz:.3} < margin={wall_margin:.3}, support={support_y:.3})");
                }
            }
        }
    }
    assert!(samples > 0, "expected at least one sampled point");
}

fn sample_tri_y_xz(a: Vec3, b: Vec3, c: Vec3, x: f32, z: f32) -> Option<f32> {
    let v0x = b.x - a.x;
    let v0z = b.z - a.z;
    let v1x = c.x - a.x;
    let v1z = c.z - a.z;
    let v2x = x - a.x;
    let v2z = z - a.z;
    let det = v0x * v1z - v1x * v0z;
    if det.abs() < 1e-8 {
        return None;
    }
    let u = (v2x * v1z - v1x * v2z) / det;
    let v = (v0x * v2z - v2x * v0z) / det;
    let eps = -1e-3;
    if u >= eps && v >= eps && u + v <= 1.0 - eps { Some(a.y + u * (b.y - a.y) + v * (c.y - a.y)) } else { None }
}

fn tri_xz_dist_in_y_band(a: Vec3, b: Vec3, c: Vec3, px: f32, pz: f32, y_lo: f32, y_hi: f32) -> Option<f32> {
    let poly = clip_tri_y([a, b, c], y_lo, y_hi);
    if poly.len() < 2 {
        return None;
    }
    let mut min_d2 = f32::MAX;
    for i in 0..poly.len() {
        let p = poly[i];
        let q = poly[(i + 1) % poly.len()];
        let d2 = dist_sq_pt_seg_xz(px, pz, p.x, p.z, q.x, q.z);
        if d2 < min_d2 {
            min_d2 = d2;
        }
    }
    Some(min_d2.sqrt())
}

fn clip_tri_y(verts: [Vec3; 3], y_lo: f32, y_hi: f32) -> Vec<Vec3> {
    let clip = |inp: Vec<Vec3>, keep_above: bool, y_plane: f32| -> Vec<Vec3> {
        let mut out = Vec::new();
        if inp.is_empty() {
            return out;
        }
        let inside = |v: Vec3| if keep_above { v.y >= y_plane } else { v.y <= y_plane };
        let mut prev = *inp.last().unwrap();
        let mut prev_in = inside(prev);
        for &cur in &inp {
            let cur_in = inside(cur);
            if cur_in != prev_in {
                let t = ((y_plane - prev.y) / (cur.y - prev.y)).clamp(0.0, 1.0);
                out.push(prev + (cur - prev) * t);
            }
            if cur_in {
                out.push(cur);
            }
            prev = cur;
            prev_in = cur_in;
        }
        out
    };
    let s1 = clip(verts.to_vec(), true, y_lo);
    clip(s1, false, y_hi)
}

fn dist_sq_pt_seg_xz(px: f32, pz: f32, ax: f32, az: f32, bx: f32, bz: f32) -> f32 {
    let abx = bx - ax;
    let abz = bz - az;
    let len_sq = abx * abx + abz * abz;
    if len_sq <= 1e-10 {
        return (px - ax) * (px - ax) + (pz - az) * (pz - az);
    }
    let t = (((px - ax) * abx + (pz - az) * abz) / len_sq).clamp(0.0, 1.0);
    let cx = ax + t * abx;
    let cz = az + t * abz;
    (px - cx) * (px - cx) + (pz - cz) * (pz - cz)
}
