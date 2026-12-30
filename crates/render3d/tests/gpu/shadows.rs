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

/// Four cascades stay sharp close to the camera and agree with CPU rays across cascade boundaries
/// with no seam bleed.
pub fn cascades_sharpen_near_shadows_without_seams(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 4.0, 12.0), Vec3::new(0.0, 0.0, -8.0));
    rig.scene.settings.ambient = [0.06; 3];
    rig.scene.settings.shadows.distance = 45.0;
    rig.scene.settings.shadows.map_size = 512;
    rig.model(FLOOR, quad(), matte(), Vec::new());
    rig.model(CUBE, fixtures::cube(), matte(), Vec::new());
    // Long floor stretching across all 4 cascade splits.
    rig.place(FLOOR, Mat4::from_translation(Vec3::new(0.0, 0.0, -10.0)) * floor_at(50.0));
    let direction = sunlight(42.0, 28.0);
    rig.sun(direction, 2.5, true);

    let casters = [
        Mat4::from_translation(Vec3::new(-1.0, 1.5, 6.0)) * Mat4::from_scale(Vec3::splat(1.2)),
        Mat4::from_translation(Vec3::new(1.5, 2.0, 0.0)) * Mat4::from_scale(Vec3::splat(1.6)),
        Mat4::from_translation(Vec3::new(-2.0, 2.2, -12.0)) * Mat4::from_scale(Vec3::splat(2.0)),
    ];
    for c in casters {
        rig.place(CUBE, c);
    }

    rig.scene.settings.shadows.cascades = 1;
    let (_, single_view) = rig.render(device);
    let single_texel = single_view.shadow.as_ref().unwrap().uniform.cascades[0].params[0];

    rig.scene.settings.shadows.cascades = 4;
    let (px, view) = rig.render(device);
    let shadow = view.shadow.as_ref().unwrap();
    assert_eq!(shadow.cascade_count, 4);
    assert!(
        shadow.uniform.cascades[0].params[0] < single_texel * 0.5,
        "near cascade texel {} should be much smaller than single {}",
        shadow.uniform.cascades[0].params[0],
        single_texel
    );
    px.save("shadow-csm-4", device);

    let mut difference = Difference::default();
    let mut sampled = Sampled { lit: 0, shadowed: 0 };
    let eye = Mat4::from_cols_array_2d(&rig.camera.view).inverse().w_axis.truncate();
    let to_light = -direction;
    for y in (0..rig.size.1).step_by(2) {
        for x in (0..rig.size.0).step_by(2) {
            let Some(p) = rig.on_floor((x, y), 0.0) else { continue };
            if p.x.abs() > 22.0 || p.z < -30.0 || p.z > 10.0 {
                continue;
            }
            let view_z = -(Mat4::from_cols_array_2d(&rig.camera.view) * p.extend(1.0)).z;
            if view_z > 40.0 {
                continue;
            }
            let around = [(0.0, 0.0), (1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (0.7, 0.7), (-0.7, 0.7), (0.7, -0.7), (-0.7, -0.7)];
            let at = around.map(|(dx, dz)| p + Vec3::new(dx, 0.0, dz) * 0.35);
            if at.iter().any(|&q| casters.iter().any(|&c| blocked(c, q, (eye - q).normalize()))) {
                continue;
            }
            let hit = at.map(|q| casters.iter().any(|&c| blocked(c, q, to_light)));
            if hit.iter().any(|&s| s != hit[0]) {
                continue;
            }
            let surface = Surface { base: BASE, metallic: 0.0, roughness: 0.9, normal: Vec3::Y, world: p };
            let want = shade_in_shadow(&view.uniform, &surface, hit[0].then_some(0));
            difference.add(px.at(x, y), want);
            if hit[0] {
                sampled.shadowed += 1;
            } else {
                sampled.lit += 1;
            }
        }
    }
    assert!(sampled.shadowed > 50 && sampled.lit > 1000, "{:?} {:?}", sampled.shadowed, sampled.lit);
    difference.check("4-cascade shadows");
}

