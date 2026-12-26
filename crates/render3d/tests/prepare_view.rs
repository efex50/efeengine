//! Preparation: light selection and frustum culling.

mod prepare_common;

use std::sync::Arc;

use efeengine_core::glam::{Mat4, Quat, Vec3, Vec4};
use efeengine_core::hecs::Entity;
use efeengine_render3d::contract::*;
use efeengine_render3d::{MaterialHandle, PrepareScratch, prepare_view};
use prepare_common::*;

fn point(entity: Entity, x: f32, intensity: f32, range: f32) -> ExtractedLight {
    ExtractedLight { entity, color: [1.0; 3], intensity, kind: LightKind::Point { position: [x, 0.0, 0.0], range } }
}

fn sun(entity: Entity) -> ExtractedLight {
    ExtractedLight { entity, color: [1.0; 3], intensity: 0.001, kind: LightKind::Directional { direction: [0.0, -1.0, 0.0] } }
}

fn lit(lights: Vec<ExtractedLight>) -> PreparedView {
    let scene = Scene3DFrame { lights, ..scene() };
    prepare_view(&camera(Vec3::ZERO), &[], &scene, &mut PrepareScratch::default()).unwrap()
}

#[test]
fn seventeen_lights_drop_the_weakest_point_light() {
    let e = entities(17);
    // point lights further and further away, then one weak directional with the highest id
    let mut lights: Vec<_> = (0..16).map(|i| point(e[i], 1.0 + i as f32, 30.0, 100.0)).collect();
    lights.push(sun(e[16]));
    let view = lit(lights);
    assert_eq!((view.stats.selected_lights, view.stats.dropped_lights, view.uniform.counts), (16, 1, [16, 0, 0, 0]));
    assert_eq!(view.uniform.lights[0].position_kind, [0.0; 4]);
    assert_eq!(view.uniform.lights[0].direction_range, [0.0, -1.0, 0.0, 0.0]);
    let xs: Vec<f32> = view.uniform.lights[1..].iter().map(|l| l.position_kind[0]).collect();
    assert_eq!(xs, (1..16).map(|i| i as f32).collect::<Vec<_>>());
    assert_eq!(view.uniform.lights[1].position_kind[3], 1.0);
    assert_eq!(view.uniform.lights[1].direction_range, [0.0, 0.0, 0.0, 100.0]);
    assert_eq!(view.uniform.lights[1].color_intensity, [1.0, 1.0, 1.0, 30.0]);
}

#[test]
fn point_lights_are_ranked_by_contribution_at_the_eye_then_entity() {
    let e = entities(5);
    let view = lit(vec![
        point(e[0], 20.0, 30.0, 5.0),  // does not reach the eye, and is far
        point(e[1], 4.0, 30.0, 100.0), // reaches it
        point(e[2], 10.0, 30.0, 5.0),  // does not reach it, but is nearer than e0
        point(e[3], 4.0, 300.0, 100.0),
        point(e[4], -4.0, 30.0, 100.0), // the same contribution as e1
    ]);
    let order: Vec<_> = view.uniform.lights[..5].iter().map(|l| (l.position_kind[0], l.color_intensity[3])).collect();
    assert_eq!(order, [(4.0, 300.0), (4.0, 30.0), (-4.0, 30.0), (10.0, 30.0), (20.0, 30.0)]);
    assert_eq!(view.stats.dropped_lights, 0);
}

#[test]
fn parts_outside_the_frustum_are_culled() {
    // eye at the origin, looking along -z, 90 degrees: the side planes are |x| = -z
    let outside = [
        Vec3::new(0.0, 0.0, 5.0),    // behind
        Vec3::new(0.0, 0.0, -102.0), // beyond the far plane
        Vec3::new(-12.0, 0.0, -10.0),
        Vec3::new(12.0, 0.0, -10.0),
        Vec3::new(0.0, 12.0, -10.0),
        Vec3::new(0.0, -12.0, -10.0),
    ];
    // the bounding sphere (radius 0.87) reaches in
    let touching = [
        Vec3::new(0.0, 0.0, 0.5),
        Vec3::new(0.0, 0.0, -100.5),
        Vec3::new(-10.8, 0.0, -10.0),
        Vec3::new(10.8, 0.0, -10.0),
        Vec3::new(0.0, 10.8, -10.0),
        Vec3::new(0.0, -10.8, -10.0),
    ];
    let e = entities(12);
    let meshes: Vec<_> = outside.iter().chain(&touching).zip(&e).map(|(&p, &e)| mesh(e, CUBE, Mat4::from_translation(p))).collect();
    let view = prepare_view(&camera(Vec3::ZERO), &meshes, &scene(), &mut PrepareScratch::default()).unwrap();
    assert_eq!((view.stats.submitted_parts, view.stats.culled_parts, view.stats.instances), (12, 6, 6));
    for (instance, expected) in view.instances.iter().zip(&touching) {
        assert_eq!(Vec4::from_array(instance.model[3]).truncate(), *expected);
    }

    let view = prepare_view(&camera(Vec3::ZERO), &meshes[..6], &scene(), &mut PrepareScratch::default()).unwrap();
    assert_eq!((view.stats.culled_parts, view.stats.draw_calls, view.batches.len()), (6, 0, 0));
}

