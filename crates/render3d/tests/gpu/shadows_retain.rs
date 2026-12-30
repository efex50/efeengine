//! Shadow atlases stay allocated while enabled shadow lights exist in the scene, even when one
//! view (such as a secondary window) sees no shadow casters.

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::hecs::World;
use efeengine_render3d::contract::{EnvironmentLight, ExtractedLight, LightKind};
use efeengine_render3d::fixtures;

use crate::harness::Device;
use crate::rig::{Rig, SIZE};
use crate::scene::{renderer, unlit};

pub fn shadow_atlases_stay_allocated_across_casterless_view(device: &Device) {
    let canvas0 = device.canvas(0, SIZE);
    let canvas1 = device.canvas(1, SIZE);
    let mut r = renderer(&canvas0);

    let mut world = World::new();
    let sun = world.spawn(());
    let lamp = world.spawn(());

    for env in [EnvironmentLight::Off, EnvironmentLight::Hemisphere { sky: [0.2, 0.3, 0.6], ground: [0.1, 0.1, 0.1], intensity: 1.0 }] {
        let mut rig0 = Rig::new(Vec3::new(0.0, 2.0, 8.0), Vec3::ZERO);
        rig0.model(1, fixtures::cube(), unlit([0.7, 0.7, 0.7, 1.0]), Vec::new());
        let cube = rig0.place(1, Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0)));
        rig0.scene.lights = vec![
            ExtractedLight {
                entity: sun,
                color: [1.0; 3],
                intensity: 3.0,
                kind: LightKind::Directional { direction: Vec3::new(-0.3, -1.0, -0.4).normalize().to_array() },
            },
            ExtractedLight {
                entity: lamp,
                color: [1.0; 3],
                intensity: 20.0,
                kind: LightKind::Point { position: [0.0, 3.0, 0.0], range: 12.0 },
            },
        ];
        rig0.scene.shadow_light = Some(sun);
        rig0.scene.point_shadow_lights = vec![lamp];
        rig0.scene.settings.shadows.max_point_lights = 1;
        rig0.scene.settings.environment = env;

        // Window 0 sees casters -> both atlases are allocated.
        let view0 = rig0.draw(&mut r, &canvas0);
        assert_eq!(view0.shadow.as_ref().map(|s| (s.cascade_count, s.point_count)), Some((1, 1)), "env={env:?}");
        assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (1024, 256), "env={env:?}");

        // Window 1 sees zero casters while both shadow lights remain enabled in the scene.
        let mut rig1 = Rig::new(Vec3::new(0.0, 2.0, 8.0), Vec3::ZERO);
        rig1.scene.lights.clone_from(&rig0.scene.lights);
        rig1.scene.shadow_light = rig0.scene.shadow_light;
        rig1.scene.point_shadow_lights.clone_from(&rig0.scene.point_shadow_lights);
        rig1.scene.settings = rig0.scene.settings;
        rig1.scene.assets = rig0.scene.assets.clone();
        rig1.meshes.clear();
        rig1.scene.non_casters = vec![cube];
        let view1 = rig1.draw(&mut r, &canvas1);
        assert!(view1.shadow.is_none(), "env={env:?}: window 1 sees no casters");
        assert_eq!(
            (r.residency().shadow_map, r.residency().point_shadow_map),
            (1024, 256),
            "env={env:?}: atlases must stay allocated while shadow lights remain enabled"
        );

        // Disabling the lights releases both atlases immediately.
        rig1.scene.shadow_light = None;
        rig1.scene.settings.shadows.max_point_lights = 0;
        let _ = rig1.draw(&mut r, &canvas1);
        assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (0, 0), "env={env:?}");
    }
}

