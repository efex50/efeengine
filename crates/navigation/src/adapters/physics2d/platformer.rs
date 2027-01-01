//! Exact platformer 2D collider capture preserving thin segments, rotated `one_way` normals
//! and un-inflated solid polygons so candidate surfaces are never buried by grid-rounding.

use std::collections::{BTreeMap, VecDeque};
use std::f64::consts::PI;

use efeengine_core::math::{DVec2, Vec2};
use efeengine_physics2d::rapier2d::{
    math::{Pose, Vector},
    parry::shape::TypedShape,
    prelude::SharedShape,
};

use super::super::curves::segments;
use super::super::error::{AdapterError, SkipReason};
use super::super::gather::{AdapterLimits, Gathered, Next, Origin, Record, Source, canonical_zero, hash_point};
use super::{Capture2D, outline, world};
use crate::bake::{PlatformBounds, PlatformInput, PlatformSolid, PlatformSurfaceInput};

/// One exact record captured for 2D platformer baking (no grid-enclosing inflation).
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformGeometry {
    /// Exact solid polygon or thin segment (omitted for `one_way` colliders).
    Solid(PlatformSolid),
    /// Candidate walkable surface edge with exact rotated `local_up` and `one_way` flag.
    Surface(PlatformSurfaceInput),
}

impl Record for PlatformGeometry {
    fn set_source_id(&mut self, id: u64) {
        match self {
            Self::Solid(PlatformSolid::Polygon { source_id, .. } | PlatformSolid::Segment { source_id, .. }) => *source_id = id,
            Self::Surface(surface) => surface.source_id = id,
        }
    }
}

impl Gathered<PlatformGeometry> {
    /// Convert captured exact platformer records into a [`PlatformInput`] in one call.
    pub fn into_platformer(self, bounds: Option<PlatformBounds>) -> PlatformInput {
        let mut input = PlatformInput { bounds, ..PlatformInput::default() };
        for record in self.geometry {
            match record {
                PlatformGeometry::Solid(solid) => input.solids.push(solid),
                PlatformGeometry::Surface(surface) => input.surfaces.push(surface),
            }
        }
        input
    }
}

struct Part {
    shape: SharedShape,
    pose: Pose,
    cursor: usize,
    edges: BTreeMap<[u32; 2], i64>,
}

impl Part {
    fn new(shape: SharedShape, pose: Pose) -> Self {
        Self { shape, pose, cursor: 0, edges: BTreeMap::new() }
    }
}

pub(super) struct PlatformColliderSource {
    config: Capture2D,
    origin: Origin,
    limits: AdapterLimits,
    local_up: DVec2,
    one_way: bool,
    stack: Vec<Part>,
    ready: VecDeque<PlatformGeometry>,
}

impl PlatformColliderSource {
    pub(super) fn new(config: Capture2D, origin: Origin, limits: AdapterLimits, one_way: bool, shape: SharedShape, pose: Pose) -> Self {
        Self {
            config,
            origin,
            one_way,
            limits,
            local_up: DVec2::new(-f64::from(pose.rotation.im), f64::from(pose.rotation.re)),
            stack: vec![Part::new(shape, pose)],
            ready: VecDeque::new(),
        }
    }
}

fn clean_vec(v: DVec2) -> Vec2 {
    Vec2::from_array(canonical_zero(v.as_vec2().to_array()))
}

impl PlatformColliderSource {
    fn push_surface(&mut self, a: DVec2, b: DVec2, two_sided: bool) {
        let (a, b) = if a.x > b.x {
            (b, a)
        } else if two_sided && a.x < b.x {
            (a, b)
        } else {
            return;
        };
        let d = b - a;
        let normal = DVec2::new(-d.y, d.x).normalize_or_zero();
        if normal.y < libm::cos(f64::from(self.config.max_slope)) || (self.one_way && normal.dot(self.local_up) <= 0.0) {
            return;
        }
        self.ready.push_back(PlatformGeometry::Surface(PlatformSurfaceInput {
            a: clean_vec(a),
            b: clean_vec(b),
            normal: clean_vec(normal),
            one_way: self.one_way,
            local_up: clean_vec(self.local_up),
            area: self.origin.selection.area,
            source_id: 0,
        }));
    }

