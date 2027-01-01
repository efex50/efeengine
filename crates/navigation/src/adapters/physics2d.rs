//! Capture 2D physics obstacles and candidate platform support edges.

mod outline;
mod platformer;

pub use platformer::PlatformGeometry;

use std::collections::{BTreeMap, VecDeque};
use std::f64::consts::PI;

use efeengine_core::hecs::World;
use efeengine_core::math::{DVec2, Vec2};
use efeengine_physics2d::rapier2d::{
    math::{Pose, Vector},
    parry::shape::TypedShape,
    prelude::{ActiveHooks, Collider, SharedShape},
};
use efeengine_physics2d::{Collider2D, Physics2D};

use super::curves::segments;
use super::error::{AdapterError, SkipReason};
use super::filter::SourceFilter;
use super::gather::{AdapterLimits, GatherJob, Gathered, Next, Origin, Record, Source, canonical_zero, hash_point};
use super::physics::capture_colliders;
use crate::bake::{PlatformBounds, PlatformInput, PlatformSolid, PlatformSurfaceInput, Polygon2, TopDownInput};
use crate::units::Quantizer;

/// Controls curve accuracy, thin obstacles and platform support selection.
#[derive(Clone, Copy, Debug)]
pub struct Capture2D {
    /// Bake grid used to enclose each obstacle. Use the same quantizer in the baker.
    pub quantizer: Quantizer,
    /// Maximum outward deviation of a curve before enclosing it on the grid.
    pub curve_tolerance: f32,
    /// Half thickness of line obstacles, at least one quantum.
    pub line_half_thickness: f32,
    /// Upward-facing support edge slope in radians, between zero and π/2.
    pub max_slope: f32,
}

impl Capture2D {
    /// Select one-quantum lines and support slopes up to 45 degrees.
    pub fn new(quantizer: Quantizer, curve_tolerance: f32) -> Self {
        Self { quantizer, curve_tolerance, line_half_thickness: quantizer.quantum(), max_slope: std::f32::consts::FRAC_PI_4 }
    }
}

/// One record from a 2D collider capture.
#[derive(Clone, Debug, PartialEq)]
pub enum Geometry2D {
    /// A conservative solid outline to append to the top-down bake input.
    Obstacle(Polygon2),
    /// An upward-facing candidate edge for the platformer builder.
    Surface(PlatformSurface),
}

/// A candidate supporting edge, before exposure and character clearance checks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformSurface {
    /// Left endpoint in synchronized world coordinates.
    pub a: Vec2,
    /// Right endpoint in synchronized world coordinates.
    pub b: Vec2,
    /// Upward unit normal.
    pub normal: Vec2,
    /// Rotated local `+Y` axis of the source collider (for one-way platform checks).
    pub local_up: Vec2,
    /// Area selected by the game.
    pub area: u8,
    /// Stable ID of the source collider.
    pub source_id: u64,
    /// The source uses one-way contacts.
    pub one_way: bool,
}

impl Record for Geometry2D {
    fn set_source_id(&mut self, id: u64) {
        match self {
            Self::Obstacle(poly) => poly.source_id = id,
            Self::Surface(surface) => surface.source_id = id,
        }
    }
}

impl Gathered<Geometry2D> {
    /// Move solid outlines into a complete top-down input with the game's walkable bounds.
    pub fn into_top_down(self, walkable: Vec<Polygon2>) -> TopDownInput {
        let obstacles = self
            .geometry
            .into_iter()
            .filter_map(|record| match record {
                Geometry2D::Obstacle(poly) => Some(poly),
                Geometry2D::Surface(_) => None,
            })
            .collect();
        TopDownInput { walkable, obstacles, ..TopDownInput::default() }
    }