/// `pcf_radius = 0.0` produces a sharper edge than `pcf_radius = 2.5`, and per-light
/// `ShadowConfig` overrides `distance` and `normal_bias`.
pub fn pcf_radius_and_shadow_config_overrides(device: &Device) {
    use efeengine_render3d::ShadowConfig;

    let mut rig = stage();
    let direction = sunlight(50.0, 90.0);
    rig.sun(direction, 2.5, true);
    let sun_entity = rig.scene.lights[0].entity;
    let cube = Mat4::from_translation(Vec3::new(0.0, 1.5, 0.0)) * Mat4::from_scale(Vec3::splat(1.5));
    rig.place(CUBE, cube);
    rig.scene.settings.shadows.map_size = 256;

    let surface_dark = Surface { base: BASE, metallic: 0.0, roughness: 0.9, normal: Vec3::Y, world: Vec3::ZERO };
    let mut transition_pixels = |pcf_radius: f32| {
        rig.scene.settings.shadows.pcf_radius = pcf_radius;
        let (px, view) = rig.render(device);
        assert_eq!(view.shadow.as_ref().unwrap().uniform.counts[3] & 1, u32::from(pcf_radius > 0.0));
        let dark = shade_in_shadow(&view.uniform, &surface_dark, Some(0))[0];
        let lit = shade_in_shadow(&view.uniform, &surface_dark, None)[0];
        let mut mid = 0u32;
        for y in 60..200 {
            for x in 40..280 {
                let v = px.at(x, y)[0];
                if v > dark + 12 && v + 12 < lit {
                    mid += 1;
                }
            }
        }
        (px, mid)
    };
    let (hard_px, hard_mid) = transition_pixels(0.0);
    let (soft_px, soft_mid) = transition_pixels(2.5);
    hard_px.save("shadow-pcf-hard", device);
    soft_px.save("shadow-pcf-soft", device);
    assert!(soft_mid > hard_mid, "soft PCF ({soft_mid}) should have wider penumbra than hard ({hard_mid})");

    // Per-light ShadowConfig distance override cuts off shadows past 4.0 units from camera.
    rig.scene.settings.shadows.distance = 30.0;
    rig.scene.settings.shadows.pcf_radius = 1.0;
    rig.scene.shadow_configs = vec![(sun_entity, ShadowConfig { distance: 4.0, ..ShadowConfig::default() })];
    let (short_px, _) = rig.render(device);
    let p_shadow = Vec3::new(-1.8, 0.0, 0.0);
    assert!(blocked(cube, p_shadow, -direction));
    let (sx, sy) = rig.pixel(p_shadow).unwrap();
    let short_val = short_px.at(sx, sy)[0];
    let full_view = rig.render(device).1;
    let lit = shade_in_shadow(&full_view.uniform, &surface_dark, None)[0];
    let dark = shade_in_shadow(&full_view.uniform, &surface_dark, Some(0))[0];
    assert!(short_val.abs_diff(lit) < short_val.abs_diff(dark), "short distance should leave floor lit: {short_val} vs {lit}/{dark}");

    // Per-light normal_bias override shifts a grazing shadow visibly.
    rig.scene.shadow_configs = vec![(sun_entity, ShadowConfig { normal_bias: 0.0, ..ShadowConfig::default() })];
    let (nb_zero, _) = rig.render(device);
    rig.scene.shadow_configs = vec![(sun_entity, ShadowConfig { normal_bias: 12.0, ..ShadowConfig::default() })];
    let (nb_high, _) = rig.render(device);
    let mut changed = 0u32;
    for y in 0..rig.size.1 {
        for x in 0..rig.size.0 {
            if nb_zero.at(x, y)[0].abs_diff(nb_high.at(x, y)[0]) > 20 {
                changed += 1;
            }
        }
    }
    assert!(changed > 5, "high normal_bias should shift shadow edge ({changed} pixels changed)");
}

