//! Preparation: expansion, batching, transforms, materials and budgets.

mod prepare_common;

use std::sync::Arc;

use efeengine_core::glam::{Mat3, Mat4, Quat, Vec3, Vec4};
use efeengine_core::render::MeshInstance;
use efeengine_render3d::contract::*;
use efeengine_render3d::{MaterialHandle, PrepareScratch, prepare_view};
use prepare_common::*;

const EYE: Vec3 = Vec3::new(0.0, 0.0, 5.0);

fn prepare(meshes: &[MeshInstance], scene: &Scene3DFrame) -> PreparedView {
    prepare_view(&camera(EYE), meshes, scene, &mut PrepareScratch::default()).unwrap()
}

#[test]
fn models_expand_into_parts_placed_by_their_nodes() {
    let e = entities(1)[0];
    let at = Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0));
    let view = prepare(&[mesh(e, TEST_MODEL, at)], &scene());
    assert_eq!((view.stats.submitted_parts, view.stats.instances, view.stats.draw_calls), (3, 3, 2));
    let cubes = view.batches.iter().find(|b| b.geometry.geometry == 0).unwrap();
    assert_eq!((cubes.instance_count, cubes.index_count, cubes.geometry.revision), (2, 36, 4));
    assert_eq!(cubes.material, MaterialKey { owner: TEST_MODEL, revision: 4, material: 0, standalone: false });
    // within a batch: part order; node 1 at -0.75, node 3 above the sphere node
    let first = cubes.first_instance as usize;
    assert_eq!(view.instances[first].model[3], [-0.75, -1.0, 0.0, 1.0]);
    assert_eq!(view.instances[first + 1].model[3], [0.75, -0.25, 0.0, 1.0]);
    assert_eq!(view.instances[first + 1].model[0][0], 0.5);
    assert_eq!(view.instances[first].normal[0][3], 1.0);
    assert_eq!(view.uniform.view_projection, camera(EYE).view_projection);
    assert_eq!(view.uniform.eye_exposure, [0.0, 0.0, 5.0, 1.0]);
    assert_eq!(view.uniform.ambient, [0.03, 0.03, 0.03, 0.0]);
}

#[test]
fn ten_thousand_identical_instances_are_one_draw() {
    let meshes: Vec<_> = entities(10_000).iter().map(|&e| mesh(e, CUBE, Mat4::IDENTITY)).collect();
    let view = prepare(&meshes, &scene());
    assert_eq!((view.batches.len(), view.batches[0].instance_count, view.batches[0].first_instance), (1, 10_000, 0));
    assert_eq!(view.instances.len(), 10_000);
    assert_eq!(size_of_val(view.instances.as_slice()), 10_000 * 112);
}

#[test]
#[ignore = "a measurement: cargo test --release -p efeengine-render3d --test prepare -- --ignored --nocapture"]
fn time_ten_thousand_instances() {
    let meshes: Vec<_> = entities(10_000)
        .iter()
        .enumerate()
        .map(|(i, &e)| mesh(e, CUBE, Mat4::from_translation(Vec3::new((i % 100) as f32 * 0.02, (i / 100) as f32 * 0.02, 0.0))))
        .collect();
    let (scene, camera, mut scratch) = (scene(), camera(EYE), PrepareScratch::default());
    let mut times: Vec<_> = (0..201)
        .map(|_| {
            let start = std::time::Instant::now();
            let view = prepare_view(&camera, &meshes, &scene, &mut scratch).unwrap();
            let took = start.elapsed();
            assert_eq!(view.stats.instances, 10_000);
            scratch.recycle(view);
            took
        })
        .collect();
    times.sort();
    println!("10,000 instances: median {:?}, 95th percentile {:?}", times[100], times[190]);
}

#[test]
fn the_result_does_not_depend_on_the_order_of_the_meshes() {
    let meshes: Vec<_> = entities(40)
        .iter()
        .enumerate()
        .map(|(i, &e)| mesh(e, if i % 3 == 0 { TEST_MODEL } else { CUBE }, Mat4::from_translation(Vec3::X * (i as f32 * 0.05))))
        .collect();
    let scene = scene();
    let a = prepare(&meshes, &scene);
    let mut shuffled: Vec<_> = (0..meshes.len()).map(|i| meshes[(i * 17 + 5) % meshes.len()].clone()).collect();
    for _ in 0..2 {
        let b = prepare(&shuffled, &scene);
        assert_eq!((&a.batches, &a.instances), (&b.batches, &b.instances));
        shuffled.reverse();
    }
    assert!(a.batches.windows(2).all(|w| (w[0].pipeline, w[0].material, w[0].geometry) < (w[1].pipeline, w[1].material, w[1].geometry)));
    assert_eq!(a.batches.iter().map(|b| b.instance_count).sum::<u32>(), a.stats.instances);
    let mut next = 0;
    for b in &a.batches {
        assert_eq!(b.first_instance, next);
        next += b.instance_count;
    }
}