    /// Convert captured 2D outlines and surfaces into a [`PlatformInput`] in one call.
    ///
    /// Obstacles sharing a `source_id` with a `one_way` surface are omitted so upward jumps and
    /// drop-throughs are not blocked. For thin segments or unaligned colliders whose inflated
    /// top-down outline could bury their own surface, prefer [`capture_platformer`].
    pub fn into_platformer(self, bounds: Option<PlatformBounds>) -> PlatformInput {
        let mut one_way_ids = std::collections::BTreeSet::new();
        let mut surfaces = Vec::new();
        let mut obstacles = Vec::new();
        for record in self.geometry {
            match record {
                Geometry2D::Surface(s) => {
                    if s.one_way && s.source_id != 0 {
                        one_way_ids.insert(s.source_id);
                    }
                    surfaces.push(PlatformSurfaceInput {
                        a: s.a,
                        b: s.b,
                        normal: s.normal,
                        one_way: s.one_way,
                        local_up: s.local_up,
                        area: s.area,
                        source_id: s.source_id,
                    });
                }
                Geometry2D::Obstacle(poly) => obstacles.push(poly),
            }
        }
        let solids = obstacles
            .into_iter()
            .filter(|poly| !one_way_ids.contains(&poly.source_id))
            .map(|poly| PlatformSolid::Polygon { vertices: poly.outer, area: poly.area, source_id: poly.source_id })
            .collect();
        PlatformInput { surfaces, solids, bounds, ..PlatformInput::default() }
    }
}

/// Capture already-scaled shapes and effective world poses from synchronized physics.
///
/// Call after `physics2d_sync` in `PreUpdate` or `physics2d_step` in `FixedUpdate`
/// (both at `order::PHYSICS`), or directly after [`Physics2D::sync`]. An earlier call
/// sees the last published physics state. Segment, polyline and heightfield outlines
/// are thickened edge by edge, so even a closed polyline has an open interior.
pub fn capture(
    world: &World,
    physics: &Physics2D,
    config: Capture2D,
    limits: AdapterLimits,
    filter: SourceFilter<'_>,
) -> Result<GatherJob<Geometry2D>, AdapterError> {
    if !config.curve_tolerance.is_finite() || config.curve_tolerance <= 0.0 {
        return Err(AdapterError::Config("curve tolerance must be positive and finite"));
    }
    if !config.line_half_thickness.is_finite() || config.line_half_thickness < config.quantizer.quantum() {
        return Err(AdapterError::Config("line half thickness must be at least one quantum"));
    }
    if !(0.0..=std::f32::consts::FRAC_PI_2).contains(&config.max_slope) {
        return Err(AdapterError::Config("maximum slope must be in 0..=π/2"));
    }
    let mut domain = blake3::Hasher::new();
    domain.update(b"efe-nav/physics2d/1");
    hash_point(&mut domain, config.quantizer.origin().to_array());
    hash_point(&mut domain, [config.curve_tolerance, config.line_half_thickness, config.max_slope]);
    domain.update(&config.quantizer.quanta_per_unit().to_le_bytes());
    let mut job = GatherJob::new(limits, domain.finalize().as_bytes());
    capture_colliders!(
        job,
        world,
        physics,
        filter,
        Collider2D,
        shape_name,
        |pose: Pose| [pose.rotation.re, pose.rotation.im],
        |c: &Collider| c.active_hooks().contains(ActiveHooks::MODIFY_SOLVER_CONTACTS),
        |shape, pose: Pose, origin, one_way| ColliderSource {
            config,
            origin,
            one_way,
            limits,
            local_up: DVec2::new(-f64::from(pose.rotation.im), f64::from(pose.rotation.re)),
            stack: vec![Part::new(shape, pose)],
            ready: VecDeque::new(),
        }
    );
    Ok(job)
}

/// Capture exact synchronized 2D colliders for [`BakeInput::Platform2D`](crate::BakeInput::Platform2D).
///
/// Preserves exact solid faces, zero-thickness `Segment`/`Polyline`/`HeightField` solids,
/// rotated `one_way` `local_up` vectors, and omits solid blocking geometry for `one_way`
/// colliders so upward jump-through and drop-through match `physics2d`.
pub fn capture_platformer(
    world: &World,
    physics: &Physics2D,
    config: Capture2D,
    limits: AdapterLimits,
    filter: SourceFilter<'_>,
) -> Result<GatherJob<PlatformGeometry>, AdapterError> {
    if !config.curve_tolerance.is_finite() || config.curve_tolerance <= 0.0 {
        return Err(AdapterError::Config("curve tolerance must be positive and finite"));
    }
    if !config.line_half_thickness.is_finite() || config.line_half_thickness < config.quantizer.quantum() {
        return Err(AdapterError::Config("line half thickness must be at least one quantum"));
    }
    if !(0.0..=std::f32::consts::FRAC_PI_2).contains(&config.max_slope) {
        return Err(AdapterError::Config("maximum slope must be in 0..=π/2"));
    }
    let mut domain = blake3::Hasher::new();
    domain.update(b"efe-nav/physics2d-platformer/1");
    hash_point(&mut domain, config.quantizer.origin().to_array());
    hash_point(&mut domain, [config.curve_tolerance, config.line_half_thickness, config.max_slope]);
    domain.update(&config.quantizer.quanta_per_unit().to_le_bytes());
    let mut job = GatherJob::new(limits, domain.finalize().as_bytes());
    capture_colliders!(
        job,
        world,
        physics,
        filter,
        Collider2D,
        shape_name,
        |pose: Pose| [pose.rotation.re, pose.rotation.im],
        |c: &Collider| c.active_hooks().contains(ActiveHooks::MODIFY_SOLVER_CONTACTS),
        |shape, pose: Pose, origin, one_way| platformer::PlatformColliderSource::new(config, origin, limits, one_way, shape, pose)
    );
    Ok(job)
}

