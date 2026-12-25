//! Targets, windows, errors, caches and devices.

use std::sync::Arc;

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::render::{Frame3D, Image, Renderer3D, Target, TextureChanges};
use efeengine_render3d::contract::{MaterialAsset, ModelNode, ModelPart, PublishedModel, Scene3DFrame};
use efeengine_render3d::{ForwardRenderer, Render3DStatus};

use crate::harness::{Canvas, Device, assert_near};
use crate::images::{crossing, nearest_triangle};
use crate::scene::{Scene, model, nearest, quad, renderer, renderer as scene_renderer, unlit};

/// A full-window quad in one colour, from a model with that id.
fn filled(size: (u32, u32), id: u32, color: [f32; 4]) -> Scene {
    let mut scene = Scene::front(size, 2.0);
    scene.add(id, model(vec![quad()], vec![unlit(color)], Vec::new()));
    scene.draw(id, 0, 0, &[Mat4::from_scale(Vec3::splat(5.0))]);
    scene
}

fn centre(canvas: &Canvas<'_>) -> [u8; 3] {
    canvas.read().at(canvas.size.0 / 2, canvas.size.1 / 2)
}

pub fn resizing(device: &Device) {
    let mut r = renderer(&device.canvas(0, (8, 8)));
    for size in [(200, 150), (320, 200), (200, 150)] {
        let canvas = device.canvas(0, size);
        r.resize(&canvas.gpu());
        // without the resize call too: the size alone must do it
        let other = device.canvas(0, (size.0 + 40, size.1 + 8));
        for canvas in [&canvas, &other] {
            let scene = crossing(canvas.size, 0.4, false);
            scene.draw_with(&mut r, canvas);
            let px = canvas.read();
            let mut checked = 0;
            for y in (10..canvas.size.1 - 10).step_by(7) {
                for x in (10..canvas.size.0 - 10).step_by(7) {
                    if let Some(want) = nearest_triangle(&scene, (x, y), canvas.size) {
                        assert_near(px.at(x, y), want, 0, &format!("{:?}, pixel {x},{y}", canvas.size));
                        checked += 1;
                    }
                }
            }
            assert!(checked > 200);
        }
    }
    assert_eq!(r.residency().targets, 1);
    assert_eq!(r.diagnostics().status(), Render3DStatus::Ready);
}

pub fn two_windows(device: &Device) {
    let (main, second) = (device.canvas(0, (160, 120)), device.canvas(3, (96, 96)));
    let mut r = renderer(&main);
    let mut red = filled(main.size, 1, [1.0, 0.0, 0.0, 1.0]);
    let mut green = filled(second.size, 2, [0.0, 1.0, 0.0, 1.0]);
    // one snapshot for both, as in a frame
    let assets = Arc::make_mut(&mut red.frame.assets);
    assets.models.extend(green.frame.assets.models.clone());
    green.frame.assets = red.frame.assets.clone();
    red.frame.live_windows = vec![0, 3];
    green.frame.live_windows = vec![0, 3];
    red.draw_with(&mut r, &main);
    green.draw_with(&mut r, &second);
    assert_eq!(centre(&main), [255, 0, 0]);
    assert_eq!(centre(&second), [0, 255, 0]);
    assert_eq!(r.residency().targets, 2);
    assert_eq!(r.diagnostics().stats(3).map(|s| (s.draw_calls, s.instances)), Some((1, 1)));
    // the second window closes
    red.frame.live_windows = vec![0];
    red.draw_with(&mut r, &main);
    assert_eq!(r.residency().targets, 1);
}