#[test]
fn mirrored_and_sheared_transforms_get_a_correct_normal_matrix() {
    let e = entities(2);
    let mirrored = Mat4::from_scale(Vec3::new(-2.0, 1.0, 0.5));
    // a rotated child of a non-uniformly scaled parent
    let sheared = Mat4::from_scale(Vec3::new(3.0, 1.0, 1.0)) * Mat4::from_quat(Quat::from_rotation_z(0.6));
    let view = prepare(&[mesh(e[0], CUBE, mirrored), mesh(e[1], CUBE, sheared)], &scene());
    assert_eq!(view.instances.len(), 2);
    for batch in &view.batches {
        let instance = view.instances[batch.first_instance as usize];
        let model = Mat3::from_mat4(Mat4::from_cols_array_2d(&instance.model));
        let normal = Mat3::from_cols(
            Vec4::from_array(instance.normal[0]).truncate(),
            Vec4::from_array(instance.normal[1]).truncate(),
            Vec4::from_array(instance.normal[2]).truncate(),
        );
        assert_eq!(batch.pipeline.mirrored, model.determinant() < 0.0);
        assert_eq!(instance.normal[0][3], model.determinant().signum());
        assert_eq!((instance.normal[1][3], instance.normal[2][3]), (0.0, 0.0));
        assert!(normal.abs_diff_eq(model.inverse().transpose(), 1e-5));
        // every face normal stays perpendicular to its face, on the same side
        for (n, t, b) in [(Vec3::Z, Vec3::X, Vec3::Y), (Vec3::X, Vec3::Y, Vec3::Z), (Vec3::Y, Vec3::Z, Vec3::X)] {
            let world = normal * n;
            assert!(world.dot(model * t).abs() < 1e-5 && world.dot(model * b).abs() < 1e-5);
            assert!(world.dot(model * n) > 0.0);
        }
    }
    assert_eq!(view.batches.iter().filter(|b| b.pipeline.mirrored).count(), 1);
}

#[test]
fn unusable_transforms_and_missing_models_are_skipped_and_counted() {
    let e = entities(6);
    let flat_but_rotated = Mat4::from_quat(Quat::from_rotation_y(0.4)) * Mat4::from_scale(Vec3::new(1.0, 1.0, 0.0));
    let view = prepare(
        &[
            mesh(e[0], CUBE, Mat4::from_scale(Vec3::new(1.0, 0.0, 1.0))),
            mesh(e[1], CUBE, flat_but_rotated),
            mesh(e[2], CUBE, Mat4::from_translation(Vec3::new(f32::NAN, 0.0, 0.0))),
            mesh(e[3], 99, Mat4::IDENTITY),
            mesh(e[4], 0, Mat4::IDENTITY),
            // small, but perfectly usable
            mesh(e[5], CUBE, Mat4::from_scale(Vec3::splat(1e-3))),
        ],
        &scene(),
    );
    assert_eq!((view.stats.degenerate_parts, view.stats.missing_assets), (3, 2));
    assert_eq!((view.stats.submitted_parts, view.stats.instances), (4, 1));
}

#[test]
fn material_overrides_replace_every_part_and_missing_ones_fall_back() {
    let e = entities(2);
    let mut scene = scene();
    let mut assets = (*scene.assets).clone();
    let red = MaterialAsset { base_color: [1.0, 0.0, 0.0, 1.0], unlit: true, double_sided: true, ..MaterialAsset::default() };
    assets.materials.insert(7, Arc::new(PublishedMaterial { revision: 2, material: red }));
    scene.assets = Arc::new(assets);
    scene.overrides = vec![(e[0], MaterialHandle { id: 7 }), (e[1], MaterialHandle { id: 8 })];
    let meshes = [mesh(e[0], TEST_MODEL, Mat4::IDENTITY), mesh(e[1], CUBE, Mat4::IDENTITY)];
    let view = prepare(&meshes, &scene);
    assert_eq!(view.stats.missing_assets, 1);
    let standalone: Vec<_> = view.batches.iter().filter(|b| b.material.standalone).collect();
    assert_eq!(standalone.iter().map(|b| b.instance_count).sum::<u32>(), 3);
    for b in standalone {
        assert_eq!(b.material, MaterialKey { owner: 7, revision: 2, material: 0, standalone: true });
        assert_eq!((b.pipeline.shading, b.pipeline.cull), (Shading::Unlit, CullMode::None));
        assert!(scene.assets.material(b.material).is_some());
    }
    let own = view.batches.iter().find(|b| !b.material.standalone).unwrap();
    let expected_shading = if cfg!(feature = "pbr") { Shading::Pbr } else { Shading::Unlit };
    assert_eq!((own.material.owner, own.pipeline.shading, own.pipeline.cull), (CUBE, expected_shading, CullMode::Back));
}

#[test]
fn the_instance_budget_is_enforced() {
    let meshes: Vec<_> = entities(3).iter().map(|&e| mesh(e, CUBE, Mat4::IDENTITY)).collect();
    let mut scene = scene();
    scene.settings.max_instance_bytes = 2 * 112;
    let result = prepare_view(&camera(EYE), &meshes, &scene, &mut PrepareScratch::default());
    assert_eq!(result.unwrap_err(), PrepareError::InstanceBudget { needed: 336, limit: 224 });
}
