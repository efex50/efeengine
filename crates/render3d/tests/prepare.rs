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
    assets.materials.insert(7, Arc::new(PublishedMaterial { revision: 2, material: red, images: Vec::new() }));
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

#[test]
fn transparent_batches_sort_back_to_front_and_skip_shadows() {
    let e = entities(6);
    let mut scene = scene();
    let mut assets = (*scene.assets).clone();
    let alpha = MaterialAsset { base_color: [1.0, 0.0, 0.0, 0.5], unlit: true, blend: BlendMode::Alpha, ..MaterialAsset::default() };
    let additive = MaterialAsset { base_color: [0.0, 1.0, 0.0, 0.5], unlit: true, blend: BlendMode::Additive, ..MaterialAsset::default() };
    assets.materials.insert(10, Arc::new(PublishedMaterial { revision: 1, material: alpha, images: Vec::new() }));
    assets.materials.insert(11, Arc::new(PublishedMaterial { revision: 1, material: additive, images: Vec::new() }));
    scene.assets = Arc::new(assets);
    scene.overrides = vec![(e[0], MaterialHandle { id: 10 }), (e[1], MaterialHandle { id: 11 }), (e[2], MaterialHandle { id: 10 })];
    scene.lights = vec![efeengine_render3d::contract::ExtractedLight {
        entity: e[5],
        color: [1.0; 3],
        intensity: 1.0,
        kind: efeengine_render3d::contract::LightKind::Directional { direction: [0.0, -1.0, 0.0] },
    }];
    scene.shadow_light = Some(e[5]);

    // Input order intentionally scrambled: e[2] farthest (z=-6), e[0] mid (z=-2), e[1] nearest (z=+1), e[3],e[4] opaque.
    let meshes = [
        mesh(e[1], CUBE, Mat4::from_translation(Vec3::new(0.0, 0.0, 1.0))),
        mesh(e[3], CUBE, Mat4::from_translation(Vec3::new(-3.0, 0.0, 0.0))),
        mesh(e[2], CUBE, Mat4::from_translation(Vec3::new(0.0, 0.0, -6.0))),
        mesh(e[4], CUBE, Mat4::from_translation(Vec3::new(3.0, 0.0, 0.0))),
        mesh(e[0], CUBE, Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0))),
    ];
    let view = prepare(&meshes, &scene);
    // Opaque cubes stay instanced in a single batch.
    assert_eq!(view.batches.len(), 1);
    assert_eq!(view.batches[0].instance_count, 2);
    // Transparent cubes sort farthest -> nearest: z=-6, z=-2 (merged into one batch), z=+1.
    assert_eq!(view.transparent_batches.len(), 2);
    assert_eq!(view.transparent_batches[0].instance_count, 2);
    let zs: Vec<f32> = view
        .transparent_batches
        .iter()
        .flat_map(|b| &view.instances[b.first_instance as usize..(b.first_instance + b.instance_count) as usize])
        .map(|inst| inst.model[3][2])
        .collect();
    assert_eq!(zs, [-6.0, -2.0, 1.0]);
    // Transparent meshes never cast shadows (only the 2 opaque cubes cast).
    #[cfg(feature = "shadows")]
    assert_eq!(view.stats.shadow_instances, 2);

    // Shuffling input order yields identical batch order.
    let mut rev = meshes;
    rev.reverse();
    let view2 = prepare(&rev, &scene);
    assert_eq!(view2.transparent_batches, view.transparent_batches);
    let zs2: Vec<f32> = view2
        .transparent_batches
        .iter()
        .flat_map(|b| &view2.instances[b.first_instance as usize..(b.first_instance + b.instance_count) as usize])
        .map(|inst| inst.model[3][2])
        .collect();
    assert_eq!(zs2, zs);
}

