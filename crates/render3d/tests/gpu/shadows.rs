//! Shadows against rays cast on the CPU.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

use efeengine_core::glam::{Mat4, Quat, Vec3};
use efeengine_core::render::Image;
use efeengine_render3d::contract::{MaterialAsset, PreparedView};
use efeengine_render3d::fixtures;

use crate::cpu::{Difference, Surface, shade_in_shadow};
use crate::harness::{Device, Pixels};
use crate::rig::Rig;
use crate::scene::{nearest, quad, renderer};

const FLOOR: u32 = 1;
const CUBE: u32 = 2;
const SPHERE: u32 = 3;
const BASE: [f32; 3] = [0.7, 0.7, 0.7];
/// Samples closer to a shadow's edge than this (world units on the floor) are not judged: a few
/// texels of the 30 unit distance.
const MARGIN: f32 = 0.2;

fn matte() -> MaterialAsset {
    MaterialAsset { base_color: [BASE[0], BASE[1], BASE[2], 1.0], metallic: 0.0, roughness: 0.9, ..MaterialAsset::default() }
}

/// The 1x1 quad of the harness as a floor of side `side` at y = 0.
fn floor_at(side: f32) -> Mat4 {
    Mat4::from_quat(Quat::from_rotation_x(-FRAC_PI_2)) * Mat4::from_scale(Vec3::new(side, side, 1.0))
}

fn stage() -> Rig {
    let mut rig = Rig::new(Vec3::new(0.0, 7.0, 9.0), Vec3::new(0.0, 0.0, 0.0));
    rig.scene.settings.ambient = [0.08; 3];
    rig.model(FLOOR, quad(), matte(), Vec::new());
    rig.model(CUBE, fixtures::cube(), matte(), Vec::new());
    rig.model(SPHERE, fixtures::sphere(48, 24), matte(), Vec::new());
    rig.place(FLOOR, floor_at(14.0));
    rig
}

/// Does the segment from `from` towards the light hit the unit cube placed by `cube`?
fn blocked(cube: Mat4, from: Vec3, to_light: Vec3) -> bool {
    let inverse = cube.inverse();
    let (o, d) = (inverse.transform_point3(from), inverse.transform_vector3(to_light));
    let (a, b) = ((Vec3::splat(-0.5) - o) / d, (Vec3::splat(0.5) - o) / d);
    let (near, far) = (a.min(b).max_element(), a.max(b).min_element());
    near <= far && far > 1e-4
}

struct Sampled {
    lit: u32,
    shadowed: u32,
}

