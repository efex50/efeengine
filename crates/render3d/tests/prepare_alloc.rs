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
