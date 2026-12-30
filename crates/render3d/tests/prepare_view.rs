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
    assets.materials.insert(9, Arc::new(PublishedMaterial { revision: 1, material: MaterialAsset::default(), images: Vec::new() }));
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
        assert_eq!((shadow.batches[0].first_instance, shadow.batches[0].instance_count, shadow.uniform.counts[0]), (2, 3, 0));
    }
    #[cfg(not(feature = "shadows"))]
    assert!(on.shadow.is_none());
}

#[cfg(feature = "shadows")]
#[test]
fn cascades_and_shadow_config_override_global_settings() {
    let e = entities(3);
    let mut scene = Scene3DFrame { lights: vec![sun(e[0])], ..scene() };
    scene.shadow_light = Some(e[0]);
    scene.settings.shadows.distance = 60.0;
    scene.settings.shadows.cascades = 4;
    scene.settings.shadows.map_size = 2048;
    let meshes = [
        mesh(e[1], CUBE, Mat4::from_translation(Vec3::new(0.0, 0.0, -5.0))),
        mesh(e[2], CUBE, Mat4::from_translation(Vec3::new(0.0, 0.0, -40.0))),
    ];
    let mut scratch = PrepareScratch::default();
    scratch.set_max_shadow_map(2048);

    let view = prepare_view(&camera(Vec3::ZERO), &meshes, &scene, &mut scratch).unwrap();
    let shadow = view.shadow.unwrap();
    assert_eq!(shadow.cascade_count, 4);
    assert_eq!(shadow.map_size, 1024, "2x2 atlas must fit inside 2048");
    assert_eq!(shadow.uniform.counts[1], 4);
    assert_eq!(shadow.uniform.counts[3] & 1, 1);
    for c in 0..4 {
        let want_rect = [(c % 2) as f32 * 0.5, (c / 2) as f32 * 0.5, 0.5, 0.5];
        assert_eq!(shadow.uniform.cascades[c].atlas_rect, want_rect);
    }
    let splits: Vec<f32> = (0..4).map(|c| shadow.uniform.cascades[c].more[3]).collect();
    assert!(splits.windows(2).all(|w| w[1] > w[0]), "splits must strictly increase: {splits:?}");
    assert!((splits[3] - 60.0).abs() < 1e-4);

    // Override cascades to 2, pcf_radius to 0.0, and normal_bias; leave depth/slope biases inheriting.
    scene.shadow_configs = vec![(
        e[0],
        efeengine_render3d::ShadowConfig {
            distance: 20.0,
            cascades: 2,
            normal_bias: 3.0,
            pcf_radius: 0.0,
            ..efeengine_render3d::ShadowConfig::default()
        },
    )];
    let overridden = prepare_view(&camera(Vec3::ZERO), &meshes, &scene, &mut scratch).unwrap().shadow.unwrap();
    assert_eq!(overridden.cascade_count, 2);
    assert_eq!(overridden.uniform.counts[3] & 1, 0, "pcf_radius = 0 disables PCF bit");
    assert_eq!(overridden.uniform.cascades[0].params[2], 3.0);
    assert_eq!(overridden.uniform.cascades[0].params[3], scene.settings.shadows.depth_bias);
    assert_eq!(overridden.uniform.cascades[0].more[0], scene.settings.shadows.slope_bias);
    assert!((overridden.uniform.cascades[1].more[3] - 20.0).abs() < 1e-4);
    assert_eq!(overridden.uniform.cascades[0].atlas_rect, [0.0, 0.0, 0.5, 1.0]);
    assert_eq!(overridden.uniform.cascades[1].atlas_rect, [0.5, 0.0, 0.5, 1.0]);
}

#[cfg(feature = "shadows")]
#[test]
fn point_shadow_budget_ranks_by_contribution_and_skips_dropped_lights() {
    let e = entities(18);
    // 17 point lights; light 16 is furthest/weakest and gets dropped beyond MAX_LIGHTS (16).
    let mut lights: Vec<_> = (0..17).map(|i| point(e[i], 2.0 + i as f32, 30.0, 100.0)).collect();
    // Make light 17... wait: e[17] is the mesh.
    let meshes = [mesh(e[17], CUBE, Mat4::from_translation(Vec3::new(2.0, 0.0, 0.0)))];
    let mut point_shadow_lights: Vec<_> = e[..17].to_vec();
    point_shadow_lights.sort_unstable_by_key(|e| e.id());
    let mut scene = Scene3DFrame { lights: std::mem::take(&mut lights), point_shadow_lights, ..scene() };
    let mut scratch = PrepareScratch::default();
    scratch.set_max_shadow_map(2048);

    // Default max_point_lights == 0: opt-in, so no shadow pass.
    assert!(prepare_view(&camera(Vec3::ZERO), &meshes, &scene, &mut scratch).unwrap().shadow.is_none());

    // Budget 3 selects the 3 strongest/closest point lights (slots 0, 1, 2).
    scene.settings.shadows.max_point_lights = 3;
    scene.settings.shadows.point_map_size = 512;
    let view = prepare_view(&camera(Vec3::ZERO), &meshes, &scene, &mut scratch).unwrap();
    let shadow = view.shadow.unwrap();
    assert_eq!(shadow.cascade_count, 0);
    assert_eq!(shadow.uniform.counts[0], NO_LIGHT);
    assert_eq!(shadow.point_count, 3);
    assert_eq!(shadow.point_map_size, 341, "6 columns must fit inside 2048");
    let slots: Vec<u32> = (0..3).map(|i| shadow.uniform.points[i].info[0]).collect();
    assert_eq!(slots, [0, 1, 2]);
    // Also verify capping at MAX_SHADOW_POINT_LIGHTS (4).
    scene.settings.shadows.max_point_lights = 99;
    let capped = prepare_view(&camera(Vec3::ZERO), &meshes, &scene, &mut scratch).unwrap().shadow.unwrap();
    assert_eq!(capped.point_count, MAX_SHADOW_POINT_LIGHTS as u32);
    // Only the dropped light e[16] requesting shadows yields none.
    scene.point_shadow_lights = vec![e[16]];
    assert!(prepare_view(&camera(Vec3::ZERO), &meshes, &scene, &mut scratch).unwrap().shadow.is_none());
}

#[cfg(feature = "shadows")]
#[test]
fn distance_below_near_disables_directional_but_keeps_point_shadows() {
    let e = entities(3);
    let mut scene = Scene3DFrame { lights: vec![sun(e[0]), point(e[1], 0.0, 20.0, 20.0)], ..scene() };
    scene.shadow_light = Some(e[0]);
    scene.point_shadow_lights = vec![e[1]];
    scene.settings.shadows.distance = 0.05; // <= camera.near (0.1)
    scene.settings.shadows.max_point_lights = 1;
    let meshes = [mesh(e[2], CUBE, Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0)))];
    let view = prepare_view(&camera(Vec3::ZERO), &meshes, &scene, &mut PrepareScratch::default()).unwrap();
    let shadow = view.shadow.unwrap();
    assert_eq!((shadow.cascade_count, shadow.point_count, shadow.uniform.counts[0]), (0, 1, NO_LIGHT));
}
