//! Seeded random scenes for the ground judge: 12 kinds, every one on a base floor slab.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use efeengine_core::math::Vec3;
use efeengine_navigation::{AgentProfile, GroundBakeSettings, SourceFlags, Triangle3};

use super::MeshBuilder;
use super::judge_geom::{P, cross, dot, sub};

pub const KINDS: u32 = 12;
pub const SEEDS: u64 = 6;
const NAMES: [&str; 12] = [
    "boxes",
    "rotated_boxes",
    "ramps",
    "stairs",
    "thin_walls",
    "closed_wall",
    "ceilings",
    "bridge",
    "clusters",
    "mixture",
    "platforms",
    "bumpy",
];

/// splitmix64.
pub struct SplitMix(pub u64);

impl SplitMix {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * ((self.next() >> 11) as f64 / (1u64 << 53) as f64)
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// A closed convex solid as outward planes `dot(n, p) <= d`.
pub struct Solid {
    planes: Vec<(P, f64)>,
}

impl Solid {
    /// An axis-aligned box.
    pub fn axis_box(lo: P, hi: P) -> Self {
        let mut planes = Vec::new();
        for i in 0..3 {
            let mut n = [0.0; 3];
            n[i] = 1.0;
            planes.push((n, hi[i]));
            n[i] = -1.0;
            planes.push((n, -lo[i]));
        }
        Self { planes }
    }

    /// Whether `p` is deeper than `margin` inside.
    pub fn contains(&self, p: P, margin: f64) -> bool {
        self.planes.iter().all(|&(n, d)| dot(n, p) < d - margin)
    }
}

/// Vertical plane of a closed wall that nothing can cross.
pub struct Wall {
    pub point: P,
    pub normal: P,
}

pub struct Floor {
    pub x0: f64,
    pub z0: f64,
    pub x1: f64,
    pub z1: f64,
    pub y: f64,
    pub top_ids: [u64; 2],
}

pub struct Scene {
    pub name: &'static str,
    pub kind: u32,
    pub seed: u64,
    pub tris: Vec<Triangle3>,
    pub settings: GroundBakeSettings,
    pub solids: Vec<Solid>,
    pub separated: Vec<Wall>,
    pub ledge_window: f64,
    pub floor: Floor,
}

/// Builder in floor-local coordinates (floor from `(0, 0)` to `size`, top at `y = 0`).
struct Gen {
    rng: SplitMix,
    mesh: MeshBuilder,
    solids: Vec<Solid>,
    separated: Vec<Wall>,
    /// Steepest walkable top of the tilted slabs, as a tangent.
    slab_slope: f64,
    max_slope: f64,
    offset: P,
    size: [f64; 2],
    /// Grid-aligned seed: coordinates snap to this step and yaws are zero.
    snap: Option<f64>,
}

impl Gen {
    fn snap(&self, v: f64) -> f64 {
        self.snap.map_or(v, |s| (v / s).round() * s)
    }

    fn yaw(&mut self) -> f64 {
        let yaw = self.rng.range(0.0, TAU);
        if self.snap.is_some() { 0.0 } else { yaw }
    }

    /// Point at `u` along `yaw` and `v` across it from `o`.
    fn local(o: [f64; 2], yaw: f64, u: f64, v: f64, y: f64) -> P {
        let (s, c) = yaw.sin_cos();
        [o[0] + u * c - v * s, y, o[1] + u * s + v * c]
    }

    fn world(&self, p: P) -> Vec3 {
        Vec3::new((self.snap(p[0]) + self.offset[0]) as f32, (p[1] + self.offset[1]) as f32, (self.snap(p[2]) + self.offset[2]) as f32)
    }

    /// Emit a closed convex solid; faces are oriented outward here.
    fn convex(&mut self, faces: &[Vec<P>]) {
        let faces: Vec<Vec<P>> = faces
            .iter()
            .map(|f| f.iter().map(|&p| self.world(p)).map(|v| [f64::from(v.x), f64::from(v.y), f64::from(v.z)]).collect())
            .collect();
        let count = faces.iter().map(Vec::len).sum::<usize>() as f64;
        let centre = [0, 1, 2].map(|i| faces.iter().flatten().map(|p| p[i]).sum::<f64>() / count);
        let mut planes = Vec::new();
        for mut face in faces {
            let mut n = cross(sub(face[1], face[0]), sub(face[2], face[0]));
            let len = dot(n, n).sqrt();
            if len < 1e-9 {
                continue;
            }
            n = [n[0] / len, n[1] / len, n[2] / len];
            if dot(n, sub(face[0], centre)) < 0.0 {
                n = [-n[0], -n[1], -n[2]];
                face.reverse();
            }
            planes.push((n, dot(n, face[0])));
            let v: Vec<Vec3> = face.iter().map(|p| Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)).collect();
            for w in v[1..].windows(2) {
                self.mesh.add_tri(v[0], w[0], w[1], 0);
            }
        }
        self.solids.push(Solid { planes });
    }

