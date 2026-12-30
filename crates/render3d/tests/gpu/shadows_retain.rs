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
