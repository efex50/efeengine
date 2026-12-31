//! Regression tests for viewmodel shadows, multi-window resource retention/cleanup, empty pass
//! suppression, and multi-format custom material compilation on frame 1.

use std::sync::Arc;

use efeengine_core::glam::{Affine3A, Mat3, Mat4, Vec3, Vec4};
use efeengine_core::hecs::Entity;
use efeengine_core::prelude::Camera;
use efeengine_core::render::{CameraView, Target, camera_matrices_3d};
#[cfg(feature = "shader-registry")]
use efeengine_render3d::MaterialHandle;
#[cfg(feature = "shader-registry")]
use efeengine_render3d::contract::PublishedMaterial;
use efeengine_render3d::contract::{
    BlendMode, EnvironmentLight, ExtractedEmitter, MaterialAsset, ParticleSnapshot, ViewmodelDepth, ViewmodelSettings,
};
use efeengine_render3d::fixtures;

use crate::cpu::{Surface, shade, shade_in_shadow};
use crate::harness::{Device, assert_near};
use crate::rig::Rig;
#[cfg(feature = "shader-registry")]
use crate::scene::unlit;
use crate::scene::{quad, renderer};

const WIDE_SIZE: (u32, u32) = (320, 180);

fn camera_with(entity: Entity, eye: Vec3, look_at: Vec3, fov_y: f32, near: f32, far: f32, size: (u32, u32)) -> CameraView {
    let camera = Camera { near, far, fov_y, ..Camera::perspective_3d() };
    let z = (eye - look_at).normalize();
    let x = Vec3::Y.cross(z).normalize();
    let pose = Affine3A::from_mat3_translation(Mat3::from_cols(x, z.cross(x), z), eye);
    let (view, projection) = camera_matrices_3d(&camera, pose, size).unwrap();
    CameraView {
        entity,
        position: eye.truncate(),
        rotation: 0.0,
        zoom: 1.0,
        kind: camera.kind,
        target: 0,
        near,
        far,
        fov_y,
        clear_color: [0.0, 0.0, 0.0, 1.0],
        viewport: size,
        view: view.to_cols_array_2d(),
        projection: projection.to_cols_array_2d(),
        view_projection: (projection * view).to_cols_array_2d(),
    }
}

fn cpu_perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    Mat4::from_cols(
        Vec4::new(f / aspect, 0.0, 0.0, 0.0),
        Vec4::new(0.0, f, 0.0, 0.0),
        Vec4::new(0.0, 0.0, far / (near - far), -1.0),
        Vec4::new(0.0, 0.0, near * far / (near - far), 0.0),
    )
}

fn project_with(vp: Mat4, size: (u32, u32), p: Vec3) -> (u32, u32) {
    let clip = vp * p.extend(1.0);
    let ndc = clip.truncate() / clip.w;
    let x = ((ndc.x * 0.5 + 0.5) * size.0 as f32).clamp(0.0, (size.0 - 1) as f32) as u32;
    let y = ((0.5 - ndc.y * 0.5) * size.1 as f32).clamp(0.0, (size.1 - 1) as f32) as u32;
    (x, y)
}

fn pbr_mat(color: [f32; 3], metallic: f32, roughness: f32) -> MaterialAsset {
    MaterialAsset { base_color: [color[0], color[1], color[2], 1.0], metallic, roughness, ..MaterialAsset::default() }
}

fn copy_scene(dst: &mut efeengine_render3d::contract::Scene3DFrame, src: &efeengine_render3d::contract::Scene3DFrame) {
    dst.frame = src.frame;
    dst.assets = src.assets.clone();
    dst.overrides.clone_from(&src.overrides);
    dst.lights.clone_from(&src.lights);
    dst.settings = src.settings;
    dst.live_windows.clone_from(&src.live_windows);
    dst.shadow_light = src.shadow_light;
    dst.point_shadow_lights.clone_from(&src.point_shadow_lights);
    dst.shadow_configs.clone_from(&src.shadow_configs);
    dst.non_casters.clone_from(&src.non_casters);
    dst.explicit_casters.clone_from(&src.explicit_casters);
    dst.viewmodels.clone_from(&src.viewmodels);
    #[cfg(feature = "shader-registry")]
    {
        dst.shaders = src.shaders.clone();
    }
}

