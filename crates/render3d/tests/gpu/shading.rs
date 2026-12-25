//! Lit materials against the CPU reference.

use efeengine_core::glam::{Mat4, Quat, Vec3};
use efeengine_core::render::Image;
use efeengine_render3d::contract::MaterialAsset;
use efeengine_render3d::fixtures;

use crate::cpu::{Difference, Surface, shade};
use crate::harness::{Device, Pixels, assert_near};
use crate::scene::{Scene, model, nearest, quad};

const SIZE: (u32, u32) = (320, 240);

/// The normals of the quadrants of [`normal_image`], as stored bytes: tilted towards +U, up in
/// the image, -U and down.
const TILTS: [[u8; 3]; 4] = [[204, 128, 230], [128, 204, 230], [51, 128, 230], [128, 51, 230]];

/// Quadrants in reading order.
fn normal_image() -> Image {
    let rgba = TILTS.iter().flat_map(|t| [t[0], t[1], t[2], 255]).collect();
    Image::new(2, 2, rgba).unwrap()
}

fn mapped() -> MaterialAsset {
    MaterialAsset { base_color: [0.8, 0.6, 0.4, 1.0], metallic: 0.2, roughness: 0.6, normal_image: nearest(0), ..MaterialAsset::default() }
}

/// What the middle of each quadrant of a normal-mapped [`quad`] under `transform` should show,
/// derived from the transformed surface itself: +U and image-up are where the plane's x and y
/// go. `back`: the far side of a double-sided quad.
fn check_quadrants(scene: &Scene, px: &Pixels, transform: Mat4, normal_scale: f32, back: bool, difference: &mut Difference) {
    let (u, up) = (transform.transform_vector3(Vec3::X), transform.transform_vector3(Vec3::Y));
    let mut normal = u.cross(up).normalize();
    // a mirrored transform keeps the front face on the side the local +Z went to
    normal *= transform.determinant().signum();
    let t = (u - normal * normal.dot(u)).normalize();
    let b = (up - normal * normal.dot(up) - t * t.dot(up)).normalize();
    let material = mapped();
    for (i, tilt) in TILTS.iter().enumerate() {
        let local = Vec3::new(if i % 2 == 0 { -0.25 } else { 0.25 }, if i < 2 { 0.25 } else { -0.25 }, 0.0);
        let world = transform.transform_point3(local);
        let m = Vec3::from_array(tilt.map(|c| f32::from(c) / 255.0 * 2.0 - 1.0));
        let mut n = (t * m.x * normal_scale + b * m.y * normal_scale + normal * m.z).normalize();
        if back {
            n = -n;
        }
        let want = shade(
            &scene.view.uniform,
            &Surface { base: [0.8, 0.6, 0.4], metallic: material.metallic, roughness: material.roughness, normal: n, world },
        );
        let (x, y) = scene.pixel(world, px.size);
        difference.add(px.at(x, y), want);
    }
}

fn lit_scene() -> Scene {
    let mut scene = Scene::front(SIZE, 4.0);
    scene.ambient(0.03);
    scene.directional(Vec3::new(-0.6, -0.4, -0.7), [1.0; 3], 3.0);
    scene.point(Vec3::new(0.8, -0.3, 1.2), 6.0, [1.0, 0.8, 0.6], 3.0);
    scene
}

pub fn normal_mapped_planes(device: &Device) {
    let mut scene = lit_scene();
    let normal_scale = 1.5;
    let material = MaterialAsset { normal_scale, ..mapped() };
    scene.add(1, model(vec![quad()], vec![material], vec![normal_image()]));
    let place = |x: f32, y: f32| Mat4::from_translation(Vec3::new(x, y, 0.0));
    let tilt = Mat4::from_quat(Quat::from_rotation_y(0.6) * Quat::from_rotation_x(-0.3));
    let scale = |x: f32, y: f32, z: f32| Mat4::from_scale(Vec3::new(x, y, z));
    let planes = [
        place(-1.1, 0.6),
        // non-uniform after the rotation: tangent and normal only stay right with the inverse
        // transpose and the orthogonalisation
        place(0.1, 0.6) * scale(1.3, 0.8, 0.4) * tilt,
        place(1.3, 0.6) * scale(-1.0, 1.0, 1.0),
        place(-1.1, -0.6) * scale(1.0, -1.0, 1.0),
        place(0.1, -0.6) * scale(-1.3, 0.8, 0.4) * tilt,
        place(1.3, -0.6) * Mat4::from_rotation_z(1.1),
    ];
    for plane in planes {
        scene.draw(1, 0, 0, &[plane]);
    }
    let px = scene.render(device);
    px.save("normal-mapped-planes", device);
    let mut difference = Difference::default();
    for plane in planes {
        check_quadrants(&scene, &px, plane, normal_scale, false, &mut difference);
    }
    difference.check("normal-mapped planes");
    // the map does something: the four quadrants of the first plane differ
    let quadrant = |x: f32, y: f32| {
        let (x, y) = scene.pixel(Vec3::new(-1.1 + x, 0.6 + y, 0.0), SIZE);
        px.at(x, y)
    };
    let seen = [quadrant(-0.25, 0.25), quadrant(0.25, 0.25), quadrant(-0.25, -0.25), quadrant(0.25, -0.25)];
    for (i, a) in seen.iter().enumerate() {
        assert!(seen[i + 1..].iter().all(|b| a != b), "quadrants look alike: {seen:?}");
    }
}