/// Compare the floor around the origin with the CPU: every third pixel whose neighbourhood of
/// [`MARGIN`] is all lit or all shadowed, and that no mesh hides from the camera.
fn check_floor(rig: &Rig, px: &Pixels, view: &PreparedView, to_light: Vec3, casters: &[Mat4], difference: &mut Difference) -> Sampled {
    let mut sampled = Sampled { lit: 0, shadowed: 0 };
    let eye = Mat4::from_cols_array_2d(&rig.camera.view).inverse().w_axis.truncate();
    for y in (0..rig.size.1).step_by(2) {
        for x in (0..rig.size.0).step_by(2) {
            let Some(p) = rig.on_floor((x, y), 0.0) else { continue };
            if p.x.abs() > 6.5 || p.z.abs() > 6.5 {
                continue;
            }
            let around = [(0.0, 0.0), (1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (0.7, 0.7), (-0.7, -0.7), (0.7, -0.7), (-0.7, 0.7)];
            let at = around.map(|(dx, dz)| p + Vec3::new(dx, 0.0, dz) * MARGIN);
            if at.iter().any(|&q| casters.iter().any(|&c| blocked(c, q, (eye - q).normalize()))) {
                continue;
            }
            let shadow = at.map(|q| casters.iter().any(|&c| blocked(c, q, to_light)));
            if shadow.iter().any(|&s| s != shadow[0]) {
                continue;
            }
            let surface = Surface { base: BASE, metallic: 0.0, roughness: 0.9, normal: Vec3::Y, world: p };
            let want = shade_in_shadow(&view.uniform, &surface, shadow[0].then_some(0));
            difference.add(px.at(x, y), want);
            if shadow[0] {
                sampled.shadowed += 1;
            } else {
                sampled.lit += 1;
            }
        }
    }
    sampled
}

/// The light's direction of travel: `elevation` above the floor, coming from `azimuth`.
fn sunlight(elevation: f32, azimuth: f32) -> Vec3 {
    let (se, ce) = elevation.to_radians().sin_cos();
    let (sa, ca) = azimuth.to_radians().sin_cos();
    -Vec3::new(ce * sa, se, ce * ca)
}

pub fn projected_shadows_follow_the_caster(device: &Device) {
    let mut difference = Difference::default();
    let canvas = device.canvas(0, crate::rig::SIZE);
    // one renderer for all poses, as in a game
    let mut r = renderer(&canvas);
    for (elevation, azimuth) in [(65.0, 30.0), (45.0, -80.0), (30.0, 150.0), (80.0, 0.0)] {
        for (i, position) in [Vec3::new(-2.0, 2.6, 0.0), Vec3::new(0.3, 3.0, 0.7), Vec3::new(2.2, 2.2, -1.3)].into_iter().enumerate() {
            let mut rig = stage();
            let direction = sunlight(elevation, azimuth);
            rig.sun(direction, 2.5, true);
            let cube = Mat4::from_translation(position) * Mat4::from_rotation_y(0.5) * Mat4::from_scale(Vec3::splat(1.3));
            rig.place(CUBE, cube);
            let view = rig.draw(&mut r, &canvas);
            let px = canvas.read();
            let sampled = check_floor(&rig, &px, &view, -direction, &[cube], &mut difference);
            assert!(sampled.shadowed > 15 && sampled.lit > 1000, "{elevation} {azimuth} {i}: {} {}", sampled.shadowed, sampled.lit);
            if i == 1 {
                px.save(&format!("shadow-{elevation}deg"), device);
            }
        }
    }
    difference.check("projected shadows");
}

/// A lit surface must look the same with the shadow map as without it, wherever it faces the
/// light: any difference is the surface shadowing itself.
pub fn no_acne(device: &Device) {
    let mut checked = 0;
    for (elevation, azimuth) in [(90.0, 0.0), (60.0, 45.0), (35.0, -30.0), (15.0, 110.0)] {
        let mut rig = stage();
        rig.scene.settings.ambient = [0.0; 3];
        let direction = sunlight(elevation, azimuth);
        rig.sun(direction, 2.5, true);
        let centre = Vec3::new(0.0, 2.0, 0.0);
        rig.place(SPHERE, Mat4::from_translation(centre) * Mat4::from_scale(Vec3::splat(3.0)));
        let (with, view) = rig.render(device);
        assert!(view.shadow.is_some());
        rig.scene.shadow_light = None;
        let (without, view) = rig.render(device);
        assert!(view.shadow.is_none());

        // the sphere: everything well towards the light
        for i in 0..2000 {
            let h = 1.0 - (i as f32 + 0.5) / 1000.0;
            let a = i as f32 * 2.399_963;
            let n = Vec3::new(a.cos() * (1.0 - h * h).sqrt(), h, a.sin() * (1.0 - h * h).sqrt());
            let p = centre + n * 1.5;
            let eye = Vec3::new(0.0, 7.0, 9.0);
            if n.dot(-direction) < 0.25 || n.dot((eye - p).normalize()) < 0.3 {
                continue;
            }
            let Some((x, y)) = rig.pixel(p) else { continue };
            let (a, b) = (with.at(x, y), without.at(x, y));
            assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 3), "sphere, {elevation} deg, normal {n}: {a:?} and {b:?}");
            checked += 1;
        }
        // the floor, wherever the sphere's shadow is not
        for y in 0..rig.size.1 {
            for x in 0..rig.size.0 {
                let Some(p) = rig.on_floor((x, y), 0.0) else { continue };
                let to_centre = centre - p;
                let along = to_centre.dot(-direction);
                let near_shadow = along > 0.0 && (to_centre + direction * along).length() < 1.9;
                let eye = Vec3::new(0.0, 7.0, 9.0);
                let ray = (p - eye).normalize();
                let hidden = (centre - eye - ray * (centre - eye).dot(ray)).length() < 1.6;
                if p.x.abs() > 6.5 || p.z.abs() > 6.5 || near_shadow || hidden {
                    continue;
                }
                let (a, b) = (with.at(x, y), without.at(x, y));
                assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1), "floor, {elevation} deg, {p}: {a:?} and {b:?}");
                checked += 1;
            }
        }
        with.save(&format!("acne-{elevation}deg"), device);
    }
    println!("measured no acne at {checked} samples");
    assert!(checked > 50_000);
}