    /// A prism from a bottom and a top ring of four corners.
    fn hexahedron(&mut self, b: [P; 4], t: [P; 4]) {
        let mut faces = vec![b.to_vec(), t.to_vec()];
        for i in 0..4 {
            let j = (i + 1) % 4;
            faces.push(vec![b[i], b[j], t[j], t[i]]);
        }
        self.convex(&faces);
    }

    /// Box with its centre line at `o`: `u` in `[u0, u1]` along `yaw`, `v` in `+-half`.
    fn slab(&mut self, o: [f64; 2], yaw: f64, u0: f64, u1: f64, half: f64, y0: f64, y1: f64) {
        let ring = |y| [(u0, -half), (u1, -half), (u1, half), (u0, half)].map(|(u, v)| Self::local(o, yaw, u, v, y));
        self.hexahedron(ring(y0), ring(y1));
    }

    fn cuboid(&mut self, o: [f64; 2], yaw: f64, hx: f64, hz: f64, y0: f64, y1: f64) {
        self.slab(o, yaw, -hx, hx, hz, y0, y1);
    }

    /// Closed wedge rising from the floor at `o` to `rise` after `len`.
    fn wedge(&mut self, o: [f64; 2], yaw: f64, len: f64, half: f64, rise: f64) {
        let p = |u, v, y| Self::local(o, yaw, u, v, y);
        let (a, b, c, d) = (p(0.0, -half, 0.0), p(0.0, half, 0.0), p(len, half, 0.0), p(len, -half, 0.0));
        let (e, f) = (p(len, half, rise), p(len, -half, rise));
        self.convex(&[vec![a, b, c, d], vec![d, c, e, f], vec![a, b, e, f], vec![a, d, f], vec![b, c, e]]);
    }

    fn stairs(&mut self, o: [f64; 2], yaw: f64, steps: usize, rise: f64, tread: f64, half: f64) -> (f64, f64) {
        for i in 0..steps {
            self.slab(o, yaw, i as f64 * tread, (i + 1) as f64 * tread, half, 0.0, (i + 1) as f64 * rise);
        }
        (steps as f64 * tread, steps as f64 * rise)
    }

    fn ramp_angle(&mut self) -> f64 {
        let degrees = if self.rng.below(4) == 0 { self.rng.range(48.0, 60.0) } else { self.rng.range(8.0, 44.0) };
        degrees.to_radians()
    }

    /// A position in the part `area = [x0, z0, x1, z1]` of the floor given as fractions.
    fn spot(&mut self, area: [f64; 4]) -> [f64; 2] {
        [self.rng.range(area[0], area[2]) * self.size[0], self.rng.range(area[1], area[3]) * self.size[1]]
    }

    /// Boxes that stay apart, so no box is a step to another one.
    fn apart_boxes(&mut self, count: usize, rotate: bool, area: [f64; 4], gap: f64) {
        let mut placed: Vec<([f64; 2], f64)> = Vec::new();
        for _ in 0..count * 8 {
            if placed.len() == count {
                break;
            }
            let o = self.spot(area);
            let (hx, hz) = (self.rng.range(0.2, 0.7), self.rng.range(0.2, 0.7));
            let reach = (hx * hx + hz * hz).sqrt();
            if placed.iter().any(|&(p, r)| (p[0] - o[0]).hypot(p[1] - o[1]) < r + reach + gap) {
                continue;
            }
            let yaw = if rotate { self.yaw() } else { 0.0 };
            let height = self.rng.pick(&[0.15, 0.3, 0.45, 0.6, 1.3, 2.5]);
            self.cuboid(o, yaw, hx, hz, 0.0, height);
            placed.push((o, reach));
        }
    }