#[cfg(feature = "shader-registry")]
fn solid_mat(rig: &mut Rig, id: u32, color: [f32; 4], blend: BlendMode) {
    let mat = MaterialAsset { base_color: color, unlit: true, double_sided: true, blend, ..MaterialAsset::default() };
    Arc::make_mut(&mut rig.scene.assets)
        .materials
        .insert(id, Arc::new(PublishedMaterial { revision: 1, material: mat, images: Vec::new() }));
}

/// Cascade 0 extends to cover viewmodels closer than `camera.near` or wider than `camera.fov_y`
/// when `receive_shadows` is enabled, while keeping world shadows pixel-identical otherwise.
#[cfg(all(feature = "pbr", feature = "shadows"))]
pub fn viewmodel_shadow_cascades_cover_near_and_wide_overrides(device: &Device) {
    let canvas = device.canvas(0, WIDE_SIZE);
    let mut r = renderer(&canvas);

    // 1. Nearer than camera.near (0.01 vs 0.5) with 4 cascades.
    let mut rig = Rig::new(Vec3::new(0.0, 0.10, 0.0), Vec3::new(0.0, 0.03, -0.25));
    rig.size = WIDE_SIZE;
    rig.camera = camera_with(rig.camera.entity, Vec3::new(0.0, 0.10, 0.0), Vec3::new(0.0, 0.03, -0.25), 0.6, 0.5, 100.0, WIDE_SIZE);
    rig.scene.settings.ambient = [0.06; 3];
    rig.scene.settings.shadows.cascades = 4;
    rig.scene.settings.shadows.distance = 20.0;
    rig.scene.settings.shadows.cascade_lambda = 0.65;
    rig.model(1, fixtures::cube(), pbr_mat([0.8, 0.8, 0.8], 0.0, 0.5), Vec::new());
    rig.sun(Vec3::new(0.0, -1.0, 0.0), 3.0, true);
    rig.place(1, Mat4::from_translation(Vec3::new(0.0, 2.0, -2.0)) * Mat4::from_scale(Vec3::new(8.0, 0.2, 8.0)));
    let weapon = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -0.25)) * Mat4::from_scale(Vec3::new(0.2, 0.06, 0.2)));
    rig.scene.viewmodels = vec![weapon];
    rig.scene.settings.viewmodel = ViewmodelSettings { near: Some(0.01), receive_shadows: true, ..Default::default() };

    let top = Vec3::new(0.0, 0.03, -0.25);
    let vm_vp_near =
        cpu_perspective(0.6, WIDE_SIZE.0 as f32 / WIDE_SIZE.1 as f32, 0.01, 100.0) * Mat4::from_cols_array_2d(&rig.camera.view);
    let (nx, ny) = project_with(vm_vp_near, WIDE_SIZE, top);
    let s_near = Surface { base: [0.8; 3], metallic: 0.0, roughness: 0.5, normal: Vec3::Y, world: top };
    let v_near = rig.draw(&mut r, &canvas);
    let want_near_shd = shade_in_shadow(&v_near.uniform, &s_near, Some(0));
    let want_near_lit = shade(&v_near.uniform, &s_near);
    assert!(want_near_lit[0] > want_near_shd[0] + 40);
    assert_near(canvas.read().at(nx, ny), want_near_shd, 4, "viewmodel closer than camera.near receives cascade 0 shadow");

    // 2. Wider than camera.fov_y (1.6 vs 0.4) off-axis inside cascade 0 depth range.
    let mut wide = Rig::new(Vec3::new(0.0, 0.35, 0.0), Vec3::new(0.0, 0.03, -1.2));
    wide.size = WIDE_SIZE;
    wide.camera = camera_with(wide.camera.entity, Vec3::new(0.0, 0.35, 0.0), Vec3::new(0.0, 0.03, -1.2), 0.4, 0.2, 100.0, WIDE_SIZE);
    wide.scene.settings.ambient = [0.06; 3];
    wide.scene.settings.shadows.cascades = 4;
    wide.scene.settings.shadows.distance = 20.0;
    wide.scene.settings.shadows.cascade_lambda = 0.65;
    wide.model(1, fixtures::cube(), pbr_mat([0.8, 0.8, 0.8], 0.0, 0.5), Vec::new());
    wide.sun(Vec3::new(0.0, -1.0, 0.0), 3.0, true);
    wide.place(1, Mat4::from_translation(Vec3::new(0.0, 2.0, -2.0)) * Mat4::from_scale(Vec3::new(10.0, 0.2, 8.0)));
    let off_weapon = wide.place(1, Mat4::from_translation(Vec3::new(1.5, 0.0, -1.2)) * Mat4::from_scale(Vec3::new(0.4, 0.06, 0.4)));
    wide.scene.viewmodels = vec![off_weapon];
    wide.scene.settings.viewmodel = ViewmodelSettings { fov_y: Some(1.6), receive_shadows: true, ..Default::default() };

    let off_top = Vec3::new(1.5, 0.03, -1.2);
    let vm_vp_wide =
        cpu_perspective(1.6, WIDE_SIZE.0 as f32 / WIDE_SIZE.1 as f32, 0.2, 100.0) * Mat4::from_cols_array_2d(&wide.camera.view);
    let (wx, wy) = project_with(vm_vp_wide, WIDE_SIZE, off_top);
    let s_wide = Surface { base: [0.8; 3], metallic: 0.0, roughness: 0.5, normal: Vec3::Y, world: off_top };
    let v_wide = wide.draw(&mut r, &canvas);
    let want_wide_shd = shade_in_shadow(&v_wide.uniform, &s_wide, Some(0));
    assert_near(canvas.read().at(wx, wy), want_wide_shd, 4, "off-axis viewmodel in wider fov_y receives cascade 0 shadow");

    // 3. World shadows stay pixel-identical when no viewmodel receives shadows or override is not wider/nearer.
    let mut world_rig = Rig::new(Vec3::new(0.0, 3.0, 4.0), Vec3::new(0.0, 0.0, -1.0));
    world_rig.size = WIDE_SIZE;
    world_rig.camera =
        camera_with(world_rig.camera.entity, Vec3::new(0.0, 3.0, 4.0), Vec3::new(0.0, 0.0, -1.0), 0.6, 0.5, 100.0, WIDE_SIZE);
    world_rig.scene.settings.shadows.cascades = 4;
    world_rig.scene.settings.shadows.distance = 20.0;
    world_rig.scene.settings.shadows.cascade_lambda = 0.65;
    world_rig.model(1, quad(), pbr_mat([0.8, 0.8, 0.8], 0.0, 0.8), Vec::new());
    world_rig.model(2, fixtures::cube(), pbr_mat([0.8, 0.8, 0.8], 0.0, 0.8), Vec::new());
    world_rig.place(1, Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2) * Mat4::from_scale(Vec3::splat(8.0)));
    world_rig.place(2, Mat4::from_translation(Vec3::new(0.0, 1.0, -1.0)));
    world_rig.sun(Vec3::new(-0.3, -1.0, -0.2), 3.0, true);

    let _ = world_rig.draw(&mut r, &canvas);
    let baseline = canvas.read();

    let hidden_vm = world_rig.place(2, Mat4::from_translation(Vec3::new(0.0, 0.0, 50.0)));
    world_rig.scene.viewmodels = vec![hidden_vm];
    world_rig.scene.settings.viewmodel =
        ViewmodelSettings { fov_y: Some(1.6), near: Some(0.01), receive_shadows: false, ..Default::default() };
    let _ = world_rig.draw(&mut r, &canvas);
    assert!(canvas.read() == baseline, "world shadows must stay pixel-identical when receive_shadows is false");

    world_rig.scene.settings.viewmodel =
        ViewmodelSettings { fov_y: Some(0.4), near: Some(0.8), receive_shadows: true, ..Default::default() };
    let _ = world_rig.draw(&mut r, &canvas);
    assert!(canvas.read() == baseline, "world shadows must stay pixel-identical when override is not wider/nearer");
}