    fn push_solid_poly(&mut self, points: &[DVec2]) -> Result<(), AdapterError> {
        if self.one_way {
            return Ok(());
        }
        if points.len() < 3 || points.iter().any(|p| !p.as_vec2().is_finite()) {
            return Err(self.origin.error(SkipReason::Invalid("invalid solid polygon")));
        }
        let vertices = points.iter().copied().map(clean_vec).collect();
        self.ready.push_back(PlatformGeometry::Solid(PlatformSolid::Polygon { vertices, area: self.origin.selection.area, source_id: 0 }));
        Ok(())
    }

    fn push_ring(&mut self, mut points: Vec<DVec2>) -> Result<(), AdapterError> {
        if points.len() == 3 && (points[1] - points[0]).perp_dot(points[2] - points[0]) < 0.0 {
            points.swap(1, 2);
        }
        self.push_solid_poly(&points)?;
        for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)) {
            self.push_surface(a, b, false);
        }
        Ok(())
    }

    fn push_segment(&mut self, [a, b]: [DVec2; 2]) -> Result<(), AdapterError> {
        let va = clean_vec(a);
        let vb = clean_vec(b);
        if !va.is_finite() || !vb.is_finite() {
            return Err(self.origin.error(SkipReason::Invalid("non-finite segment endpoint")));
        }
        if !self.one_way && a != b {
            self.ready.push_back(PlatformGeometry::Solid(PlatformSolid::Segment {
                a: va,
                b: vb,
                area: self.origin.selection.area,
                source_id: 0,
            }));
        }
        if a != b {
            self.push_surface(a, b, true);
        }
        Ok(())
    }

    fn push_capsule(&mut self, pose: Pose, a: DVec2, b: DVec2, radius: f32) -> Result<(), AdapterError> {
        let radius = f64::from(radius);
        if !radius.is_finite() || radius <= 0.0 {
            return Err(self.origin.error(SkipReason::Invalid("invalid curve radius")));
        }
        let count = segments(PI, radius, f64::from(self.config.curve_tolerance), 4, self.limits.max_curve_segments, self.origin)?;
        let r = radius / libm::cos(PI / count as f64);
        let mut points = Vec::new();
        for i in 0..count {
            let angle = 2.0 * PI * i as f64 / count as f64;
            let vertex = DVec2::new(libm::cos(angle), libm::sin(angle)) * r;
            points.push(world(pose, a + vertex));
            points.push(world(pose, b + vertex));
        }
        self.push_ring(outline::convex(points))
    }

    fn convert(&mut self, part: &mut Part) -> Result<bool, AdapterError> {
        let i = part.cursor;
        part.cursor += 1;
        let p = |v: Vector| world(part.pose, DVec2::new(v.x.into(), v.y.into()));
        match part.shape.as_typed_shape() {
            TypedShape::Compound(compound) => {
                let Some((local, shape)) = compound.shapes().get(i) else { return Ok(false) };
                self.stack.push(Part::new(shape.clone(), part.pose * *local));
                Ok(true)
            }
            TypedShape::Cuboid(b) => {
                let h = b.half_extents;
                if !h.is_finite() || h.min_element() <= 0.0 {
                    return Err(self.origin.error(SkipReason::Invalid("invalid box extents")));
                }
                self.push_ring(vec![p(-h), p(Vector::new(h.x, -h.y)), p(h), p(Vector::new(-h.x, h.y))])?;
                Ok(false)
            }
            TypedShape::Ball(b) => {
                self.push_capsule(part.pose, DVec2::ZERO, DVec2::ZERO, b.radius)?;
                Ok(false)
            }
            TypedShape::Capsule(c) => {
                let a = DVec2::new(c.segment.a.x.into(), c.segment.a.y.into());
                let b = DVec2::new(c.segment.b.x.into(), c.segment.b.y.into());
                self.push_capsule(part.pose, a, b, c.radius)?;
                Ok(false)
            }
            TypedShape::Segment(s) => {
                self.push_segment([p(s.a), p(s.b)])?;
                Ok(false)
            }
            TypedShape::Polyline(line) => {
                let Some([a, b]) = line.indices().get(i).copied() else { return Ok(false) };
                let vertex = |idx| {
                    line.vertices()
                        .get(idx as usize)
                        .copied()
                        .map(p)
                        .ok_or(self.origin.error(SkipReason::Invalid("polyline index out of range")))
                };
                self.push_segment([vertex(a)?, vertex(b)?])?;
                Ok(true)
            }
            TypedShape::HeightField(h) => {
                if i >= h.num_cells() {
                    return Ok(false);
                }
                if let Some(s) = h.segment_at(i) {
                    self.push_segment([p(s.a), p(s.b)])?;
                }
                Ok(true)
            }
            TypedShape::Triangle(t) => {
                self.push_ring(vec![p(t.a), p(t.b), p(t.c)])?;
                Ok(false)
            }
            TypedShape::ConvexPolygon(poly) => {
                let pts = poly.points();
                let Some(&a) = pts.get(i) else { return Ok(false) };
                let b = pts[(i + 1) % pts.len()];
                if i > 0 && i + 1 < pts.len() {
                    self.push_solid_poly(&[p(pts[0]), p(a), p(b)])?;
                } else if !p(a).as_vec2().is_finite() || !p(b).as_vec2().is_finite() {
                    return Err(self.origin.error(SkipReason::Invalid("non-finite convex polygon edge")));
                }
                self.push_surface(p(a), p(b), false);
                Ok(true)
            }
            TypedShape::TriMesh(mesh) => {
                let v = |idx: u32| {
                    mesh.vertices()
                        .get(idx as usize)
                        .copied()
                        .map(p)
                        .ok_or(self.origin.error(SkipReason::Invalid("mesh index out of range")))
                };
                if let Some(&indices) = mesh.indices().get(i) {
                    let mut ids = indices;
                    let [a, b, c] = [v(ids[0])?, v(ids[1])?, v(ids[2])?];
                    let sign = (b - a).perp_dot(c - a);
                    self.push_solid_poly(&[a, b, c])?;
                    if sign == 0.0 {
                        return Ok(true);
                    }
                    if sign < 0.0 {
                        ids.swap(1, 2);
                    }
                    for (a, b) in [(ids[0], ids[1]), (ids[1], ids[2]), (ids[2], ids[0])] {
                        let (key, add) = if a < b { ([a, b], 1) } else { ([b, a], -1) };
                        *part.edges.entry(key).or_default() += add;
                    }
                } else if let Some(([a, b], sense)) = part.edges.pop_first() {
                    if sense > 0 {
                        self.push_surface(v(a)?, v(b)?, false);
                    } else if sense < 0 {
                        self.push_surface(v(b)?, v(a)?, false);
                    }
                } else {
                    return Ok(false);
                }
                Ok(true)
            }
            _ => Err(self.origin.error(SkipReason::Unsupported)),
        }
    }
}