    fn ramps(&mut self, count: usize) {
        for i in 0..count {
            let corner = [[0.1, 0.15], [0.9, 0.85]][i % 2];
            let o = [corner[0] * self.size[0], corner[1] * self.size[1]];
            let yaw = if i % 2 == 0 { 0.0 } else { PI } + if self.snap.is_some() { 0.0 } else { self.rng.range(-0.35, 0.35) };
            let angle = self.ramp_angle();
            let rise = self.rng.range(0.4, 1.4).min(3.0 * angle.tan());
            let len = rise / angle.tan();
            let half = self.rng.range(0.5, 0.9);
            self.wedge(o, yaw, len, half, rise);
            let platform = self.rng.range(0.9, 1.6);
            self.slab(o, yaw, len, len + platform, half, 0.0, rise);
        }
    }

    fn stair_flight(&mut self, o: [f64; 2], yaw: f64) {
        let steps = 4 + self.rng.below(5);
        let rise = self.rng.range(0.12, 0.33);
        let tread = self.rng.range(0.28, 0.5);
        let half = self.rng.range(0.5, 0.9);
        let (len, top) = self.stairs(o, yaw, steps, rise, tread, half);
        self.slab(o, yaw, len, len + 1.2, half, 0.0, top);
    }

    fn thin_walls(&mut self, count: usize, area: [f64; 4]) {
        for _ in 0..count {
            let o = self.spot(area);
            let yaw = self.yaw() + if self.rng.below(2) == 0 { 0.0 } else { FRAC_PI_2 };
            let gap = self.rng.range(0.5, 1.6);
            let height = self.rng.range(1.0, 2.5);
            let style = self.rng.below(3);
            let thickness = self.rng.range(0.02, 0.1);
            for (u0, u1) in [(-gap / 2.0 - self.rng.range(0.4, 1.8), -gap / 2.0), (gap / 2.0, gap / 2.0 + self.rng.range(0.4, 1.8))] {
                if style == 0 {
                    self.slab(o, yaw, u0, u1, thickness / 2.0, 0.0, height);
                } else {
                    self.quad_wall(o, yaw, u0, u1, height, style == 2);
                }
            }
        }
    }

    fn quad_wall(&mut self, o: [f64; 2], yaw: f64, u0: f64, u1: f64, height: f64, two_sided: bool) {
        let [a, b, c, d] = [(u0, 0.0), (u1, 0.0), (u1, height), (u0, height)].map(|(u, y)| self.world(Self::local(o, yaw, u, 0.0, y)));
        let start = self.mesh.tris.len();
        self.mesh.add_quad(a, b, c, d, 0);
        if two_sided {
            for t in &mut self.mesh.tris[start..] {
                t.flags = SourceFlags::TWO_SIDED;
            }
        }
    }

    fn closed_wall(&mut self) {
        let o = self.spot([0.4, 0.4, 0.6, 0.6]);
        let yaw = self.yaw() + FRAC_PI_2;
        // Long enough to pass the floor by at least 1 m on both ends.
        let half = self.size[0].hypot(self.size[1]) + 1.0;
        if self.rng.below(2) == 0 {
            let thickness = self.rng.range(0.03, 0.15);
            self.slab(o, yaw, -half, half, thickness / 2.0, 0.0, 4.0);
        } else {
            self.quad_wall(o, yaw, -half, half, 4.0, true);
        }
        let normal = sub(Self::local(o, yaw, 0.0, 1.0, 0.0), Self::local(o, yaw, 0.0, 0.0, 0.0));
        let v = self.world(Self::local(o, yaw, 0.0, 0.0, 0.0));
        self.separated.push(Wall { point: [f64::from(v.x), f64::from(v.y), f64::from(v.z)], normal });
    }

    fn ceilings(&mut self, count: usize, area: [f64; 4]) {
        for _ in 0..count {
            let o = self.spot(area);
            let yaw = self.yaw();
            let (hx, hz) = (self.rng.range(0.4, 1.2), self.rng.range(0.4, 1.2));
            let low = self.rng.range(1.0, 2.4);
            let thickness = self.rng.range(0.05, 0.25);
            let tilt = if self.rng.below(2) == 0 { 0.0 } else { self.rng.range(0.1, 0.8) };
            let slope = tilt / (2.0 * hx);
            if slope <= self.max_slope {
                self.slab_slope = self.slab_slope.max(slope);
            }
            let ring = |dy: f64| {
                [(-hx, -hz), (hx, -hz), (hx, hz), (-hx, hz)]
                    .map(|(u, v)| Self::local(o, yaw, u, v, low + dy + tilt * (u + hx) / (2.0 * hx)))
            };
            self.hexahedron(ring(0.0), ring(thickness));
        }
    }

