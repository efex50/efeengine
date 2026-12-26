//! Unlit drawing: colours, depth, texture coordinates, alpha test, the pass after this one.

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::render::{CameraView, Frame2D, Image, Renderer2D, SpriteInstance, SpriteRenderer, Target, TextureChanges};
use efeengine_render3d::contract::{Geometry, MaterialAsset, Sphere, Vertex};
use efeengine_render3d::fixtures;

use crate::cpu::encode;
use crate::harness::{Device, assert_near};
use crate::scene::{Scene, model, nearest, quad, renderer, unlit};

const SIZE: (u32, u32) = (320, 240);

fn linear(c: [f64; 3]) -> [u8; 3] {
    encode(c.into())
}

pub fn unlit_swatches(device: &Device) {
    // factor, expected linear colour; above 1 clips: no tone curve on unlit materials
    let swatches: [([f32; 4], [f64; 3]); 6] = [
        ([0.18, 0.18, 0.18, 1.0], [0.18; 3]),
        ([0.5, 0.25, 0.75, 1.0], [0.5, 0.25, 0.75]),
        ([0.0, 0.0, 0.0, 1.0], [0.0; 3]),
        ([1.0, 1.0, 1.0, 1.0], [1.0; 3]),
        ([2.0, 0.04, 4.0, 1.0], [1.0, 0.04, 1.0]),
        // on top of the mid-grey sRGB texture
        ([0.5, 0.5, 0.5, 1.0], [0.5 * 0.215_86; 3]),
    ];
    let mut materials: Vec<MaterialAsset> = swatches.iter().map(|&(c, _)| unlit(c)).collect();
    materials[5].base_image = nearest(0);
    let mut scene = Scene::front(SIZE, 4.0);
    scene.clear = [0.18, 0.5, 0.0, 1.0];
    // lights and ambient must not touch unlit colours
    scene.directional(Vec3::NEG_Z, [1.0; 3], 3.0);
    scene.ambient(0.5);
    scene.add(1, model(vec![quad()], materials, vec![Image::solid(2, 2, [128, 128, 128, 255])]));
    let at = |i: usize| Vec3::new((i % 3) as f32 - 1.0, 0.5 - (i / 3) as f32, 0.0);
    for i in 0..swatches.len() {
        scene.draw(1, 0, i as u32, &[Mat4::from_translation(at(i)) * Mat4::from_scale(Vec3::splat(0.6))]);
    }
    let px = scene.render(device);
    for (i, (_, want)) in swatches.iter().enumerate() {
        let (x, y) = scene.pixel(at(i), SIZE);
        assert_near(px.at(x, y), linear(*want), 1, &format!("swatch {i}"));
    }
    assert_near(px.at(2, 2), linear([0.18, 0.5, 0.0]), 1, "clear colour");
}

/// Two triangles that pass through each other.
fn triangles() -> [[Vec3; 3]; 2] {
    [
        [Vec3::new(-0.9, -0.7, -0.4), Vec3::new(0.9, -0.1, 0.4), Vec3::new(-0.6, 0.8, -0.2)],
        [Vec3::new(0.9, -0.8, -0.4), Vec3::new(0.7, 0.8, -0.1), Vec3::new(-0.9, 0.0, 0.5)],
    ]
}

/// Distance along the ray, if it passes through the triangle.
fn hit((origin, dir): (Vec3, Vec3), [a, b, c]: [Vec3; 3]) -> Option<f32> {
    let n = (b - a).cross(c - a);
    let t = (a - origin).dot(n) / dir.dot(n);
    let p = origin + dir * t;
    let inside = [(a, b), (b, c), (c, a)].iter().all(|&(u, v)| (v - u).cross(p - u).dot(n) >= 0.0);
    (inside && t > 0.0).then_some(t)
}

