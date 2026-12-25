//! Frame time of the renderer alone (preparation not included): 10,000 instanced PBR cubes.
//! `cargo test --release -p efeengine-render3d --test gpu -- --ignored --nocapture`

use std::time::Instant;

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::render::Target;
use efeengine_core::wgpu;
use efeengine_render3d::contract::MaterialAsset;
use efeengine_render3d::{ForwardRenderer, PrepareScratch, fixtures, prepare_view};

use crate::harness::Device;
use crate::rig::Rig;
use crate::scene::{Scene, model, renderer};

pub fn ten_thousand_cubes(device: &Device) {
    const SIZE: (u32, u32) = (1280, 720);
    const FRAMES: u32 = 200;
    let cubes: Vec<Mat4> = (0..10_000)
        .map(|i| {
            let at = |k: i32| (k - 50) as f32 * 0.5;
            Mat4::from_translation(Vec3::new(at(i % 100), at(i / 100), 0.0)) * Mat4::from_scale(Vec3::splat(0.35))
        })
        .collect();
    for lights in [1, 16] {
        let mut scene = Scene::front(SIZE, 45.0);
        scene.ambient(0.03);
        scene.directional(Vec3::new(-0.4, -0.5, -0.75), [1.0; 3], 3.0);
        for i in 1..lights {
            scene.point(Vec3::new(i as f32 * 3.0 - 24.0, 0.0, 2.0), 12.0, [0.6, 0.7, 1.0], 20.0);
        }
        let material = MaterialAsset { metallic: 0.2, roughness: 0.5, ..MaterialAsset::default() };
        scene.add(1, model(vec![fixtures::cube()], vec![material], Vec::new()));
        scene.draw(1, 0, 0, &cubes);
        let canvas = device.canvas(0, SIZE);
        let mut r = renderer(&canvas);
        let frame = |r: &mut _| {
            let start = Instant::now();
            scene.draw_with(r, &canvas);
            let recorded = start.elapsed();
            device.handle.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            (recorded, start.elapsed())
        };
        for _ in 0..10 {
            frame(&mut r);
        }
        let mut times: Vec<_> = (0..FRAMES).map(|_| frame(&mut r)).collect();
        assert_eq!(r.diagnostics().stats(0).map(|s| (s.draw_calls, s.instances)), Some((1, 10_000)));
        times.sort_by_key(|t| t.1);
        let (recorded, total) = times[FRAMES as usize / 2];
        println!(
            "measured 10000 cubes, {lights} lights, {}x{}: median {total:?} per frame, of which {recorded:?} on the CPU before submission returns",
            SIZE.0, SIZE.1
        );
        canvas.read().save(&format!("cubes-{lights}-lights"), device);
    }
}

/// The same cubes through preparation, without and with the shadow pass: all of them cast and
/// receive.
pub fn ten_thousand_cubes_shadows(device: &Device) {
    const SIZE: (u32, u32) = (1280, 720);
    const FRAMES: u32 = 200;
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 45.0), Vec3::ZERO);
    rig.size = SIZE;
    rig.camera = crate::rig::camera(rig.camera.entity, Vec3::new(0.0, 0.0, 45.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    rig.scene.settings.shadows.distance = 60.0;
    let material = MaterialAsset { metallic: 0.2, roughness: 0.5, ..MaterialAsset::default() };
    rig.model(1, fixtures::cube(), material, Vec::new());
    for i in 0..10_000 {
        let at = |k: i32| (k - 50) as f32 * 0.5;
        let position = Vec3::new(at(i % 100), at(i / 100), (i % 7) as f32 * 0.4);
        rig.place(1, Mat4::from_translation(position) * Mat4::from_scale(Vec3::splat(0.35)));
    }
    rig.sun(Vec3::new(-0.4, -0.5, -0.75), 3.0, false);
    for shadows in [false, true] {
        rig.scene.shadow_light = shadows.then(|| rig.scene.lights[0].entity);
        let canvas = device.canvas(0, SIZE);
        let mut r = renderer(&canvas);
        let mut scratch = PrepareScratch::default();
        let mut frame = |r: &mut ForwardRenderer| {
            let start = Instant::now();
            let view = prepare_view(&rig.camera, &rig.meshes, &rig.scene, &mut scratch).unwrap();
            let prepared = start.elapsed();
            r.draw(&canvas.gpu(), &Target { view: &canvas.view, clear: true }, [0.0; 4], &rig.scene, &view);
            device.handle.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let total = start.elapsed();
            scratch.recycle(view);
            (prepared, total.saturating_sub(prepared))
        };
        for _ in 0..10 {
            frame(&mut r);
        }
        let mut times: Vec<_> = (0..FRAMES).map(|_| frame(&mut r)).collect();
        let stats = r.diagnostics().stats(0).unwrap();
        assert_eq!(stats.shadow_instances, if shadows { 10_000 } else { 0 });
        times.sort_by_key(|t| t.1);
        let drawn = times[FRAMES as usize / 2].1;
        times.sort_by_key(|t| t.0);
        println!(
            "measured 10000 cubes, shadows {shadows}, {}x{}: median {:?} to prepare, {drawn:?} to draw and finish, {} seen",
            SIZE.0,
            SIZE.1,
            times[FRAMES as usize / 2].0,
            stats.instances
        );
        canvas.read().save(&format!("cubes-shadows-{shadows}"), device);
    }
}