    fn bridge(&mut self) {
        let under = self.rng.range(2.2, 3.0);
        let top = under + 0.2;
        let o = [0.05 * self.size[0], self.rng.range(0.25, 0.75) * self.size[1]];
        let yaw = if self.snap.is_some() { 0.0 } else { self.rng.range(-0.15, 0.15) };
        let half = self.rng.range(0.6, 0.9);
        let len = if self.rng.below(2) == 0 {
            let len = top / self.rng.range(35.0f64, 43.0).to_radians().tan();
            self.wedge(o, yaw, len, half, top);
            len
        } else {
            let steps = (top / 0.24).ceil() as usize;
            self.stairs(o, yaw, steps, top / steps as f64, 0.28, half).0
        };
        let end = self.rng.range(len + 1.5, len + 2.5);
        self.slab(o, yaw, len, end, half, under, top);
    }

    fn clusters(&mut self) {
        for _ in 0..3 {
            let c = self.spot([0.2, 0.2, 0.8, 0.8]);
            for _ in 0..3 {
                let o = [c[0] + self.rng.range(-0.6, 0.6), c[1] + self.rng.range(-0.6, 0.6)];
                let yaw = self.yaw();
                let (hx, hz) = (self.rng.range(0.15, 0.6), self.rng.range(0.15, 0.6));
                let sink = if self.rng.below(2) == 0 { 0.0 } else { self.rng.range(0.05, 0.25) };
                let height = self.rng.pick(&[0.15, 0.3, 0.45, 0.6, 1.3, 2.5]);
                self.cuboid(o, yaw, hx, hz, -sink, height - sink);
            }
        }
    }

    fn platforms(&mut self) {
        let c = self.spot([0.35, 0.35, 0.65, 0.65]);
        let mut o = [c[0] - 1.2, c[1] - 0.4];
        for i in 0..3 {
            let yaw = self.yaw();
            let (hx, hz) = (self.rng.range(0.5, 1.1), self.rng.range(0.5, 1.1));
            let height = self.rng.range(1.5, 2.5);
            self.cuboid(o, yaw, hx, hz, 0.0, height);
            o = [o[0] + self.rng.range(0.9, 1.6), c[1] + if i == 0 { 0.7 } else { -0.3 }];
        }
    }

    /// Heightfield of 0.5 m quads over the middle of the floor, its rim flush with the floor.
    fn bumpy(&mut self) {
        const N: usize = 8;
        let o = [(self.size[0] - 4.0) / 2.0, (self.size[1] - 4.0) / 2.0];
        let mut h = [[0.0f64; N + 1]; N + 1];
        for i in 1..N {
            for j in 1..N {
                let near = h[i - 1][j].max(h[i][j - 1]);
                h[i][j] = (near + self.rng.range(-0.4, 0.4)).clamp(0.0, 0.9);
            }
        }
        for i in 0..N {
            for j in 0..N {
                let p = |a: usize, b: usize| self.world([o[0] + a as f64 * 0.5, h[a][b], o[1] + b as f64 * 0.5]);
                let (a, b, c, d) = (p(i, j), p(i, j + 1), p(i + 1, j + 1), p(i + 1, j));
                self.mesh.add_quad(a, b, c, d, 0);
            }
        }
        self.apart_boxes(2, true, [0.2, 0.2, 0.8, 0.8], 0.5);
    }
}

fn settings(rng: &mut SplitMix) -> GroundBakeSettings {
    let radius = rng.pick(&[0.2f32, 0.35, 0.5]);
    let mut cs = rng.pick(&[0.125f32, 0.1, 0.19, 0.25]);
    if cs > radius {
        cs = 0.19;
    }
    let mut profile = AgentProfile::ground_default();
    profile.radius = radius;
    profile.height = rng.pick(&[1.2, 1.8]);
    profile.max_step = rng.pick(&[0.35, 0.35, 0.35, 0.25, 0.25, 0.25, 0.25, 0.0]);
    profile.skin = 0.01;
    profile.min_step_width = 0.15;
    profile.max_slope_radians = rng.pick(&[45.0f32, 45.0, 45.0, 35.0]).to_radians();
    profile.max_drop = 1.0;
    let ch = rng.pick(&[0.03125f32, 0.05]);
    let tiles = rng.pick(&[0u16, 5, 8, 16, 33, 64]);
    GroundBakeSettings::new(profile).with_cell_sizes(cs, ch).with_tile_cells(tiles)
}

