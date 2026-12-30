//! The plugin on a headless engine: registration, and what extraction attaches to the frame.

use efeengine_core::glam::{Quat, Vec3};
use efeengine_core::prelude::*;
use efeengine_core::render::RenderFrame;
use efeengine_core::window::WindowDesc;
use efeengine_render3d::components::{ShadowCaster, ShadowConfig, ShadowLight};
use efeengine_render3d::contract::{LightKind, Scene3DFrame};
use efeengine_render3d::{Assets3D, DirectionalLight, MaterialHandle, PointLight, Render3DPlugin, Render3DSettings, Render3DStatus};

const DT: f64 = 1.0 / 60.0;

fn engine(settings: Render3DSettings) -> Engine {
    let mut engine = Engine::with_config(EngineConfig { headless: true, ..EngineConfig::new("render3d test") }).unwrap();
    engine.add_plugin(Render3DPlugin { settings }).unwrap();
    engine
}

/// What the main window's payload says, `None` without one.
fn payload<T>(engine: &Engine, read: impl FnOnce(&Scene3DFrame) -> T) -> Option<T> {
    let frame = engine.resources().get::<RenderFrame>().unwrap();
    frame.d3.data::<Scene3DFrame>().map(read)
}

fn camera() -> (Camera, Transform3D) {
    (Camera::perspective_3d(), Transform3D::from_position(Vec3::new(0.0, 0.0, 5.0)))
}

#[test]
fn the_plugin_registers_its_components_and_resources() {
    let engine = engine(Render3DSettings { max_asset_bytes: 1234, ..Render3DSettings::default() });
    assert_eq!(engine.resources().get::<Assets3D>().unwrap().budget(), 1234);
    assert_eq!(*engine.resources().get::<Render3DStatus>().unwrap(), Render3DStatus::Pending);
    for name in [
        "MaterialHandle",
        "DirectionalLight",
        "PointLight",
        "ShadowLight",
        "ShadowConfig",
        "ShadowCaster",
        "AnimationPlayer",
        "BoneSocket",
        "Billboard",
        "Decal",
    ] {
        assert!(engine.types().by_name(name).is_some(), "{name}");
    }
}

#[test]
fn a_game_without_a_3d_camera_gets_no_payload() {
    let mut engine = engine(Render3DSettings::default());
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    engine.world_mut().spawn((PointLight::default(), Transform3D::default()));
    engine.run_frames(3, DT);
    assert!(payload(&engine, |_| ()).is_none());
    assert!(engine.resources().get::<RenderFrame>().unwrap().d3.data.is_none());
}

#[test]
fn lights_overrides_settings_and_windows_are_extracted() {
    let mut engine = engine(Render3DSettings::default());
    engine.resources_mut().get_mut::<Render3DSettings>().unwrap().frame.exposure = 2.0;
    let second = engine.create_window(WindowDesc::new("second")).unwrap();
    let world = engine.world_mut();
    world.spawn(camera());
    world.spawn((Camera::perspective_3d().target(second), Transform3D::from_position(Vec3::Z)));
    let overridden = world.spawn((MeshHandle { id: 1 }, MaterialHandle { id: 3 }, Transform3D::default()));
    world.spawn((MeshHandle { id: 1 }, MaterialHandle { id: 0 }, Transform3D::default()));

    // turned a quarter around x: shines down
    let mut pose = Transform3D::default();
    pose.set_rotation(Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2));
    let sun = world.spawn((DirectionalLight::default(), pose));
    // a child light is placed by its hierarchy
    let parent = world.spawn((Transform3D::from_position(Vec3::new(1.0, 0.0, 0.0)),));
    let lamp = world.spawn((PointLight::default(), Transform3D::from_position(Vec3::new(0.0, 2.0, 0.0)), Parent::new(parent)));
    let flat = world.spawn((PointLight::default(), Transform::from_position(vec2(3.0, 4.0))));
    // none of these shine
    world.spawn((DirectionalLight { enabled: 0, ..Default::default() },));
    world.spawn((DirectionalLight::default(), Visibility { visible: 0 }));
    world.spawn((PointLight { range: 0.0, ..Default::default() },));
    world.spawn((PointLight { intensity: f32::NAN, ..Default::default() },));

    engine.run_frames(2, DT);
    let frame = engine.resources().get::<RenderFrame>().unwrap();
    let scene = frame.d3.data::<Scene3DFrame>().expect("payload");
    assert_eq!(scene.frame, frame.frame);
    assert_eq!(scene.settings.exposure, 2.0);
    assert_eq!(scene.live_windows, [0, second.0]);
    assert_eq!(scene.overrides, [(overridden, MaterialHandle { id: 3 })]);
    let entities: Vec<_> = scene.lights.iter().map(|l| l.entity).collect();
    assert_eq!(entities, [sun, lamp, flat]);
    let LightKind::Directional { direction } = scene.lights[0].kind else { panic!("{:?}", scene.lights[0]) };
    assert!(Vec3::from_array(direction).abs_diff_eq(Vec3::NEG_Y, 1e-6), "{direction:?}");
    assert_eq!(scene.lights[1].kind, LightKind::Point { position: [1.0, 2.0, 0.0], range: 10.0 });
    assert_eq!(scene.lights[2].kind, LightKind::Point { position: [3.0, 4.0, 0.0], range: 10.0 });

    // the secondary window shares the payload
    let other = frame.windows[0].d3.data::<Scene3DFrame>().expect("window payload");
    assert!(std::ptr::eq(other, scene));

    drop(frame);

    // and the next frames follow the world
    engine.world_mut().despawn(lamp).unwrap();
    engine.run_frames(1, DT);
    assert_eq!(payload(&engine, |s| s.lights.len()), Some(2));
    let cameras: Vec<_> = engine.world_mut().query::<(Entity, &Camera)>().iter().map(|(e, _)| e).collect();
    for e in cameras {
        engine.world_mut().despawn(e).unwrap();
    }
    engine.run_frames(1, DT);
    assert!(payload(&engine, |_| ()).is_none());
}