/// Two shadow-casting point lights cast accurate 360-degree shadows onto all 6 walls of a room
/// without cross-face or cross-row atlas bleed, even with no directional light.
pub fn point_light_shadows_cover_all_six_faces(device: &Device) {
    use crate::cpu::shade_masked;
    use efeengine_render3d::contract::{ExtractedLight, LightKind};

    let canvas = device.canvas(0, crate::rig::SIZE);
    let mut r = renderer(&canvas);

    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, -4.0));
    rig.scene.settings.ambient = [0.05; 3];
    rig.scene.settings.shadows.max_point_lights = 2;
    rig.scene.settings.shadows.point_map_size = 256;
    rig.model(FLOOR, quad(), matte(), Vec::new());
    rig.model(CUBE, fixtures::cube(), matte(), Vec::new());

    // Build a 6-wall enclosing box at +-4.0 with inward normals.
    let walls = [
        (Vec3::X * 4.0, Quat::from_rotation_y(-FRAC_PI_2), Vec3::NEG_X),
        (Vec3::NEG_X * 4.0, Quat::from_rotation_y(FRAC_PI_2), Vec3::X),
        (Vec3::Y * 4.0, Quat::from_rotation_x(FRAC_PI_2), Vec3::NEG_Y),
        (Vec3::NEG_Y * 4.0, Quat::from_rotation_x(-FRAC_PI_2), Vec3::Y),
        (Vec3::Z * 4.0, Quat::from_rotation_y(std::f32::consts::PI), Vec3::NEG_Z),
        (Vec3::NEG_Z * 4.0, Quat::IDENTITY, Vec3::Z),
    ];
    for (pos, rot, _) in walls {
        rig.place(FLOOR, Mat4::from_rotation_translation(rot, pos) * Mat4::from_scale(Vec3::new(8.0, 8.0, 1.0)));
    }

    // Light 0 at origin (bright white), Light 1 offset (cyan tint) so row 1 is exercised distinctly.
    let mut world = efeengine_core::hecs::World::new();
    let l0 = world.spawn(());
    let l1 = world.spawn(());
    let p0 = Vec3::ZERO;
    let p1 = Vec3::new(0.6, 0.5, -0.4);
    rig.scene.lights = vec![
        ExtractedLight { entity: l0, color: [1.0; 3], intensity: 35.0, kind: LightKind::Point { position: p0.to_array(), range: 14.0 } },
        ExtractedLight {
            entity: l1,
            color: [0.3, 0.8, 1.0],
            intensity: 22.0,
            kind: LightKind::Point { position: p1.to_array(), range: 14.0 },
        },
    ];
    rig.scene.point_shadow_lights = vec![l0, l1];
    rig.scene.point_shadow_lights.sort_by_key(|e| e.id());

    // Place one small blocker cube along each of the 6 cardinal axes at distance 1.8.
    let blockers: Vec<Mat4> = [
        Vec3::new(1.8, 0.0, 0.0),
        Vec3::new(-1.8, 0.0, 0.0),
        Vec3::new(0.0, 1.8, 0.0),
        Vec3::new(0.0, -1.8, 0.0),
        Vec3::new(0.0, 0.0, 1.8),
        Vec3::new(0.0, 0.0, -1.8),
    ]
    .into_iter()
    .map(|pos| Mat4::from_translation(pos) * Mat4::from_scale(Vec3::splat(0.5)))
    .collect();
    for b in &blockers {
        rig.place(CUBE, *b);
    }

    let views = [
        (Vec3::new(0.4, 0.3, 0.5), Vec3::new(4.0, 0.0, 0.0), Vec3::Y),
        (Vec3::new(-0.4, 0.3, -0.5), Vec3::new(-4.0, 0.0, 0.0), Vec3::Y),
        (Vec3::new(0.4, 0.3, 0.5), Vec3::new(0.0, 4.0, 0.0), Vec3::Z),
        (Vec3::new(0.4, -0.3, 0.5), Vec3::new(0.0, -4.0, 0.0), Vec3::NEG_Z),
        (Vec3::new(0.4, 0.3, 0.5), Vec3::new(0.0, 0.0, 4.0), Vec3::Y),
        (Vec3::new(-0.4, 0.3, -0.5), Vec3::new(0.0, 0.0, -4.0), Vec3::Y),
    ];

    let mut difference = Difference::default();
    for (face, (eye, target, up)) in views.into_iter().enumerate() {
        rig.camera = crate::rig::camera(rig.camera.entity, eye, target, up, 1.1, rig.size);
        let view = rig.draw(&mut r, &canvas);
        let shadow = view.shadow.as_ref().expect("point shadows active");
        assert_eq!((shadow.cascade_count, shadow.point_count), (0, 2));
        assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (0, 256));
        let px = canvas.read();
        let (wall_pos, _, wall_n) = walls[face];
        // Sample grid on the wall plane: compare shadowed AND lit pixels against CPU rays for both lights.
        let (mut face_lit, mut face_dark) = (0u32, 0u32);
        let inv = Mat4::from_cols_array_2d(&rig.camera.view_projection).inverse();
        for y in (20..rig.size.1 - 20).step_by(8) {
            for x in (20..rig.size.0 - 20).step_by(8) {
                let ndc = |v: u32, n: u32| (v as f32 + 0.5) / n as f32 * 2.0 - 1.0;
                let near = inv.project_point3(Vec3::new(ndc(x, rig.size.0), -ndc(y, rig.size.1), 0.0));
                let far = inv.project_point3(Vec3::new(ndc(x, rig.size.0), -ndc(y, rig.size.1), 1.0));
                let denom = (far - near).dot(wall_n);
                if denom.abs() < 1e-4 {
                    continue;
                }
                let t = (wall_pos - near).dot(wall_n) / denom;
                if !(t > 0.0 && t < 1.0) {
                    continue;
                }
                let p = near.lerp(far, t);
                let u_axis = wall_n.cross(if wall_n.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z }).normalize();
                let v_axis = wall_n.cross(u_axis).normalize();
                if (p - wall_pos).dot(u_axis).abs() > 3.6 || (p - wall_pos).dot(v_axis).abs() > 3.6 {
                    continue;
                }
                // Skip pixels occluded by a blocker cube from the camera or right on a shadow edge.
                let view_dir = (eye - p).normalize();
                if blockers.iter().any(|&b| blocked(b, p, view_dir)) {
                    continue;
                }
                let sample_offsets = [
                    Vec3::ZERO,
                    u_axis * 0.25,
                    -u_axis * 0.25,
                    v_axis * 0.25,
                    -v_axis * 0.25,
                    (u_axis + v_axis) * 0.25,
                    (u_axis - v_axis) * 0.25,
                    (-u_axis + v_axis) * 0.25,
                    (-u_axis - v_axis) * 0.25,
                ];
                let mut mask = 0u32;
                let mut boundary = false;
                for (slot, lp) in [p0, p1].into_iter().enumerate() {
                    let states = sample_offsets.map(|off| {
                        let q = p + off;
                        let to_l = lp - q;
                        let dist = to_l.length();
                        let dir = to_l / dist;
                        blockers.iter().any(|&b| {
                            let bi = b.inverse();
                            let (o, d) = (bi.transform_point3(q), bi.transform_vector3(to_l));
                            let (a, c) = ((Vec3::splat(-0.5) - o) / d, (Vec3::splat(0.5) - o) / d);
                            let (t0, t1) = (a.min(c).max_element(), a.max(c).min_element());
                            t0 <= t1 && t1 > 1e-4 && t0 < 1.0 && dist > 1e-3 && dir.is_finite()
                        })
                    });
                    if states.iter().any(|&s| s != states[0]) {
                        boundary = true;
                        break;
                    }
                    if states[0] {
                        mask |= 1u32 << slot;
                    }
                }
                if boundary {
                    continue;
                }
                let surface = Surface { base: BASE, metallic: 0.0, roughness: 0.9, normal: wall_n, world: p };
                let want = shade_masked(&view.uniform, &surface, mask);
                difference.add(px.at(x, y), want);
                if mask == 0 {
                    face_lit += 1;
                } else {
                    face_dark += 1;
                }
            }
        }
        assert!(face_lit > 20 && face_dark > 3, "face {face}: lit={face_lit} dark={face_dark}");
    }
    difference.check("point light shadows (6 faces, 2 lights)");
}