#[test]
fn billboards_face_camera_preserving_translation_and_scale() {
    use efeengine_render3d::Billboard;
    let e = entities(3);
    let mut scene = scene();
    scene.billboards = vec![(e[0], Billboard::SPHERICAL), (e[1], Billboard::CYLINDRICAL_Y), (e[2], Billboard::CYLINDRICAL_Y)];
    let cam = camera(Vec3::new(5.0, 4.0, 5.0));
    let view_mat = Mat4::from_cols_array_2d(&cam.view);
    let meshes = [
        mesh(
            e[0],
            CUBE,
            Mat4::from_scale_rotation_translation(
                Vec3::new(2.0, 3.0, 4.0),
                efeengine_core::glam::Quat::from_rotation_y(1.2),
                Vec3::new(1.0, 0.0, 0.0),
            ),
        ),
        mesh(e[1], CUBE, Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0))),
    ];
    let view = prepare_view(&cam, &meshes, &scene, &mut PrepareScratch::default()).unwrap();
    let inst = |idx: usize| Mat4::from_cols_array_2d(&view.instances[idx].model);
    let m0 = inst(0);
    assert!(m0.w_axis.truncate().abs_diff_eq(Vec3::new(1.0, 0.0, 0.0), 1e-5));
    assert!((m0.x_axis.truncate().length() - 2.0).abs() < 1e-5);
    assert!((m0.y_axis.truncate().length() - 3.0).abs() < 1e-5);
    assert!((m0.z_axis.truncate().length() - 4.0).abs() < 1e-5);
    assert!(m0.z_axis.truncate().normalize().abs_diff_eq(view_mat.row(2).truncate().normalize(), 1e-5));

    let m1 = inst(1);
    assert!(m1.y_axis.truncate().abs_diff_eq(Vec3::Y, 1e-5));
    let want_back = Vec3::new(5.0, 0.0, 5.0).normalize();
    assert!(m1.z_axis.truncate().normalize().abs_diff_eq(want_back, 1e-5));

    // Straight down from directly above tests the cylindrical XZ fallback cleanly.
    let down_pose = efeengine_core::glam::Affine3A::from_mat3_translation(
        efeengine_core::glam::Mat3::from_cols(Vec3::X, Vec3::NEG_Z, Vec3::Y),
        Vec3::new(0.0, 5.0, 0.0),
    );
    let cam_desc =
        efeengine_core::prelude::Camera { near: 0.1, far: 100.0, fov_y: 0.8, ..efeengine_core::prelude::Camera::perspective_3d() };
    let (v_down, p_down) = efeengine_core::render::camera_matrices_3d(&cam_desc, down_pose, (128, 128)).unwrap();
    let down_cam = efeengine_core::render::CameraView {
        view: v_down.to_cols_array_2d(),
        projection: p_down.to_cols_array_2d(),
        view_projection: (p_down * v_down).to_cols_array_2d(),
        ..cam
    };
    let view_down = prepare_view(&down_cam, &[mesh(e[2], CUBE, Mat4::IDENTITY)], &scene, &mut PrepareScratch::default()).unwrap();
    let m2 = Mat4::from_cols_array_2d(&view_down.instances[0].model);
    assert!(m2.is_finite());
    assert!(m2.y_axis.truncate().abs_diff_eq(Vec3::Y, 1e-5));
}

