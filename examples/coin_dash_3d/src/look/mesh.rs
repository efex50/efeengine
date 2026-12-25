//! Triangles built from simple solids, painted from the palette and optionally bound to joints.

use std::f32::consts::{FRAC_PI_2, TAU};

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_render3d::contract::{Geometry, SkinVertex, Sphere, Vertex};

use super::palette::{self, Col};

#[derive(Default)]
pub struct Mesh {
    vertices: Vec<Vertex>,
    skin: Vec<SkinVertex>,
    indices: Vec<u32>,
}

/// Two joints and the share of the second.
pub type Weights = (u16, u16, f32);

/// A repeatable random number in 0..1.
pub fn hash(a: i32, b: i32, c: i32) -> f32 {
    let mut h = (a as u32).wrapping_mul(0x8da6_b343) ^ (b as u32).wrapping_mul(0xd816_3841) ^ (c as u32).wrapping_mul(0xcb1a_b31f);
    h = (h ^ (h >> 13)).wrapping_mul(0x5bd1_e995);
    ((h ^ (h >> 15)) >> 8) as f32 / 0x00ff_ffff as f32
}

impl Mesh {
    pub fn len(&self) -> usize {
        self.vertices.len()
    }

    fn vertex(&mut self, position: Vec3, normal: Vec3, uv: [f32; 2]) -> u32 {
        self.vertices.push(Vertex { position: position.to_array(), normal: normal.to_array(), uv, tangent: [0.0; 4] });
        self.vertices.len() as u32 - 1
    }

    /// A vertex with a uv of its own, for meshes that are not painted from the palette.
    pub fn raw_vertex(&mut self, position: Vec3, normal: Vec3, uv: [f32; 2]) -> u32 {
        self.vertex(position, normal, uv)
    }

    pub fn raw_triangle(&mut self, a: u32, b: u32, c: u32) {
        self.indices.extend([a, b, c]);
    }

    /// A flat triangle whose front is the side away from `inside`.
    pub fn triangle(&mut self, mut p: [Vec3; 3], inside: Vec3, colour: Col, shade: f32) {
        let mut normal = (p[1] - p[0]).cross(p[2] - p[0]);
        if normal.length_squared() < 1e-12 {
            return;
        }
        if normal.dot((p[0] + p[1] + p[2]) / 3.0 - inside) < 0.0 {
            p.swap(1, 2);
            normal = -normal;
        }
        let normal = normal.normalize();
        for position in p {
            let i = self.vertex(position, normal, palette::uv(colour, shade));
            self.indices.push(i);
        }
    }

    /// A flat convex quad, corners in order around it.
    pub fn quad(&mut self, p: [Vec3; 4], inside: Vec3, colour: Col, shade: f32) {
        self.triangle([p[0], p[1], p[2]], inside, colour, shade);
        self.triangle([p[0], p[2], p[3]], inside, colour, shade);
    }

    /// A smooth grid of `rows` by `cols` cells; `at(row, col)` gives position and normal, both in 0..=1.
    pub fn surface(&mut self, rows: u32, cols: u32, colour: Col, shade: f32, at: impl Fn(f32, f32) -> (Vec3, Vec3)) {
        let first = self.vertices.len() as u32;
        for row in 0..=rows {
            for col in 0..=cols {
                let (position, normal) = at(row as f32 / rows as f32, col as f32 / cols as f32);
                self.vertex(position, normal.normalize_or_zero(), palette::uv(colour, shade));
            }
        }
        for row in 0..rows {
            for col in 0..cols {
                let i = first + row * (cols + 1) + col;
                let above = i + cols + 1;
                self.facing([i, i + 1, above + 1]);
                self.facing([i, above + 1, above]);
            }
        }
    }

    /// Add a triangle turned to the side its normals point to; slivers (at poles) are left out.
    fn facing(&mut self, mut t: [u32; 3]) {
        let v = t.map(|i| self.vertices[i as usize]);
        let p = v.map(|v| Vec3::from(v.position));
        let face = (p[1] - p[0]).cross(p[2] - p[0]);
        if face.length_squared() < 1e-12 {
            return;
        }
        if face.dot(v.iter().map(|v| Vec3::from(v.normal)).sum()) < 0.0 {
            t.swap(1, 2);
        }
        self.indices.extend(t);
    }