pub fn crossing(size: (u32, u32), angle: f32, reversed: bool) -> Scene {
    let eye = Vec3::new(angle.sin() * 3.0, 0.6, angle.cos() * 3.0);
    let mut scene = Scene::new(size, eye, Vec3::ZERO);
    let geometries = triangles()
        .map(|points| {
            let vertices: Vec<Vertex> = points.iter().map(|p| Vertex { position: p.to_array(), ..Vertex::default() }).collect();
            let bounds = Sphere::of(&vertices);
            Geometry { vertices, indices: vec![0, 1, 2], bounds, skin: Vec::new() }
        })
        .to_vec();
    let materials = vec![
        MaterialAsset { double_sided: true, ..unlit([1.0, 0.0, 0.0, 1.0]) },
        MaterialAsset { double_sided: true, ..unlit([0.0, 1.0, 0.0, 1.0]) },
    ];
    scene.add(1, model(geometries, materials, Vec::new()));
    let order = if reversed { [1, 0] } else { [0, 1] };
    for i in order {
        scene.draw(1, i, i, &[Mat4::IDENTITY]);
    }
    scene
}

/// The colour a pixel of [`crossing`] has, unless it is close to an edge.
pub fn nearest_triangle(scene: &Scene, (x, y): (u32, u32), size: (u32, u32)) -> Option<[u8; 3]> {
    let at = |x, y| {
        let ray = scene.ray((x, y), size);
        let hits = triangles().map(|t| hit(ray, t));
        match hits {
            [Some(a), Some(b)] => Some(usize::from(b < a)),
            [Some(_), None] => Some(0),
            [None, Some(_)] => Some(1),
            [None, None] => None,
        }
    };
    let here = at(x, y);
    let steady = [(x - 2, y), (x + 2, y), (x, y - 2), (x, y + 2)].iter().all(|&(x, y)| at(x, y) == here);
    let color = match here {
        Some(0) => [255, 0, 0],
        Some(_) => [0, 255, 0],
        None => [0, 0, 0],
    };
    steady.then_some(color)
}

pub fn crossing_triangles(device: &Device) {
    let mut seen = [0u32; 2];
    for step in 0..8 {
        let angle = step as f32 * std::f32::consts::FRAC_PI_4;
        let scene = crossing(SIZE, angle, false);
        let px = scene.render(device);
        // the order may only show where the depths tie, on the line the two cross in
        let other = crossing(SIZE, angle, true).render(device);
        let differ: Vec<(u32, u32)> =
            (0..SIZE.0 * SIZE.1).map(|i| (i % SIZE.0, i / SIZE.0)).filter(|&(x, y)| px.at(x, y) != other.at(x, y)).collect();
        println!("measured crossing, angle {step}: {} pixels depend on the order", differ.len());
        assert!(differ.len() <= 4, "angle {step}: {differ:?}");
        assert!(differ.iter().all(|&p| nearest_triangle(&scene, p, SIZE).is_none()), "angle {step}: {differ:?}");
        for y in (10..SIZE.1 - 10).step_by(6) {
            for x in (10..SIZE.0 - 10).step_by(6) {
                if let Some(want) = nearest_triangle(&scene, (x, y), SIZE) {
                    assert_near(px.at(x, y), want, 0, &format!("angle {step}, pixel {x},{y}"));
                    seen[0] += u32::from(want[0] == 255);
                    seen[1] += u32::from(want[1] == 255);
                }
            }
        }
    }
    assert!(seen[0] > 200 && seen[1] > 200, "both triangles are in front somewhere: {seen:?}");
}

pub fn uv_orientation(device: &Device) {
    let mut scene = Scene::front(SIZE, 2.5);
    let material = MaterialAsset { base_image: nearest(0), ..unlit([1.0; 4]) };
    scene.add(1, model(vec![fixtures::cube()], vec![material], vec![fixtures::test_image()]));
    scene.draw(1, 0, 0, &[Mat4::IDENTITY]);
    let px = scene.render(device);
    px.save("uv", device);
    // texel (x, y) of the 8x8 image on the front face of the unit cube
    let texel = |x: f32, y: f32| Vec3::new((x + 0.5) / 8.0 - 0.5, 0.5 - (y + 0.5) / 8.0, 0.5);
    for (x, y, want) in [
        (1.0, 1.0, [255, 0, 0]),
        (6.0, 1.0, [0, 255, 0]),
        (1.0, 6.0, [0, 0, 255]),
        (6.0, 6.0, [255, 255, 255]),
        (1.0, 0.0, [0, 0, 0]),
        (0.0, 0.0, [255, 0, 0]),
        (2.0, 0.0, [255, 0, 0]),
    ] {
        let (sx, sy) = scene.pixel(texel(x, y), SIZE);
        assert_near(px.at(sx, sy), want, 0, &format!("texel {x},{y}"));
    }
}

