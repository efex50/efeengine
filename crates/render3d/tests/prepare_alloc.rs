//! Its own test binary: it replaces the global allocator to count.

mod prepare_common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_render3d::components::AnimationPlayer;
use efeengine_render3d::contract::{ExtractedLight, LightKind, PublishedModel};
use efeengine_render3d::prepare::PoseBuilder;
use efeengine_render3d::{PrepareScratch, fixtures, prepare_view};
use prepare_common::*;

thread_local!(static ALLOCATIONS: Cell<usize> = const { Cell::new(0) });

struct Counting;

// SAFETY: every call is forwarded to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn a_warm_scratch_prepares_without_allocating() {
    let e = entities(503);
    let meshes: Vec<_> = e[..500]
        .iter()
        .enumerate()
        .map(|(i, &e)| mesh(e, if i % 2 == 0 { CUBE } else { TEST_MODEL }, Mat4::from_translation(Vec3::X * (i as f32 * 0.01))))
        .collect();
    let mut scene = scene();
    let sun = e[500];
    scene.lights = e[500..]
        .iter()
        .map(|&entity| ExtractedLight {
            entity,
            color: [1.0; 3],
            intensity: 1.0,
            kind: LightKind::Point { position: [0.0; 3], range: 5.0 },
        })
        .collect();
    scene.lights[0].kind = LightKind::Directional { direction: [0.0, -1.0, 0.0] };
    let camera = camera(Vec3::new(0.0, 0.0, 8.0));
    let mut scratch = PrepareScratch::default();
    // without a shadow and with one: the casters' buffers are kept too
    for casting in [None, Some(sun)] {
        scene.shadow_light = casting;
        let mut frame = || {
            let view = prepare_view(&camera, &meshes, &scene, &mut scratch).unwrap();
            assert!(view.stats.instances > 500);
            assert_eq!(view.stats.shadow_instances > 500, casting.is_some() && cfg!(feature = "shadows"));
            scratch.recycle(view);
        };
        frame();
        let warm = ALLOCATIONS.with(Cell::get);
        for _ in 0..10 {
            frame();
        }
        assert_eq!(ALLOCATIONS.with(Cell::get), warm, "casting: {casting:?}");
    }
}

#[cfg(feature = "skinning")]
#[test]
fn warm_layered_poses_are_evaluated_without_allocating() {
    use efeengine_render3d::contract::{AnimationLayer, AnimationLayers, BoneMask};

    let e = entities(50);
    let mut scene = scene();
    let assets = std::sync::Arc::make_mut(&mut scene.assets);
    assets.models.insert(3, std::sync::Arc::new(PublishedModel::new(1, fixtures::character())));
    let published = scene.assets.models[&3].clone();
    let meshes: Vec<_> = e.iter().map(|&e| mesh(e, 3, Mat4::IDENTITY)).collect();
    let camera = camera(Vec3::new(0.0, 0.0, 8.0));
    let mut upper_mask = BoneMask::EMPTY;
    upper_mask.include(3);
    upper_mask.include(4);
    let (mut builder, mut scratch) = (PoseBuilder::default(), PrepareScratch::default());
    let mut layers = AnimationLayers {
        layers: vec![AnimationLayer {
            clip: 0,
            time: 0.0,
            weight: 0.75,
            blend_clip: 2,
            blend_time: 0.0,
            blend: 0.25,
            mask: upper_mask,
            ..AnimationLayer::default()
        }],
    };
    let mut frame = |tick: u32| {
        builder.begin(&mut scene.poses);
        for (i, &entity) in e.iter().enumerate() {
            let time = (tick + i as u32) as f32 * 0.01;
            let player = AnimationPlayer { clip: 1, time, ..AnimationPlayer::default() };
            layers.layers[0].time = time;
            layers.layers[0].blend_time = time;
            builder.add_layered(&mut scene.poses, entity, 3, &published, Some(&player), Some(&layers));
        }
        builder.finish(&mut scene.poses);
        let view = prepare_view(&camera, &meshes, &scene, &mut scratch).unwrap();
        assert_eq!(view.stats.instances, 100);
        scratch.recycle(view);
    };
    for tick in 0..3 {
        frame(tick);
    }
    let warm = ALLOCATIONS.with(Cell::get);
    for tick in 3..40 {
        frame(tick);
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), warm);
}