/// Retained shadow atlases must not run empty clear-only render passes when a view has zero
/// casters for that shadow kind.
pub fn retained_shadow_atlas_not_cleared_when_unused(device: &Device) {
    let canvas0 = device.canvas(0, SIZE);
    let canvas1 = device.canvas(1, SIZE);
    let mut r = renderer(&canvas0);
    let mut world = World::new();
    let sun = world.spawn(());
    let lamp = world.spawn(());

    let mut rig = Rig::new(Vec3::new(0.0, 2.0, 8.0), Vec3::new(0.0, 0.0, 0.0));
    rig.model(1, fixtures::cube(), unlit([0.7, 0.7, 0.7, 1.0]), Vec::new());
    rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0)));
    rig.scene.live_windows = vec![0, 1];
    rig.scene.lights = vec![
        ExtractedLight {
            entity: sun,
            color: [1.0; 3],
            intensity: 3.0,
            kind: LightKind::Directional { direction: Vec3::new(-0.3, -1.0, -0.4).normalize().to_array() },
        },
        ExtractedLight {
            entity: lamp,
            color: [1.0; 3],
            intensity: 20.0,
            kind: LightKind::Point { position: [0.0, 3.0, 0.0], range: 12.0 },
        },
    ];
    rig.scene.shadow_light = Some(sun);
    rig.scene.point_shadow_lights = vec![lamp];
    rig.scene.settings.shadows.max_point_lights = 1;
    rig.scene.settings.shadows.distance = 6.0;

    // Window 0 casts into both directional and point atlases.
    let v0 = rig.draw(&mut r, &canvas0);
    assert_eq!(v0.shadow.as_ref().map(|s| (s.cascade_count, s.point_count)), Some((1, 1)));
    assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (1024, 256));
    assert_eq!(r.last_shadow_passes(), (1, 1));

    // Window 1 has only a point caster (cube far behind camera outside directional cascade range).
    let mut rig_pt = Rig::new(Vec3::new(0.0, 2.0, 8.0), Vec3::new(0.0, 2.0, 18.0));
    rig_pt.scene.assets = rig.scene.assets.clone();
    rig_pt.scene.settings = rig.scene.settings;
    rig_pt.scene.live_windows.clone_from(&rig.scene.live_windows);
    rig_pt.scene.lights.clone_from(&rig.scene.lights);
    rig_pt.scene.shadow_light = rig.scene.shadow_light;
    rig_pt.scene.point_shadow_lights.clone_from(&rig.scene.point_shadow_lights);
    rig_pt.scene.lights[1].kind = LightKind::Point { position: [0.0, 3.0, -30.0], range: 10.0 };
    rig_pt.place(1, Mat4::from_translation(Vec3::new(0.0, 0.5, -30.0)));
    let v1 = rig_pt.draw(&mut r, &canvas1);
    assert_eq!(v1.shadow.as_ref().map(|s| (s.cascade_count, s.point_count)), Some((0, 1)));
    assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (1024, 256));
    assert_eq!(r.last_shadow_passes(), (0, 1), "unused retained directional atlas must not run an empty pass");

    // Window 1 with only a directional caster (point light far out of range).
    let mut rig_dir = Rig::new(Vec3::new(0.0, 2.0, 8.0), Vec3::ZERO);
    rig_dir.scene.assets = rig.scene.assets.clone();
    rig_dir.scene.settings = rig.scene.settings;
    rig_dir.scene.live_windows.clone_from(&rig.scene.live_windows);
    rig_dir.scene.lights.clone_from(&rig.scene.lights);
    rig_dir.scene.shadow_light = rig.scene.shadow_light;
    rig_dir.scene.point_shadow_lights.clone_from(&rig.scene.point_shadow_lights);
    rig_dir.scene.lights[1].kind = LightKind::Point { position: [50.0, 0.0, 0.0], range: 2.0 };
    rig_dir.place(1, Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0)));
    let v2 = rig_dir.draw(&mut r, &canvas1);
    assert_eq!(v2.shadow.as_ref().map(|s| (s.cascade_count, s.point_count)), Some((1, 0)));
    assert_eq!((r.residency().shadow_map, r.residency().point_shadow_map), (1024, 256));
    assert_eq!(r.last_shadow_passes(), (1, 0), "unused retained point atlas must not run an empty pass");
}

/// Disabling directional or point shadows releases that atlas even when the other shadow light
/// stays configured without active casters (`view.shadow` is `None`).
pub fn disabling_one_shadow_kind_releases_its_atlas_without_other_casters(device: &Device) {
    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    let mut rig = Rig::new(Vec3::new(0.0, 4.0, 8.0), Vec3::ZERO);
    rig.model(1, fixtures::cube(), unlit([0.7, 0.7, 0.7, 1.0]), Vec::new());
    rig.model(2, crate::scene::quad(), unlit([0.7, 0.7, 0.7, 1.0]), Vec::new());
    let floor = rig.place(2, Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2) * Mat4::from_scale(Vec3::splat(16.0)));
    rig.scene.non_casters = vec![floor];
    let mut world = World::new();
    let sun = world.spawn(());
    let lamp = world.spawn(());
    let cube = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 1.5, 0.0)));
    let dir = Vec3::new(-0.5, -0.7, -0.5).normalize().to_array();

    // Direction 1: directional atlas active, point light configured far out of caster range.
    rig.scene.lights = vec![
        ExtractedLight { entity: sun, color: [1.0; 3], intensity: 3.0, kind: LightKind::Directional { direction: dir } },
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