fn shape_name(shape: &SharedShape) -> &'static str {
    match shape.as_typed_shape() {
        TypedShape::Compound(_) => "compound",
        TypedShape::Cuboid(_) => "box",
        TypedShape::Ball(_) => "ball",
        TypedShape::Capsule(_) => "capsule",
        TypedShape::Segment(_) => "segment",
        TypedShape::Polyline(_) => "polyline",
        TypedShape::HeightField(_) => "heightfield",
        TypedShape::Triangle(_) => "triangle",
        TypedShape::ConvexPolygon(_) => "convex hull",
        TypedShape::TriMesh(_) => "triangle mesh",
        _ => "2D collider",
    }
}

struct Part {
    shape: SharedShape,
    pose: Pose,
    cursor: usize,
    // Signed incidence of CCW faces. Interior shared edges cancel.
    edges: BTreeMap<[u32; 2], i64>,
}

impl Part {
    fn new(shape: SharedShape, pose: Pose) -> Self {
        Self { shape, pose, cursor: 0, edges: BTreeMap::new() }
    }
}

struct ColliderSource {
    config: Capture2D,
    origin: Origin,
    limits: AdapterLimits,
    local_up: DVec2,
    one_way: bool,
    stack: Vec<Part>,
    ready: VecDeque<Geometry2D>,
}

impl ColliderSource {
    fn surface(&mut self, a: DVec2, b: DVec2, two_sided: bool) {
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
        let clean = |v: DVec2| Vec2::from_array(canonical_zero(v.as_vec2().to_array()));
        self.ready.push_back(Geometry2D::Surface(PlatformSurface {
            a: clean(a),
            b: clean(b),
            normal: clean(normal),
            local_up: clean(self.local_up),
            area: self.origin.selection.area,
            source_id: 0,
            one_way: self.one_way,
        }));
    }

    fn obstacle(&mut self, points: &[DVec2]) -> Result<(), AdapterError> {
        let ring = outline::enclose(points, self.config.quantizer).map_err(|reason| self.origin.error(reason))?;
        self.ready.push_back(Geometry2D::Obstacle(Polygon2::simple(ring, self.origin.selection.area, 0)));
        Ok(())
    }

