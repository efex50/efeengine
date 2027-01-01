//! Judge of a baked ground mesh against its source scene. It collects violations and never panics
//! about the mesh. The contract: every point of a polygon is a place where the agent can stand.

use std::collections::BTreeMap;

use efeengine_core::math::Vec3;
use efeengine_navigation::{
    AssetLimits, BakeBudget, BakeLimits, BakedMap, NavMode, TransitionKind, Triangle3, encode_navmesh, validate_mesh,
};

use super::bake_with_budget;
use super::judge_geom::{P, TriSet, clip, dist_xz, dot, inside_xz, lerp, sub};
use super::scenes::{Scene, SplitMix};

/// Source and mesh quantum.
const Q: f64 = 1.0 / 1024.0;
const EPS: f64 = 4.0 * Q;
/// Stored violations per scene and per kind; totals are counted without a cap.
const CAP: usize = 50;
const CAP_PER_KIND: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Bake,
    Height,
    Body,
    Solid,
    Ledge,
    Portal,
    Tiling,
    Determinism,
    Separated,
    Coverage,
}

#[derive(Clone, Debug)]
pub struct Violation {
    pub kind: Kind,
    pub region: Option<u32>,
    pub point: [f64; 3],
    pub detail: String,
}

#[derive(Default)]
pub struct Findings {
    pub violations: Vec<Violation>,
    pub totals: BTreeMap<Kind, usize>,
}

impl Findings {
    fn add(&mut self, kind: Kind, region: Option<u32>, point: P, detail: impl FnOnce() -> String) {
        let total = self.totals.entry(kind).or_default();
        *total += 1;
        if *total <= CAP_PER_KIND && self.violations.len() < CAP {
            self.violations.push(Violation { kind, region, point, detail: detail() });
        }
    }

    pub fn has(&self, kind: Kind) -> bool {
        self.totals.contains_key(&kind)
    }
}

struct Poly {
    v: Vec<P>,
    centroid: P,
}

impl Poly {
    /// Height on the fan triangle that holds `(x, z)` best.
    fn y(&self, x: f64, z: f64) -> f64 {
        let mut best = (f64::NEG_INFINITY, self.centroid[1]);
        let a = self.v[0];
        for w in self.v[1..].windows(2) {
            let (e, f) = (sub(w[0], a), sub(w[1], a));
            let det = e[0] * f[2] - f[0] * e[2];
            if det.abs() < 1e-12 {
                continue;
            }
            let u = ((x - a[0]) * f[2] - f[0] * (z - a[2])) / det;
            let v = (e[0] * (z - a[2]) - (x - a[0]) * e[2]) / det;
            let score = u.min(v).min(1.0 - u - v);
            if score > best.0 {
                let (cu, cv) = (u.max(0.0), v.max(0.0));
                let s = (cu + cv).max(1.0);
                best = (score, a[1] + e[1] * cu / s + f[1] * cv / s);
            }
        }
        best.1
    }

    fn at(&self, x: f64, z: f64) -> P {
        [x, self.y(x, z), z]
    }

    /// Border points, corners pulled inward by one quantum, centroid and an interior XZ grid.
    fn samples(&self, spacing: f64) -> Vec<P> {
        let c = self.centroid;
        let mut out = vec![c];
        for (i, &a) in self.v.iter().enumerate() {
            let d = sub(c, a);
            let len = dot(d, d).sqrt();
            out.push(if len > Q { lerp(a, c, Q / len) } else { c });
            let b = self.v[(i + 1) % self.v.len()];
            let e = sub(b, a);
            // An even count, so the edge middle is a sample.
            let n = 2 * (dot(e, e).sqrt() / (2.0 * spacing)).ceil().max(1.0) as usize;
            out.extend((1..n).map(|k| lerp(a, b, k as f64 / n as f64)));
        }
        let lo = [0, 2].map(|i| self.v.iter().map(|p| p[i]).fold(f64::INFINITY, f64::min));
        let hi = [0, 2].map(|i| self.v.iter().map(|p| p[i]).fold(f64::NEG_INFINITY, f64::max));
        let count = [0, 1].map(|i| ((hi[i] - lo[i]) / spacing).ceil().max(1.0) as usize);
        for i in 1..count[0] {
            for j in 1..count[1] {
                let x = lo[0] + (hi[0] - lo[0]) * i as f64 / count[0] as f64;
                let z = lo[1] + (hi[1] - lo[1]) * j as f64 / count[1] as f64;
                if inside_xz(&self.v, x, z, 0.0) {
                    out.push(self.at(x, z));
                }
            }
        }
        out
    }
}