    pub fn ellipsoid(&mut self, centre: Vec3, radii: Vec3, colour: Col, sides: u32, rings: u32) {
        self.surface(rings, sides, colour, 1.0, |row, col| {
            let (sin_lat, cos_lat) = ((row - 0.5) * std::f32::consts::PI).sin_cos();
            let (sin, cos) = (col * TAU).sin_cos();
            let unit = Vec3::new(sin * cos_lat, sin_lat, cos * cos_lat);
            (centre + unit * radii, unit / radii)
        });
    }

    /// The part of an ellipsoid above the latitude `from` (radians): caps and helmets.
    pub fn dome(&mut self, centre: Vec3, radii: Vec3, from: f32, colour: Col, sides: u32, rings: u32) {
        self.surface(rings, sides, colour, 1.0, |row, col| {
            let (sin_lat, cos_lat) = (from + (FRAC_PI_2 - from) * row).sin_cos();
            let (sin, cos) = (col * TAU).sin_cos();
            let unit = Vec3::new(sin * cos_lat, sin_lat, cos * cos_lat);
            (centre + unit * radii, unit / radii)
        });
    }

    /// A tube from `a` to `b` with round ends of radius `ra` and `rb`.
    pub fn capsule(&mut self, a: Vec3, b: Vec3, ra: f32, rb: f32, colour: Col, sides: u32) {
        const CAP: u32 = 2;
        const BODY: u32 = 3;
        let along = (b - a).try_normalize().unwrap_or(Vec3::Y);
        let u = along.any_orthonormal_vector();
        let w = u.cross(along);
        let rows = 2 * CAP + BODY;
        self.surface(rows, sides, colour, 1.0, |row, col| {
            let i = (row * rows as f32).round() as u32;
            let (centre, radius, latitude) = if i <= CAP {
                (a, ra, FRAC_PI_2 * (i as f32 / CAP as f32 - 1.0))
            } else if i < CAP + BODY {
                let t = (i - CAP) as f32 / BODY as f32;
                (a.lerp(b, t), ra + (rb - ra) * t, 0.0)
            } else {
                (b, rb, FRAC_PI_2 * (i - CAP - BODY) as f32 / CAP as f32)
            };
            let (sin, cos) = (col * TAU).sin_cos();
            let normal = (u * sin + w * cos) * latitude.cos() + along * latitude.sin();
            (centre + normal * radius, normal)
        });
    }

    /// A flat-shaded frustum from `a` to `b`, closed at `b` and open at `a` (which stands in something);
    /// a cone if `rb` is 0.
    pub fn frustum(&mut self, a: Vec3, b: Vec3, ra: f32, rb: f32, colour: Col, sides: u32) {
        let along = (b - a).try_normalize().unwrap_or(Vec3::Y);
        let u = along.any_orthonormal_vector();
        let w = u.cross(along);
        let inside = (a + b) * 0.5;
        for side in 0..sides {
            let ring = |i: u32| {
                let (sin, cos) = (i as f32 / sides as f32 * TAU).sin_cos();
                u * sin + w * cos
            };
            let (d0, d1) = (ring(side), ring(side + 1));
            self.triangle([a + d0 * ra, a + d1 * ra, b + d0 * rb], inside, colour, 1.0);
            self.triangle([a + d1 * ra, b + d1 * rb, b + d0 * rb], inside, colour, 1.0);
            self.triangle([b, b + d0 * rb, b + d1 * rb], inside, colour, 1.05);
        }
    }

