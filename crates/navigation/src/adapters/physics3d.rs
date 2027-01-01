//! Extract counter-clockwise world-space triangles from synchronized 3D physics.

mod round;

use efeengine_core::hecs::World;
use efeengine_core::math::{DQuat, DVec3};
use efeengine_physics3d::rapier3d::{
    math::{Pose, Vector},
    parry::shape::TypedShape,
    prelude::{Collider, SharedShape},
};
use efeengine_physics3d::{Collider3D, Physics3D};

use super::error::{AdapterError, SkipReason};
use super::filter::SourceFilter;
use super::gather::{AdapterLimits, GatherJob, Next, Origin, Source, hash_point};
use super::physics::capture_colliders;
use super::triangles::{NavTriangle, triangle};

/// Capture synchronized collider geometry with an outward curve tolerance in world units.
///
/// Call after `physics3d_sync` in `PreUpdate` or `physics3d_step` in `FixedUpdate`
/// (both at `order::PHYSICS`), or directly after [`Physics3D::sync`]. An earlier call
/// sees the last published physics state. Scale is already baked into the Rapier shape.
pub fn capture(
    world: &World,
    physics: &Physics3D,
    curve_tolerance: f32,
    limits: AdapterLimits,
    filter: SourceFilter<'_>,
) -> Result<GatherJob<NavTriangle>, AdapterError> {
    if !curve_tolerance.is_finite() || curve_tolerance <= 0.0 {
        return Err(AdapterError::Config("curve tolerance must be positive and finite"));
    }
    let mut domain = blake3::Hasher::new();
    domain.update(b"efe-nav/physics3d/1");
    hash_point(&mut domain, [curve_tolerance]);
    let mut job = GatherJob::new(limits, domain.finalize().as_bytes());
    capture_colliders!(
        job,
        world,
        physics,
        filter,
        Collider3D,
        shape_name,
        |pose: Pose| pose.rotation.to_array(),
        |_: &Collider| false,
        |shape, pose, origin, _| ColliderSource { origin, tolerance: curve_tolerance, limits, stack: vec![Part::new(shape, pose)] }
    );
    Ok(job)
}

fn shape_name(shape: &SharedShape) -> &'static str {
    match shape.as_typed_shape() {
        TypedShape::Compound(_) => "compound",
        TypedShape::Cuboid(_) => "box",
        TypedShape::Ball(_) => "ball",
        TypedShape::Capsule(_) => "capsule",
        TypedShape::Cylinder(_) => "cylinder",
        TypedShape::HeightField(_) => "heightfield",
        TypedShape::Triangle(_) => "triangle",
        TypedShape::ConvexPolyhedron(_) => "convex hull",
        TypedShape::TriMesh(_) => "triangle mesh",
        _ => "3D collider",
    }
}

struct Part {
    shape: SharedShape,
    pose: Pose,
    cursor: usize,
    fan: usize,
    round: Option<round::Round>,
}

impl Part {
    fn new(shape: SharedShape, pose: Pose) -> Self {
        Self { shape, pose, cursor: 0, fan: 1, round: None }
    }
}

struct ColliderSource {
    origin: Origin,
    tolerance: f32,
    limits: AdapterLimits,
    stack: Vec<Part>,
}

enum Face {
    End,
    Advance,
    Triangle([DVec3; 3]),
}

