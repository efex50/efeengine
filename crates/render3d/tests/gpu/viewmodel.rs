//! GPU pixel tests for the first-person viewmodel / overlay layer (`RenderLayer`, `ViewmodelSettings`)
//! on both Vulkan and GL with WebGL2 limits, checked against independent CPU calculations.

use std::sync::Arc;

use efeengine_core::glam::{Mat4, Vec3, Vec4};
use efeengine_core::render::{CameraView, Renderer3D};
use efeengine_render3d::contract::{
    BillboardMode, BlendMode, EnvironmentLight, ExtractedDecal, ExtractedEmitter, ExtractedLight, LightKind, MaterialAsset,
    ParticleSnapshot, PublishedMaterial, ViewmodelDepth, ViewmodelSettings,
};
use efeengine_render3d::{Billboard, MaterialHandle, Render3DStatus, fixtures};

use crate::cpu::{Surface, encode, shade, shade_in_shadow};
use crate::harness::{Device, assert_near};
use crate::rig::{Rig, camera};
use crate::scene::{quad, renderer, unlit};

const SIZE: (u32, u32) = (256, 192);

fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn pixel_linear(px: &crate::harness::Pixels, x: u32, y: u32) -> [f32; 3] {
    let [r, g, b] = px.at(x, y);
    [srgb_to_linear(r as f32 / 255.0), srgb_to_linear(g as f32 / 255.0), srgb_to_linear(b as f32 / 255.0)]
}

fn assert_rgb_near(got: [f32; 3], want: [f32; 3], tol: f32, label: &str) {
    for (c, name) in [(0, "R"), (1, "G"), (2, "B")] {
        assert!((got[c] - want[c]).abs() <= tol, "{label} {name}: got {:.4}, want {:.4} (tol {tol:.4})", got[c], want[c]);
    }
}

fn pbr_mat(color: [f32; 3], metallic: f32, roughness: f32) -> MaterialAsset {
    MaterialAsset { base_color: [color[0], color[1], color[2], 1.0], metallic, roughness, ..MaterialAsset::default() }
}

fn solid_mat(rig: &mut Rig, id: u32, color: [f32; 4], blend: BlendMode) {
    let mat = MaterialAsset { base_color: color, unlit: true, double_sided: true, blend, ..MaterialAsset::default() };
    Arc::make_mut(&mut rig.scene.assets)
        .materials
        .insert(id, Arc::new(PublishedMaterial { revision: 1, material: mat, images: Vec::new() }));
}

/// Independent right-handed `[0, 1]` perspective projection for pixel-bound verification.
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

fn set_cam(rig: &mut Rig, eye: Vec3, look_at: Vec3, fov_y: f32) {
    rig.size = SIZE;
    rig.camera = camera(rig.camera.entity, eye, look_at, Vec3::Y, fov_y, SIZE);
}

fn sort_viewmodels(rig: &mut Rig) {
    rig.scene.viewmodels.sort_unstable_by_key(|e| e.id());
    rig.scene.explicit_casters.sort_unstable_by_key(|e| e.id());
}

fn push_point_light(rig: &mut Rig, pos: Vec3, color: [f32; 3], intensity: f32, range: f32) {
    let id = rig.place(1, Mat4::from_translation(Vec3::new(0.0, -1000.0, 0.0)));
    rig.meshes.pop();
    rig.scene.lights.push(ExtractedLight { entity: id, color, intensity, kind: LightKind::Point { position: pos.to_array(), range } });
}

fn draw_resize_check(cam: &CameraView) -> Mat4 {
    Mat4::from_cols_array_2d(&cam.view_projection)
}