/// `receive_no_shadow` must not be destroyed and recreated every frame when a second window
/// either culls the viewmodel or sees no shadow casters, and must invalidate when `env` changes.
#[cfg(all(feature = "pbr", feature = "shadows"))]
pub fn viewmodel_no_shadow_bind_group_retained_across_windows(device: &Device) {
    let mut rig0 = Rig::new(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, -3.0));
    rig0.size = WIDE_SIZE;
    rig0.camera = camera_with(rig0.camera.entity, Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, -3.0), 0.8, 0.1, 100.0, WIDE_SIZE);
    rig0.scene.live_windows = vec![0, 1];
    rig0.model(1, fixtures::cube(), pbr_mat([0.8, 0.8, 0.8], 0.0, 0.5), Vec::new());
    rig0.sun(Vec3::new(0.0, -1.0, 0.0), 3.0, true);
    rig0.place(1, Mat4::from_translation(Vec3::new(0.0, 2.0, -3.0)) * Mat4::from_scale(Vec3::new(2.0, 0.2, 2.0)));
    let weapon = rig0.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0)) * Mat4::from_scale(Vec3::splat(0.6)));
    rig0.scene.viewmodels = vec![weapon];
    rig0.scene.settings.environment = EnvironmentLight::Hemisphere { sky: [0.2, 0.4, 0.9], ground: [0.1, 0.05, 0.0], intensity: 1.0 };
    rig0.scene.settings.viewmodel.receive_shadows = false;

    let c0 = device.canvas(0, WIDE_SIZE);
    let c1 = device.canvas(1, WIDE_SIZE);
    let mut r = renderer(&c0);

    // Frame 1 window 0: creates receive_no_shadow (builds == 1).
    let _ = rig0.draw(&mut r, &c0);
    assert_eq!(r.receive_no_shadow_state(), (true, 1));

    // Window 1a: has shadow casters, but weapon is culled behind the camera.
    let mut rig1 = Rig::new(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, -3.0));
    rig1.size = WIDE_SIZE;
    rig1.camera = camera_with(rig1.camera.entity, Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, -3.0), 0.8, 0.1, 100.0, WIDE_SIZE);
    copy_scene(&mut rig1.scene, &rig0.scene);
    rig1.meshes = vec![rig0.meshes[0].clone()];
    let v1a = rig1.draw(&mut r, &c1);
    assert!(v1a.viewmodel.is_none() && v1a.shadow.is_some());
    assert_eq!(r.receive_no_shadow_state(), (true, 1), "window culling viewmodel must not drop receive_no_shadow");

    let _ = rig0.draw(&mut r, &c0);
    assert_eq!(r.receive_no_shadow_state(), (true, 1), "window 0 must reuse receive_no_shadow");

    // Window 1b: has no shadow casters (has_shadow == false).
    rig1.meshes.clear();
    let v1b = rig1.draw(&mut r, &c1);
    assert!(v1b.shadow.is_none());
    assert_eq!(r.receive_no_shadow_state(), (true, 1), "casterless window must not drop receive_no_shadow");

    let _ = rig0.draw(&mut r, &c0);
    assert_eq!(r.receive_no_shadow_state(), (true, 1), "window 0 must still reuse receive_no_shadow");

    // Changing environment light on window 1 invalidates the stale bind group so window 0 rebuilds it.
    let new_env =
        EnvironmentLight::Cubemap { cubemap: efeengine_render3d::contract::CubemapHandle { id: 9 }, intensity: 1.0, rotation_y: 0.0 };
    let cube = efeengine_render3d::contract::Cubemap::from_faces(std::array::from_fn(|_| {
        efeengine_core::render::Image::solid(4, 4, [20, 200, 40, 255])
    }))
    .unwrap();
    Arc::make_mut(&mut rig1.scene.assets)
        .cubemaps
        .insert(9, Arc::new(efeengine_render3d::contract::PublishedCubemap { revision: 1, cubemap: cube, average: [0.0, 0.6, 0.0] }));
    rig1.scene.settings.environment = new_env;
    rig0.scene.assets = rig1.scene.assets.clone();
    rig0.scene.settings.environment = new_env;
    let _ = rig1.draw(&mut r, &c1);
    assert!(!r.receive_no_shadow_state().0, "env change on window 1 must invalidate stale receive_no_shadow");
    let _ = rig0.draw(&mut r, &c0);
    assert_eq!(r.receive_no_shadow_state(), (true, 2), "window 0 rebuilds receive_no_shadow after env change");
}