#[test]
fn particle_emitter_is_deterministic_framerate_independent_and_hardens_hostile_values() {
    use efeengine_render3d::contract::{MAX_PARTICLES_PER_FRAME, ParticleEmitter, ParticleSnapshot};

    let make = || {
        let mut em = ParticleEmitter::default();
        em.rate = 10.0;
        em.lifetime = [2.0, 3.0];
        em.speed = [2.0, 4.0];
        em.spread_angle = 0.4;
        em.gravity = [0.0, -9.81, 0.0];
        em.size_start = 0.5;
        em.size_end = 1.5;
        em.color_start = [1.0, 0.0, 0.0, 1.0];
        em.color_end = [0.0, 0.0, 1.0, 0.0];
        em.seed = 42;
        em
    };

    // Determinism: identical seeds give bit-identical snapshots.
    let mut a = make();
    let mut b = make();
    a.burst(16);
    b.burst(16);
    a.step(0.1, Mat4::IDENTITY);
    b.step(0.1, Mat4::IDENTITY);
    let (mut sa, mut sb) = (Vec::<ParticleSnapshot>::new(), Vec::<ParticleSnapshot>::new());
    a.write_snapshots(&mut sa, usize::MAX);
    b.write_snapshots(&mut sb, usize::MAX);
    assert_eq!(sa, sb);
    assert!(sa.len() >= 16);

    // Frame-rate independence: 1 step of 0.5s vs 5 steps of 0.1s match tightly.
    let mut coarse = make();
    let mut fine = make();
    coarse.step(0.5, Mat4::from_translation(Vec3::new(3.0, 1.0, -2.0)));
    for _ in 0..5 {
        fine.step(0.1, Mat4::from_translation(Vec3::new(3.0, 1.0, -2.0)));
    }
    let (mut sc, mut sf) = (Vec::new(), Vec::new());
    coarse.write_snapshots(&mut sc, usize::MAX);
    fine.write_snapshots(&mut sf, usize::MAX);
    assert_eq!(sc.len(), 5);
    assert_eq!(sf.len(), 5);
    for (pc, pf) in sc.iter().zip(&sf) {
        assert!(Vec3::from_array(pc.pos).abs_diff_eq(Vec3::from_array(pf.pos), 1e-4), "{pc:?} vs {pf:?}");
        assert!((pc.size - pf.size).abs() < 1e-4);
    }

    // World-space vs moved far away: existing particles stay behind; new ones spawn at new position.
    let mut moved = make();
    moved.rate = 0.0;
    moved.gravity = [0.0; 3];
    moved.speed = [0.0; 2];
    moved.burst(1);
    moved.step(0.1, Mat4::from_translation(Vec3::new(0.0, 0.0, 0.0)));
    moved.burst(1);
    moved.step(0.1, Mat4::from_translation(Vec3::new(100_000.0, 0.0, 0.0)));
    let mut sm = Vec::new();
    moved.write_snapshots(&mut sm, usize::MAX);
    assert_eq!(sm.len(), 2);
    assert!(Vec3::from_array(sm[0].pos).abs_diff_eq(Vec3::ZERO, 1e-3));
    assert!(Vec3::from_array(sm[1].pos).abs_diff_eq(Vec3::new(100_000.0, 0.0, 0.0), 1e-2));

    // Hostile values never panic, hang, or allocate past MAX_PARTICLES_PER_FRAME.
    let mut hostile = ParticleEmitter::default();
    hostile.max_particles = u32::MAX;
    hostile.rate = f32::INFINITY;
    hostile.lifetime = [f32::NAN, 1.0];
    hostile.speed = [-5.0, f32::INFINITY];
    hostile.spread_angle = f32::NAN;
    hostile.gravity = [f32::NAN, f32::NEG_INFINITY, 0.0];
    hostile.size_start = -2.0;
    hostile.size_end = f32::INFINITY;
    hostile.color_start = [f32::NAN; 4];
    hostile.color_end = [f32::INFINITY; 4];
    hostile.burst(u32::MAX);
    hostile.step(f32::NAN, Mat4::IDENTITY);
    hostile.step(-1.0, Mat4::IDENTITY);
    hostile.step(0.016, Mat4::IDENTITY);
    assert!(hostile.live_count() <= MAX_PARTICLES_PER_FRAME);

    hostile.max_particles = 0;
    hostile.step(0.016, Mat4::IDENTITY);
    assert_eq!(hostile.live_count(), 0);
}