/// Without a viewmodel layer nothing extra is allocated; with one, a box inside/behind a world
/// wall is fully visible under both `Clear` and `Compressed`, uses its own FOV/near/far matching
/// an independent CPU projection, and matches CPU PBR lighting (directional + point + ambient).
pub fn viewmodel_inside_wall_fov_and_lighting_match_cpu(device: &Device) {
    // 1. Baseline: no viewmodel allocates nothing extra and stays unchanged.
    let mut base_rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    set_cam(&mut base_rig, Vec3::ZERO, Vec3::NEG_Z, 0.6);
    base_rig.scene.settings.ambient = [0.05; 3];
    base_rig.model(1, quad(), unlit([0.1, 0.2, 0.8, 1.0]), Vec::new());
    base_rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -1.0)) * Mat4::from_scale(Vec3::splat(6.0)));
    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    let base_view = base_rig.draw(&mut r, &canvas);
    assert!(base_view.viewmodel.is_none());
    let base_residency = r.residency();
    assert_eq!(base_residency.targets, 1);
    let base_px = canvas.read();

    // 2. Same wall + viewmodel PBR box behind the wall at z = -2.0 (would be completely hidden in WORLD).
    let mut rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    set_cam(&mut rig, Vec3::ZERO, Vec3::NEG_Z, 0.6);
    rig.scene.settings.ambient = [0.06, 0.05, 0.04];
    rig.model(1, quad(), unlit([0.1, 0.2, 0.8, 1.0]), Vec::new());
    rig.model(2, fixtures::cube(), pbr_mat([0.8, 0.3, 0.2], 0.1, 0.4), Vec::new());
    rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -1.0)) * Mat4::from_scale(Vec3::splat(6.0)));
    let weapon = rig.place(2, Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)) * Mat4::from_scale(Vec3::splat(0.6)));
    rig.scene.viewmodels = vec![weapon];
    rig.sun(Vec3::new(-0.3, -0.4, -1.0), 2.5, false);
    push_point_light(&mut rig, Vec3::new(0.8, 0.5, -1.1), [0.3, 0.9, 0.5], 6.0, 10.0);

    let wall_rgb = encode([0.1f64, 0.2, 0.8].into());
    for (depth, label) in [
        (ViewmodelDepth::Clear, "clear"),
        (ViewmodelDepth::Compressed { max_depth: 0.1 }, "compressed"),
        (ViewmodelDepth::Compressed { max_depth: -5.0 }, "compressed-clamped-lo"),
        (ViewmodelDepth::Compressed { max_depth: 2.0 }, "compressed-clamped-hi"),
        (ViewmodelDepth::Compressed { max_depth: f32::NAN }, "compressed-nan"),
    ] {
        rig.scene.settings.viewmodel = ViewmodelSettings { depth, ..ViewmodelSettings::default() };
        let view = rig.draw(&mut r, &canvas);
        let px = canvas.read();
        let center_surface =
            Surface { base: [0.8, 0.3, 0.2], metallic: 0.1, roughness: 0.4, normal: Vec3::Z, world: Vec3::new(0.0, 0.0, -1.7) };
        let want = shade(&view.uniform, &center_surface);
        let occluded = matches!(depth, ViewmodelDepth::Compressed { max_depth } if max_depth > 1.0 || max_depth.is_nan());
        if occluded {
            // Clamped / non-finite falls back to 1.0 so the closer wall at z = -1.0 hides it.
            assert_near(px.at(SIZE.0 / 2, SIZE.1 / 2), wall_rgb, 2, &format!("{label} wall occludes"));
        } else {
            assert_near(px.at(SIZE.0 / 2, SIZE.1 / 2), want, 4, &format!("{label} weapon center lit"));
            // Corner pixel remains the untouched world wall.
            assert_near(px.at(8, 8), wall_rgb, 2, &format!("{label} wall corner"));
            assert_near(px.at(8, 8), base_px.at(8, 8), 1, &format!("{label} wall matches baseline"));
        }
        assert_eq!(r.residency().targets, 1, "{label} reuses single depth target when post is off");
    }

    // 3. Own FOV changes viewmodel pixel bounds without changing world cube pixel bounds.
    let mut fov_rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    set_cam(&mut fov_rig, Vec3::ZERO, Vec3::NEG_Z, 0.6);
    fov_rig.model(1, fixtures::cube(), unlit([0.0, 1.0, 0.0, 1.0]), Vec::new());
    fov_rig.model(2, fixtures::cube(), unlit([1.0, 0.0, 0.0, 1.0]), Vec::new());
    // World green cube on the left at z = -4.0.
    fov_rig.place(1, Mat4::from_translation(Vec3::new(-0.9, 0.0, -4.0)) * Mat4::from_scale(Vec3::splat(0.6)));
    // Viewmodel red cube on the right at z = -4.0.
    let vm_cube = fov_rig.place(2, Mat4::from_translation(Vec3::new(0.9, 0.0, -4.0)) * Mat4::from_scale(Vec3::splat(0.6)));
    fov_rig.scene.viewmodels = vec![vm_cube];
    fov_rig.scene.settings.viewmodel = ViewmodelSettings { fov_y: Some(1.4), near: Some(0.01), far: Some(10.0), ..Default::default() };

    let mut fov_r = renderer(&canvas);
    let fov_view = fov_rig.draw(&mut fov_r, &canvas);
    let px = canvas.read();
    let world_vp = draw_resize_check(&fov_rig.camera);
    let vm_proj = cpu_perspective(1.4, SIZE.0 as f32 / SIZE.1 as f32, 0.01, 10.0);
    let vm_vp = vm_proj * Mat4::from_cols_array_2d(&fov_rig.camera.view);
    assert!(fov_view.viewmodel.as_ref().unwrap().uniform.is_some());

    let (wx_in, wy) = project_with(world_vp, SIZE, Vec3::new(-0.9, 0.0, -3.7));
    assert_near(px.at(wx_in, wy), [0, 255, 0], 2, "world cube center green");
    let (_, wy_top) = project_with(world_vp, SIZE, Vec3::new(-0.9, 0.3, -3.7));
    assert_near(px.at(wx_in, wy_top.saturating_sub(4)), [0, 0, 0], 2, "world cube outer edge black");
    // Sample just inside and just outside the top edge of the viewmodel cube under fov_y = 1.4.
    let (vx, vy_top) = project_with(vm_vp, SIZE, Vec3::new(0.9, 0.3, -3.7));
    let (_, vy_world_top) = project_with(world_vp, SIZE, Vec3::new(0.9, 0.3, -3.7));
    assert!(vy_top > vy_world_top + 8, "wider viewmodel FOV shrinks cube: {vy_top} vs {vy_world_top}");
    assert_near(px.at(vx, vy_top + 4), [255, 0, 0], 2, "inside viewmodel cube top (vm FOV)");
    assert_near(px.at(vx, vy_top.saturating_sub(4)), [0, 0, 0], 2, "outside viewmodel cube top (vm FOV)");
    // Where the world FOV would have placed the red cube, it must be black.
    assert_near(px.at(vx, vy_world_top + 4), [0, 0, 0], 2, "world FOV position is empty for viewmodel");

    // 4. Own near plane: quad at z = -0.05 (inside camera near = 0.1) is visible with near = Some(0.01).
    let mut near_rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    set_cam(&mut near_rig, Vec3::ZERO, Vec3::NEG_Z, 0.8);
    near_rig.model(1, quad(), unlit([0.0, 1.0, 1.0, 1.0]), Vec::new());
    let close = near_rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -0.05)) * Mat4::from_scale(Vec3::splat(0.2)));
    near_rig.scene.viewmodels = vec![close];
    near_rig.scene.settings.viewmodel = ViewmodelSettings { near: Some(0.01), far: Some(2.0), ..Default::default() };
    let mut near_r = renderer(&canvas);
    near_rig.draw(&mut near_r, &canvas);
    assert_near(canvas.read().at(SIZE.0 / 2, SIZE.1 / 2), [0, 255, 255], 2, "viewmodel inside camera near plane");

    // 5. Own far plane: quad at z = -10.0 is clipped when far = Some(2.0) even though camera.far is larger.
    let mut far_rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    set_cam(&mut far_rig, Vec3::ZERO, Vec3::NEG_Z, 0.8);
    far_rig.model(1, quad(), unlit([1.0, 0.0, 1.0, 1.0]), Vec::new());
    let distant = far_rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -10.0)) * Mat4::from_scale(Vec3::splat(6.0)));
    far_rig.scene.viewmodels = vec![distant];
    let mut far_r = renderer(&canvas);
    far_rig.scene.settings.viewmodel = ViewmodelSettings { near: Some(0.1), far: Some(2.0), ..Default::default() };
    far_rig.draw(&mut far_r, &canvas);
    assert_near(canvas.read().at(SIZE.0 / 2, SIZE.1 / 2), [0, 0, 0], 2, "viewmodel clipped by own far plane");
    far_rig.scene.settings.viewmodel = ViewmodelSettings { near: Some(0.1), far: Some(20.0), ..Default::default() };
    far_rig.draw(&mut far_r, &canvas);
    assert_near(canvas.read().at(SIZE.0 / 2, SIZE.1 / 2), [255, 0, 255], 2, "viewmodel visible inside own far plane");
}