pub fn errors_still_clear(device: &Device) {
    let canvas = device.canvas(0, (64, 64));
    let grey = [0.18, 0.18, 0.18, 1.0];
    let paint = |r: &mut ForwardRenderer| {
        let mut scene = filled(canvas.size, 1, [1.0, 0.0, 0.0, 1.0]);
        scene.clear = [0.0, 0.0, 1.0, 1.0];
        scene.draw_with(r, &canvas);
    };
    let mut r = renderer(&canvas);

    for limit_instances in [false, true] {
        paint(&mut r);
        let mut scene = filled(canvas.size, 2, [0.0, 1.0, 0.0, 1.0]);
        scene.clear = grey;
        if limit_instances {
            scene.frame.settings.max_instance_bytes = 16;
        } else {
            scene.frame.settings.max_gpu_bytes = 16;
        }
        scene.draw_with(&mut r, &canvas);
        assert_near(centre(&canvas), [118; 3], 1, "cleared although nothing fitted the budget");
        let status = r.diagnostics().status();
        assert!(matches!(&status, Render3DStatus::Failed(e) if e.contains("budget")), "{status:?}");
        assert_eq!(r.diagnostics().stats(0).map(|s| s.draw_calls), Some(0));
    }
    paint(&mut r);
    assert_eq!(centre(&canvas), [255, 0, 0]);
    assert_eq!(r.diagnostics().status(), Render3DStatus::Ready);

    // a batch whose assets are gone is counted, not drawn
    let mut scene = filled(canvas.size, 1, [1.0; 4]);
    scene.clear = grey;
    scene.frame.assets = Arc::default();
    scene.draw_with(&mut r, &canvas);
    assert_near(centre(&canvas), [118; 3], 1, "nothing to draw");
    assert_eq!(r.diagnostics().stats(0).map(|s| (s.missing_assets, s.draw_calls)), Some((1, 0)));

    // the trait's entry point: no payload, then an empty scene, then before `init`
    let camera = efeengine_core::render::CameraView {
        entity: efeengine_core::hecs::Entity::DANGLING,
        position: efeengine_core::glam::Vec2::ZERO,
        rotation: 0.0,
        zoom: 1.0,
        kind: 1,
        target: 0,
        near: 0.1,
        far: 10.0,
        fov_y: 1.0,
        clear_color: grey,
        viewport: canvas.size,
        view: Mat4::IDENTITY.to_cols_array_2d(),
        projection: Mat4::IDENTITY.to_cols_array_2d(),
        view_projection: Mat4::IDENTITY.to_cols_array_2d(),
    };
    let mut frame = Frame3D { camera: Some(camera), ..Frame3D::default() };
    let mut blank = ForwardRenderer::new(Default::default());
    let target = || Target { view: &canvas.view, clear: true };
    for (i, renderer) in [&mut r, &mut blank].into_iter().enumerate() {
        for payload in [false, true] {
            paint(&mut scene_renderer(&canvas));
            frame.data = payload.then(|| Arc::new(Scene3DFrame::default()) as _);
            renderer.render(&canvas.gpu(), &target(), &frame, &TextureChanges::default());
            assert_near(centre(&canvas), [118; 3], 1, &format!("renderer {i}, payload {payload}"));
        }
    }
    assert!(matches!(blank.diagnostics().status(), Render3DStatus::Failed(_) | Render3DStatus::Pending));
}

fn textured(size: (u32, u32), id: u32) -> Scene {
    let mut scene = Scene::front(size, 2.0);
    // the same pixels as colour and as data
    let material = MaterialAsset { base_image: nearest(0), mr_image: nearest(0), ..unlit([1.0; 4]) };
    scene.add(id, model(vec![quad()], vec![material], vec![Image::solid(16, 16, [128, 128, 128, 255])]));
    scene.draw(id, 0, 0, &[Mat4::from_scale(Vec3::splat(5.0))]);
    scene
}

pub fn caches_follow_the_snapshot(device: &Device) {
    let canvas = device.canvas(0, (64, 64));
    let mut r = renderer(&canvas);
    let mut scene = textured(canvas.size, 1);
    scene.draw_with(&mut r, &canvas);
    assert_eq!(centre(&canvas), [128; 3]);
    let uploaded = |r: &ForwardRenderer| r.diagnostics().stats(0).unwrap().uploaded_bytes;
    let first = uploaded(&r);
    let one = r.residency();
    let geometry = 4 * 48 + 6 * 4;
    let expected_textures = if cfg!(feature = "pbr") { 2 } else { 1 };
    assert_eq!(
        (one.geometries, one.textures, one.materials, one.bytes),
        (1, expected_textures, 1, geometry + expected_textures as u64 * 1024)
    );
    scene.draw_with(&mut r, &canvas);
    assert_eq!(uploaded(&r), 112 + 960, "only the instance and the view the second time");
    assert!(first > uploaded(&r) + one.bytes);

    // a new revision replaces the old one
    let published = scene.frame.assets.models[&1].model.clone();
    Arc::make_mut(&mut scene.frame.assets).models.insert(1, Arc::new(PublishedModel::new(2, published)));
    scene.view.batches[0].geometry.revision = 2;
    scene.view.batches[0].material.revision = 2;
    scene.draw_with(&mut r, &canvas);
    assert_eq!(centre(&canvas), [128; 3]);
    assert_eq!(r.residency(), one);

    // under a budget that holds one model, the other one goes
    let mut both = textured(canvas.size, 1);
    let mut other = textured(canvas.size, 2);
    let assets = Arc::make_mut(&mut both.frame.assets);
    assets.models.extend(other.frame.assets.models.clone());
    other.frame.assets = both.frame.assets.clone();
    both.frame.settings.max_gpu_bytes = one.bytes;
    other.frame.settings.max_gpu_bytes = one.bytes;
    for scene in [&both, &other, &both, &other] {
        scene.draw_with(&mut r, &canvas);
        assert_eq!(centre(&canvas), [128; 3]);
        let now = r.residency();
        assert!(now.bytes <= one.bytes && now.materials == 1, "{now:?}");
    }
    assert_eq!(r.diagnostics().status(), Render3DStatus::Ready);

    // nothing left in the snapshot, nothing left on the device
    let mut empty = Scene::front(canvas.size, 2.0);
    empty.frame.assets = Arc::default();
    empty.draw_with(&mut r, &canvas);
    let now = r.residency();
    assert_eq!((now.geometries, now.textures, now.materials, now.bytes), (0, 0, 0, 0));
}