fn polygons(baked: &BakedMap) -> Vec<Poly> {
    let mesh = &baked.mesh;
    let q = mesh.quantizer();
    let world = |v: Vec3| [f64::from(v.x), f64::from(v.y), f64::from(v.z)];
    mesh.regions()
        .iter()
        .map(|r| {
            let v: Vec<P> = mesh
                .region_vertices(r)
                .iter()
                .map(|&p| world(q.dequantize_point(NavMode::Ground3D, p).as_three().expect("3d mesh")))
                .collect();
            let n = v.len() as f64;
            let centroid = [0, 1, 2].map(|i| v.iter().map(|p| p[i]).sum::<f64>() / n);
            Poly { v, centroid }
        })
        .collect()
}

/// Component label of every region over enabled portal transitions.
fn components(baked: &BakedMap) -> Vec<usize> {
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut parent: Vec<usize> = (0..baked.mesh.region_count()).collect();
    for t in baked.mesh.transitions() {
        if t.kind == TransitionKind::Portal && t.enabled {
            let (a, b) = (root(&mut parent, t.from as usize), root(&mut parent, t.to as usize));
            parent[a] = b;
        }
    }
    (0..parent.len()).map(|i| root(&mut parent, i)).collect()
}

/// Derived tolerances of one scene.
struct Rules<'a> {
    scene: &'a Scene,
    set: TriSet,
    /// Radius and total height of the tested capsule.
    rj: f64,
    hj: f64,
    height: f64,
    cs: f64,
    tol_v: f64,
    lift: f64,
}

impl<'a> Rules<'a> {
    fn new(scene: &'a Scene) -> Self {
        let s = &scene.settings;
        let p = s.profile;
        let (cs, ch) = (f64::from(s.cell_size), f64::from(s.cell_height));
        let r = f64::from(p.radius) + f64::from(p.skin);
        let height = f64::from(p.height) + f64::from(p.skin);
        let cos_max = f64::from(p.max_slope_radians).cos();
        let set = TriSet::new(&scene.tris, cos_max, r + 5.0 * cs);
        let slope = set.tris.iter().any(|t| t.sloped);
        let lift = f64::from(p.max_step) + cs + if slope { r * (1.0 / cos_max - 1.0) } else { 0.0 };
        let tol_v = f64::from(s.detail_max_error) + ch + EPS;
        let rj = r - EPS;
        Self { scene, set, rj, hj: (height - EPS).max(2.0 * rj), height, cs, tol_v, lift }
    }

    fn height_ok(&self, p: P) -> bool {
        self.set.supported(p[0], p[1], p[2], self.cs + EPS, self.tol_v)
    }

    fn body(&self, p: P, whole: bool) -> Option<(f64, f64)> {
        self.set.free_feet(p[0], p[2], self.rj, self.hj, p[1] - self.tol_v, p[1] + self.lift + self.tol_v, whole)
    }

    fn in_solid(&self, x: f64, y: f64, z: f64) -> bool {
        self.scene.solids.iter().any(|s| s.contains([x, y, z], EPS))
    }

    /// First direction and distance around `p` with no walkable ground in the ledge window.
    fn ledge(&self, p: P) -> Option<(f64, f64)> {
        for d in [self.rj, 0.5 * self.rj] {
            for k in 0..16 {
                let (sin, cos) = (f64::from(k) * std::f64::consts::TAU / 16.0).sin_cos();
                let (x, z) = (p[0] + cos * d, p[2] + sin * d);
                if !self.set.supported(x, p[1], z, self.cs + EPS, self.scene.ledge_window) {
                    return Some((x, z));
                }
            }
        }
        None
    }
}