#[cfg(feature = "skinning")]
#[test]
fn warm_poses_are_evaluated_without_allocating() {
    let e = entities(50);
    let mut scene = scene();
    let assets = std::sync::Arc::make_mut(&mut scene.assets);
    assets.models.insert(3, std::sync::Arc::new(PublishedModel::new(1, fixtures::character())));
    let published = scene.assets.models[&3].clone();
    let meshes: Vec<_> = e.iter().map(|&e| mesh(e, 3, Mat4::IDENTITY)).collect();
    let camera = camera(Vec3::new(0.0, 0.0, 8.0));
    let (mut builder, mut scratch) = (PoseBuilder::default(), PrepareScratch::default());
    let mut frame = |tick: u32| {
        builder.begin(&mut scene.poses);
        for (i, &entity) in e.iter().enumerate() {
            let time = (tick + i as u32) as f32 * 0.01;
            let player = AnimationPlayer { time, blend: 0.5, blend_clip: 1, blend_time: time, ..AnimationPlayer::default() };
            builder.add(&mut scene.poses, entity, 3, &published, Some(&player));
        }
        builder.finish(&mut scene.poses);
        let view = prepare_view(&camera, &meshes, &scene, &mut scratch).unwrap();
        assert_eq!(view.stats.instances, 100);
        scratch.recycle(view);
    };
    for tick in 0..3 {
        frame(tick);
    }
    let warm = ALLOCATIONS.with(Cell::get);
    for tick in 3..40 {
        frame(tick);
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), warm);
}

#[test]
fn warm_effects_prepare_and_step_particles_without_allocating() {
    use efeengine_render3d::components::Billboard;
    use efeengine_render3d::contract::{
        BillboardMode, BlendMode, ExtractedDecal, ExtractedEmitter, MaterialAsset, ParticleEmitter, ParticleSnapshot, PublishedMaterial,
    };

    let e = entities(40);
    let mut scene = scene();
    let mut assets = (*scene.assets).clone();
    let alpha = MaterialAsset { base_color: [1.0, 0.2, 0.2, 0.5], unlit: true, blend: BlendMode::Alpha, ..MaterialAsset::default() };
    assets.materials.insert(10, std::sync::Arc::new(PublishedMaterial { revision: 1, material: alpha, images: Vec::new() }));
    scene.assets = std::sync::Arc::new(assets);
    scene.overrides = e[..10].iter().map(|&ent| (ent, efeengine_render3d::MaterialHandle { id: 10 })).collect();
    scene.billboards = e[10..20].iter().map(|&ent| (ent, Billboard::SPHERICAL)).collect();
    scene.particle_pool =
        (0..100).map(|i| ParticleSnapshot { pos: [0.0, 0.0, (i as f32) * 0.1 - 5.0], size: 0.5, color: [1.0; 4], roll: 0.0 }).collect();
    scene.particle_emitters = vec![ExtractedEmitter {
        entity: e[20],
        first: 0,
        count: 100,
        material: 0,
        blend: BlendMode::Alpha,
        billboard: BillboardMode::Spherical,
        world: Mat4::IDENTITY.to_cols_array_2d(),
        world_space: true,
    }];
    scene.decals = e[21..26]
        .iter()
        .map(|&ent| ExtractedDecal {
            entity: ent,
            material: 10,
            layer: 0,
            normal_fade: 0.25,
            opacity: 0.8,
            world: Mat4::IDENTITY.to_cols_array_2d(),
        })
        .collect();
    let meshes: Vec<_> = e[..20]
        .iter()
        .enumerate()
        .map(|(i, &ent)| mesh(ent, CUBE, Mat4::from_translation(Vec3::new(0.0, 0.0, i as f32 * 0.2 - 2.0))))
        .collect();
    let camera = camera(Vec3::new(0.0, 0.0, 10.0));
    let mut scratch = PrepareScratch::default();
    let mut frame = || {
        let view = prepare_view(&camera, &meshes, &scene, &mut scratch).unwrap();
        assert_eq!(view.particle_instances.len(), 100);
        assert_eq!(view.decal_instances.len(), 5);
        scratch.recycle(view);
    };
    frame();
    let warm = ALLOCATIONS.with(Cell::get);
    for _ in 0..10 {
        frame();
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), warm);

    // Steady-state particle emitter stepping allocates nothing once warm.
    let mut emitter = ParticleEmitter::default();
    emitter.max_particles = 64;
    emitter.rate = 30.0;
    emitter.lifetime = [0.5, 0.5];
    for _ in 0..60 {
        emitter.step(1.0 / 60.0, Mat4::IDENTITY);
    }
    let warm_em = ALLOCATIONS.with(Cell::get);
    for _ in 0..60 {
        emitter.step(1.0 / 60.0, Mat4::IDENTITY);
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), warm_em);
}