pub fn double_sided_faces(device: &Device) {
    // turned away from the camera, lights on the camera's side
    let away = Mat4::from_rotation_y(std::f32::consts::PI);
    let mut culled = lit_scene();
    culled.add(1, model(vec![quad()], vec![mapped()], vec![normal_image()]));
    culled.draw(1, 0, 0, &[away]);
    let (x, y) = culled.pixel(Vec3::new(0.2, 0.2, 0.0), SIZE);
    assert_near(culled.render(device).at(x, y), [0, 0, 0], 0, "a back face is culled");

    for transform in [away, away * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0))] {
        let mut scene = lit_scene();
        scene.add(1, model(vec![quad()], vec![MaterialAsset { double_sided: true, ..mapped() }], vec![normal_image()]));
        scene.draw(1, 0, 0, &[transform]);
        let px = scene.render(device);
        let mut difference = Difference::default();
        check_quadrants(&scene, &px, transform, 1.0, true, &mut difference);
        difference.check("double-sided back face");
    }
}

/// Compare every `step`th pixel of a sphere of radius 0.5 around `center`, away from its rim.
fn check_sphere(scene: &Scene, px: &Pixels, center: Vec3, surface: ([f32; 3], f32, f32), step: usize, difference: &mut Difference) {
    let (cx, cy) = scene.pixel(center, px.size);
    let reach = scene.pixel(center + Vec3::X * 0.5, px.size).0 - cx;
    for y in (cy - reach..=cy + reach).step_by(step) {
        for x in (cx - reach..=cx + reach).step_by(step) {
            let (origin, dir) = scene.ray((x, y), px.size);
            let oc = origin - center;
            let b = oc.dot(dir);
            let disc = b * b - (oc.length_squared() - 0.25);
            if disc <= 0.0 {
                continue;
            }
            let world = origin + dir * (-b - disc.sqrt());
            let normal = (world - center).normalize();
            if normal.dot(-dir) < 0.4 {
                continue;
            }
            let (base, metallic, roughness) = surface;
            let want = shade(&scene.view.uniform, &Surface { base, metallic, roughness, normal, world });
            difference.add(px.at(x, y), want);
        }
    }
}

pub fn spheres_under_lights(device: &Device) {
    // metallic, roughness; the last one takes both from a texture (green 128, blue 64), and its
    // base colour from the same pixels read as sRGB
    let texel = [255, 128, 64, 255];
    let srgb = |c: u8| ((f32::from(c) / 255.0 + 0.055) / 1.055).powf(2.4);
    let textured = ([1.0, srgb(128), srgb(64)], 64.0 / 255.0, 128.0 / 255.0);
    let surfaces = [([0.8, 0.2, 0.1], 0.0, 0.45), ([0.9, 0.7, 0.3], 1.0, 0.35), textured];
    let at = |i: usize| Vec3::new(i as f32 * 1.15 - 1.15, 0.0, 0.0);

    for (directional, point) in [(true, false), (false, true), (true, true)] {
        let mut scene = Scene::front(SIZE, 3.0);
        if directional {
            scene.directional(Vec3::new(-0.5, -0.6, -0.6), [1.0; 3], 3.0);
        }
        if point {
            scene.point(Vec3::new(0.3, 0.4, 1.3), 4.0, [0.6, 0.8, 1.0], 4.0);
        }
        let mut materials: Vec<MaterialAsset> = surfaces[..2]
            .iter()
            .map(|&(c, metallic, roughness)| MaterialAsset {
                base_color: [c[0], c[1], c[2], 1.0],
                metallic,
                roughness,
                ..MaterialAsset::default()
            })
            .collect();
        materials.push(MaterialAsset { base_image: nearest(0), mr_image: nearest(0), ..MaterialAsset::default() });
        let image = Image::new(1, 1, texel.to_vec()).unwrap();
        scene.add(1, model(vec![fixtures::sphere(96, 48)], materials, vec![image]));
        for i in 0..3 {
            scene.draw(1, 0, i as u32, &[Mat4::from_translation(at(i))]);
        }
        let px = scene.render(device);
        let name = match (directional, point) {
            (true, false) => "directional",
            (false, true) => "point",
            _ => "both-lights",
        };
        px.save(&format!("spheres-{name}"), device);
        let mut difference = Difference::default();
        for (i, &surface) in surfaces.iter().enumerate() {
            check_sphere(&scene, &px, at(i), surface, 3, &mut difference);
        }
        difference.check(&format!("spheres, {name}"));
    }
}