/// Viewmodel receives world shadows when enabled, ignores them when disabled (while retaining
/// environment IBL), and only casts shadows when explicitly marked with `ShadowCaster { enabled: 1 }`.
#[cfg(all(feature = "pbr", feature = "shadows"))]
pub fn viewmodel_shadows_and_environment(device: &Device) {
    let mut rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    set_cam(&mut rig, Vec3::ZERO, Vec3::NEG_Z, 0.8);
    rig.scene.settings.ambient = [0.08; 3];
    rig.scene.settings.shadows.distance = 20.0;
    rig.model(1, fixtures::cube(), pbr_mat([0.8, 0.8, 0.8], 0.0, 0.5), Vec::new());
    rig.sun(Vec3::new(0.0, -1.0, 0.0), 3.0, true);
    // Blocker overhead at y = 2.0, z = -3.0 casts shadow straight down onto weapon at y = 0, z = -3.0.
    rig.place(1, Mat4::from_translation(Vec3::new(0.0, 2.0, -3.0)) * Mat4::from_scale(Vec3::new(2.0, 0.2, 2.0)));
    let weapon = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0)) * Mat4::from_scale(Vec3::splat(0.8)));
    rig.scene.viewmodels = vec![weapon];
    // Look down slightly so the lit +Y face of the weapon is visible.
    set_cam(&mut rig, Vec3::new(0.0, 1.2, 0.0), Vec3::new(0.0, 0.0, -3.0), 0.8);

    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    let top_surface = Surface { base: [0.8, 0.8, 0.8], metallic: 0.0, roughness: 0.5, normal: Vec3::Y, world: Vec3::new(0.0, 0.4, -3.0) };
    let (sx, sy) = project_with(Mat4::from_cols_array_2d(&rig.camera.view_projection), SIZE, Vec3::new(0.0, 0.4, -3.0));

    // receive_shadows = true: shaded in shadow.
    rig.scene.settings.viewmodel.receive_shadows = true;
    let view_shd = rig.draw(&mut r, &canvas);
    let want_shadowed = shade_in_shadow(&view_shd.uniform, &top_surface, Some(0));
    assert_near(canvas.read().at(sx, sy), want_shadowed, 4, "viewmodel receives directional shadow");

    // receive_shadows = false (no env): unshadowed.
    rig.scene.settings.viewmodel.receive_shadows = false;
    let view_unshd = rig.draw(&mut r, &canvas);
    let want_lit = shade(&view_unshd.uniform, &top_surface);
    assert_near(canvas.read().at(sx, sy), want_lit, 4, "viewmodel ignores shadow when disabled");
    assert!(want_lit[0] > want_shadowed[0] + 40, "shadow meaningfully darkens surface");

    // receive_shadows = false WITH Hemisphere IBL + active world shadows: matches unshadowed IBL render.
    rig.scene.settings.environment = EnvironmentLight::Hemisphere { sky: [0.2, 0.4, 0.9], ground: [0.1, 0.05, 0.0], intensity: 1.5 };
    rig.scene.settings.viewmodel.receive_shadows = false;
    rig.draw(&mut r, &canvas);
    let vm_no_shd_ibl = canvas.read().at(sx, sy);
    // Remove blocker and enable receive_shadows: should match pixel-for-pixel!
    let blocker = rig.meshes.remove(0);
    rig.scene.settings.viewmodel.receive_shadows = true;
    rig.draw(&mut r, &canvas);
    let vm_unblocked_ibl = canvas.read().at(sx, sy);
    assert_near(vm_no_shd_ibl, vm_unblocked_ibl, 2, "receive_shadows=false keeps environment IBL");
    // Re-add blocker with receive_shadows = true: must be darker than unblocked IBL!
    rig.meshes.insert(0, blocker);
    rig.draw(&mut r, &canvas);
    let vm_blocked_ibl = canvas.read().at(sx, sy);
    assert!(vm_no_shd_ibl[0] > vm_blocked_ibl[0] + 25, "IBL+no-shadow ({vm_no_shd_ibl:?}) brighter than shadowed ({vm_blocked_ibl:?})");

    // Casting: viewmodel alone casts NO shadow by default; adding to explicit_casters DOES cast.
    let mut cast_rig = Rig::new(Vec3::new(0.0, 2.5, 4.0), Vec3::ZERO);
    set_cam(&mut cast_rig, Vec3::new(0.0, 2.5, 4.0), Vec3::ZERO, 0.8);
    cast_rig.scene.settings.ambient = [0.05; 3];
    cast_rig.scene.settings.shadows.distance = 20.0;
    cast_rig.model(1, quad(), pbr_mat([0.8, 0.8, 0.8], 0.0, 0.8), Vec::new());
    cast_rig.model(2, fixtures::cube(), pbr_mat([0.8, 0.2, 0.2], 0.0, 0.6), Vec::new());
    // Floor at y = 0.
    cast_rig.place(1, Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2) * Mat4::from_scale(Vec3::splat(6.0)));
    let vm_caster = cast_rig.place(2, Mat4::from_translation(Vec3::new(0.0, 1.5, 0.0)));
    cast_rig.scene.viewmodels = vec![vm_caster];
    cast_rig.sun(Vec3::new(0.0, -1.0, 0.0), 3.0, true);
    let (fx, fy) = project_with(Mat4::from_cols_array_2d(&cast_rig.camera.view_projection), SIZE, Vec3::new(0.0, 0.0, 0.0));

    let mut cast_r = renderer(&canvas);
    let v_no_cast = cast_rig.draw(&mut cast_r, &canvas);
    let floor_s = Surface { base: [0.8, 0.8, 0.8], metallic: 0.0, roughness: 0.8, normal: Vec3::Y, world: Vec3::ZERO };
    assert_near(canvas.read().at(fx, fy), shade(&v_no_cast.uniform, &floor_s), 4, "viewmodel does not cast shadow by default");

    cast_rig.scene.explicit_casters = vec![vm_caster];
    sort_viewmodels(&mut cast_rig);
    let v_cast = cast_rig.draw(&mut cast_r, &canvas);
    assert_near(canvas.read().at(fx, fy), shade_in_shadow(&v_cast.uniform, &floor_s, Some(0)), 4, "explicit ShadowCaster viewmodel casts");
}