fn check_points(rules: &Rules, polys: &[Poly], out: &mut Findings) {
    let spacing = rules.cs.max(0.1);
    for (i, poly) in polys.iter().enumerate() {
        let region = Some(i as u32);
        for p in poly.samples(spacing) {
            if !rules.height_ok(p) {
                out.add(Kind::Height, region, p, || "no walkable surface at this height".into());
            }
            if rules.body(p, false).is_none() {
                out.add(Kind::Body, region, p, || format!("capsule hits geometry at every feet height, lift {:.3}", rules.lift));
            }
            if rules.in_solid(p[0], p[1] + rules.height / 2.0, p[2]) {
                out.add(Kind::Solid, region, p, || "inside a closed solid".into());
            }
            if let Some((x, z)) = rules.ledge(p) {
                out.add(Kind::Ledge, region, p, || format!("no ground at ({x:.3}, {z:.3}) within {:.3}", rules.scene.ledge_window));
            }
        }
    }
}

fn check_portals(rules: &Rules, baked: &BakedMap, polys: &[Poly], out: &mut Findings) {
    let mesh = &baked.mesh;
    let q = mesh.quantizer();
    let world = |p| {
        let v = q.dequantize_point(NavMode::Ground3D, p).as_three().expect("3d mesh");
        [f64::from(v.x), f64::from(v.y), f64::from(v.z)]
    };
    for t in mesh.transitions().iter().filter(|t| t.kind == TransitionKind::Portal) {
        let pe = mesh.portals()[t.portal_or_action as usize];
        let (a, b) = (&polys[t.from as usize], &polys[t.to as usize]);
        let (right, left) = (world(pe.right), world(pe.left));
        let mid = lerp(right, left, 0.5);
        let back = mesh.transitions().get(pe.reciprocal as usize).filter(|r| {
            r.kind == TransitionKind::Portal && r.from == t.to && r.to == t.from && {
                let other = mesh.portals()[r.portal_or_action as usize];
                other.reciprocal == t.id
                    && (other.right.x, other.right.z) == (pe.left.x, pe.left.z)
                    && (other.left.x, other.left.z) == (pe.right.x, pe.right.z)
            }
        });
        if back.is_none() {
            out.add(Kind::Portal, Some(t.from), mid, || format!("to {}: no reciprocal with swapped ends", t.to));
            continue;
        }
        if pe.reciprocal < t.id {
            continue;
        }
        for end in [right, mid, left] {
            for poly in [a, b] {
                let p = poly.at(end[0], end[2]);
                let fault = if !rules.height_ok(p) {
                    Some("height")
                } else if rules.body(p, false).is_none() {
                    Some("body")
                } else if rules.in_solid(p[0], p[1] + rules.height / 2.0, p[2]) {
                    Some("solid")
                } else {
                    None
                };
                if let Some(fault) = fault {
                    out.add(Kind::Portal, Some(t.from), p, || format!("to {}: {fault} at a portal point", t.to));
                }
            }
        }
        let mut previous: Option<(f64, f64)> = None;
        'sweep: for (poly, from, to) in [(a, a.centroid, mid), (b, mid, b.centroid)] {
            let d = sub(to, from);
            let n = ((d[0] * d[0] + d[2] * d[2]).sqrt() / (rules.cs / 2.0)).ceil().max(1.0) as usize;
            for k in 0..=n {
                let s = lerp(from, to, k as f64 / n as f64);
                let p = poly.at(s[0], s[2]);
                let Some(free) = rules.body(p, true) else {
                    out.add(Kind::Portal, Some(t.from), p, || format!("to {}: sweep has no free feet height", t.to));
                    break 'sweep;
                };
                if previous.is_some_and(|q| free.0.max(q.0) > free.1.min(q.1) + 1e-9) {
                    out.add(Kind::Portal, Some(t.from), p, || {
                        format!("to {}: sweep samples share no height, {previous:?} then {free:?}", t.to)
                    });
                    break 'sweep;
                }
                previous = Some(free);
            }
        }
    }
}

fn check_separated(rules: &Rules, baked: &BakedMap, polys: &[Poly], out: &mut Findings) {
    let component = components(baked);
    let r = rules.rj + EPS;
    for wall in &rules.scene.separated {
        let mut sides: BTreeMap<usize, [Option<usize>; 2]> = BTreeMap::new();
        for (i, poly) in polys.iter().enumerate() {
            let d = dot(sub(poly.centroid, wall.point), wall.normal);
            if d.abs() > r {
                sides.entry(component[i]).or_default()[usize::from(d > 0.0)] = Some(i);
            }
        }
        for pair in sides.values() {
            if let [Some(a), Some(b)] = *pair {
                out.add(Kind::Separated, Some(a as u32), polys[a].centroid, || {
                    format!("connected to region {b} at {:?} across a closed wall", polys[b].centroid)
                });
            }
        }
    }
}

