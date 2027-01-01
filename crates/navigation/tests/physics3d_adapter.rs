#![cfg(feature = "physics3d")]

use std::f64::consts::PI;

use efeengine_core::hecs::World;
use efeengine_core::math::{Quat, Vec3};
use efeengine_core::prelude::{Parent, Transform3D};
use efeengine_navigation::BakeBudget;
use efeengine_navigation::adapters::physics3d::capture;
use efeengine_navigation::adapters::{AdapterError, AdapterLimits, NavTriangle, SkipReason, SourceFilter, SourceSelection};
use efeengine_physics3d::{Collider3D, Physics3D, Physics3DConfig, RigidBody3D};

fn volume(mesh: &[NavTriangle]) -> f64 {
    mesh.iter()
        .map(|t| {
            let [a, b, c] = t.vertices.map(|p| p.as_dvec3());
            a.dot(b.cross(c)) / 6.0
        })
        .sum()
}

#[test]
fn scaled_parented_shapes_are_outward_and_conservative() {
    let tetra = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z];
    let scale = Vec3::new(1.2, 0.7, 1.5);
    let radial = f64::from(scale.x.max(scale.z));
    let half = f64::from(scale.y);
    let sphere = |r: f64| 4.0 * PI * r.powi(3) / 3.0;
    let cylinder = |r: f64| 2.0 * half * PI * r.powi(2);
    let tolerance = 0.04f32;
    let t = f64::from(tolerance);
    let fixtures = [
        (Collider3D::ball(1.), sphere(radial), sphere(radial + t)),
        (Collider3D::capsule_y(1., 1.), sphere(radial) + cylinder(radial), sphere(radial + t) + cylinder(radial + t)),
        (Collider3D::cylinder(1., 1.), cylinder(radial), cylinder(radial + t)),
        (Collider3D::cuboid(1., 1., 1.), f64::from(8.0 * scale.x * scale.y * scale.z), f64::from(8.0 * scale.x * scale.y * scale.z)),
        (
            Collider3D::convex_hull(tetra.clone()),
            f64::from(scale.x * scale.y * scale.z) / 6.0,
            f64::from(scale.x * scale.y * scale.z) / 6.0,
        ),
        (
            Collider3D::trimesh(tetra, vec![[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]]),
            f64::from(scale.x * scale.y * scale.z) / 6.0,
            f64::from(scale.x * scale.y * scale.z) / 6.0,
        ),
        (Collider3D::heightfield(vec![0., 0.1, 0.3, 0.2, 0.4, 0.5], 2, 3, Vec3::ONE), 0., 0.),
    ];
    for (i, (collider, min, max)) in fixtures.into_iter().enumerate() {
        let mut world = World::new();
        let parent = world.spawn((
            RigidBody3D::fixed(),
            Transform3D { position: [2., 1., -2.], rotation: Quat::from_rotation_y(0.34).to_array(), ..Transform3D::default() },
        ));
        let child = world.spawn((
            collider,
            Parent::new(parent),
            Transform3D { position: [1., -0.5, 0.1], rotation: Quat::from_rotation_z(0.21).to_array(), scale: scale.to_array() },
        ));
        let mut physics = Physics3D::new(Physics3DConfig::default());
        physics.sync(&world);
        let select = |_| Some(SourceSelection { area: 9, stable_id: Some(12), required: true });
        let filter = SourceFilter { select: Some(&select), required: &[child], ..SourceFilter::default() };
        let get = || capture(&world, &physics, tolerance, AdapterLimits::default(), filter).unwrap();
        let expected = get().finish().unwrap();
        assert_eq!(expected.report.used, 1);
        assert!(expected.geometry.iter().all(|t| t.area == 9 && t.source_id == 12));
        for units in [1, 7] {
            let mut job = get();
            let actual = loop {
                if let Some(done) = job.step_checked(BakeBudget::work(units), &get()).unwrap() {
                    break done;
                }
            };
            assert_eq!(actual, expected);
        }
        if i == 6 {
            use efeengine_physics3d::rapier3d::parry::shape::TypedShape;
            let collider = physics.colliders().get(physics.collider_handle(child).unwrap()).unwrap();
            let TypedShape::HeightField(terrain) = collider.shape().as_typed_shape() else { panic!("expected heightfield") };
            let pose = *physics.bodies().get(collider.parent().unwrap()).unwrap().position() * *collider.position_wrt_parent().unwrap();
            assert_eq!(expected.geometry.len(), 4);
            for reference in terrain.triangles() {
                let reference = [reference.a, reference.b, reference.c].map(|v| Vec3::from_array((pose * v).to_array()));
                assert!(expected.geometry.iter().any(|t| reference.iter().all(|a| { t.vertices.iter().any(|b| a.distance(*b) < 1.0e-5) })));
            }
            assert!(expected.geometry.iter().all(|t| {
                let [a, b, c] = t.vertices;
                (b - a).cross(c - a).y > 0.
            }));
        } else {
            let got = volume(&expected.geometry);
            assert!(got > 0. && got >= min - 1.0e-5 && got <= max + 1.0e-5, "fixture {i}: {got} outside {min}..={max}");
        }
        world.get::<&mut Transform3D>(child).unwrap().scale[0] *= -1.;
        physics.sync(&world);
        assert!(matches!(
            capture(&world, &physics, tolerance, AdapterLimits::default(), filter),
            Err(AdapterError::Source { reason: SkipReason::Invalid(_), .. })
        ));
    }
}

#[test]
fn compound_and_triangle_limit() {
    use efeengine_physics3d::rapier3d::{
        math::{Pose, Vector},
        prelude::{ColliderBuilder, SharedShape},
    };
    let world = World::new();
    let mut physics = Physics3D::new(Physics3DConfig::default());
    physics.colliders_mut().insert(
        ColliderBuilder::compound(vec![
            (Pose::from_translation(Vector::new(2., 0., 0.)), SharedShape::cuboid(1., 1., 1.)),
            (Pose::from_translation(Vector::new(-2., 0., 0.)), SharedShape::cuboid(1., 1., 1.)),
        ])
        .build(),
    );
    let limits = AdapterLimits::default();
    let run = |limits| capture(&world, &physics, 0.04, limits, SourceFilter::default()).unwrap().finish();
    let mesh = run(limits).unwrap().geometry;
    assert_eq!(mesh.len(), 24);
    assert!((volume(&mesh) - 16.0).abs() < 1.0e-9);
    assert!(matches!(run(AdapterLimits { max_triangles: 23, ..limits }), Err(AdapterError::Limit { limit: "triangles", found: 24, .. })));
}