#[test]
fn particle_emitter_step_exact_bits() {
    let mut em = ParticleEmitter::default();
    em.max_particles = 32;
    em.rate = 17.5;
    em.lifetime = [0.4, 1.3];
    em.speed = [1.5, 4.25];
    em.spread_angle = 0.65;
    em.gravity = [0.3, -9.81, -0.7];
    em.size_start = 0.25;
    em.size_end = 1.75;
    em.color_start = [0.9, 0.4, 0.2, 1.0];
    em.color_end = [0.1, 0.2, 0.8, 0.0];
    em.world_space = true;
    em.seed = 0x1234_5678_9abc_def0;

    let xf1 = Mat4::from_rotation_translation(Quat::from_rotation_z(0.3), Vec3::new(2.0, -1.0, 0.5));
    let xf2 = Mat4::from_rotation_translation(Quat::from_rotation_y(-0.4), Vec3::new(-1.5, 3.0, 2.5));
    em.burst(3);
    em.step(0.1, xf1);
    em.step(0.0, xf2);
    em.step(0.15, xf2);
    em.burst(2);
    em.step(0.07, xf1);
    em.enabled = false;
    em.burst(5);
    em.step(0.12, xf2);

    let mut snaps = Vec::new();
    em.write_snapshots(&mut snaps, usize::MAX);
    assert!(!snaps.is_empty());
    let bits: Vec<[u32; 9]> = snaps
        .iter()
        .map(|s| {
            [
                s.pos[0].to_bits(),
                s.pos[1].to_bits(),
                s.pos[2].to_bits(),
                s.size.to_bits(),
                s.color[0].to_bits(),
                s.color[1].to_bits(),
                s.color[2].to_bits(),
                s.color[3].to_bits(),
                s.roll.to_bits(),
            ]
        })
        .collect();
    let expected: &[[u32; 9]] = &[
        [0x3fdedbca, 0xbf61cf6b, 0x3eaaebe1, 0x3f8f54ee, 0x3edf4ad0, 0x3e916c4e, 0x3f0c43f2, 0x3ed71d84, 0x00000000],
        [0x3fc79399, 0xbf75767c, 0x3f40fdf5, 0x3f6bff3d, 0x3f0aab13, 0x3e9eef23, 0x3eefff64, 0x3f0d55d8, 0x00000000],
        [0x400226ce, 0xbf1f34d4, 0x3f643e23, 0x3f9e9544, 0x3ebec190, 0x3e8949fe, 0x3f18776a, 0x3eae71f4, 0x00000000],
        [0x3fe892d2, 0xbf8ee0a7, 0x3f2ebe6d, 0x3fc2eabb, 0x3e627ce4, 0x3e6bd26c, 0x3f358896, 0x3e1b1c1c, 0x00000000],
        [0xbfcca411, 0x405a9a07, 0x403b6e85, 0x3f37878a, 0x3f26a6a5, 0x3eacecec, 0x3ec60608, 0x3f30504e, 0x00000000],
        [0xbf8bc3f3, 0x4058a48d, 0x400e1a06, 0x3f357be3, 0x3f27bded, 0x3ead7890, 0x3ec4631c, 0x3f31ad68, 0x00000000],
        [0xbfcb52ed, 0x40539f6c, 0x40224222, 0x3f1d23b8, 0x3f34b9c0, 0x3eb3f67a, 0x3eb0e960, 0x3f41e830, 0x00000000],
        [0x40041bdf, 0xbf591708, 0x3f083b82, 0x3f08d958, 0x3f3f8c15, 0x3eb95fa5, 0x3ea0ade0, 0x3f4f6f1b, 0x00000000],
        [0x4004a332, 0xbf2471ed, 0x3f1c0bcb, 0x3eddbeff, 0x3f4d66ab, 0x3ec04cef, 0x3e8be600, 0x3f60c056, 0x00000000],
        [0x3ffc0489, 0xbf4c4482, 0x3ea2538a, 0x3f47d2ef, 0x3f1df5e6, 0x3ea8948d, 0x3ed30f26, 0x3f257360, 0x00000000],
    ];
    assert_eq!(bits.as_slice(), expected);
}