/// Viewmodel GPU buffers and depth targets are stable across multi-window draws while viewmodels
/// exist, and freed once overrides are cleared or the last viewmodel is removed (even for a window
/// that stays in `live_windows` without drawing again).
pub fn viewmodel_resources_released_when_removed_and_stable_across_windows(device: &Device) {
    let mut rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    rig.size = WIDE_SIZE;
    rig.camera = camera_with(rig.camera.entity, Vec3::ZERO, Vec3::NEG_Z, 0.8, 0.1, 100.0, WIDE_SIZE);
    rig.scene.live_windows = vec![0, 1];
    rig.model(1, fixtures::cube(), pbr_mat([0.8, 0.2, 0.2], 0.0, 0.5), Vec::new());
    let _caster = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 2.0, -3.0)));
    let weapon = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)) * Mat4::from_scale(Vec3::splat(0.5)));
    rig.scene.viewmodels = vec![weapon];
    #[cfg(feature = "shadows")]
    {
        rig.sun(Vec3::new(0.0, -1.0, 0.0), 3.0, true);
        rig.scene.settings.environment = EnvironmentLight::Hemisphere { sky: [0.2, 0.3, 0.6], ground: [0.1, 0.1, 0.1], intensity: 1.0 };
    }
    rig.scene.settings.viewmodel = ViewmodelSettings { fov_y: Some(1.2), receive_shadows: false, ..Default::default() };

    #[cfg(feature = "shader-registry")]
    let _reg = {
        use crate::custom::register_effect;
        use efeengine_render3d::ShaderRegistry;
        let reg = ShaderRegistry::default();
        register_effect(
            &reg,
            "copy",
            0,
            "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
            Vec::new(),
        );
        rig.scene.shaders = reg.snapshot();
        reg
    };

    let c0 = device.canvas(0, WIDE_SIZE);
    let c1 = device.canvas(1, (160, 120));
    let mut r = renderer(&c0);

    // Both windows allocate viewmodel resources and (with shader-registry) viewmodel_depth targets.
    let _ = rig.draw(&mut r, &c0);
    let mut rig1 = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    rig1.size = (160, 120);
    rig1.camera = camera_with(rig1.camera.entity, Vec3::ZERO, Vec3::NEG_Z, 0.8, 0.1, 100.0, (160, 120));
    copy_scene(&mut rig1.scene, &rig.scene);
    rig1.meshes.clone_from(&rig.meshes);
    let _ = rig1.draw(&mut r, &c1);

    let (has_vm_view, has_no_shd) = r.viewmodel_resources_allocated();
    assert!(has_vm_view, "fov_y override allocates viewmodel_view");
    #[cfg(feature = "shadows")]
    assert!(has_no_shd, "receive_shadows=false with env+shadow allocates no_shadow_uniform");
    #[cfg(not(feature = "shadows"))]
    let _ = has_no_shd;
    #[cfg(feature = "shader-registry")]
    assert_eq!(r.residency().targets, 2, "two windows hold viewmodel_depth under post effects");

    // Window 1 with no visible viewmodel must not drop shared viewmodel_view / no_shadow_uniform.
    rig1.meshes = vec![rig.meshes[0].clone()];
    let _ = rig1.draw(&mut r, &c1);
    assert!(r.viewmodel_resources_allocated().0, "shared viewmodel_view survives window with culled viewmodel");
    #[cfg(feature = "shadows")]
    assert!(r.viewmodel_resources_allocated().1, "shared no_shadow_uniform survives window with culled viewmodel");

    // Re-draw window 1 with weapon so window 1 holds its own viewmodel_depth again.
    rig1.meshes.clone_from(&rig.meshes);
    let _ = rig1.draw(&mut r, &c1);
    #[cfg(feature = "shader-registry")]
    assert_eq!(r.residency().targets, 2);

    // Clearing projection overrides drops viewmodel_view even while viewmodels remain.
    rig.scene.settings.viewmodel.fov_y = None;
    let _ = rig.draw(&mut r, &c0);
    assert!(!r.viewmodel_resources_allocated().0, "clearing overrides drops viewmodel_view");

    // Re-enable override, then despawn all viewmodels while window 1 stays in live_windows without drawing.
    rig.scene.settings.viewmodel.fov_y = Some(1.2);
    let _ = rig.draw(&mut r, &c0);
    assert!(r.viewmodel_resources_allocated().0);

    rig.scene.viewmodels.clear();
    rig.meshes.retain(|m| m.entity != weapon);
    let _ = rig.draw(&mut r, &c0);
    assert_eq!(r.viewmodel_resources_allocated(), (false, false), "empty viewmodels frees viewmodel_view and no_shadow_uniform");
    #[cfg(feature = "shader-registry")]
    assert_eq!(r.residency().targets, 0, "empty viewmodels frees stale viewmodel_depth for inactive window 1");
}