#[test]
fn the_casting_light_and_the_opted_out_meshes_are_extracted() {
    let mut engine = engine(Render3DSettings::default());
    let world = engine.world_mut();
    world.spawn(camera());
    let plain = world.spawn((DirectionalLight::default(),));
    // neither a light that is off nor one that does not ask casts
    world.spawn((DirectionalLight { enabled: 0, ..Default::default() }, ShadowLight::default()));
    world.spawn((DirectionalLight::default(), ShadowLight { enabled: 0 }));
    let first = world.spawn((DirectionalLight::default(), ShadowLight::default()));
    world.spawn((DirectionalLight::default(), ShadowLight::default()));
    let out = world.spawn((MeshHandle { id: 1 }, ShadowCaster { enabled: 0 }, Transform3D::default()));
    world.spawn((MeshHandle { id: 1 }, ShadowCaster::default(), Transform3D::default()));
    engine.run_frames(1, DT);
    assert_eq!(payload(&engine, |s| (s.shadow_light, s.non_casters.clone())), Some((Some(first), vec![out])));
    assert_ne!(first, plain);
    engine.world_mut().despawn(first).unwrap();
    engine.run_frames(1, DT);
    let casting = payload(&engine, |s| s.shadow_light).flatten();
    assert!(casting.is_some_and(|c| c != first && c != plain), "the next one takes over");
}

#[test]
fn point_shadow_lights_and_shadow_configs_are_extracted() {
    let mut engine = engine(Render3DSettings::default());
    let world = engine.world_mut();
    world.spawn(camera());
    let cfg = ShadowConfig { distance: 12.0, cascades: 3, pcf_radius: 2.0, ..ShadowConfig::default() };
    let sun = world.spawn((DirectionalLight::default(), ShadowLight::default(), cfg));
    let p_on = world.spawn((PointLight::default(), ShadowLight::default(), Transform3D::from_position(Vec3::Y)));
    let p_cfg = ShadowConfig { normal_bias: 2.5, pcf_radius: 0.0, ..ShadowConfig::default() };
    let p_on_2 = world.spawn((PointLight::default(), ShadowLight::default(), p_cfg, Transform3D::default()));
    world.spawn((PointLight::default(), ShadowLight { enabled: 0 }));
    world.spawn((PointLight { enabled: 0, ..Default::default() }, ShadowLight::default()));
    world.spawn((PointLight::default(), ShadowLight::default(), Visibility { visible: 0 }));
    world.spawn((PointLight { range: 0.0, ..Default::default() }, ShadowLight::default()));

    engine.run_frames(1, DT);
    let (mut want_pts, mut want_cfgs) = (vec![p_on, p_on_2], vec![(sun, cfg), (p_on_2, p_cfg)]);
    want_pts.sort_by_key(|e| e.id());
    want_cfgs.sort_by_key(|(e, _)| e.id());
    assert_eq!(payload(&engine, |s| (s.point_shadow_lights.clone(), s.shadow_configs.clone())), Some((want_pts, want_cfgs)));
}

#[test]
fn billboards_decals_and_particles_are_stepped_extracted_and_freed_on_despawn() {
    use efeengine_render3d::{Billboard, Decal, MAX_PARTICLES_PER_FRAME, ParticleEmitter};

    let mut engine = engine(Render3DSettings::default());
    let world = engine.world_mut();
    world.spawn(camera());
    let bb = world.spawn((Billboard::cylindrical_y(), Transform3D::default()));
    let dec = world.spawn((Decal { material: 3, layer: 2, opacity: 0.7, normal_fade: 0.3, enabled: 1 }, Transform3D::default()));
    world.spawn((Decal { material: 3, enabled: 0, ..Decal::default() }, Transform3D::default()));
    world.spawn((Decal { material: 3, ..Decal::default() }, Visibility { visible: 0 }));
    let mut emitter = ParticleEmitter::default();
    emitter.rate = 0.0;
    emitter.lifetime = [5.0, 5.0];
    emitter.max_particles = 32;
    emitter.burst(5);
    let em = world.spawn((emitter, Transform3D::from_position(Vec3::new(2.0, 0.0, 0.0))));

    // Frame 1 has delta == 0; frame 2 advances with DT and fires the queued burst.
    engine.run_frames(2, DT);
    let (bbs, decs, ems, pool_len) = payload(&engine, |s| {
        (
            s.billboards.clone(),
            s.decals.iter().map(|d| (d.entity, d.layer)).collect::<Vec<_>>(),
            s.particle_emitters.len(),
            s.particle_pool.len(),
        )
    })
    .unwrap();
    assert_eq!(bbs, [(bb, Billboard::CYLINDRICAL_Y)]);
    assert_eq!(decs, [(dec, 2)]);
    assert_eq!((ems, pool_len), (1, 5));
    assert!(pool_len <= MAX_PARTICLES_PER_FRAME);

    // Despawning the emitter frees it cleanly with no dangling entries.
    engine.world_mut().despawn(em).unwrap();
    engine.run_frames(1, DT);
    assert_eq!(payload(&engine, |s| (s.particle_emitters.len(), s.particle_pool.len())), Some((0, 0)));
}