pub fn metallic_roughness_grid(device: &Device) {
    const SIZE: (u32, u32) = (800, 480);
    let mut scene = Scene::front(SIZE, 5.0);
    scene.clear = [0.015, 0.015, 0.02, 1.0];
    scene.ambient(0.03);
    scene.directional(Vec3::new(-0.4, -0.5, -0.75), [1.0; 3], 3.0);
    scene.point(Vec3::new(1.5, 0.5, 1.5), 8.0, [0.5, 0.7, 1.0], 6.0);
    let roughness = [0.1, 0.25, 0.4, 0.55, 0.75, 1.0];
    let metallic = [0.0, 0.5, 1.0];
    let base = [0.85, 0.35, 0.2];
    let surface = |i: usize| (base, metallic[i / roughness.len()], roughness[i % roughness.len()]);
    let at = |i: usize| {
        let (column, row) = (i % roughness.len(), i / roughness.len());
        Vec3::new(column as f32 * 1.1 - 2.75, 1.15 - row as f32 * 1.15, 0.0)
    };
    let count = roughness.len() * metallic.len();
    let materials = (0..count)
        .map(|i| {
            let (c, metallic, roughness) = surface(i);
            MaterialAsset { base_color: [c[0], c[1], c[2], 1.0], metallic, roughness, ..MaterialAsset::default() }
        })
        .collect();
    scene.add(1, model(vec![fixtures::sphere(128, 64)], materials, Vec::new()));
    for i in 0..count {
        scene.draw(1, 0, i as u32, &[Mat4::from_translation(at(i))]);
    }
    let canvas = device.canvas(0, SIZE);
    scene.draw_with(&mut crate::scene::renderer(&canvas), &canvas);
    let px = canvas.read();
    px.save("spheres-grid", device);
    let mut difference = Difference::default();
    // the sharpest column is left out: its highlight moves with the tessellation
    for i in (0..count).filter(|i| i % roughness.len() != 0) {
        check_sphere(&scene, &px, at(i), surface(i), 4, &mut difference);
    }
    difference.check("metallic-roughness grid");
}

pub fn range_cuts_off(device: &Device) {
    let lit = |range: f32| {
        let mut scene = Scene::front(SIZE, 3.0);
        scene.ambient(0.1);
        scene.point(Vec3::new(0.0, 0.0, 1.0), range, [1.0; 3], 5.0);
        let material = MaterialAsset { metallic: 0.0, roughness: 0.8, base_color: [0.5, 0.5, 0.5, 1.0], ..MaterialAsset::default() };
        scene.add(1, model(vec![quad()], vec![material], Vec::new()));
        scene.draw(1, 0, 0, &[Mat4::from_scale(Vec3::splat(2.0))]);
        let px = scene.render(device);
        let (x, y) = scene.pixel(Vec3::ZERO, SIZE);
        let want = shade(
            &scene.view.uniform,
            &Surface {
                base: [0.5; 3],
                metallic: 0.0,
                roughness: 0.8,
                normal: Vec3::Z,
                world: scene.ray((x, y), SIZE).0 + scene.ray((x, y), SIZE).1 * 3.0,
            },
        );
        assert_near(px.at(x, y), want, 2, &format!("range {range}"));
        px.at(x, y)
    };
    // 0.05 linear ambient, 0.01 after the toe of the tone curve
    let ambient = lit(0.99);
    assert_eq!(ambient, lit(0.5), "beyond the range only the ambient term is left");
    assert!(lit(3.0)[0] > ambient[0] + 100, "within it the light counts");
}
