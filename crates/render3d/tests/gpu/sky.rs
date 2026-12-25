//! The sky: cube faces the right way round, the gradient, depth, and what metals reflect.

use std::sync::Arc;

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::render::Image;
use efeengine_render3d::contract::{Cubemap, CubemapHandle, MaterialAsset, PublishedCubemap, Sky};
use efeengine_render3d::fixtures;

use crate::cpu::{Difference, Surface, encode, shade};
use crate::harness::{Device, assert_near};
use crate::rig::{Rig, camera};
use crate::scene::renderer;

const SQUARE: (u32, u32) = (128, 128);

/// The quadrants of face `i`, in reading order: told apart between faces and within one.
pub fn quadrants(i: usize) -> [[u8; 3]; 4] {
    let k = (i as u8 + 1) * 35;
    [[255, k, 0], [0, 255, k], [k, 0, 255], [k, k, k]]
}

/// A face, `side` texels wide, with its four quadrants.
pub fn face(i: usize, side: u32) -> Image {
    let q = quadrants(i);
    let rgba = (0..side * side)
        .flat_map(|p| {
            let c = q[usize::from(p % side >= side / 2) + 2 * usize::from(p / side >= side / 2)];
            [c[0], c[1], c[2], 255]
        })
        .collect();
    Image::new(side, side, rgba).unwrap()
}

fn with_cube(rig: &mut Rig, cubemap: Cubemap) {
    let average = cubemap.average();
    Arc::make_mut(&mut rig.scene.assets).cubemaps.insert(1, Arc::new(PublishedCubemap { revision: 1, cubemap, average }));
    rig.scene.settings.sky = Sky::Cube { cubemap: CubemapHandle { id: 1 }, intensity: 1.0 };
}

/// The world directions of the faces and the up vector of a viewer looking there.
const VIEWS: [(Vec3, Vec3); 6] = [
    (Vec3::X, Vec3::Y),
    (Vec3::NEG_X, Vec3::Y),
    (Vec3::Y, Vec3::Z),
    (Vec3::NEG_Y, Vec3::NEG_Z),
    (Vec3::NEG_Z, Vec3::Y),
    (Vec3::Z, Vec3::Y),
];

/// Looking each way with a 90 degree square camera shows that face, as given: not turned, not
/// mirrored. Turning the camera turns the sky; moving it does not.
pub fn six_faces(device: &Device) {
    let mut rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    rig.size = SQUARE;
    // faces are given as +X, -X, +Y, -Y, +Z, -Z
    with_cube(&mut rig, Cubemap::from_faces(std::array::from_fn(|i| face(i, 16))).unwrap());
    // exposure is not for the sky
    rig.scene.settings.exposure = 3.0;
    for (i, (look, up)) in [0, 1, 2, 3, 5, 4].into_iter().map(|v| VIEWS[v]).enumerate() {
        let face_index = [0, 1, 2, 3, 4, 5][i];
        let eye = Vec3::ZERO;
        let entity = rig.camera.entity;
        rig.camera = camera(entity, eye, eye + look, up, std::f32::consts::FRAC_PI_2, SQUARE);
        let (px, view) = rig.render(device);
        assert_eq!(view.stats.missing_assets, 0);
        px.save(&format!("sky-face-{face_index}"), device);
        for (q, want) in quadrants(face_index).into_iter().enumerate() {
            let at = |second: bool| if second { SQUARE.0 * 3 / 4 } else { SQUARE.0 / 4 };
            assert_near(px.at(at(q % 2 == 1), at(q >= 2)), want, 1, &format!("face {face_index}, quadrant {q}"));
        }
        // far away from the origin, the same picture
        let eye = Vec3::new(40.0, -7.0, 13.0);
        rig.camera = camera(entity, eye, eye + look, up, std::f32::consts::FRAC_PI_2, SQUARE);
        let (moved, _) = rig.render(device);
        let worst = px.rgba.iter().zip(&moved.rgba).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        // texel edges may round differently
        let differing = px.rgba.iter().zip(&moved.rgba).filter(|(a, b)| a.abs_diff(**b) > 1).count();
        assert!(differing < 600, "face {face_index}: {differing} bytes differ after moving, by up to {worst}");
    }
}