/// World decals and world transparent objects never draw over the viewmodel.
pub fn viewmodel_world_decals_and_transparents_stay_behind(device: &Device) {
    let mut rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    set_cam(&mut rig, Vec3::ZERO, Vec3::NEG_Z, 0.8);
    rig.model(1, quad(), unlit([0.2, 0.2, 0.2, 1.0]), Vec::new());
    rig.model(2, fixtures::cube(), unlit([0.0, 1.0, 0.0, 1.0]), Vec::new());
    solid_mat(&mut rig, 10, [1.0, 0.0, 0.0, 1.0], BlendMode::Alpha); // decal: red
    solid_mat(&mut rig, 11, [0.0, 0.0, 1.0, 0.7], BlendMode::Alpha); // world glass: blue

    // World wall at z = -3.0.
    rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0)) * Mat4::from_scale(Vec3::splat(8.0)));
    // World blue transparent glass at z = -1.0 (CLOSER to camera than the weapon's world z = -2.0!).
    let glass = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -1.0)) * Mat4::from_scale(Vec3::splat(6.0)));
    rig.scene.overrides = vec![(glass, MaterialHandle { id: 11 })];
    // World red decal projected onto the wall at z = -3.0 (oriented so local -Y points along -Z).
    let dec = rig.place(1, Mat4::from_translation(Vec3::new(0.0, -100.0, 0.0)));
    rig.meshes.pop();
    rig.scene.decals = vec![ExtractedDecal {
        entity: dec,
        material: 10,
        layer: 0,
        normal_fade: 0.0,
        opacity: 1.0,
        world: (Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0))
            * Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2)
            * Mat4::from_scale(Vec3::splat(4.0)))
        .to_cols_array_2d(),
    }];
    // Green viewmodel weapon box at z = -2.0.
    let weapon = rig.place(2, Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)) * Mat4::from_scale(Vec3::splat(0.6)));
    rig.scene.viewmodels = vec![weapon];
    sort_viewmodels(&mut rig);

    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    rig.draw(&mut r, &canvas);
    let px = canvas.read();
    // Center is pure green viewmodel (untouched by red decal and untouched by closer blue glass).
    assert_near(px.at(SIZE.0 / 2, SIZE.1 / 2), [0, 255, 0], 2, "weapon untouched by world decal and glass");
    // Outside weapon: wall got red decal (1,0,0), then blue glass at alpha 0.7 => (0.3, 0, 0.7).
    assert_rgb_near(pixel_linear(&px, 12, 12), [0.3, 0.0, 0.7], 0.04, "world wall receives decal and glass");
}