pub fn instances_grow(device: &Device) {
    let canvas = device.canvas(0, (200, 200));
    let mut r = renderer(&canvas);
    let grid = |n: u32| {
        let mut scene = Scene::front(canvas.size, 2.0);
        scene.add(1, model(vec![quad()], vec![unlit([1.0, 0.0, 0.0, 1.0]), unlit([0.0, 1.0, 0.0, 1.0])], Vec::new()));
        // the view is 1.69 across at the origin
        let cell = 1.6 / n as f32;
        let place = move |i: u32| {
            let at = |k: u32| (k as f32 + 0.5) * cell - 0.8;
            Mat4::from_translation(Vec3::new(at(i % n), at(i / n), 0.0)) * Mat4::from_scale(Vec3::splat(cell * 0.6))
        };
        // two slices of one buffer: the even and the odd cells
        for odd in 0..2 {
            let transforms: Vec<Mat4> = (0..n * n).filter(|i| (i % n + i / n) % 2 == odd).map(place).collect();
            scene.draw(1, 0, odd, &transforms);
        }
        (scene, place)
    };
    let mut capacities = Vec::new();
    for n in [2, 12, 20, 2] {
        let (scene, place) = grid(n);
        scene.draw_with(&mut r, &canvas);
        let px = canvas.read();
        for i in 0..n * n {
            let (x, y) = scene.pixel(place(i).w_axis.truncate(), canvas.size);
            let want = if (i % n + i / n) % 2 == 0 { [255, 0, 0] } else { [0, 255, 0] };
            assert_near(px.at(x, y), want, 0, &format!("{n}x{n}, cell {i}"));
        }
        assert_eq!(r.diagnostics().stats(0).map(|s| (s.draw_calls, s.instances)), Some((2, n * n)));
        capacities.push(r.residency().instance_capacity);
    }
    assert_eq!(capacities, [64 * 112, 144 * 112, 400 * 112, 400 * 112]);
}

pub fn device_recreation(device: &Device) {
    let canvas = device.canvas(0, (64, 64));
    let mut r = renderer(&canvas);
    let scene = filled(canvas.size, 1, [1.0, 0.0, 0.0, 1.0]);
    scene.draw_with(&mut r, &canvas);
    assert_eq!(centre(&canvas), [255, 0, 0]);

    let fresh = Device::new().expect("a second device");
    let canvas = fresh.canvas(0, (64, 64));
    r.init(&canvas.gpu());
    assert_eq!(r.residency().geometries, 0);
    scene.draw_with(&mut r, &canvas);
    assert_eq!(centre(&canvas), [255, 0, 0]);
    assert_eq!(r.diagnostics().status(), Render3DStatus::Ready);
}

/// `render` gives the view's buffers back to the preparation, so a warm frame reuses them.
pub fn warm_frames_reuse_the_view(device: &Device) {
    use efeengine_core::prelude::{Camera, MeshHandle};
    use efeengine_core::render::{CameraView, MeshInstance, camera_matrices_3d};

    let canvas = device.canvas(0, (64, 64));
    let mut r = renderer(&canvas);
    let camera = Camera::perspective_3d();
    let eye = efeengine_core::glam::Affine3A::from_translation(Vec3::Z * 3.0);
    let (view, projection) = camera_matrices_3d(&camera, eye, canvas.size).unwrap();
    let mut world = efeengine_core::hecs::World::new();
    let entity = world.spawn(());
    let mut scene = Scene3DFrame::default();
    let mut cube = model(vec![efeengine_render3d::fixtures::cube()], vec![unlit([1.0; 4])], Vec::new());
    cube.nodes = vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }];
    cube.parts = vec![ModelPart { node: 0, geometry: 0, material: 0 }];
    Arc::make_mut(&mut scene.assets).models.insert(1, Arc::new(PublishedModel::new(1, cube)));
    let frame = Frame3D {
        camera: Some(CameraView {
            entity,
            position: efeengine_core::glam::Vec2::ZERO,
            rotation: 0.0,
            zoom: 1.0,
            kind: camera.kind,
            target: 0,
            near: camera.near,
            far: camera.far,
            fov_y: camera.fov_y,
            clear_color: camera.clear_color,
            viewport: canvas.size,
            view: view.to_cols_array_2d(),
            projection: projection.to_cols_array_2d(),
            view_projection: (projection * view).to_cols_array_2d(),
        }),
        meshes: vec![MeshInstance { entity, mesh: MeshHandle { id: 1 }, world: Mat4::IDENTITY.to_cols_array_2d() }],
        data: Some(Arc::new(scene)),
        ..Frame3D::default()
    };
    let target = Target { view: &canvas.view, clear: true };
    r.render(&canvas.gpu(), &target, &frame, &TextureChanges::default());
    let warm = r.scratch_capacity();
    assert!(warm > 0, "the view was not recycled");
    r.render(&canvas.gpu(), &target, &frame, &TextureChanges::default());
    assert_eq!(r.scratch_capacity(), warm);
    assert_eq!(r.diagnostics().stats(0).map(|s| s.instances), Some(1));
}