#[test]
fn particle_interleaving_and_decal_culling_and_batching() {
    use efeengine_render3d::contract::{ExtractedDecal, ExtractedEmitter, ParticleSnapshot, TransparentDraw};

    let e = entities(5);
    let mut scene = scene();
    let mut assets = (*scene.assets).clone();
    let alpha = MaterialAsset { base_color: [1.0, 0.0, 0.0, 0.5], unlit: true, blend: BlendMode::Alpha, ..MaterialAsset::default() };
    assets.materials.insert(10, Arc::new(PublishedMaterial { revision: 1, material: alpha, images: Vec::new() }));
    scene.assets = Arc::new(assets);
    scene.overrides = vec![(e[0], MaterialHandle { id: 10 })];
    // Transparent quad at z = 0 (view depth = EYE.z = 8.0), particles at z = -4 (depth 12) and z = +4 (depth 4).
    scene.particle_pool = vec![
        ParticleSnapshot { pos: [0.0, 0.0, -4.0], size: 1.0, color: [1.0; 4], roll: 0.0 },
        ParticleSnapshot { pos: [0.0, 0.0, 4.0], size: 1.0, color: [1.0; 4], roll: 0.0 },
    ];
    scene.particle_emitters = vec![ExtractedEmitter {
        entity: e[1],
        first: 0,
        count: 2,
        material: 0,
        blend: BlendMode::Alpha,
        billboard: efeengine_render3d::BillboardMode::Spherical,
        world: Mat4::IDENTITY.to_cols_array_2d(),
        world_space: true,
    }];
    // Decals: valid pair sharing material (batches into 1), singular (degenerate), missing material, culled behind camera.
    scene.decals = vec![
        ExtractedDecal { entity: e[1], material: 10, layer: 0, normal_fade: 0.25, opacity: 1.0, world: Mat4::IDENTITY.to_cols_array_2d() },
        ExtractedDecal {
            entity: e[2],
            material: 10,
            layer: 0,
            normal_fade: 0.25,
            opacity: 1.0,
            world: Mat4::from_translation(Vec3::X).to_cols_array_2d(),
        },
        ExtractedDecal {
            entity: e[3],
            material: 10,
            layer: 1,
            normal_fade: 0.25,
            opacity: 1.0,
            world: Mat4::from_scale(Vec3::ZERO).to_cols_array_2d(),
        },
        ExtractedDecal { entity: e[4], material: 99, layer: 2, normal_fade: 0.25, opacity: 1.0, world: Mat4::IDENTITY.to_cols_array_2d() },
        ExtractedDecal {
            entity: e[0],
            material: 10,
            layer: 3,
            normal_fade: 0.25,
            opacity: 1.0,
            world: Mat4::from_translation(Vec3::Z * 100.0).to_cols_array_2d(),
        },
    ];

    let view = prepare(&[mesh(e[0], CUBE, Mat4::IDENTITY)], &scene);
    // Particle(0) at depth 12 -> Mesh(0) at depth 8 -> Particle(1) at depth 4.
    assert_eq!(view.transparent_order, [TransparentDraw::Particle(0), TransparentDraw::Mesh(0), TransparentDraw::Particle(1)]);
    assert_eq!(view.decal_draws.len(), 1);
    assert_eq!(view.decal_draws[0].instance_count, 2);
    assert_eq!(view.stats.degenerate_parts, 1);
    assert_eq!(view.stats.missing_assets, 1);
    assert_eq!(view.stats.culled_parts, 1);
}