/// A box standing on the floor: its shadow begins at its base.
pub fn no_detached_shadows(device: &Device) {
    let mut checked = 0;
    for (elevation, azimuth) in [(65.0, 90.0), (45.0, 70.0), (30.0, 100.0), (45.0, -120.0)] {
        let mut rig = stage();
        let direction = sunlight(elevation, azimuth);
        rig.sun(direction, 2.5, true);
        let cube = Mat4::from_translation(Vec3::new(0.0, 0.75, 0.0)) * Mat4::from_scale(Vec3::splat(1.5));
        rig.place(CUBE, cube);
        let (px, view) = rig.render(device);
        // just outside the side face away from the light
        let out = direction.x.signum();
        let eye = Vec3::new(0.0, 7.0, 9.0);
        for z in [-0.4, -0.2, 0.0, 0.2, 0.4] {
            for gap in [0.15, 0.25] {
                let p = Vec3::new(out * (0.75 + gap), 0.0, z);
                if blocked(cube, p, (eye - p).normalize()) || !blocked(cube, p, -direction) {
                    continue;
                }
                let Some((x, y)) = rig.pixel(p) else { continue };
                let surface = Surface { base: BASE, metallic: 0.0, roughness: 0.9, normal: Vec3::Y, world: p };
                let dark = shade_in_shadow(&view.uniform, &surface, Some(0));
                let lit = shade_in_shadow(&view.uniform, &surface, None);
                let got = px.at(x, y);
                // closer to shadowed than to lit
                assert!(
                    got[0].abs_diff(dark[0]) < got[0].abs_diff(lit[0]),
                    "{elevation} {azimuth}, {gap} from the box: {got:?}, shadow {dark:?}, lit {lit:?}"
                );
                checked += 1;
            }
        }
        px.save(&format!("contact-{elevation}deg-{azimuth}"), device);
    }
    println!("measured contact shadow at {checked} samples");
    assert!(checked >= 10);
}

/// Casters that the camera cannot see still cast, and the camera's culling does not split or
/// drop caster batches.
pub fn casters_behind_the_camera(device: &Device) {
    let mut rig = stage();
    let direction = -Vec3::new(0.0, 1.0, 1.4).normalize();
    rig.sun(direction, 2.5, true);
    // towards the light from the floor at the origin, far past the camera
    let cube = Mat4::from_translation(-direction * 20.0) * Mat4::from_scale(Vec3::splat(2.0));
    rig.place(CUBE, cube);
    let (px, view) = rig.render(device);
    assert_eq!((view.stats.culled_parts, view.stats.instances, view.stats.shadow_instances), (1, 1, 2), "{:?}", view.stats);
    let mut difference = Difference::default();
    let sampled = check_floor(&rig, &px, &view, -direction, &[cube], &mut difference);
    assert!(sampled.shadowed > 20, "{}", sampled.shadowed);
    difference.check("caster behind the camera");
}

/// 8x8 texels in four solid and four empty squares.
fn holes() -> Image {
    let rgba = (0..64u32).flat_map(|i| if (i % 8 / 2 + i / 8 / 2) % 2 == 0 { [255; 4] } else { [255, 255, 255, 0] }).collect();
    Image::new(8, 8, rgba).unwrap()
}

/// Whether the floor point straight under `(x, z)` of a lit floor is dark.
fn dark_under(rig: &Rig, px: &Pixels, view: &PreparedView, x: f32, z: f32) -> bool {
    let p = Vec3::new(x, 0.0, z);
    let surface = Surface { base: BASE, metallic: 0.0, roughness: 0.9, normal: Vec3::Y, world: p };
    let dark = shade_in_shadow(&view.uniform, &surface, Some(0));
    let lit = shade_in_shadow(&view.uniform, &surface, None);
    let (u, v) = rig.pixel(p).expect("on screen");
    let got = px.at(u, v);
    let to = |want: [u8; 3]| got[0].abs_diff(want[0]);
    assert!(to(dark).min(to(lit)) <= 8, "({x}, {z}): {got:?} is neither {dark:?} nor {lit:?}");
    to(dark) < to(lit)
}