impl ColliderSource {
    fn convert(&mut self, part: &mut Part) -> Result<Face, AdapterError> {
        let i = part.cursor;
        part.cursor = i.saturating_add(1);
        let origin = Origin { shape: shape_name(&part.shape), ..self.origin };
        if let Some(round) = &part.round {
            return Ok(match round.face(i) {
                Some(Some(face)) => Face::Triangle(face),
                Some(None) => Face::Advance,
                None => Face::End,
            });
        }
        let mut curve = |a, b, r, cylinder| {
            part.round = Some(round::Round::new([a, b], r, cylinder, self.tolerance, vector(part.pose.translation), self.limits, origin)?);
            part.cursor = 0;
            Ok(Face::Advance)
        };
        match part.shape.as_typed_shape() {
            TypedShape::Compound(compound) => {
                let Some((local, shape)) = compound.shapes().get(i) else { return Ok(Face::End) };
                self.stack.push(Part::new(shape.clone(), part.pose * *local));
                Ok(Face::Advance)
            }
            TypedShape::Cuboid(cuboid) => {
                let h = vector(cuboid.half_extents);
                if !h.is_finite() || h.min_element() <= 0.0 {
                    return Err(origin.error(SkipReason::Invalid("invalid box extents")));
                }
                Ok(box_face(i, h).map_or(Face::End, Face::Triangle))
            }
            TypedShape::Ball(ball) => curve(DVec3::ZERO, DVec3::ZERO, ball.radius, false),
            TypedShape::Capsule(c) => curve(vector(c.segment.a), vector(c.segment.b), c.radius, false),
            TypedShape::Cylinder(c) => {
                if !c.half_height.is_finite() || c.half_height <= 0.0 {
                    return Err(origin.error(SkipReason::Invalid("invalid cylinder height")));
                }
                let h = DVec3::Y * f64::from(c.half_height);
                curve(-h, h, c.radius, true)
            }
            TypedShape::HeightField(h) => {
                let row = i / 2 / h.ncols().max(1);
                if row >= h.nrows() || h.ncols() == 0 {
                    return Ok(Face::End);
                }
                let (a, b) = h.triangles_at(row, (i / 2) % h.ncols());
                Ok(if i.is_multiple_of(2) { a } else { b }.map_or(Face::Advance, |t| Face::Triangle([t.a, t.b, t.c].map(vector))))
            }
            TypedShape::Triangle(t) => Ok(if i == 0 { Face::Triangle([t.a, t.b, t.c].map(vector)) } else { Face::End }),
            TypedShape::TriMesh(mesh) => {
                let Some(&ids) = mesh.indices().get(i) else { return Ok(Face::End) };
                indexed(mesh.vertices(), ids, origin)
            }
            TypedShape::ConvexPolyhedron(poly) => {
                let Some(face) = poly.faces().get(i) else { return Ok(Face::End) };
                let start = face.first_vertex_or_edge as usize;
                let len = face.num_vertices_or_edges as usize;
                let ids = poly
                    .vertices_adj_to_face()
                    .get(start..start.saturating_add(len))
                    .ok_or(origin.error(SkipReason::Invalid("convex face index out of range")))?;
                let (Some(&first), Some(&b), Some(&c)) = (ids.first(), ids.get(part.fan), ids.get(part.fan + 1)) else {
                    return Err(origin.error(SkipReason::Invalid("incomplete convex face")));
                };
                part.fan += 1;
                if part.fan + 1 < len {
                    part.cursor = i;
                } else {
                    part.fan = 1;
                }
                indexed(poly.points(), [first, b, c], origin)
            }
            _ => Err(origin.error(SkipReason::Unsupported)),
        }
    }
}

impl Source<NavTriangle> for ColliderSource {
    fn next(&mut self) -> Result<Next<NavTriangle>, AdapterError> {
        let Some(mut part) = self.stack.pop() else { return Ok(Next::Done) };
        let depth = self.stack.len();
        let face = self.convert(&mut part)?;
        let pose = part.pose;
        let origin = Origin { shape: shape_name(&part.shape), ..self.origin };
        if !matches!(face, Face::End) {
            self.stack.insert(depth, part);
        }
        match face {
            Face::Triangle(vertices) => {
                let rotation = DQuat::from_array(pose.rotation.to_array().map(f64::from));
                let translation = vector(pose.translation);
                triangle(vertices.map(|v| (rotation * v + translation).as_vec3()), origin)
            }
            Face::Advance | Face::End => Ok(Next::Pending),
        }
    }
}

fn vector(v: Vector) -> DVec3 {
    DVec3::from_array(v.to_array().map(f64::from))
}

fn indexed(points: &[Vector], [a, b, c]: [u32; 3], origin: Origin) -> Result<Face, AdapterError> {
    let vertex = |i: u32| points.get(i as usize).copied().map(vector).ok_or(origin.error(SkipReason::Invalid("mesh index out of range")));
    Ok(Face::Triangle([vertex(a)?, vertex(b)?, vertex(c)?]))
}

fn box_face(i: usize, h: DVec3) -> Option<[DVec3; 3]> {
    const FACES: [[usize; 3]; 12] = [
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [3, 7, 6],
        [3, 6, 2],
        [0, 4, 7],
        [0, 7, 3],
        [1, 2, 6],
        [1, 6, 5],
    ];
    let corners = [
        -h,
        DVec3::new(h.x, -h.y, -h.z),
        DVec3::new(h.x, h.y, -h.z),
        DVec3::new(-h.x, h.y, -h.z),
        DVec3::new(-h.x, -h.y, h.z),
        DVec3::new(h.x, -h.y, h.z),
        h,
        DVec3::new(-h.x, h.y, h.z),
    ];
    FACES.get(i).map(|face| face.map(|vertex| corners[vertex]))
}