pub fn scene(kind: u32, seed: u64) -> Scene {
    let mut rng = SplitMix((u64::from(kind) << 32) ^ seed.wrapping_mul(0x1000_0001) ^ 0x00EF_EA57);
    let settings = settings(&mut rng);
    let aligned = seed == 0;
    let base = match seed {
        1 | 2 => -40.0,
        3 | 4 => 25.0,
        _ => 0.0,
    };
    let offset = if aligned { [0.0; 3] } else { [base + rng.range(-1.0, 1.0), rng.range(-1.0, 1.0), base + rng.range(-1.0, 1.0)] };
    let mut size = [rng.range(5.0, 7.0), rng.range(5.0, 7.0)];
    let snap = aligned.then(|| f64::from(settings.cell_size));
    if let Some(s) = snap {
        size = size.map(|v| (v / s).round() * s);
    }
    let max_slope = f64::from(settings.profile.max_slope_radians).tan();
    let mut g =
        Gen { rng, mesh: MeshBuilder::new(), solids: Vec::new(), separated: Vec::new(), slab_slope: 0.0, max_slope, offset, size, snap };
    // The slab's first face is its top: source ids 1 and 2.
    let ring = |y| [[0.0, y, 0.0], [size[0], y, 0.0], [size[0], y, size[1]], [0.0, y, size[1]]];
    let (top, bottom) = (ring(0.0), ring(-0.3));
    g.hexahedron(top, bottom);
    let full = [0.15, 0.15, 0.85, 0.85];
    let gap = f64::from(settings.profile.radius) + 2.0 * f64::from(settings.cell_size) + 0.1;
    match kind {
        0 => g.apart_boxes(6, false, full, gap),
        1 => g.apart_boxes(6, true, full, gap),
        2 => g.ramps(2),
        3 => {
            let o = [0.08 * size[0], 0.25 * size[1]];
            let yaw = if g.snap.is_some() { 0.0 } else { g.rng.range(-0.2, 0.5) };
            g.stair_flight(o, yaw);
        }
        4 => g.thin_walls(3, [0.25, 0.25, 0.75, 0.75]),
        5 => {
            g.closed_wall();
            g.apart_boxes(3, true, full, gap);
        }
        6 => g.ceilings(5, full),
        7 => g.bridge(),
        8 => g.clusters(),
        9 => {
            g.apart_boxes(2, true, [0.1, 0.1, 0.45, 0.45], gap);
            g.ramps(1);
            let o = [0.9 * size[0], 0.15 * size[1]];
            let yaw = FRAC_PI_2 + if g.snap.is_some() { 0.0 } else { g.rng.range(-0.1, 0.3) };
            g.stair_flight(o, yaw);
            g.thin_walls(1, [0.25, 0.55, 0.6, 0.75]);
            g.ceilings(2, full);
        }
        10 => g.platforms(),
        _ => g.bumpy(),
    }
    let p = settings.profile;
    let (cs, ch) = (f64::from(settings.cell_size), f64::from(settings.cell_height));
    let tol_v = f64::from(settings.detail_max_error) + ch + 4.0 / 1024.0;
    let chained = matches!(kind, 2 | 3 | 7 | 8 | 9 | 11);
    let radius = f64::from(p.radius) + f64::from(p.skin);
    // Walkable ground falls by its slope over the radius without any ledge. `1.2` is above the
    // tangent of every ramp; a scene with only tilted slabs uses the slope it really has.
    let slack = if chained { 1.2 } else { g.slab_slope } * (radius + 2.0 * cs);
    let floor = Floor {
        x0: offset[0],
        z0: offset[2],
        x1: offset[0] + size[0],
        z1: offset[2] + size[1],
        y: f64::from(offset[1] as f32),
        top_ids: [1, 2],
    };
    Scene {
        name: NAMES[kind as usize],
        kind,
        seed,
        tris: g.mesh.tris,
        settings,
        solids: g.solids,
        separated: g.separated,
        ledge_window: f64::from(p.max_step) + slack + tol_v,
        floor,
    }
}