pub fn alpha_mask_edges(device: &Device) {
    // left texel just below the cutoff of 0.5, right texel just above
    let image = Image::new(2, 1, vec![255, 0, 0, 127, 255, 0, 0, 128]).unwrap();
    let mask = MaterialAsset { base_image: nearest(0), alpha_cutoff: Some(0.5), ..unlit([1.0; 4]) };
    let mut scene = Scene::front(SIZE, 2.0);
    scene.add(1, model(vec![quad()], vec![mask, unlit([0.0, 0.0, 1.0, 1.0])], vec![image]));
    // the masked quad first and in front: a discarded texel must not write depth
    scene.draw(1, 0, 0, &[Mat4::IDENTITY]);
    scene.draw(1, 0, 1, &[Mat4::from_translation(Vec3::NEG_Z) * Mat4::from_scale(Vec3::splat(3.0))]);
    let px = scene.render(device);
    let (cx, cy) = scene.pixel(Vec3::ZERO, SIZE);
    for x in [cx - 40, cx - 1] {
        assert_near(px.at(x, cy), [0, 0, 255], 0, &format!("discarded at {x}"));
    }
    for x in [cx, cx + 40] {
        assert_near(px.at(x, cy), [255, 0, 0], 0, &format!("kept at {x}"));
    }
}

pub fn sprites_on_top(device: &Device) {
    let canvas = device.canvas(0, SIZE);
    let mut scene = Scene::front(SIZE, 2.0);
    scene.add(1, model(vec![quad()], vec![unlit([0.0, 1.0, 0.0, 1.0])], Vec::new()));
    scene.draw(1, 0, 0, &[Mat4::from_scale(Vec3::splat(5.0))]);
    scene.draw_with(&mut renderer(&canvas), &canvas);

    // one world unit per pixel
    let ortho = Mat4::from_scale(Vec3::new(2.0 / SIZE.0 as f32, 2.0 / SIZE.1 as f32, 1.0));
    let camera = CameraView {
        entity: efeengine_core::hecs::Entity::DANGLING,
        position: efeengine_core::glam::Vec2::ZERO,
        rotation: 0.0,
        zoom: 1.0,
        kind: 0,
        target: 0,
        near: 0.0,
        far: 1.0,
        fov_y: 0.0,
        clear_color: [1.0, 0.0, 1.0, 1.0],
        viewport: SIZE,
        view: Mat4::IDENTITY.to_cols_array_2d(),
        projection: ortho.to_cols_array_2d(),
        view_projection: ortho.to_cols_array_2d(),
    };
    let sprite = SpriteInstance {
        entity: camera.entity,
        world: Mat4::IDENTITY.to_cols_array_2d(),
        size: [60.0, 60.0],
        uv_min: [0.0; 2],
        uv_max: [1.0; 2],
        color: [1.0, 0.0, 0.0, 1.0],
        texture: efeengine_core::prelude::TextureHandle::default(),
        layer: 0,
        flip: 0,
    };
    let frame = Frame2D { camera: Some(camera), sprites: vec![sprite], ..Frame2D::default() };
    let mut sprites = SpriteRenderer::new();
    sprites.init(&canvas.gpu());
    sprites.render(&canvas.gpu(), &Target { view: &canvas.view, clear: false }, &frame, &TextureChanges::default());
    let px = canvas.read();
    px.save("sprite-over-3d", device);
    assert_near(px.at(SIZE.0 / 2, SIZE.1 / 2), [255, 0, 0], 0, "the sprite");
    assert_near(px.at(SIZE.0 / 2 + 60, SIZE.1 / 2), [0, 255, 0], 0, "the mesh beside it, not cleared again");
}