/// Billboards, blend modes (alpha + additive), and particle emitters inside the viewmodel layer
/// draw on top of world geometry and obey viewmodel FOV.
pub fn viewmodel_billboard_blend_and_particles(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO);
    set_cam(&mut rig, Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, 0.8);
    rig.model(1, quad(), unlit([0.2, 0.2, 0.2, 1.0]), Vec::new());
    solid_mat(&mut rig, 10, [1.0, 0.0, 0.0, 0.5], BlendMode::Alpha);
    solid_mat(&mut rig, 11, [0.0, 0.8, 0.0, 1.0], BlendMode::Additive);

    // World gray wall at z = 1.0.
    rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, 1.0)) * Mat4::from_scale(Vec3::splat(8.0)));
    // Viewmodel alpha billboard rotated away from the camera on the left, behind the wall at z = 0.0.
    let bb = rig.place(
        1,
        Mat4::from_translation(Vec3::new(-0.8, 0.0, 0.0))
            * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2)
            * Mat4::from_scale(Vec3::splat(0.7)),
    );
    rig.scene.billboards = vec![(bb, Billboard::SPHERICAL)];
    // Viewmodel additive muzzle quad on the right behind the wall.
    let add = rig.place(1, Mat4::from_translation(Vec3::new(0.8, 0.0, 0.0)) * Mat4::from_scale(Vec3::splat(0.7)));
    rig.scene.overrides = vec![(bb, MaterialHandle { id: 10 }), (add, MaterialHandle { id: 11 })];
    rig.scene.overrides.sort_by_key(|(e, _)| e.id());
    // Viewmodel particle at center behind the wall (no world particles at all).
    let em_entity = rig.place(1, Mat4::from_translation(Vec3::new(0.0, -100.0, 0.0)));
    rig.meshes.pop();
    rig.scene.particle_pool = vec![ParticleSnapshot { pos: [0.0, 0.0, 0.0], size: 0.7, color: [0.0, 0.0, 1.0, 1.0], roll: 0.0 }];
    rig.scene.particle_emitters = vec![ExtractedEmitter {
        entity: em_entity,
        first: 0,
        count: 1,
        material: 0,
        blend: BlendMode::Alpha,
        billboard: BillboardMode::Spherical,
        world: Mat4::IDENTITY.to_cols_array_2d(),
        world_space: true,
    }];
    rig.scene.viewmodels = vec![bb, add, em_entity];
    sort_viewmodels(&mut rig);
    rig.scene.settings.viewmodel = ViewmodelSettings { fov_y: Some(1.0), ..Default::default() };

    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    let view = rig.draw(&mut r, &canvas);
    let vm_vp = Mat4::from_cols_array_2d(&view.viewmodel.as_ref().unwrap().uniform.as_ref().unwrap().view_projection);
    let px = canvas.read();

    let (bx, by) = project_with(vm_vp, SIZE, Vec3::new(-0.8, 0.0, 0.0));
    let (ax, ay) = project_with(vm_vp, SIZE, Vec3::new(0.8, 0.0, 0.0));
    let (px_c, py_c) = project_with(vm_vp, SIZE, Vec3::new(0.0, 0.0, 0.0));
    // Alpha red(0.5) over gray(0.2) => (0.6, 0.1, 0.1).
    assert_rgb_near(pixel_linear(&px, bx, by), [0.6, 0.1, 0.1], 0.04, "viewmodel alpha billboard");
    // Additive green(0.8) over gray(0.2) => (0.2, 1.0, 0.2).
    assert_rgb_near(pixel_linear(&px, ax, ay), [0.2, 1.0, 0.2], 0.04, "viewmodel additive quad");
    // Viewmodel blue particle over gray(0.2) => (0, 0, 1).
    assert_rgb_near(pixel_linear(&px, px_c, py_c), [0.0, 0.0, 1.0], 0.04, "viewmodel particle on top of wall");
}