/// Alpha-masked casters cast their holes; double-sided ones cast from either side.
pub fn masked_and_double_sided_casters(device: &Device) {
    // the panel is 4x4 at height 3, the light comes down at 45 degrees from -x: the shadow lies
    // 3 units further along +x, clear of what the camera sees of the panel
    let direction = Vec3::new(1.0, -1.0, 0.0);
    let panel = Mat4::from_translation(Vec3::new(-3.0, 3.0, 0.0)) * floor_at(4.0);
    let flipped =
        Mat4::from_translation(Vec3::new(-3.0, 3.0, 0.0)) * Mat4::from_rotation_x(FRAC_PI_2) * Mat4::from_scale(Vec3::new(4.0, 4.0, 1.0));
    let under = |material: MaterialAsset, images: Vec<Image>, world: Mat4| {
        let mut rig = stage();
        rig.sun(direction, 2.5, true);
        rig.model(9, quad(), material, images);
        rig.place(9, world);
        let (px, view) = rig.render(device);
        (rig, px, view)
    };

    let masked = MaterialAsset { base_image: nearest(0), alpha_cutoff: Some(0.5), double_sided: true, ..matte() };
    let (rig, px, view) = under(masked, vec![holes()], panel);
    px.save("shadow-mask", device);
    let mut solid = 0;
    // the middles of the 16 squares, moved along x by the light
    for i in 0..4 {
        for j in 0..4 {
            let (x, z) = (i as f32 - 1.5, j as f32 - 1.5);
            // row j of the image is at z = j - 1.5 on the panel
            let is_solid = (i + j) % 2 == 0;
            assert_eq!(dark_under(&rig, &px, &view, x, z), is_solid, "square {i},{j}");
            solid += u32::from(is_solid);
        }
    }
    assert_eq!(solid, 8);

    // its front away from the light: only a double-sided surface casts then
    for (double_sided, world, casts) in [(true, panel, true), (true, flipped, true), (false, panel, true), (false, flipped, false)] {
        let material = MaterialAsset { double_sided, ..matte() };
        let (rig, px, view) = under(material, Vec::new(), world);
        assert_eq!(dark_under(&rig, &px, &view, 0.3, 0.4), casts, "double sided {double_sided}");
    }
}

/// A mirrored caster casts like its mirror image, and a caster can opt out.
pub fn mirrored_and_opted_out_casters(device: &Device) {
    let direction = sunlight(50.0, -60.0);
    let cube = Mat4::from_translation(Vec3::new(0.5, 1.4, 0.0)) * Mat4::from_rotation_y(0.4) * Mat4::from_scale(Vec3::new(-1.5, 1.0, 1.2));
    let mut rig = stage();
    rig.sun(direction, 2.5, true);
    let entity = rig.place(CUBE, cube);
    let (px, view) = rig.render(device);
    let mut difference = Difference::default();
    let sampled = check_floor(&rig, &px, &view, -direction, &[cube], &mut difference);
    assert!(sampled.shadowed > 20);
    difference.check("mirrored caster");

    rig.scene.non_casters.push(entity);
    let (px, view) = rig.render(device);
    assert_eq!(view.stats.shadow_instances, 1, "the floor alone");
    let mut difference = Difference::default();
    let surface = |p| Surface { base: BASE, metallic: 0.0, roughness: 0.9, normal: Vec3::Y, world: p };
    let p = Vec3::new(0.5, 0.0, 0.0) + Vec3::new(direction.x, 0.0, direction.z) * (1.4 / -direction.y);
    let (x, y) = rig.pixel(p).unwrap();
    difference.add(px.at(x, y), shade_in_shadow(&view.uniform, &surface(p), None));
    difference.check("opted out");
}

/// Without a casting light there is no pass and no map; the map goes when the light does.
pub fn off_costs_nothing(device: &Device) {
    let canvas = device.canvas(0, crate::rig::SIZE);
    let mut r = renderer(&canvas);
    let mut rig = stage();
    rig.sun(sunlight(FRAC_PI_4.to_degrees(), 0.0), 2.0, false);
    rig.place(CUBE, Mat4::from_translation(Vec3::Y));
    let view = rig.draw(&mut r, &canvas);
    assert!(view.shadow.is_none());
    assert_eq!((view.stats.shadow_instances, view.stats.shadow_draw_calls), (0, 0));
    assert_eq!(view.instances.len(), 2);
    let off = r.residency();
    assert_eq!(off.shadow_map, 0);

    rig.scene.shadow_light = Some(rig.scene.lights[0].entity);
    let view = rig.draw(&mut r, &canvas);
    assert_eq!((view.stats.shadow_instances, view.stats.shadow_draw_calls, view.instances.len()), (2, 2, 4));
    let stats = r.diagnostics().stats(0).unwrap();
    assert_eq!((stats.instances, stats.draw_calls, stats.shadow_instances, stats.shadow_draw_calls), (2, 2, 2, 2));
    assert_eq!(r.residency().shadow_map, 1024);
    // one surface pipeline and one caster pipeline more
    assert_eq!(r.residency().pipelines, off.pipelines + 2);

    // capped, whatever the settings ask for
    rig.scene.settings.shadows.map_size = 1 << 20;
    rig.draw(&mut r, &canvas);
    let limit = canvas.gpu().device.limits().max_texture_dimension_2d;
    assert_eq!(r.residency().shadow_map, limit.min(4096));

    rig.scene.shadow_light = None;
    rig.draw(&mut r, &canvas);
    assert_eq!(r.residency().shadow_map, 0);
}