#[test]
fn viewmodel_fov_culling_invalid_fallback_and_shadow_opt_in() {
    use efeengine_render3d::contract::{ExtractedLight, LightKind, ViewmodelSettings};

    let e = entities(4);
    let mut scene = scene();
    scene.lights = vec![ExtractedLight {
        entity: e[3],
        color: [1.0; 3],
        intensity: 1.0,
        kind: LightKind::Directional { direction: [0.0, -1.0, 0.0] },
    }];
    scene.shadow_light = Some(e[3]);

    // Empty viewmodel list -> None.
    let empty_view = prepare(&[mesh(e[0], CUBE, Mat4::IDENTITY)], &scene);
    assert!(empty_view.viewmodel.is_none());

    // Place a cube at (6.0, 0.0, -4.0): outside camera fov_y = 0.6 (~34°), inside vm fov_y = 2.0 (~115°).
    let world_cube = mesh(e[0], CUBE, Mat4::from_translation(Vec3::new(6.0, 0.0, -4.0)));
    let vm_cube = mesh(e[1], CUBE, Mat4::from_translation(Vec3::new(6.0, 0.0, -4.0)));
    scene.viewmodels = vec![e[1]];
    let mut cam = camera(Vec3::ZERO);
    let persp = |fov_y: f32, aspect: f32, near: f32, far: f32| {
        let f = 1.0 / (fov_y * 0.5).tan();
        Mat4::from_cols(
            efeengine_core::glam::vec4(f / aspect, 0.0, 0.0, 0.0),
            efeengine_core::glam::vec4(0.0, f, 0.0, 0.0),
            efeengine_core::glam::vec4(0.0, 0.0, far / (near - far), -1.0),
            efeengine_core::glam::vec4(0.0, 0.0, near * far / (near - far), 0.0),
        )
    };
    cam.fov_y = 0.6;
    cam.projection = persp(cam.fov_y, cam.viewport.0 as f32 / cam.viewport.1 as f32, cam.near, cam.far).to_cols_array_2d();
    cam.view_projection = (Mat4::from_cols_array_2d(&cam.projection) * Mat4::from_cols_array_2d(&cam.view)).to_cols_array_2d();

    let pair = [world_cube, vm_cube];
    scene.non_casters = vec![e[0]];
    scene.settings.viewmodel = ViewmodelSettings { fov_y: Some(2.0), near: Some(0.05), far: Some(50.0), ..Default::default() };
    let view = prepare_view(&cam, &pair, &scene, &mut PrepareScratch::default()).unwrap();
    assert!(view.batches.is_empty(), "world cube culled by main FOV");
    let vm = view.viewmodel.as_ref().expect("viewmodel visible under wider FOV");
    assert_eq!(vm.opaque_batches.len(), 1);
    assert!(vm.uniform.is_some());
    assert_eq!(view.stats.culled_parts, 1);
    // Does not cast shadows by default (world_cube is opted out above).
    assert!(view.shadow.is_none());

    // Explicit ShadowCaster { enabled: 1 } opts viewmodel into casting; enabled: 0 does not.
    scene.non_casters = vec![e[0], e[1]];
    let view_disabled = prepare_view(&cam, &pair, &scene, &mut PrepareScratch::default()).unwrap();
    assert!(view_disabled.shadow.is_none());
    scene.non_casters = vec![e[0]];
    scene.explicit_casters = vec![e[1]];
    let view_cast = prepare_view(&cam, &pair, &scene, &mut PrepareScratch::default()).unwrap();
    assert_eq!(view_cast.shadow.is_some(), cfg!(feature = "shadows"));

    // Invalid overrides fall back cleanly to the main camera projection (`uniform: None`).
    for bad in [
        ViewmodelSettings { fov_y: Some(0.0), ..Default::default() },
        ViewmodelSettings { fov_y: Some(std::f32::consts::PI), ..Default::default() },
        ViewmodelSettings { fov_y: Some(f32::NAN), ..Default::default() },
        ViewmodelSettings { near: Some(-1.0), ..Default::default() },
        ViewmodelSettings { near: Some(2.0), far: Some(1.0), ..Default::default() },
        ViewmodelSettings { far: Some(f32::INFINITY), ..Default::default() },
        ViewmodelSettings { fov_y: Some(cam.fov_y), near: Some(cam.near), far: Some(cam.far), ..Default::default() },
    ] {
        scene.settings.viewmodel = bad;
        let v = prepare_view(&cam, &[mesh(e[1], CUBE, Mat4::IDENTITY)], &scene, &mut PrepareScratch::default()).unwrap();
        assert!(v.viewmodel.as_ref().unwrap().uniform.is_none(), "expected fallback for {bad:?}");
    }

    // Own near plane makes z = -0.04 visible when camera near is 0.1.
    scene.settings.viewmodel = ViewmodelSettings { near: Some(0.01), far: Some(10.0), ..Default::default() };
    let close = prepare_view(
        &cam,
        &[mesh(e[1], CUBE, Mat4::from_translation(Vec3::new(0.0, 0.0, -0.04)) * Mat4::from_scale(Vec3::splat(0.02)))],
        &scene,
        &mut PrepareScratch::default(),
    )
    .unwrap();
    assert_eq!(close.viewmodel.as_ref().unwrap().opaque_batches.len(), 1);

    // Own far plane culls meshes inside camera.far (1000) when beyond vm far (5), and keeps meshes
    // beyond camera.far when vm far is larger (e.g. cam far = 10, vm far = 50).
    let far_cube = [mesh(e[1], CUBE, Mat4::from_translation(Vec3::new(0.0, 0.0, -20.0)))];
    scene.settings.viewmodel = ViewmodelSettings { far: Some(5.0), ..Default::default() };
    let culled_far = prepare_view(&cam, &far_cube, &scene, &mut PrepareScratch::default()).unwrap();
    assert!(culled_far.viewmodel.is_none());
    let mut short_cam = cam;
    short_cam.far = 10.0;
    short_cam.projection =
        persp(short_cam.fov_y, short_cam.viewport.0 as f32 / short_cam.viewport.1 as f32, short_cam.near, short_cam.far).to_cols_array_2d();
    short_cam.view_projection =
        (Mat4::from_cols_array_2d(&short_cam.projection) * Mat4::from_cols_array_2d(&short_cam.view)).to_cols_array_2d();
    scene.settings.viewmodel = ViewmodelSettings { far: Some(50.0), ..Default::default() };
    let kept_far = prepare_view(&short_cam, &far_cube, &scene, &mut PrepareScratch::default()).unwrap();
    assert_eq!(kept_far.viewmodel.as_ref().unwrap().opaque_batches.len(), 1);
}