/// Skinned models render cleanly in the viewmodel layer behind a world wall.
#[cfg(feature = "skinning")]
pub fn viewmodel_skinned_model_draws_over_wall(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.9, 3.0), Vec3::new(0.0, 0.9, 0.0));
    set_cam(&mut rig, Vec3::new(0.0, 0.9, 3.0), Vec3::new(0.0, 0.9, 0.0), 0.8);
    rig.scene.settings.ambient = [0.25; 3];
    rig.sun(Vec3::new(0.0, -0.3, -1.0), 2.0, false);
    rig.model(1, quad(), unlit([0.0, 0.0, 0.6, 1.0]), Vec::new());
    rig.asset(2, fixtures::character());
    // World blue wall at z = 1.5 blocking the character at z = 0.0.
    rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.9, 1.5)) * Mat4::from_scale(Vec3::splat(8.0)));
    let arm = rig.play(2, Mat4::IDENTITY, None);
    rig.scene.viewmodels = vec![arm];
    sort_viewmodels(&mut rig);

    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    // Reference render with no wall blocking the character.
    let mut ref_rig = Rig::new(Vec3::new(0.0, 0.9, 3.0), Vec3::new(0.0, 0.9, 0.0));
    set_cam(&mut ref_rig, Vec3::new(0.0, 0.9, 3.0), Vec3::new(0.0, 0.9, 0.0), 0.8);
    ref_rig.scene.settings.ambient = [0.25; 3];
    ref_rig.sun(Vec3::new(0.0, -0.3, -1.0), 2.0, false);
    ref_rig.asset(2, fixtures::character());
    ref_rig.play(2, Mat4::IDENTITY, None);
    let mut ref_r = renderer(&canvas);
    ref_rig.draw(&mut ref_r, &canvas);
    let ref_center = canvas.read().at(SIZE.0 / 2, SIZE.1 / 2);

    rig.draw(&mut r, &canvas);
    let px = canvas.read();
    // Character torso matches the unblocked render and overrides the blue wall at center.
    let center = px.at(SIZE.0 / 2, SIZE.1 / 2);
    let wall = px.at(8, 8);
    assert_near(wall, encode([0.0f64, 0.0, 0.6].into()), 2, "wall background");
    assert_near(center, ref_center, 2, "skinned viewmodel matches unblocked reference");
    assert!(
        center[0].abs_diff(wall[0]) > 20 || center[1].abs_diff(wall[1]) > 20 || center[2].abs_diff(wall[2]) > 20,
        "skinned viewmodel visible over wall: {center:?} vs {wall:?}"
    );
}

/// Multiple windows and resizing keep viewmodel depth attachments isolated and cleanly recreated.
pub fn viewmodel_two_windows_and_resize(device: &Device) {
    let mut rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    set_cam(&mut rig, Vec3::ZERO, Vec3::NEG_Z, 0.8);
    rig.scene.live_windows = vec![0, 1];
    rig.model(1, quad(), unlit([0.2, 0.2, 0.2, 1.0]), Vec::new());
    rig.model(2, fixtures::cube(), unlit([1.0, 0.5, 0.0, 1.0]), Vec::new());
    rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -1.0)) * Mat4::from_scale(Vec3::splat(6.0)));
    let weapon = rig.place(2, Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)) * Mat4::from_scale(Vec3::splat(0.6)));
    rig.scene.viewmodels = vec![weapon];

    let c0 = device.canvas(0, SIZE);
    let c1 = device.canvas(1, (160, 120));
    let mut r = renderer(&c0);
    rig.draw(&mut r, &c0);
    rig.camera = camera(rig.camera.entity, Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 0.8, (160, 120));
    rig.draw(&mut r, &c1);
    assert_eq!(r.residency().targets, 2);
    assert_rgb_near(pixel_linear(&c0.read(), SIZE.0 / 2, SIZE.1 / 2), [1.0, 0.5, 0.0], 0.03, "win 0 weapon");
    assert_rgb_near(pixel_linear(&c1.read(), 80, 60), [1.0, 0.5, 0.0], 0.03, "win 1 weapon");

    // Resize window 0 and close window 1.
    let c0_resized = device.canvas(0, (192, 144));
    r.resize(&c0_resized.gpu());
    rig.scene.live_windows = vec![0];
    rig.camera = camera(rig.camera.entity, Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 0.8, (192, 144));
    rig.draw(&mut r, &c0_resized);
    assert_eq!(r.diagnostics().status(), Render3DStatus::Ready);
    assert_eq!(r.residency().targets, 1);
    assert_rgb_near(pixel_linear(&c0_resized.read(), 96, 72), [1.0, 0.5, 0.0], 0.03, "win 0 resized weapon");

    #[cfg(feature = "shader-registry")]
    {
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
        rig.scene.settings.viewmodel = ViewmodelSettings { depth: ViewmodelDepth::Clear, apply_post_effects: true, ..Default::default() };
        rig.scene.live_windows = vec![0, 1];
        let c0_post = device.canvas(0, SIZE);
        let c1_post = device.canvas(1, (160, 120));
        rig.camera = camera(rig.camera.entity, Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 0.8, SIZE);
        rig.draw(&mut r, &c0_post);
        rig.camera = camera(rig.camera.entity, Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 0.8, (160, 120));
        rig.draw(&mut r, &c1_post);
        assert_eq!(r.residency().targets, 2, "two lazy viewmodel_depth targets with post effects");
        assert_rgb_near(pixel_linear(&c0_post.read(), SIZE.0 / 2, SIZE.1 / 2), [1.0, 0.5, 0.0], 0.03, "post win 0 weapon");
        assert_rgb_near(pixel_linear(&c1_post.read(), 80, 60), [1.0, 0.5, 0.0], 0.03, "post win 1 weapon");

        let c0_post_resized = device.canvas(0, (192, 144));
        r.resize(&c0_post_resized.gpu());
        rig.scene.live_windows = vec![0];
        rig.camera = camera(rig.camera.entity, Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 0.8, (192, 144));
        rig.draw(&mut r, &c0_post_resized);
        assert_eq!(r.residency().targets, 1, "closing win 1 drops its viewmodel_depth");
        assert_rgb_near(pixel_linear(&c0_post_resized.read(), 96, 72), [1.0, 0.5, 0.0], 0.03, "post win 0 resized weapon");
    }
}