/// Viewmodel with zero drawable items (missing/over-budget transparent mesh or over-budget alpha
/// particles) skips the viewmodel render pass and does not allocate `viewmodel_depth`.
pub fn viewmodel_skips_empty_pass_when_no_drawable_items(device: &Device) {
    let canvas = device.canvas(0, WIDE_SIZE);
    let mut r = renderer(&canvas);

    #[cfg(feature = "shader-registry")]
    let reg = {
        use crate::custom::register_effect;
        use efeengine_render3d::ShaderRegistry;
        let reg = ShaderRegistry::default();
        register_effect(
            &reg,
            "copy",
            0,
            "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
            Vec::new(),
        );
        reg
    };

    // Case A: transparent mesh whose geometry exceeds max_gpu_bytes.
    let mut rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    rig.size = WIDE_SIZE;
    rig.camera = camera_with(rig.camera.entity, Vec3::ZERO, Vec3::NEG_Z, 0.8, 0.1, 100.0, WIDE_SIZE);
    let glass = MaterialAsset { base_color: [1.0, 0.0, 0.0, 0.5], unlit: true, blend: BlendMode::Alpha, ..MaterialAsset::default() };
    rig.model(1, fixtures::sphere(24, 12), glass, Vec::new());
    let weapon = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)));
    rig.scene.viewmodels = vec![weapon];
    rig.scene.settings.max_gpu_bytes = 128;
    rig.scene.settings.viewmodel = ViewmodelSettings { depth: ViewmodelDepth::Clear, apply_post_effects: true, ..Default::default() };
    #[cfg(feature = "shader-registry")]
    {
        rig.scene.shaders = reg.snapshot();
        // Warm up the post effect first with no viewmodel so ready_effects is populated, then cap
        // max_gpu_bytes at just the post targets + params so forward_to_post stays true while the
        // transparent viewmodel mesh cannot fit.
        let saved = std::mem::take(&mut rig.scene.viewmodels);
        rig.scene.settings.max_gpu_bytes = 512 << 20;
        rig.meshes.clear();
        let _ = rig.draw(&mut r, &canvas);
        rig.scene.viewmodels = saved;
        rig.scene.settings.max_gpu_bytes = r.residency().bytes;
        rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)));
        rig.scene.viewmodels = vec![rig.meshes[0].entity];
    }
    let view = rig.prepare();
    assert!(view.viewmodel.as_ref().is_some_and(|vm| !vm.transparent_order.is_empty()));
    r.draw(&canvas.gpu(), &Target { view: &canvas.view, clear: true }, rig.camera.clear_color, &rig.scene, &view);
    assert_eq!(r.last_viewmodel_passes(), 0, "over-budget transparent viewmodel must skip empty pass");
    #[cfg(feature = "shader-registry")]
    assert_eq!(r.residency().targets, 0, "over-budget transparent viewmodel must not allocate viewmodel_depth");

    // Case B: alpha particles whose upload fails max_instance_bytes.
    let mut prig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    prig.size = WIDE_SIZE;
    prig.camera = camera_with(prig.camera.entity, Vec3::ZERO, Vec3::NEG_Z, 0.8, 0.1, 100.0, WIDE_SIZE);
    let em = prig.place(1, Mat4::IDENTITY);
    prig.meshes.clear();
    prig.scene.viewmodels = vec![em];
    prig.scene.particle_emitters = vec![ExtractedEmitter {
        entity: em,
        first: 0,
        count: 1,
        material: 0,
        blend: BlendMode::Alpha,
        billboard: efeengine_render3d::contract::BillboardMode::Spherical,
        world: Mat4::IDENTITY.to_cols_array_2d(),
        world_space: true,
    }];
    prig.scene.particle_pool = vec![ParticleSnapshot { pos: [0.0, 0.0, -2.0], size: 0.5, roll: 0.0, color: [1.0; 4] }];
    #[cfg(feature = "shader-registry")]
    {
        prig.scene.shaders = reg.snapshot();
    }
    let pview = prig.prepare();
    assert!(pview.viewmodel.as_ref().is_some_and(|vm| !vm.transparent_order.is_empty()));
    prig.scene.settings.max_instance_bytes = 8;
    r.draw(&canvas.gpu(), &Target { view: &canvas.view, clear: true }, prig.camera.clear_color, &prig.scene, &pview);
    assert_eq!(r.last_viewmodel_passes(), 0, "over-budget particle viewmodel must skip empty pass");
    #[cfg(feature = "shader-registry")]
    assert_eq!(r.residency().targets, 0, "over-budget particle viewmodel must not allocate viewmodel_depth");
}