fn check_coverage(rules: &Rules, polys: &[Poly], out: &mut Findings) {
    let floor = &rules.scene.floor;
    let s = &rules.scene.settings;
    let radius = rules.rj + EPS + 3.0 * rules.cs * std::f64::consts::SQRT_2;
    let (low, high) = (floor.y + EPS, floor.y + rules.height + 2.0 * f64::from(s.cell_height));
    let step = 2.0 * rules.cs;
    let mut x = floor.x0 + radius;
    while x <= floor.x1 - radius {
        let mut z = floor.z0 + radius;
        while z <= floor.z1 - radius {
            let blocked = rules.in_solid(x, floor.y + 2.0 * EPS, z)
                || rules.set.at(x, z).any(|t| {
                    !floor.top_ids.contains(&t.id) && t.max[1] >= low && t.min[1] <= high && t.near(x, z, radius) && {
                        let c = clip(&t.p, &[(1, low, high)]);
                        !c.is_empty() && dist_xz(&c, x, z) <= radius
                    }
                });
            let covered = || polys.iter().any(|p| inside_xz(&p.v, x, z, EPS) && (p.y(x, z) - floor.y).abs() <= rules.tol_v);
            if !blocked && !covered() {
                out.add(Kind::Coverage, None, [x, floor.y, z], || format!("free disc of radius {radius:.3} is not covered"));
            }
            z += step;
        }
        x += step;
    }
}

/// Every check that reads only the mesh and the scene geometry.
pub fn judge_mesh(scene: &Scene, baked: &BakedMap, out: &mut Findings) {
    if let Err(e) = validate_mesh(&baked.mesh) {
        out.add(Kind::Bake, None, [0.0; 3], || format!("validate_mesh: {e:?}"));
    }
    let rules = Rules::new(scene);
    let polys = polygons(baked);
    check_points(&rules, &polys, out);
    check_portals(&rules, baked, &polys, out);
    check_separated(&rules, baked, &polys, out);
    check_coverage(&rules, &polys, out);
}