#[test]
fn viewmodel_particles_and_transparents_are_isolated_and_capped() {
    use efeengine_render3d::contract::{BillboardMode, ExtractedEmitter, MAX_PARTICLES_PER_FRAME, ParticleSnapshot, TransparentDraw};

    let e = entities(4);
    let mut scene = scene();
    let mut assets = (*scene.assets).clone();
    let alpha = MaterialAsset { base_color: [1.0, 0.0, 0.0, 0.5], unlit: true, blend: BlendMode::Alpha, ..MaterialAsset::default() };
    assets.materials.insert(10, Arc::new(PublishedMaterial { revision: 1, material: alpha, images: Vec::new() }));
    scene.assets = Arc::new(assets);
    scene.overrides = vec![(e[0], MaterialHandle { id: 10 })];
    scene.viewmodels = vec![e[0], e[1]];
    scene.viewmodels.sort_by_key(|ent| ent.id());
    scene.billboards = vec![(e[0], efeengine_render3d::Billboard::SPHERICAL)];
    // Two viewmodel particles straddling viewmodel transparent quad at z = 0 (eye at z = 8).
    scene.particle_pool = vec![
        ParticleSnapshot { pos: [0.0, 0.0, -3.0], size: 1.0, color: [1.0; 4], roll: 0.0 },
        ParticleSnapshot { pos: [0.0, 0.0, 3.0], size: 1.0, color: [1.0; 4], roll: 0.0 },
        ParticleSnapshot { pos: [0.0, 0.0, 0.0], size: 1.0, color: [1.0; 4], roll: 0.0 },
    ];
    scene.particle_emitters = vec![
        ExtractedEmitter {
            entity: e[1],
            first: 0,
            count: 2,
            material: 0,
            blend: BlendMode::Alpha,
            billboard: BillboardMode::Spherical,
            world: Mat4::IDENTITY.to_cols_array_2d(),
            world_space: true,
        },
        ExtractedEmitter {
            entity: e[2],
            first: 2,
            count: 1,
            material: 0,
            blend: BlendMode::Alpha,
            billboard: BillboardMode::Spherical,
            world: Mat4::IDENTITY.to_cols_array_2d(),
            world_space: true,
        },
    ];
    scene.particle_emitters.sort_by_key(|em| em.entity.id());

    let view = prepare(&[mesh(e[0], CUBE, Mat4::IDENTITY)], &scene);
    assert!(view.batches.is_empty());
    assert!(view.transparent_batches.is_empty());
    assert_eq!(view.particle_draws.len(), 1);
    assert_eq!(view.particle_instances.len(), 3);
    let vm = view.viewmodel.as_ref().unwrap();
    assert_eq!(vm.transparent_order, [TransparentDraw::Particle(0), TransparentDraw::Mesh(0), TransparentDraw::Particle(1)]);
    assert_eq!(view.stats.instances, 4);
    assert_eq!(view.stats.draw_calls, 4);
    assert!(view.particle_instances.len() <= MAX_PARTICLES_PER_FRAME);
}