/// A trusted custom material shared between a world mesh (rendered into `SCENE_COLOR_FORMAT`) and a
/// post-post viewmodel mesh (rendered into a different surface format) renders on both on frame 1.
#[cfg(feature = "shader-registry")]
pub fn custom_shared_material_two_formats_frame_one(device: &Device) {
    use crate::custom::register_effect;
    use efeengine_core::render::Gpu;
    use efeengine_core::wgpu;
    use efeengine_render3d::{ShaderDesc, ShaderKind, ShaderRegistry, ShaderStatus};
    use std::sync::mpsc;

    let bgra = wgpu::TextureFormat::Bgra8UnormSrgb;
    let needed = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
    let alt_format = if device.adapter.get_texture_format_features(bgra).allowed_usages.contains(needed) {
        bgra
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };

    let texture = device.handle.create_texture(&wgpu::TextureDescriptor {
        label: Some("alt format target"),
        size: wgpu::Extent3d { width: WIDE_SIZE.0, height: WIDE_SIZE.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: alt_format,
        usage: needed,
        view_formats: &[],
    });
    let view_tex = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let gpu = Gpu {
        window: 0,
        adapter: &device.adapter,
        instance: &efeengine_core::wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle()),
        backend: device.adapter.get_info().backend,
        device: &device.handle,
        queue: &device.queue,
        surface_format: alt_format,
        size: WIDE_SIZE,
        scale_factor: 1.0,
    };
    let mut r = efeengine_render3d::ForwardRenderer::new(efeengine_render3d::Diagnostics::default());
    efeengine_core::render::Renderer3D::init(&mut r, &gpu);

    let mut rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    rig.size = WIDE_SIZE;
    rig.camera = camera_with(rig.camera.entity, Vec3::ZERO, Vec3::NEG_Z, 0.8, 0.1, 100.0, WIDE_SIZE);
    rig.model(1, quad(), unlit([1.0, 0.0, 0.0, 1.0]), Vec::new());
    solid_mat(&mut rig, 50, [1.0, 0.0, 0.0, 1.0], BlendMode::Opaque);
    let world_mesh = rig.place(1, Mat4::from_translation(Vec3::new(-0.9, 0.0, -3.0)) * Mat4::from_scale(Vec3::splat(0.8)));
    let vm_mesh = rig.place(1, Mat4::from_translation(Vec3::new(0.9, 0.0, -3.0)) * Mat4::from_scale(Vec3::splat(0.8)));
    rig.scene.overrides = vec![(world_mesh, MaterialHandle { id: 50 }), (vm_mesh, MaterialHandle { id: 50 })];
    rig.scene.overrides.sort_unstable_by_key(|(e, _)| e.id());
    rig.scene.viewmodels = vec![vm_mesh];
    rig.scene.settings.viewmodel = ViewmodelSettings { apply_post_effects: false, ..Default::default() };

    // Warm up the post effect so world uses SCENE_COLOR_FORMAT while viewmodel uses alt_format.
    let reg = ShaderRegistry::default();
    register_effect(
        &reg,
        "copy",
        0,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
        Vec::new(),
    );
    rig.scene.shaders = reg.snapshot();
    let warm = rig.prepare();
    r.draw(&gpu, &Target { view: &view_tex, clear: true }, [0.0, 0.0, 0.0, 1.0], &rig.scene, &warm);

    // Enable trusted custom material M outputting yellow and draw frame 1.
    let custom_wgsl = r"
struct Light { position_kind: vec4<f32>, direction_range: vec4<f32>, color_intensity: vec4<f32> }
struct View { view_projection: mat4x4<f32>, view: mat4x4<f32>, eye_exposure: vec4<f32>, ambient: vec4<f32>, counts: vec4<u32>, lights: array<Light, 16>, sky: vec4<f32> }
struct Params { slots: array<vec4<f32>, 16> }
@group(0) @binding(0) var<uniform> view: View;
@group(2) @binding(0) var<uniform> params: Params;
@fragment fn fs_custom() -> @location(0) vec4<f32> { return params.slots[0]; }
";
    let mat_id = reg
        .register(
            "test",
            ShaderDesc {
                name: "shared_two_fmt".to_owned(),
                kind: ShaderKind::Material,
                wgsl: Arc::from(custom_wgsl),
                vertex: None,
                fragment: Some("fs_custom".to_owned()),
                compute: None,
                params: vec![[0.9, 0.9, 0.1, 1.0]],
                textures: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(reg.enable(mat_id), ShaderStatus::Pending);
    reg.set_material(mat_id, MaterialHandle { id: 50 });
    rig.scene.shaders = reg.snapshot();
    let frame1 = rig.prepare();
    r.draw(&gpu, &Target { view: &view_tex, clear: true }, [0.0, 0.0, 0.0, 1.0], &rig.scene, &frame1);

    let (w, h) = WIDE_SIZE;
    let padded = (w * 4).div_ceil(256) * 256;
    let buf = device.handle.create_buffer(&wgpu::BufferDescriptor {
        label: Some("alt readback"),
        size: u64::from(padded * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.handle.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
        },
        texture.size(),
    );
    device.queue.submit([encoder.finish()]);
    let slice = buf.slice(..);
    let (tx, rx) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| tx.send(res).unwrap());
    device.handle.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = slice.get_mapped_range().unwrap();
    let sample = |x: u32, y: u32| -> [u8; 3] {
        let i = (y * padded + x * 4) as usize;
        if alt_format == wgpu::TextureFormat::Bgra8UnormSrgb {
            [data[i + 2], data[i + 1], data[i]]
        } else {
            [data[i], data[i + 1], data[i + 2]]
        }
    };
    let vp = Mat4::from_cols_array_2d(&rig.camera.view_projection);
    let (wx, wy) = project_with(vp, WIDE_SIZE, Vec3::new(-0.9, 0.0, -3.0));
    let (vx, vy) = project_with(vp, WIDE_SIZE, Vec3::new(0.9, 0.0, -3.0));
    let want = if alt_format.is_srgb() { crate::custom::linear([0.9, 0.9, 0.1]) } else { [230, 230, 26] };
    assert_near(sample(wx, wy), want, 4, "world mesh uses custom material on frame 1");
    assert_near(sample(vx, vy), want, 4, "post-post viewmodel uses custom material on frame 1 without flashing fallback");
}