    /// A box with cut edges and corners, placed by `place` (no scaling).
    pub fn block(&mut self, place: Mat4, half: Vec3, cut: f32, colour: Col, shade: f32) {
        let inside = place.transform_point3(Vec3::ZERO);
        // the corner (signs `s`) on the face across axis `axis`
        let corner = |s: [f32; 3], axis: usize| {
            let s = Vec3::from(s);
            let mut p = s * (half - Vec3::splat(cut));
            p[axis] = s[axis] * half[axis];
            place.transform_point3(p)
        };
        for axis in 0..3 {
            let (j, k) = ((axis + 1) % 3, (axis + 2) % 3);
            for sign in [-1.0, 1.0] {
                let at = |a: f32, b: f32| {
                    let mut s = [0.0; 3];
                    (s[axis], s[j], s[k]) = (sign, a, b);
                    corner(s, axis)
                };
                self.quad([at(-1.0, -1.0), at(1.0, -1.0), at(1.0, 1.0), at(-1.0, 1.0)], inside, colour, shade);
            }
            // the four edges along `axis`
            for (sj, sk) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let at = |a: f32, face: usize| {
                    let mut s = [0.0; 3];
                    (s[axis], s[j], s[k]) = (a, sj, sk);
                    corner(s, face)
                };
                self.quad([at(-1.0, j), at(1.0, j), at(1.0, k), at(-1.0, k)], inside, colour, shade * 1.08);
            }
        }
        for i in 0..8 {
            let s = [0, 1, 2].map(|bit| if i & (1 << bit) == 0 { -1.0 } else { 1.0 });
            self.triangle([corner(s, 0), corner(s, 1), corner(s, 2)], inside, colour, shade * 1.08);
        }
    }

    /// A faceted lump: an icosahedron, split `splits` times, its corners pushed in and out by up to
    /// `jitter` (never beyond `radii`).
    pub fn lump(&mut self, centre: Vec3, radii: Vec3, splits: u32, jitter: f32, seed: i32, colour: Col) {
        let t = (1.0 + 5.0_f32.sqrt()) * 0.5;
        let corners = [
            (-1.0, t, 0.0),
            (1.0, t, 0.0),
            (-1.0, -t, 0.0),
            (1.0, -t, 0.0),
            (0.0, -1.0, t),
            (0.0, 1.0, t),
            (0.0, -1.0, -t),
            (0.0, 1.0, -t),
            (t, 0.0, -1.0),
            (t, 0.0, 1.0),
            (-t, 0.0, -1.0),
            (-t, 0.0, 1.0),
        ]
        .map(|(x, y, z)| Vec3::new(x, y, z).normalize());
        const FACES: [[usize; 3]; 20] = [
            [0, 11, 5],
            [0, 5, 1],
            [0, 1, 7],
            [0, 7, 10],
            [0, 10, 11],
            [1, 5, 9],
            [5, 11, 4],
            [11, 10, 2],
            [10, 7, 6],
            [7, 1, 8],
            [3, 9, 4],
            [3, 4, 2],
            [3, 2, 6],
            [3, 6, 8],
            [3, 8, 9],
            [4, 9, 5],
            [2, 4, 11],
            [6, 2, 10],
            [8, 6, 7],
            [9, 8, 1],
        ];
        let mut faces: Vec<[Vec3; 3]> = FACES.iter().map(|f| f.map(|i| corners[i])).collect();
        for _ in 0..splits {
            faces = faces
                .iter()
                .flat_map(|&[a, b, c]| {
                    let (ab, bc, ca) = ((a + b).normalize(), (b + c).normalize(), (c + a).normalize());
                    [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]
                })
                .collect();
        }
        // by direction, so that neighbouring faces move a shared corner alike
        let push = |d: Vec3| {
            let key = |v: f32| (v * 500.0).round() as i32;
            let r = 1.0 - jitter * hash(key(d.x) ^ seed, key(d.y), key(d.z));
            centre + d * radii * r
        };
        for (i, face) in faces.iter().enumerate() {
            let shade = 0.95 + 0.1 * hash(i as i32, seed, 7);
            self.triangle(face.map(push), centre, colour, shade);
        }
    }

    /// Multiply the brightness of the vertices added since `from` by a function of where they are.
    pub fn shade(&mut self, from: usize, colour: Col, f: impl Fn(Vec3, Vec3) -> f32) {
        for v in &mut self.vertices[from..] {
            v.uv = palette::uv(colour, f(Vec3::from(v.position), Vec3::from(v.normal)));
        }
    }

    /// Bind the vertices added since `from` to joints by where they are.
    pub fn bind(&mut self, from: usize, weights: impl Fn(Vec3) -> Weights) {
        self.skin.resize(from, SkinVertex::default());
        for v in &self.vertices[from..] {
            let (j0, j1, share) = weights(Vec3::from(v.position));
            // the importer's form: an unweighted slot names joint 0
            let joints = [if share < 1.0 { j0 } else { 0 }, if share > 0.0 { j1 } else { 0 }, 0, 0];
            self.skin.push(SkinVertex { joints, weights: [1.0 - share, share, 0.0, 0.0] });
        }
    }

    pub fn geometry(self) -> Geometry {
        let bounds = Sphere::of(&self.vertices);
        Geometry { vertices: self.vertices, indices: self.indices, bounds, skin: self.skin }
    }
}