/// Point shadows are opt-in (`max_point_lights = 0` allocates nothing) and release when turned off.
pub fn point_shadow_off_by_default_and_clears(device: &Device) {
    use efeengine_render3d::contract::{ExtractedLight, LightKind};

    let canvas = device.canvas(0, crate::rig::SIZE);
    let mut r = renderer(&canvas);
    let mut rig = stage();
    let mut world = efeengine_core::hecs::World::new();
    let lamp = world.spawn(());
    rig.scene.lights = vec![ExtractedLight {
        entity: lamp,
        color: [1.0; 3],
        intensity: 30.0,
        kind: LightKind::Point { position: [0.0, 3.0, 0.0], range: 12.0 },
    }];
    rig.scene.point_shadow_lights = vec![lamp];
    rig.place(CUBE, Mat4::from_translation(Vec3::new(0.0, 1.5, 0.0)));

    assert!(rig.draw(&mut r, &canvas).shadow.is_none());
    assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (0, 0));

    rig.scene.settings.shadows.max_point_lights = 1;
    assert!(rig.draw(&mut r, &canvas).shadow.is_some());
    assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (0, 256));

    rig.scene.settings.shadows.max_point_lights = 0;
    assert!(rig.draw(&mut r, &canvas).shadow.is_none());
    assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (0, 0));
}