#[test]
fn overlapping_alpha_particle_emitters_sort_globally() {
    use efeengine_render3d::contract::{BillboardMode, BlendMode, ExtractedEmitter, MaterialAsset, ParticleSnapshot, PublishedMaterial};
    use std::sync::Arc;

    let mut scene = scene();
    let mut world = efeengine_core::hecs::World::new();
    let e_a = world.spawn(());
    let e_b = world.spawn(());
    for id in [1u32, 2] {
        let mat = MaterialAsset { unlit: true, blend: BlendMode::Alpha, ..Default::default() };
        Arc::make_mut(&mut scene.assets)
            .materials
            .insert(id, Arc::new(PublishedMaterial { revision: 1, material: mat, images: Vec::new() }));
    }
    // Eye is at z = 8 looking toward origin (-Z).
    // Emitter A (material 1) has particles at depths 20.0 (z = -12.0) and 2.0 (z = 6.0).
    // Emitter B (material 2) has a particle at depth 10.0 (z = -2.0).
    scene.particle_pool = vec![
        ParticleSnapshot { pos: [0.0, 0.0, -12.0], size: 1.0, color: [1.0, 0.0, 0.0, 0.5], roll: 0.0 },
        ParticleSnapshot { pos: [0.0, 0.0, 6.0], size: 1.0, color: [1.0, 0.0, 0.0, 0.5], roll: 0.0 },
        ParticleSnapshot { pos: [0.0, 0.0, -2.0], size: 1.0, color: [0.0, 0.0, 1.0, 0.5], roll: 0.0 },
    ];
    scene.particle_emitters = vec![
        ExtractedEmitter {
            entity: e_a,
            first: 0,
            count: 2,
            material: 1,
            blend: BlendMode::Alpha,
            billboard: BillboardMode::Spherical,
            world: Mat4::IDENTITY.to_cols_array_2d(),
            world_space: true,
        },
        ExtractedEmitter {
            entity: e_b,
            first: 2,
            count: 1,
            material: 2,
            blend: BlendMode::Alpha,
            billboard: BillboardMode::Spherical,
            world: Mat4::IDENTITY.to_cols_array_2d(),
            world_space: true,
        },
    ];
    let view = prepare(&[], &scene);
    let ordered_materials_and_z: Vec<(u32, f32)> = view
        .transparent_order
        .iter()
        .map(|item| match *item {
            TransparentDraw::Particle(i) => {
                let d = view.particle_draws[i as usize];
                assert_eq!(d.instance_count, 1, "each interleaved run holds one particle");
                (d.material.owner, view.particle_instances[d.first_instance as usize].pos_size[2])
            }
            other @ TransparentDraw::Mesh(_) => panic!("unexpected draw item {other:?}"),
        })
        .collect();
    assert_eq!(ordered_materials_and_z, vec![(1, -12.0), (2, -2.0), (1, 6.0)]);
}

#[cfg(feature = "pbr")]
#[test]
fn prefilter_cubemap_filters_small_bright_light_without_fireflies() {
    use efeengine_core::render::Image;
    use efeengine_render3d::contract::{Cubemap, ENV_PREFILTER_BYTES, ENV_PREFILTER_SIZE};
    use efeengine_render3d::prepare::ibl::prefilter_cubemap;

    // 64x64 black cubemap with a single 2x2 white sun disc near the center of +X.
    let size = ENV_PREFILTER_SIZE;
    let faces = std::array::from_fn(|face| {
        let mut rgba = vec![0u8; (size * size * 4) as usize];
        if face == 0 {
            for y in 31..33 {
                for x in 31..33 {
                    let p = ((y * size + x) * 4) as usize;
                    rgba[p..p + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
        Image::new(size, size, rgba).unwrap()
    });
    let cube = Cubemap::from_faces(faces).unwrap();
    let t0 = std::time::Instant::now();
    let built = prefilter_cubemap(&cube);
    let elapsed = t0.elapsed();
    eprintln!("prefilter_cubemap(64x64) took {elapsed:?}");

    // Read mip 3 (8x8, roughness = 0.75) of layer 0 (+X).
    let layer_bytes = (ENV_PREFILTER_BYTES / 6) as usize;
    let mut mip3_offset = 0usize;
    for m in 0..3 {
        let ms = (ENV_PREFILTER_SIZE >> m) as usize;
        mip3_offset += ms * ms * 4;
    }
    let _ = layer_bytes;
    let mut zeros = 0usize;
    let mut max_v = 0u8;
    let mut sum = 0u32;
    for i in 0..64 {
        let p = mip3_offset + i * 4;
        let r = built.data[p];
        if r == 0 {
            zeros += 1;
        }
        max_v = max_v.max(r);
        sum += u32::from(r);
    }
    // With filtered importance sampling, the broad roughness=0.75 lobe sees the sun smoothly
    // across the entire +X face without missing most texels or spiking into fireflies.
    assert!(zeros == 0, "mip 3 +X face must not miss the 2x2 sun disc on texels: zeros={zeros}, max={max_v}, sum={sum}");
    assert!(max_v < 120, "mip 3 +X face must not produce bright firefly spikes: zeros={zeros}, max={max_v}, sum={sum}");
}