/// Geometry in front of the sky, the clear colour without one.
pub fn behind_geometry(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
    rig.model(1, fixtures::cube(), MaterialAsset { base_color: [0.2, 0.4, 0.8, 1.0], unlit: true, ..MaterialAsset::default() }, Vec::new());
    // one nearly at the far plane: the sky must still be behind it
    rig.place(1, Mat4::IDENTITY);
    rig.place(1, Mat4::from_translation(Vec3::new(30.0, 20.0, -90.0)) * Mat4::from_scale(Vec3::splat(10.0)));
    rig.camera.clear_color = [0.5, 0.0, 0.0, 1.0];
    let cube = encode([0.2, 0.4, 0.8].into());
    let far = rig.pixel(Vec3::new(30.0, 20.0, -90.0)).expect("on screen");

    let (px, _) = rig.render(device);
    assert_near(px.at(160, 120), cube, 1, "the near cube");
    assert_near(px.at(5, 5), encode([0.5, 0.0, 0.0].into()), 1, "clear colour without a sky");

    rig.scene.settings.sky = Sky::Gradient { top: [0.0, 0.3, 0.9], bottom: [0.4, 0.2, 0.1] };
    rig.scene.settings.exposure = 4.0;
    let (px, view) = rig.render(device);
    px.save("sky-gradient", device);
    assert_near(px.at(160, 120), cube, 1, "the near cube in front of the sky");
    assert_near(px.at(far.0, far.1), cube, 1, "the far cube in front of the sky");
    let inverse = Mat4::from_cols_array_2d(&view.uniform.view_projection).inverse();
    let mut difference = Difference::default();
    for (x, y) in [(5, 5), (160, 5), (314, 120), (5, 234), (160, 234), (60, 120)] {
        let ndc = |v: u32, n: u32| (v as f32 + 0.5) / n as f32 * 2.0 - 1.0;
        let target = inverse.project_point3(Vec3::new(ndc(x, 320), -ndc(y, 240), 1.0));
        let t = (target - Vec3::new(0.0, 0.0, 5.0)).normalize().y * 0.5 + 0.5;
        let colour = Vec3::new(0.4, 0.2, 0.1).lerp(Vec3::new(0.0, 0.3, 0.9), t);
        difference.add(px.at(x, y), encode(colour.as_dvec3()));
    }
    difference.check("gradient sky");
    assert!(px.at(160, 5)[2] > px.at(160, 234)[2], "blue above");

    // a cube map that is not there leaves the clear colour and is counted
    rig.scene.settings.sky = Sky::Cube { cubemap: CubemapHandle { id: 7 }, intensity: 1.0 };
    let canvas = device.canvas(0, rig.size);
    let mut r = renderer(&canvas);
    rig.draw(&mut r, &canvas);
    assert_near(canvas.read().at(5, 5), encode([0.5, 0.0, 0.0].into()), 1, "clear colour");
    assert_eq!(r.diagnostics().stats(0).unwrap().missing_assets, 1);
}

/// The cube map stays within the budget and leaves the device with the snapshot.
pub fn cube_maps_are_cached(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
    with_cube(&mut rig, Cubemap::from_faces(std::array::from_fn(|i| face(i, 16))).unwrap());
    let canvas = device.canvas(0, rig.size);
    let mut r = renderer(&canvas);
    rig.draw(&mut r, &canvas);
    let one = r.residency();
    assert_eq!((one.cubemaps, one.bytes), (1, 6 * 16 * 16 * 4));
    let first = r.diagnostics().stats(0).unwrap().uploaded_bytes;
    rig.draw(&mut r, &canvas);
    assert_eq!(r.diagnostics().stats(0).unwrap().uploaded_bytes + one.bytes, first);
    Arc::make_mut(&mut rig.scene.assets).cubemaps.clear();
    rig.draw(&mut r, &canvas);
    assert_eq!((r.residency().cubemaps, r.residency().bytes), (0, 0));
}

/// Metals reflect the sky's mean colour, and the ambient radiance without a sky.
pub fn metals_reflect_the_sky(device: &Device) {
    let base = [0.9, 0.7, 0.5];
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    let metal = MaterialAsset { base_color: [base[0], base[1], base[2], 1.0], metallic: 1.0, roughness: 0.5, ..MaterialAsset::default() };
    rig.model(1, fixtures::sphere(48, 24), metal, Vec::new());
    rig.place(1, Mat4::from_scale(Vec3::splat(2.0)));
    rig.scene.settings.ambient = [0.05; 3];
    let surface = Surface { base, metallic: 1.0, roughness: 0.5, normal: Vec3::Z, world: Vec3::Z };
    let sky = Sky::Gradient { top: [0.2, 0.4, 1.0], bottom: [0.6, 0.4, 0.2] };
    for (sky, reflected) in [(Sky::None, [0.05; 3]), (sky, [0.4, 0.4, 0.6])] {
        rig.scene.settings.sky = sky;
        let (px, view) = rig.render(device);
        let mut difference = Difference::default();
        difference.add(px.at(160, 120), shade(&view.uniform, &surface));
        difference.check("metal under the sky");
        // no lights: the metal is the reflected colour times its base colour
        let mut alone = view.uniform;
        alone.ambient = [0.0; 4];
        alone.sky = [reflected[0], reflected[1], reflected[2], 1.0];
        assert_near(px.at(160, 120), shade(&alone, &surface), 2, "the reflected colour");
    }
}