/// Normal-mapped surfaces near a point light's geometric terminator (`dot(n, l) < 0` while
/// `dot(surface.normal, l) > 0`) must still sample the point shadow map so blockers stop light
/// leaks.
pub fn point_shadow_blocks_normal_mapped_terminator_leak(device: &Device) {
    use crate::cpu::shade_masked;
    use efeengine_render3d::contract::{ExtractedLight, LightKind};

    let canvas = device.canvas(0, crate::rig::SIZE);
    let mut r = renderer(&canvas);

    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::new(0.0, 0.0, 0.0));
    rig.scene.settings.ambient = [0.05; 3];
    rig.scene.settings.shadows.max_point_lights = 1;
    rig.scene.settings.shadows.point_map_size = 256;

    // Constant normal tilted strongly towards +X so a point light slightly behind the quad's
    // geometric plane still lights it wherever no blocker intervenes.
    let tilt_bytes = [235u8, 128, 195];
    let normal_img = Image::new(1, 1, vec![tilt_bytes[0], tilt_bytes[1], tilt_bytes[2], 255]).unwrap();
    let mapped_mat = MaterialAsset { normal_image: nearest(0), ..matte() };
    rig.model(FLOOR, quad(), mapped_mat, vec![normal_img]);
    rig.model(CUBE, fixtures::cube(), matte(), Vec::new());

    let wall = rig.place(FLOOR, Mat4::from_scale(Vec3::new(3.0, 3.0, 1.0)));
    // Keep the receiver out of the shadow pass so the light behind its plane never self-shadows
    // the unblocked reference region.
    rig.scene.non_casters.push(wall);
    // Blocker sits between the lower half of the wall and the light, clear of the camera ray.
    rig.place(CUBE, Mat4::from_translation(Vec3::new(2.5, -0.45, -0.4)) * Mat4::from_scale(Vec3::new(0.8, 0.9, 1.2)));

    let mut world = efeengine_core::hecs::World::new();
    let lamp = world.spawn(());
    let light_pos = Vec3::new(5.0, 0.0, -0.8);
    rig.scene.lights = vec![ExtractedLight {
        entity: lamp,
        color: [1.0; 3],
        intensity: 60.0,
        kind: LightKind::Point { position: light_pos.to_array(), range: 16.0 },
    }];
    rig.scene.point_shadow_lights = vec![lamp];

    let view = rig.draw(&mut r, &canvas);
    assert_eq!(view.shadow.as_ref().map(|s| s.point_count), Some(1));
    let px = canvas.read();
    px.save("point-shadow-normal-terminator", device);

    let m = Vec3::from_array(tilt_bytes.map(|c| f32::from(c) / 255.0 * 2.0 - 1.0));
    let mapped_normal = m.normalize();
    let mut blocked_diff = Difference::default();
    let mut lit_diff = Difference::default();

    for (x, y_world, is_blocked) in
        [(-0.2, -0.6, true), (0.0, -0.6, true), (0.2, -0.6, true), (-0.2, 0.9, false), (0.0, 0.9, false), (0.2, 0.9, false)]
    {
        let p = Vec3::new(x, y_world, 0.0);
        let l = (light_pos - p).normalize();
        assert!(Vec3::Z.dot(l) < -0.1, "geometric normal must face away from light: {}", Vec3::Z.dot(l));
        assert!(mapped_normal.dot(l) > 0.5, "mapped normal must face light: {}", mapped_normal.dot(l));
        let (sx, sy) = rig.pixel(p).expect("sample on screen");
        let surface = Surface { base: BASE, metallic: 0.0, roughness: 0.9, normal: mapped_normal, world: p };
        if is_blocked {
            blocked_diff.add(px.at(sx, sy), shade_masked(&view.uniform, &surface, 1));
        } else {
            lit_diff.add(px.at(sx, sy), shade_masked(&view.uniform, &surface, 0));
        }
    }
    lit_diff.check("normal-mapped point shadow unblocked terminator");
    blocked_diff.check("normal-mapped point shadow blocked terminator");
}