#[test]
fn warm_viewmodel_and_particles_prepare_without_allocating() {
    use efeengine_render3d::contract::{
        BillboardMode, BlendMode, ExtractedEmitter, MaterialAsset, ParticleSnapshot, PublishedMaterial, ViewmodelSettings,
    };

    let e = entities(12);
    let mut scene = scene();
    let mut assets = (*scene.assets).clone();
    let alpha = MaterialAsset { base_color: [1.0, 0.5, 0.2, 0.5], unlit: true, blend: BlendMode::Alpha, ..MaterialAsset::default() };
    assets.materials.insert(10, std::sync::Arc::new(PublishedMaterial { revision: 1, material: alpha, images: Vec::new() }));
    scene.assets = std::sync::Arc::new(assets);
    scene.overrides = vec![(e[1], efeengine_render3d::MaterialHandle { id: 10 })];
    let mut vm_ids = vec![e[0], e[1], e[2]];
    vm_ids.sort_by_key(|ent| ent.id());
    scene.viewmodels = vm_ids;
    scene.particle_pool = vec![ParticleSnapshot { pos: [0.0, 0.0, 0.0], size: 0.5, color: [1.0; 4], roll: 0.0 }; 10];
    scene.particle_emitters = vec![ExtractedEmitter {
        entity: e[2],
        first: 0,
        count: 10,
        material: 0,
        blend: BlendMode::Alpha,
        billboard: BillboardMode::Spherical,
        world: Mat4::IDENTITY.to_cols_array_2d(),
        world_space: true,
    }];
    scene.settings.viewmodel = ViewmodelSettings { fov_y: Some(1.1), ..Default::default() };
    let meshes = vec![
        mesh(e[0], CUBE, Mat4::from_translation(Vec3::new(0.0, 0.0, -1.0))),
        mesh(e[1], CUBE, Mat4::from_translation(Vec3::new(0.2, 0.0, -1.0))),
        mesh(e[3], CUBE, Mat4::from_translation(Vec3::new(-1.0, 0.0, -2.0))),
    ];
    let camera = camera(Vec3::new(0.0, 0.0, 5.0));
    let mut scratch = PrepareScratch::default();
    let frame = |scene: &efeengine_render3d::contract::Scene3DFrame, scratch: &mut PrepareScratch| {
        let view = prepare_view(&camera, &meshes, scene, scratch).unwrap();
        assert!(view.viewmodel.is_some());
        scratch.recycle(view);
    };
    // Warm one toggle-off cycle too (moving those entities to world grows world vecs once),
    // then confirm toggling off and back on makes zero allocations.
    let saved = std::mem::take(&mut scene.viewmodels);
    let view_off = prepare_view(&camera, &meshes, &scene, &mut scratch).unwrap();
    assert!(view_off.viewmodel.is_none());
    scratch.recycle(view_off);
    scene.viewmodels = saved;
    frame(&scene, &mut scratch);

    let warm = ALLOCATIONS.with(Cell::get);
    for _ in 0..10 {
        frame(&scene, &mut scratch);
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), warm);

    let saved = std::mem::take(&mut scene.viewmodels);
    let view_off = prepare_view(&camera, &meshes, &scene, &mut scratch).unwrap();
    assert!(view_off.viewmodel.is_none());
    scratch.recycle(view_off);
    scene.viewmodels = saved;
    frame(&scene, &mut scratch);
    assert_eq!(ALLOCATIONS.with(Cell::get), warm);
}