/// Post effects reading depth see untouched world depth under `Clear` and compressed depth under
/// `Compressed`; `apply_post_effects = false` skips effects for the viewmodel; custom materials on
/// viewmodel meshes work in both pre-post and post-post modes with the viewmodel's own FOV.
#[cfg(feature = "shader-registry")]
pub fn viewmodel_post_effects_depth_and_custom_material(device: &Device) {
    use crate::custom::{linear, register_effect};
    use efeengine_render3d::{ShaderDesc, ShaderKind, ShaderRegistry, ShaderStatus};

    let mut rig = Rig::new(Vec3::ZERO, Vec3::NEG_Z);
    set_cam(&mut rig, Vec3::ZERO, Vec3::NEG_Z, 0.8);
    rig.model(1, quad(), unlit([0.2, 0.6, 0.2, 1.0]), Vec::new());
    rig.model(2, fixtures::cube(), unlit([0.8, 0.2, 0.2, 1.0]), Vec::new());
    rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -1.0)) * Mat4::from_scale(Vec3::splat(6.0)));
    let weapon = rig.place(2, Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)) * Mat4::from_scale(Vec3::splat(0.6)));
    rig.scene.viewmodels = vec![weapon];

    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);

    // 1. Depth-reading effect: wall depth is at z = -1.0 (> 0.5), compressed viewmodel depth <= 0.1.
    let reg = ShaderRegistry::default();
    let depth_fx = register_effect(
        &reg,
        "depth_check",
        0,
        r"@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> {
            let d = textureLoad(scene_depth, vec2<i32>(input.position.xy), 0).x;
            if (d < 0.2) { return vec4<f32>(1.0, 0.0, 0.0, 1.0); }
            return vec4<f32>(0.0, 1.0, 0.0, 1.0);
        }",
        Vec::new(),
    );
    rig.scene.shaders = reg.snapshot();
    rig.scene.settings.viewmodel = ViewmodelSettings { depth: ViewmodelDepth::Clear, apply_post_effects: true, ..Default::default() };
    rig.draw(&mut r, &canvas);
    assert_eq!(reg.status(depth_fx), ShaderStatus::Ready);
    // Clear uses a separate viewmodel depth target -> post.depth retains world wall depth (> 0.2 -> green).
    assert_near(canvas.read().at(SIZE.0 / 2, SIZE.1 / 2), [0, 255, 0], 2, "Clear preserves world depth behind weapon");
    assert_eq!(r.residency().targets, 1, "lazy viewmodel_depth allocated");

    // Compressed writes depth into [0, 0.1] on post.depth -> weapon pixels are red (< 0.2), wall stays green.
    rig.scene.settings.viewmodel =
        ViewmodelSettings { depth: ViewmodelDepth::Compressed { max_depth: 0.1 }, apply_post_effects: true, ..Default::default() };
    rig.draw(&mut r, &canvas);
    let comp_px = canvas.read();
    assert_near(comp_px.at(SIZE.0 / 2, SIZE.1 / 2), [255, 0, 0], 2, "Compressed writes <= max_depth on weapon");
    assert_near(comp_px.at(8, 8), [0, 255, 0], 2, "Compressed leaves world wall depth untouched");
    assert_eq!(r.residency().targets, 0, "Compressed drops viewmodel_depth");

    // 2. Inverting post effect: apply_post_effects = true inverts both; false leaves weapon uninverted.
    reg.remove(depth_fx);
    register_effect(
        &reg,
        "invert",
        0,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { let c = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); return vec4<f32>(vec3<f32>(1.0) - c.rgb, 1.0); }",
        Vec::new(),
    );
    rig.scene.shaders = reg.snapshot();
    rig.scene.settings.viewmodel = ViewmodelSettings { depth: ViewmodelDepth::Clear, apply_post_effects: true, ..Default::default() };
    rig.draw(&mut r, &canvas);
    let inv_both = canvas.read();
    assert_near(inv_both.at(SIZE.0 / 2, SIZE.1 / 2), linear([0.2, 0.8, 0.8]), 3, "apply_post=true inverts weapon");
    assert_near(inv_both.at(8, 8), linear([0.8, 0.4, 0.8]), 3, "apply_post=true inverts wall");

    rig.scene.settings.viewmodel = ViewmodelSettings { depth: ViewmodelDepth::Clear, apply_post_effects: false, ..Default::default() };
    rig.draw(&mut r, &canvas);
    let inv_world_only = canvas.read();
    assert_near(inv_world_only.at(SIZE.0 / 2, SIZE.1 / 2), linear([0.8, 0.2, 0.2]), 3, "apply_post=false leaves weapon uninverted");
    assert_near(inv_world_only.at(8, 8), linear([0.8, 0.4, 0.8]), 3, "apply_post=false still inverts wall");
    assert_eq!(r.residency().targets, 1, "post-post viewmodel allocates viewmodel_depth");

    // 3. Custom material reading view.view_projection on the viewmodel in post-post mode.
    let custom_wgsl = r"