/// Disabling directional or point shadows releases that atlas even when the other shadow light
/// stays configured without active casters (`view.shadow` is `None`).
pub fn disabling_one_shadow_kind_releases_its_atlas_without_other_casters(device: &Device) {
    use efeengine_render3d::contract::{ExtractedLight, LightKind};

    let canvas = device.canvas(0, crate::rig::SIZE);
    let mut r = renderer(&canvas);
    let mut rig = stage();
    let mut world = efeengine_core::hecs::World::new();
    let sun = world.spawn(());
    let lamp = world.spawn(());
    let cube = rig.place(CUBE, Mat4::from_translation(Vec3::new(0.0, 1.5, 0.0)));

    // Direction 1: directional atlas active, point light configured far out of caster range.
    rig.scene.lights = vec![
        ExtractedLight {
            entity: sun,
            color: [1.0; 3],
            intensity: 3.0,
            kind: LightKind::Directional { direction: sunlight(45.0, 20.0).normalize().to_array() },
        },
        ExtractedLight {
            entity: lamp,
            color: [1.0; 3],
            intensity: 30.0,
            kind: LightKind::Point { position: [50.0, 0.0, 0.0], range: 2.0 },
        },
    ];
    rig.scene.shadow_light = Some(sun);
    rig.scene.point_shadow_lights = vec![lamp];
    rig.scene.settings.shadows.max_point_lights = 1;
    assert_eq!(rig.draw(&mut r, &canvas).shadow.as_ref().map(|s| (s.cascade_count, s.point_count)), Some((1, 0)));
    assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (1024, 0));

    // Removing directional `ShadowLight` while the caster-less point shadow light remains must free `dir_map`.
    rig.scene.shadow_light = None;
    assert!(rig.draw(&mut r, &canvas).shadow.is_none());
    assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (0, 0));

    // Direction 2: point atlas active, directional shadow off.
    rig.scene.lights[1].kind = LightKind::Point { position: [0.0, 3.0, 0.0], range: 12.0 };
    assert_eq!(rig.draw(&mut r, &canvas).shadow.as_ref().map(|s| (s.cascade_count, s.point_count)), Some((0, 1)));
    assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (0, 256));

    // Disabling `max_point_lights` while a caster-less directional shadow light remains must free `point_map`.
    rig.scene.shadow_light = Some(sun);
    rig.scene.settings.shadows.max_point_lights = 0;
    rig.meshes.retain(|m| m.entity != cube);
    rig.scene.non_casters = rig.meshes.iter().map(|m| m.entity).collect();
    rig.scene.non_casters.sort_by_key(|e| e.id());
    assert!(rig.draw(&mut r, &canvas).shadow.is_none());
    assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (0, 0));
}
