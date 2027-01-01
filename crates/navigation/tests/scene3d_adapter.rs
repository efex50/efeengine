#![cfg(feature = "scene3d")]

use std::sync::Arc;

use efeengine_core::hecs::World;
use efeengine_core::math::{Mat4, Vec3};
use efeengine_core::prelude::{MeshHandle, Parent, PreviousTransform3D, Transform3D};
use efeengine_navigation::BakeBudget;
use efeengine_navigation::adapters::scene3d::{NavStatic, capture, capture_selected};
use efeengine_navigation::adapters::{AdapterError, AdapterLimits, SkipReason, SourceSelection};
use efeengine_platform::fs::{Key, MemoryAssets};
use efeengine_render3d::contract::{Geometry, ModelNode, ModelPart, Vertex};
use efeengine_render3d::{AnimationPlayer, Assets3D, MaterialAsset, ModelAsset};

fn model() -> ModelAsset {
    ModelAsset {
        geometries: vec![Geometry {
            vertices: [Vec3::ZERO, Vec3::Z, Vec3::X]
                .map(|p| Vertex { position: p.to_array(), normal: Vec3::Y.to_array(), ..Vertex::default() })
                .to_vec(),
            indices: vec![0, 1, 2],
            ..Geometry::default()
        }],
        nodes: vec![
            ModelNode { parent: None, local: Mat4::from_translation(Vec3::Z * 2.0).to_cols_array_2d() },
            ModelNode { parent: Some(0), local: Mat4::from_translation(Vec3::Y).to_cols_array_2d() },
        ],
        parts: vec![ModelPart { geometry: 0, node: 1, material: 0 }],
        materials: vec![MaterialAsset::default()],
        ..ModelAsset::default()
    }
}

#[test]
fn headless_model_uses_node_and_entity_world_matrices_and_mirrored_winding() {
    let mut world = World::new();
    let mut assets = Assets3D::default();
    let handle = assets.add_model(model()).unwrap();
    let parent = world.spawn((Transform3D::from_position(Vec3::new(5., 0., 0.)),));
    let entity = world.spawn((
        handle,
        NavStatic { area: 5, required: true },
        Parent::new(parent),
        Transform3D { position: [0., 2., 0.], scale: [-2., 3., 1.], ..Transform3D::default() },
    ));
    let limits = AdapterLimits::default();
    let get = || capture(&world, &assets, limits).unwrap();
    let expected = get().finish().unwrap();
    assert_eq!(expected.report.used, 1);
    let triangle = expected.geometry[0];
    assert_eq!(triangle.area, 5);
    assert_eq!(triangle.vertices, [Vec3::new(3., 5., 2.), Vec3::new(5., 5., 3.), Vec3::new(5., 5., 2.)]);
    let [a, b, c] = triangle.vertices;
    assert!((b - a).cross(c - a).y > 0.0);
    for units in [1, 7] {
        let mut job = get();
        loop {
            if let Some(result) = job.step_checked(BakeBudget::work(units), &get()).unwrap() {
                assert_eq!(result, expected);
                break;
            }
        }
    }
    let selected = capture_selected(&world, &assets, limits, [(entity, SourceSelection { area: 8, stable_id: Some(99), required: true })])
        .unwrap()
        .finish()
        .unwrap();
    assert_eq!((selected.geometry[0].area, selected.geometry[0].source_id), (8, 99));
}

/// Exported models often have a few triangles without area. Such a triangle must not remove the
/// whole wall from the map; a model of nothing else is still reported.
#[test]
fn a_triangle_without_area_does_not_drop_the_model() {
    let mut flawed = model();
    flawed.geometries[0].indices = vec![0, 0, 1, 0, 1, 2, 2, 2, 2];
    let mut only_flaws = model();
    only_flaws.geometries[0].indices = vec![0, 0, 1];
    let mut world = World::new();
    let mut assets = Assets3D::default();
    let handle = assets.add_model(flawed).unwrap();
    world.spawn((handle, NavStatic { area: 0, required: true }, Transform3D::default()));
    let limits = AdapterLimits::default();
    let found = capture(&world, &assets, limits).unwrap().finish().unwrap();
    assert_eq!((found.geometry.len(), found.report.used), (1, 1));

    let handle = assets.add_model(only_flaws).unwrap();
    let empty = world.spawn((handle, NavStatic::default(), Transform3D::default()));
    let report = capture(&world, &assets, limits).unwrap().finish().unwrap().report;
    assert_eq!(report.skipped, [(empty, SkipReason::Invalid("source has no usable geometry"))]);
}

#[test]
fn unavailable_and_nonstatic_models_have_distinct_diagnostics() {
    let mut world = World::new();
    let mut assets = Assets3D::default();
    let handle = assets.add_model(model()).unwrap();
    let interpolated = world.spawn((Transform3D::default(), PreviousTransform3D::default()));
    let child = world.spawn((handle, NavStatic::default(), Transform3D::default(), Parent::new(interpolated)));
    let animated = world.spawn((handle, NavStatic::default(), Transform3D::default(), AnimationPlayer::default()));
    let singular = world.spawn((handle, NavStatic::default(), Transform3D { scale: [1., 0., 1.], ..Transform3D::default() }));
    let nonfinite = world.spawn((handle, NavStatic::default(), Transform3D::from_position(Vec3::splat(f32::INFINITY))));
    let missing = world.spawn((MeshHandle { id: 0 }, NavStatic::default(), Transform3D::default()));
    let cycle = world.spawn((handle, NavStatic::default(), Transform3D::default()));
    world.insert_one(cycle, Parent::new(cycle)).unwrap();
    let limits = AdapterLimits::default();
    let report = capture(&world, &assets, limits).unwrap().finish().unwrap().report;
    assert_eq!(report.used, 0);
    for (entity, reason) in [
        (child, SkipReason::Invalid("interpolated scene transform")),
        (animated, SkipReason::Invalid("animated scene transform")),
        (singular, SkipReason::Invalid("singular or non-finite affine model transform")),
        (nonfinite, SkipReason::Invalid("singular or non-finite affine model transform")),
        (missing, SkipReason::Missing),
        (cycle, SkipReason::Invalid("scene hierarchy cycle")),
    ] {
        assert!(report.skipped.contains(&(entity, reason)));
        let required = SourceSelection { required: true, ..SourceSelection::default() };
        assert!(matches!(capture_selected(&world, &assets, limits, [(entity, required)]),
            Err(AdapterError::Source { reason: got, .. }) if got == reason));
    }

    let loading = assets.request_glb(Arc::new(MemoryAssets::default()), Key::parse("future.glb").unwrap()).unwrap();
    let entity = world.spawn((loading, NavStatic { area: 0, required: true }, Transform3D::default()));
    assert!(
        matches!(capture(&world, &assets, limits), Err(AdapterError::NotReady { entity: got, id }) if got == entity && id == loading.id)
    );
}