    fn ring(&mut self, mut points: Vec<DVec2>) -> Result<(), AdapterError> {
        if points.len() == 3 && (points[1] - points[0]).perp_dot(points[2] - points[0]) < 0.0 {
            points.swap(1, 2);
        }
        self.obstacle(&points)?;
        for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)) {
            self.surface(a, b, false);
        }
        Ok(())
    }

    fn segment(&mut self, [a, b]: [DVec2; 2]) -> Result<(), AdapterError> {
        let half = f64::from(self.config.line_half_thickness);
        let tangent = (b - a).normalize_or_zero() * half;
        let normal = DVec2::new(-tangent.y, tangent.x);
        if tangent == DVec2::ZERO {
            self.obstacle(&[a - DVec2::splat(half), a + DVec2::new(-half, half), a + DVec2::splat(half), a + DVec2::new(half, -half)])?;
        } else {
            self.obstacle(&[a - tangent - normal, a - tangent + normal, b + tangent + normal, b + tangent - normal])?;
            self.surface(a, b, true);
        }
        Ok(())
    }

    fn capsule(&mut self, pose: Pose, a: DVec2, b: DVec2, radius: f32) -> Result<(), AdapterError> {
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
        self.ring(outline::convex(points))
    }

    // One child, mesh face, boundary edge, or size-capped simple primitive per call.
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
                self.ring(vec![p(-h), p(Vector::new(h.x, -h.y)), p(h), p(Vector::new(-h.x, h.y))])?;
                Ok(false)
            }
            TypedShape::Ball(b) => {
                self.capsule(part.pose, DVec2::ZERO, DVec2::ZERO, b.radius)?;
                Ok(false)
            }
            TypedShape::Capsule(c) => {
                let a = DVec2::new(c.segment.a.x.into(), c.segment.a.y.into());
                let b = DVec2::new(c.segment.b.x.into(), c.segment.b.y.into());
                self.capsule(part.pose, a, b, c.radius)?;
                Ok(false)
            }
            TypedShape::Segment(s) => {
                self.segment([p(s.a), p(s.b)])?;
                Ok(false)
            }
            TypedShape::Polyline(line) => {
                let Some([a, b]) = line.indices().get(i).copied() else { return Ok(false) };
                let vertex = |i| {
                    line.vertices()
                        .get(i as usize)
                        .copied()
                        .map(p)
                        .ok_or(self.origin.error(SkipReason::Invalid("polyline index out of range")))
                };
                self.segment([vertex(a)?, vertex(b)?])?;
                Ok(true)
            }
            TypedShape::HeightField(h) => {
                if i >= h.num_cells() {
                    return Ok(false);
                }
                if let Some(s) = h.segment_at(i) {
                    self.segment([p(s.a), p(s.b)])?;
                }
                Ok(true)
            }
            TypedShape::Triangle(t) => {
                self.ring(vec![p(t.a), p(t.b), p(t.c)])?;
                Ok(false)
            }
            TypedShape::ConvexPolygon(poly) => {
                let pts = poly.points();
                let Some(&a) = pts.get(i) else { return Ok(false) };
                let b = pts[(i + 1) % pts.len()];
                if i > 0 && i + 1 < pts.len() {
                    self.obstacle(&[p(pts[0]), p(a), p(b)])?;
                } else if !p(a).as_vec2().is_finite() || !p(b).as_vec2().is_finite() {
                    return Err(self.origin.error(SkipReason::Invalid("non-finite convex polygon edge")));
                }
                self.surface(p(a), p(b), false);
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
                    self.obstacle(&[a, b, c])?;
                    if sign == 0.0 {
                        // No area and no facing: it blocks as a line and gives no surface.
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
                        self.surface(v(a)?, v(b)?, false);
                    } else if sense < 0 {
                        self.surface(v(b)?, v(a)?, false);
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

impl Source<Geometry2D> for ColliderSource {
    fn next(&mut self) -> Result<Next<Geometry2D>, AdapterError> {
        if let Some(geometry) = self.ready.pop_front() {
            let mut hash = blake3::Hasher::new();
            let vertices = match &geometry {
                Geometry2D::Obstacle(poly) => {
                    hash.update(&[0, poly.area]);
                    for p in &poly.outer {
                        hash_point(&mut hash, p.to_array());
                    }
                    poly.outer.len()
                }
                Geometry2D::Surface(s) => {
                    hash.update(&[1, s.area, u8::from(s.one_way)]);
                    hash_point(&mut hash, s.a.to_array());
                    hash_point(&mut hash, s.b.to_array());
                    hash_point(&mut hash, s.normal.to_array());
                    if s.one_way {
                        hash_point(&mut hash, s.local_up.to_array());
                    }
                    2
                }
            };
            return Ok(Next::Record(geometry, *hash.finalize().as_bytes(), vertices, false));
        }
        let Some(mut part) = self.stack.pop() else { return Ok(Next::Done) };
        let depth = self.stack.len();
        if self.convert(&mut part)? {
            // A compound child, when present, is processed before advancing to the next sibling.
            self.stack.insert(depth, part);
        }
        Ok(Next::Pending)
    }
}

fn world(pose: Pose, point: DVec2) -> DVec2 {
    let (c, s) = (f64::from(pose.rotation.re), f64::from(pose.rotation.im));
    DVec2::new(c * point.x - s * point.y + f64::from(pose.translation.x), s * point.x + c * point.y + f64::from(pose.translation.y))
}