/// Whatever the transform, a cube with a corner or an inner point in view is not culled.
#[test]
fn nothing_visible_is_culled_under_scale_rotation_and_shear() {
    let camera = camera(Vec3::ZERO);
    let view_projection = Mat4::from_cols_array_2d(&camera.view_projection);
    let cube = efeengine_render3d::fixtures::cube();
    let entity = entities(1)[0];
    let scene = scene();
    let mut scratch = PrepareScratch::default();
    let mut state = 0x2545_F491_u32;
    let mut random = move |lo: f32, hi: f32| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        lo + (hi - lo) * (state as f32 / u32::MAX as f32)
    };
    let (mut visible, mut culled) = (0, 0);
    for _ in 0..4000 {
        let mut vec = |lo, hi| Vec3::new(random(lo, hi), random(lo, hi), random(lo, hi));
        let world = Mat4::from_translation(vec(-25.0, 25.0))
            * Mat4::from_scale(vec(0.1, 8.0))
            * Mat4::from_quat(Quat::from_scaled_axis(vec(-3.0, 3.0)))
            * Mat4::from_scale(vec(-5.0, 5.0));
        let view = prepare_view(&camera, &[mesh(entity, CUBE, world)], &scene, &mut scratch).unwrap();
        let in_view = cube.vertices.iter().flat_map(|v| [1.0, 0.5].map(|s| Vec3::from_array(v.position) * s)).any(|p| {
            let c = view_projection * world * p.extend(1.0);
            c.w > 0.0 && c.x.abs() <= c.w && c.y.abs() <= c.w && c.z >= 0.0 && c.z <= c.w
        });
        if in_view {
            visible += 1;
            assert_eq!(view.stats.culled_parts, 0, "{world}");
        }
        culled += view.stats.culled_parts;
    }
    assert!(visible > 200 && culled > 500, "{visible} in view, {culled} culled");
}

#[test]
fn casters_batch_by_geometry_whatever_the_camera_sees() {
    let e = entities(4);
    let mut scene = Scene3DFrame { lights: vec![sun(e[0])], ..scene() };
    let mut assets = (*scene.assets).clone();
    assets.materials.insert(9, Arc::new(PublishedMaterial { revision: 1, material: MaterialAsset::default() }));
    scene.assets = Arc::new(assets);
    scene.overrides = vec![(e[2], MaterialHandle { id: 9 })];
    let at = |x, y, z| Mat4::from_translation(Vec3::new(x, y, z));
    // seen, seen with another material, and behind the camera between the sun and the view
    let meshes = [mesh(e[1], CUBE, at(0.0, 0.0, -5.0)), mesh(e[2], CUBE, at(1.0, 0.0, -5.0)), mesh(e[3], CUBE, at(0.0, 30.0, 2.0))];
    let mut scratch = PrepareScratch::default();
    let camera = camera(Vec3::ZERO);

    let off = prepare_view(&camera, &meshes, &scene, &mut scratch).unwrap();
    assert!(off.shadow.is_none());
    assert_eq!((off.instances.len(), off.batches.len(), off.stats.culled_parts, off.stats.shadow_instances), (2, 2, 1, 0));

    scene.shadow_light = Some(e[0]);
    let on = prepare_view(&camera, &meshes, &scene, &mut scratch).unwrap();
    // the camera's part is the same
    assert_eq!((&on.batches, &on.instances[..2], on.stats.instances), (&off.batches, &off.instances[..], 2));
    #[cfg(feature = "shadows")]
    {
        let shadow = on.shadow.unwrap();
        assert_eq!((on.stats.shadow_instances, on.stats.shadow_draw_calls, on.instances.len()), (3, 1, 5));
        assert_eq!((shadow.batches[0].first_instance, shadow.batches[0].instance_count, shadow.uniform.light[0]), (2, 3, 0));
    }
    #[cfg(not(feature = "shadows"))]
    assert!(on.shadow.is_none());
}