struct Light { position_kind: vec4<f32>, direction_range: vec4<f32>, color_intensity: vec4<f32> }
struct View { view_projection: mat4x4<f32>, view: mat4x4<f32>, eye_exposure: vec4<f32>, ambient: vec4<f32>, counts: vec4<u32>, lights: array<Light, 16>, sky: vec4<f32> }
struct Params { slots: array<vec4<f32>, 16> }
struct VertexIn {
    @location(0) position: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) tangent: vec4<f32>,
    @location(4) model0: vec4<f32>, @location(5) model1: vec4<f32>, @location(6) model2: vec4<f32>, @location(7) model3: vec4<f32>,
    @location(8) normal0: vec4<f32>, @location(9) normal1: vec4<f32>, @location(10) normal2: vec4<f32>,
}
struct VertexOut { @builtin(position) position: vec4<f32>, @location(0) world: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) tangent: vec4<f32>, @location(3) uv: vec2<f32> }
@group(0) @binding(0) var<uniform> view: View;
@group(2) @binding(0) var<uniform> params: Params;
@vertex fn vs_custom(v: VertexIn) -> VertexOut {
    let m = mat4x4<f32>(v.model0, v.model1, v.model2, v.model3);
    let w = m * vec4<f32>(v.position, 1.0);
    return VertexOut(view.view_projection * w, w.xyz, v.normal, v.tangent, v.uv);
}
@fragment fn fs_custom() -> @location(0) vec4<f32> { return params.slots[0]; }
";
    let mat_id = reg
        .register(
            "test",
            ShaderDesc {
                name: "vm_custom".to_owned(),
                kind: ShaderKind::Material,
                wgsl: Arc::from(custom_wgsl),
                vertex: Some("vs_custom".to_owned()),
                fragment: Some("fs_custom".to_owned()),
                compute: None,
                params: vec![[0.9, 0.9, 0.1, 1.0]],
                textures: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(reg.enable(mat_id), ShaderStatus::Pending);
    solid_mat(&mut rig, 50, [0.5, 0.5, 0.5, 1.0], BlendMode::Opaque);
    reg.set_material(mat_id, MaterialHandle { id: 50 });
    rig.scene.overrides = vec![(weapon, MaterialHandle { id: 50 })];
    rig.scene.shaders = reg.snapshot();
    // Pre-post: custom material renders into SCENE_COLOR_FORMAT and is inverted by the post effect.
    rig.scene.settings.viewmodel = ViewmodelSettings { fov_y: Some(1.3), apply_post_effects: true, ..Default::default() };
    rig.draw(&mut r, &canvas);
    assert_eq!(reg.status(mat_id), ShaderStatus::Ready);
    let vm_vp =
        cpu_perspective(1.3, SIZE.0 as f32 / SIZE.1 as f32, rig.camera.near, rig.camera.far) * Mat4::from_cols_array_2d(&rig.camera.view);
    let (cx, cy_top) = project_with(vm_vp, SIZE, Vec3::new(0.0, 0.3, -1.7));
    let pre_px = canvas.read();
    assert_near(pre_px.at(cx, cy_top + 4), linear([0.1, 0.1, 0.9]), 3, "custom vm material inverted pre-post with vm FOV");
    assert_near(pre_px.at(cx, cy_top.saturating_sub(4)), linear([0.8, 0.4, 0.8]), 3, "outside custom vm material is inverted wall");

    // Post-post: custom material compiles for surface_format and stays uninverted.
    rig.scene.settings.viewmodel = ViewmodelSettings { fov_y: Some(1.3), apply_post_effects: false, ..Default::default() };
    rig.draw(&mut r, &canvas);
    assert_eq!(reg.status(mat_id), ShaderStatus::Ready);
    let custom_px = canvas.read();
    assert_near(custom_px.at(cx, cy_top + 4), linear([0.9, 0.9, 0.1]), 3, "custom vm material uninverted with vm FOV");
    assert_near(custom_px.at(cx, cy_top.saturating_sub(4)), linear([0.8, 0.4, 0.8]), 3, "outside custom vm material is inverted wall");

    // Removing the viewmodel frees viewmodel_depth immediately.
    rig.scene.viewmodels.clear();
    rig.meshes.pop();
    rig.draw(&mut r, &canvas);
    assert_eq!(r.residency().targets, 0, "no viewmodel releases viewmodel_depth");
}