impl Source<PlatformGeometry> for PlatformColliderSource {
    fn next(&mut self) -> Result<Next<PlatformGeometry>, AdapterError> {
        if let Some(geometry) = self.ready.pop_front() {
            let mut hash = blake3::Hasher::new();
            let vertices = match &geometry {
                PlatformGeometry::Solid(PlatformSolid::Polygon { vertices, area, .. }) => {
                    hash.update(&[0, *area]);
                    for p in vertices {
                        hash_point(&mut hash, p.to_array());
                    }
                    vertices.len()
                }
                PlatformGeometry::Solid(PlatformSolid::Segment { a, b, area, .. }) => {
                    hash.update(&[2, *area]);
                    hash_point(&mut hash, a.to_array());
                    hash_point(&mut hash, b.to_array());
                    2
                }
                PlatformGeometry::Surface(s) => {
                    hash.update(&[1, s.area, u8::from(s.one_way)]);
                    hash_point(&mut hash, s.a.to_array());
                    hash_point(&mut hash, s.b.to_array());
                    hash_point(&mut hash, s.normal.to_array());
                    hash_point(&mut hash, s.local_up.to_array());
                    2
                }
            };
            return Ok(Next::Record(geometry, *hash.finalize().as_bytes(), vertices, false));
        }
        let Some(mut part) = self.stack.pop() else { return Ok(Next::Done) };
        let depth = self.stack.len();
        if self.convert(&mut part)? {
            self.stack.insert(depth, part);
        }
        Ok(Next::Pending)
    }
}