fn area_q(baked: &BakedMap) -> i128 {
    let mesh = &baked.mesh;
    mesh.regions()
        .iter()
        .map(|r| {
            let v = mesh.region_vertices(r);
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

fn locate(polys: &[Poly], p: P) -> Option<usize> {
    (0..polys.len())
        .filter(|&i| inside_xz(&polys[i].v, p[0], p[2], Q))
        .min_by(|&a, &b| (polys[a].y(p[0], p[2]) - p[1]).abs().total_cmp(&(polys[b].y(p[0], p[2]) - p[1]).abs()))
}

fn rebake(scene: &Scene, tris: Vec<Triangle3>, budget: BakeBudget, tile_cells: u16) -> Result<BakedMap, String> {
    bake_with_budget(tris, scene.settings.with_tile_cells(tile_cells), BakeLimits::default(), budget).map_err(|e| format!("{e:?}"))
}

/// Tiling independence and determinism: bake the scene again in other ways and compare.
pub fn judge_rebakes(scene: &Scene, baked: &BakedMap, out: &mut Findings) {
    let tiles = scene.settings.tile_cells;
    let other_tiles = if tiles == 0 { 16 } else { 0 };
    match rebake(scene, scene.tris.clone(), BakeBudget::unlimited(), other_tiles) {
        Err(e) => out.add(Kind::Tiling, None, [0.0; 3], || format!("bake with tile_cells={other_tiles} failed: {e}")),
        Ok(other) => check_tiling(baked, &other, other_tiles, f64::from(scene.settings.cell_size) / 2.0, out),
    }
    let bytes = |m: &BakedMap| encode_navmesh(m, &AssetLimits::default()).map_err(|e| format!("{e:?}"));
    let expected = bytes(baked);
    let mut rng = SplitMix(0x5EED ^ scene.seed);
    let mut shuffled = scene.tris.clone();
    for i in (1..shuffled.len()).rev() {
        shuffled.swap(i, rng.below(i + 1));
    }
    for t in &mut shuffled {
        match rng.below(3) {
            1 => (t.a, t.b, t.c) = (t.b, t.c, t.a),
            2 => (t.a, t.b, t.c) = (t.c, t.a, t.b),
            _ => {}
        }
    }
    for (name, tris, budget) in [
        ("work(1)", scene.tris.clone(), BakeBudget::work(1)),
        ("work(64)", scene.tris.clone(), BakeBudget::work(64)),
        ("shuffled triangles", shuffled, BakeBudget::unlimited()),
    ] {
        let got = rebake(scene, tris, budget, tiles).and_then(|m| bytes(&m));
        if got != expected {
            let detail = match (&got, &expected) {
                (Ok(g), Ok(e)) => {
                    let at = g.iter().zip(e).position(|(a, b)| a != b);
                    format!("{name}: bytes differ, lengths {} and {}, first at {at:?}", g.len(), e.len())
                }
                _ => format!("{name}: {:?} vs {:?}", got.as_ref().err(), expected.as_ref().err()),
            };
            out.add(Kind::Determinism, None, [0.0; 3], || detail);
        }
    }
}

/// A point that only one of the two meshes covers, and whether it is the first one.
fn first_difference(a: &[Poly], b: &[Poly], step: f64) -> Option<(P, bool)> {
    let corners = || a.iter().chain(b).flat_map(|p| p.v.iter());
    let lo = [0, 2].map(|i| corners().map(|p| p[i]).fold(f64::INFINITY, f64::min));
    let hi = [0, 2].map(|i| corners().map(|p| p[i]).fold(f64::NEG_INFINITY, f64::max));
    let mut x = lo[0] + step / 2.0;
    while x < hi[0] {
        let mut z = lo[1] + step / 2.0;
        while z < hi[1] {
            let heights = |m: &[Poly]| -> Vec<f64> { m.iter().filter(|p| inside_xz(&p.v, x, z, Q)).map(|p| p.y(x, z)).collect() };
            let (ha, hb) = (heights(a), heights(b));
            let lone = |from: &[f64], to: &[f64]| from.iter().copied().find(|y| to.iter().all(|o| (o - y).abs() > 0.2));
            if let Some(y) = lone(&ha, &hb) {
                return Some(([x, y, z], true));
            }
            if let Some(y) = lone(&hb, &ha) {
                return Some(([x, y, z], false));
            }
            z += step;
        }
        x += step;
    }
    None
}

fn check_tiling(baked: &BakedMap, other: &BakedMap, tiles: u16, step: f64, out: &mut Findings) {
    let (a, b) = (area_q(baked), area_q(other));
    if a != b {
        let at = first_difference(&polygons(baked), &polygons(other), step);
        out.add(Kind::Tiling, None, at.map_or([0.0; 3], |(p, _)| p), || {
            let side = at.map(|(_, first)| if first { "only in the scene bake" } else { "only in the other bake" });
            format!("doubled XZ area {a} vs {b} quanta^2 with tile_cells={tiles}; point {side:?}")
        });
    }
    let (pa, pb) = (polygons(baked), polygons(other));
    if pa.is_empty() {
        return;
    }
    let (ca, cb) = (components(baked), components(other));
    let mut rng = SplitMix(0x7117);
    let mut points = Vec::new();
    for _ in 0..30 {
        let i = rng.below(pa.len());
        let p = pa[i].centroid;
        let p = pa[i].at(p[0], p[2]);
        match (locate(&pa, p), locate(&pb, p)) {
            (Some(x), Some(y)) => points.push((p, ca[x], cb[y])),
            _ => out.add(Kind::Tiling, Some(i as u32), p, || format!("centroid not found with tile_cells={tiles}")),
        }
    }
    for (i, &(p, x, y)) in points.iter().enumerate() {
        for &(q, u, v) in &points[i + 1..] {
            if (x == u) != (y == v) {
                out.add(Kind::Tiling, None, p, || format!("reachability to {q:?} is {} but {} with tile_cells={tiles}", x == u, y == v));
            }
        }
    }
}

/// Bake a scene and run every check.
pub fn judge_scene(scene: &Scene) -> Findings {
    let mut out = Findings::default();
    match rebake(scene, scene.tris.clone(), BakeBudget::unlimited(), scene.settings.tile_cells) {
        Err(e) => out.add(Kind::Bake, None, [0.0; 3], || format!("bake failed: {e}")),
        Ok(baked) => {
            judge_mesh(scene, &baked, &mut out);
            judge_rebakes(scene, &baked, &mut out);
        }
    }
    out
}
