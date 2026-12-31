//! GPU pixel tests for BlendMode, transparent sorting, billboards, instanced particles, and
//! projected box decals (run on both Vulkan and GL with WebGL2 limits).

use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;

use efeengine_core::glam::{Mat4, Quat, Vec3};
use efeengine_core::render::{CameraView, Image, Renderer3D, Target};
use efeengine_render3d::components::Billboard;
use efeengine_render3d::contract::{
    BillboardMode, BlendMode, ExtractedDecal, ExtractedEmitter, MaterialAsset, ParticleEmitter, ParticleSnapshot, PublishedMaterial,
    Sampler, TexFilter, TextureRef, Wrap,
};
use efeengine_render3d::{Assets3D, MaterialHandle, PrepareScratch, fixtures, prepare_view};

use crate::harness::{Device, Pixels};
use crate::rig::{Rig, camera};
use crate::scene::{quad, renderer, unlit};

const SIZE: (u32, u32) = (128, 128);

fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn pixel_linear(pixels: &Pixels, x: u32, y: u32) -> [f32; 3] {
    let [r, g, b] = pixels.at(x, y);
    [srgb_to_linear(r as f32 / 255.0), srgb_to_linear(g as f32 / 255.0), srgb_to_linear(b as f32 / 255.0)]
}

fn project(cam: &CameraView, world: Vec3) -> (u32, u32) {
    let vp = Mat4::from_cols_array_2d(&cam.view_projection);
    let clip = vp * world.extend(1.0);
    let ndc = clip.truncate() / clip.w;
    let x = ((ndc.x * 0.5 + 0.5) * cam.viewport.0 as f32).clamp(0.0, (cam.viewport.0 - 1) as f32) as u32;
    let y = ((0.5 - ndc.y * 0.5) * cam.viewport.1 as f32).clamp(0.0, (cam.viewport.1 - 1) as f32) as u32;
    (x, y)
}

fn assert_rgb_near(got: [f32; 3], want: [f32; 3], tol: f32, label: &str) {
    for (c, name) in [(0, "R"), (1, "G"), (2, "B")] {
        assert!((got[c] - want[c]).abs() <= tol, "{label} {name}: got {:.4}, want {:.4} (tol {tol:.4})", got[c], want[c]);
    }
}

fn solid_mat(rig: &mut Rig, id: u32, color: [f32; 4], blend: BlendMode) {
    let mat = MaterialAsset { base_color: color, unlit: true, double_sided: true, blend, ..MaterialAsset::default() };
    Arc::make_mut(&mut rig.scene.assets)
        .materials
        .insert(id, Arc::new(PublishedMaterial { revision: 1, material: mat, images: Vec::new() }));
}

fn textured_mat(rig: &mut Rig, id: u32, image: Image, blend: BlendMode) {
    let sampler = Sampler { wrap_u: Wrap::Clamp, wrap_v: Wrap::Clamp, mag: TexFilter::Nearest, min: TexFilter::Nearest };
    let mat = MaterialAsset {
        base_color: [1.0; 4],
        base_image: Some(TextureRef { image: 0, sampler }),
        unlit: true,
        double_sided: true,
        blend,
        ..MaterialAsset::default()
    };
    Arc::make_mut(&mut rig.scene.assets)
        .materials
        .insert(id, Arc::new(PublishedMaterial { revision: 1, material: mat, images: vec![Arc::new(image)] }));
}

/// Alpha blends strictly back-to-front against an independent CPU calculation, and additive
/// quads sum linearly without writing depth.
pub fn alpha_and_additive_blend_order_matches_cpu(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
    rig.size = SIZE;
    rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    rig.model(1, quad(), unlit([1.0; 4]), Vec::new());

    solid_mat(&mut rig, 1, [0.2, 0.2, 0.2, 1.0], BlendMode::Opaque);
    solid_mat(&mut rig, 2, [1.0, 0.0, 0.0, 0.5], BlendMode::Alpha);
    solid_mat(&mut rig, 3, [0.0, 0.0, 1.0, 0.5], BlendMode::Alpha);
    solid_mat(&mut rig, 4, [0.0, 0.8, 0.0, 0.5], BlendMode::Additive);
    solid_mat(&mut rig, 5, [0.6, 0.0, 0.0, 0.5], BlendMode::Additive);

    let bg = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -4.0)) * Mat4::from_scale(Vec3::splat(10.0)));
    // Submit front blue BEFORE back red to prove back-to-front sorting runs.
    let blue_front = rig.place(1, Mat4::from_translation(Vec3::new(-1.0, 0.0, 1.0)) * Mat4::from_scale(Vec3::splat(1.2)));
    let red_back = rig.place(1, Mat4::from_translation(Vec3::new(-1.0, 0.0, 0.0)) * Mat4::from_scale(Vec3::splat(1.2)));
    let add_g = rig.place(1, Mat4::from_translation(Vec3::new(1.0, 0.0, 0.0)) * Mat4::from_scale(Vec3::splat(1.2)));
    let add_r = rig.place(1, Mat4::from_translation(Vec3::new(1.0, 0.0, 0.5)) * Mat4::from_scale(Vec3::splat(1.2)));
    let add_hidden = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -5.0)) * Mat4::from_scale(Vec3::splat(4.0)));
    rig.scene.overrides = vec![
        (bg, MaterialHandle { id: 1 }),
        (blue_front, MaterialHandle { id: 3 }),
        (red_back, MaterialHandle { id: 2 }),
        (add_g, MaterialHandle { id: 4 }),
        (add_r, MaterialHandle { id: 5 }),
        (add_hidden, MaterialHandle { id: 5 }),
    ];
    rig.scene.overrides.sort_by_key(|(e, _)| e.id());

    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    rig.draw(&mut r, &canvas);
    let pixels = canvas.read();

    let blend = |dst: [f32; 3], src: [f32; 3], a: f32| std::array::from_fn(|i| src[i] * a + dst[i] * (1.0 - a));
    let want_left = blend(blend([0.2, 0.2, 0.2], [1.0, 0.0, 0.0], 0.5), [0.0, 0.0, 1.0], 0.5);
    let (lx, ly) = project(&rig.camera, Vec3::new(-1.0, 0.0, 0.0));
    assert_rgb_near(pixel_linear(&pixels, lx, ly), want_left, 0.03, "alpha back-to-front");

    let want_right = [0.2 + 0.6 * 0.5, 0.2 + 0.8 * 0.5, 0.2];
    let (rx, ry) = project(&rig.camera, Vec3::new(1.0, 0.0, 0.0));
    assert_rgb_near(pixel_linear(&pixels, rx, ry), want_right, 0.03, "additive sum");

    // Center pixel sees only backdrop (additive quad behind backdrop is depth-tested out).
    assert_rgb_near(pixel_linear(&pixels, 64, 64), [0.2, 0.2, 0.2], 0.02, "additive depth-tested");
}

/// Custom material shader using `set_material_blend(Additive)` blends additively over an opaque
/// backdrop, both directly and through a custom post-processing effect.
#[cfg(feature = "shader-registry")]
pub fn custom_material_blend_modes(device: &Device) {
    use efeengine_render3d::{ShaderDesc, ShaderKind, ShaderRegistry};

    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    rig.size = SIZE;
    rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    rig.model(1, quad(), unlit([1.0; 4]), Vec::new());

    solid_mat(&mut rig, 1, [0.2, 0.1, 0.3, 1.0], BlendMode::Opaque);
    solid_mat(&mut rig, 10, [1.0; 4], BlendMode::Opaque);

    let bg = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)) * Mat4::from_scale(Vec3::splat(10.0)));
    let fg = rig.place(1, Mat4::from_scale(Vec3::splat(1.5)));
    rig.scene.overrides = vec![(bg, MaterialHandle { id: 1 }), (fg, MaterialHandle { id: 10 })];
    rig.scene.overrides.sort_by_key(|(e, _)| e.id());

    let reg = ShaderRegistry::default();
    let mat_id = reg
        .register(
            "test",
            ShaderDesc {
                name: "add_mat".into(),
                kind: ShaderKind::Material,
                wgsl: Arc::from("@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(0.8, 0.4, 0.0, 0.5); }"),
                vertex: None,
                fragment: Some("fs_main".into()),
                compute: None,
                params: Vec::new(),
                textures: Vec::new(),
            },
        )
        .unwrap();
    assert!(reg.set_material(mat_id, MaterialHandle { id: 10 }));
    assert!(reg.set_material_blend(mat_id, BlendMode::Additive));
    reg.enable(mat_id);

    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    for _ in 0..3 {
        rig.scene.shaders = reg.snapshot();
        rig.draw(&mut r, &canvas);
    }
    let pixels = canvas.read();
    assert_rgb_near(pixel_linear(&pixels, 64, 64), [0.6, 0.3, 0.3], 0.03, "custom additive");
    assert_rgb_near(pixel_linear(&pixels, 4, 4), [0.2, 0.1, 0.3], 0.02, "custom backdrop");

    let fx_id = reg
        .register(
            "test",
            ShaderDesc {
                name: "id_fx".into(),
                kind: ShaderKind::Effect { order: 0 },
                wgsl: Arc::from(
                    "@group(1) @binding(0) var src: texture_2d<f32>;\n\
                     @group(1) @binding(2) var smp: sampler;\n\
                     @fragment fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {\n\
                         return textureSampleLevel(src, smp, uv, 0.0);\n\
                     }",
                ),
                vertex: None,
                fragment: Some("fs_main".into()),
                compute: None,
                params: Vec::new(),
                textures: Vec::new(),
            },
        )
        .unwrap();
    reg.enable(fx_id);
    for _ in 0..3 {
        rig.scene.shaders = reg.snapshot();
        rig.draw(&mut r, &canvas);
    }
    assert_rgb_near(pixel_linear(&canvas.read(), 64, 64), [0.6, 0.3, 0.3], 0.03, "custom additive with post");

    // Add a decal over the backdrop while the post-processing effect is active (tests Pass 2 -> 3 -> 4 -> post).
    solid_mat(&mut rig, 20, [0.0, 0.0, 1.0, 1.0], BlendMode::Alpha);
    rig.scene.decals = vec![ExtractedDecal {
        entity: bg,
        material: 20,
        layer: 0,
        normal_fade: 0.0,
        opacity: 0.5,
        world: (Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0))
            * Mat4::from_quat(Quat::from_rotation_x(FRAC_PI_2))
            * Mat4::from_scale(Vec3::splat(6.0)))
        .to_cols_array_2d(),
    }];
    rig.scene.shaders = reg.snapshot();
    rig.draw(&mut r, &canvas);
    // Backdrop (0.2, 0.1, 0.3) -> blue decal alpha 0.5 => (0.1, 0.05, 0.65) -> additive (0.8, 0.4, 0.0) * 0.5 => (0.5, 0.25, 0.65).
    assert_rgb_near(pixel_linear(&canvas.read(), 64, 64), [0.5, 0.25, 0.65], 0.04, "decal + custom additive + post");
}

/// Spherical and cylindrical billboards face rotated cameras across two windows.
pub fn billboards_face_rotated_cameras_and_two_windows(device: &Device) {
    let mut rig = Rig::new(Vec3::new(4.0, 2.0, 0.0), Vec3::ZERO);
    rig.size = SIZE;
    // Single-sided quad facing +Z: culled unless billboarded toward the camera.
    rig.model(1, quad(), unlit([0.0, 1.0, 0.0, 1.0]), Vec::new());
    let e_sph = rig.place(1, Mat4::from_scale(Vec3::splat(1.4)));
    rig.scene.billboards = vec![(e_sph, Billboard::SPHERICAL)];

    let cam_a = camera(rig.camera.entity, Vec3::new(4.0, 2.0, 0.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    let cam_b = camera(rig.camera.entity, Vec3::new(-4.0, 0.0, -3.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    let canvas_a = device.canvas(0, SIZE);
    let canvas_b = device.canvas(1, SIZE);
    let mut r = renderer(&canvas_a);
    let mut scratch = PrepareScratch::default();

    for (cam, canvas, label) in [(cam_a, &canvas_a, "window A"), (cam_b, &canvas_b, "window B")] {
        let view = prepare_view(&cam, &rig.meshes, &rig.scene, &mut scratch).unwrap();
        r.draw(&canvas.gpu(), &Target { view: &canvas.view, clear: true }, [0.0, 0.0, 0.0, 1.0], &rig.scene, &view);
        scratch.recycle(view);
        assert_rgb_near(pixel_linear(&canvas.read(), 64, 64), [0.0, 1.0, 0.0], 0.03, label);
    }

    rig.scene.billboards = vec![(e_sph, Billboard::CYLINDRICAL_Y)];
    let cam_side = camera(rig.camera.entity, Vec3::new(0.0, 0.5, -4.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    let view = prepare_view(&cam_side, &rig.meshes, &rig.scene, &mut scratch).unwrap();
    r.draw(&canvas_a.gpu(), &Target { view: &canvas_a.view, clear: true }, [0.0, 0.0, 0.0, 1.0], &rig.scene, &view);
    assert_rgb_near(pixel_linear(&canvas_a.read(), 64, 64), [0.0, 1.0, 0.0], 0.03, "cylindrical billboard");
}

/// Instanced particles draw in 1 draw call with interpolated tint and support standalone textures
/// without colliding with model id 1's texture key.
pub fn particle_emitter_instanced_and_textured(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO);
    rig.size = SIZE;
    rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    let red_img = Image::new(1, 1, vec![255, 0, 0, 255]).unwrap();
    let green_img = Image::new(1, 1, vec![0, 255, 0, 255]).unwrap();
    let model_mat =
        MaterialAsset { base_image: Some(TextureRef { image: 0, sampler: Sampler::default() }), unlit: true, ..MaterialAsset::default() };
    rig.model(1, quad(), model_mat, vec![red_img]);
    let emitter_entity = rig.place(1, Mat4::from_translation(Vec3::new(0.0, 100.0, 0.0)));
    textured_mat(&mut rig, 1, green_img, BlendMode::Alpha);

    rig.scene.particle_pool = vec![
        ParticleSnapshot { pos: [-1.5, 0.0, 0.0], size: 0.9, color: [1.0, 1.0, 1.0, 1.0], roll: 0.0 },
        ParticleSnapshot { pos: [0.0, 0.0, 0.0], size: 0.9, color: [0.5, 0.5, 0.5, 1.0], roll: 0.0 },
        ParticleSnapshot { pos: [1.5, 0.0, 0.0], size: 0.9, color: [1.0, 1.0, 1.0, 1.0], roll: 0.0 },
    ];
    rig.scene.particle_emitters = vec![ExtractedEmitter {
        entity: emitter_entity,
        first: 0,
        count: 3,
        material: 1,
        blend: BlendMode::Alpha,
        billboard: BillboardMode::Spherical,
        world: Mat4::IDENTITY.to_cols_array_2d(),
        world_space: true,
    }];

    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    rig.draw(&mut r, &canvas);
    let stats = r.diagnostics().stats(0).unwrap();
    assert_eq!((stats.draw_calls, stats.instances), (1, 3));
    let px = canvas.read();
    let (cx, cy) = project(&rig.camera, Vec3::ZERO);
    let (lx, ly) = project(&rig.camera, Vec3::new(-1.5, 0.0, 0.0));
    let (rx, ry) = project(&rig.camera, Vec3::new(1.5, 0.0, 0.0));
    assert_rgb_near(pixel_linear(&px, cx, cy), [0.0, 0.5, 0.0], 0.04, "center tinted green particle");
    assert_rgb_near(pixel_linear(&px, lx, ly), [0.0, 1.0, 0.0], 0.04, "left green particle");
    assert_rgb_near(pixel_linear(&px, rx, ry), [0.0, 1.0, 0.0], 0.04, "right green particle");

    let mut emitter = ParticleEmitter::default();
    emitter.rate = 0.0;
    emitter.lifetime = [5.0, 5.0];
    emitter.speed = [0.0; 2];
    emitter.size_start = 1.5;
    emitter.size_end = 1.5;
    emitter.color_start = [0.2, 0.6, 1.0, 1.0];
    emitter.burst(4);
    emitter.step(0.016, Mat4::IDENTITY);
    rig.scene.particle_pool.clear();
    let count = emitter.write_snapshots(&mut rig.scene.particle_pool, 16) as u32;
    rig.scene.particle_emitters[0].material = 0;
    rig.scene.particle_emitters[0].count = count;
    rig.draw(&mut r, &canvas);
    let stats2 = r.diagnostics().stats(0).unwrap();
    assert_eq!((stats2.draw_calls, stats2.instances), (1, 4));
    assert_rgb_near(pixel_linear(&canvas.read(), 64, 64), [0.2, 0.6, 1.0], 0.03, "default white tinted particle");
}

/// Projected box decal clips to box bounds, skips walls/backfaces/sky/transparents, respects
/// layer ordering, survives the camera being inside the box, and handles resize + two windows.
pub fn projected_box_decal_rules(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 5.0, 3.0), Vec3::ZERO);
    rig.size = SIZE;
    rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 5.0, 3.0), Vec3::ZERO, Vec3::Y, 0.9, SIZE);
    rig.model(1, quad(), unlit([0.2, 0.2, 0.2, 1.0]), Vec::new());
    rig.model(2, fixtures::cube(), unlit([0.2, 0.2, 0.2, 1.0]), Vec::new());

    // Gray floor at y = 0.
    rig.place(1, Mat4::from_quat(Quat::from_rotation_x(-FRAC_PI_2)) * Mat4::from_scale(Vec3::splat(8.0)));
    // Vertical wall whose -X face sits at x = 0.3 (normal perpendicular to decal's +Y).
    rig.place(2, Mat4::from_translation(Vec3::new(0.4, 0.6, 0.0)) * Mat4::from_scale(Vec3::new(0.2, 1.2, 2.0)));

    solid_mat(&mut rig, 10, [1.0, 0.0, 0.0, 1.0], BlendMode::Alpha);
    solid_mat(&mut rig, 11, [0.0, 0.0, 1.0, 0.5], BlendMode::Alpha);
    solid_mat(&mut rig, 12, [1.0, 1.0, 0.0, 0.5], BlendMode::Alpha);
    let glass = rig.place(
        1,
        Mat4::from_translation(Vec3::new(-0.5, 0.4, 0.0))
            * Mat4::from_quat(Quat::from_rotation_x(-FRAC_PI_2))
            * Mat4::from_scale(Vec3::splat(0.7)),
    );
    rig.scene.overrides = vec![(glass, MaterialHandle { id: 12 })];

    let e0 = rig.place(1, Mat4::from_translation(Vec3::new(0.0, -100.0, 0.0)));
    let e1 = rig.place(1, Mat4::from_translation(Vec3::new(0.0, -100.0, 0.0)));
    rig.scene.decals = vec![
        ExtractedDecal {
            entity: e0,
            material: 10,
            layer: 0,
            normal_fade: 0.25,
            opacity: 1.0,
            world: (Mat4::from_translation(Vec3::new(-0.5, 0.0, 0.0)) * Mat4::from_scale(Vec3::splat(2.0))).to_cols_array_2d(),
        },
        ExtractedDecal {
            entity: e1,
            material: 11,
            layer: 1,
            normal_fade: 0.25,
            opacity: 1.0,
            world: (Mat4::from_translation(Vec3::new(-0.5, 0.0, 0.0)) * Mat4::from_scale(Vec3::new(1.2, 2.0, 1.2))).to_cols_array_2d(),
        },
    ];

    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    rig.draw(&mut r, &canvas);
    let px = canvas.read();

    // Outside box on the floor: plain gray.
    let (ox, oy) = project(&rig.camera, Vec3::new(-2.2, 0.0, 0.0));
    assert_rgb_near(pixel_linear(&px, ox, oy), [0.2, 0.2, 0.2], 0.03, "outside decal box");
    // Inside red ring (outside blue, outside yellow glass): pure red.
    let (rx, ry) = project(&rig.camera, Vec3::new(-1.3, 0.0, 0.0));
    assert_rgb_near(pixel_linear(&px, rx, ry), [1.0, 0.0, 0.0], 0.04, "red decal on floor");
    // Inside red + blue + yellow glass: floor gets red(1.0) then blue(0.5) => (0.5, 0, 0.5),
    // THEN transparent yellow(0.5) blends over it => (0.75, 0.5, 0.25).
    let (gx, gy) = project(&rig.camera, Vec3::new(-0.5, 0.4, 0.0));
    assert_rgb_near(pixel_linear(&px, gx, gy), [0.75, 0.5, 0.25], 0.05, "decal under transparent glass");

    // Vertical wall side face (-X normal, perpendicular to decal +Y) stays gray, and sky right
    // above the wall (still inside the decal box) stays black.
    rig.scene.decals.truncate(1);
    rig.scene.decals[0].world = (Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0)) * Mat4::from_scale(Vec3::splat(3.0))).to_cols_array_2d();
    rig.scene.overrides.clear();
    rig.meshes.retain(|m| m.entity != glass);
    rig.camera = camera(rig.camera.entity, Vec3::new(-2.5, 0.6, 0.0), Vec3::new(0.3, 0.6, 0.0), Vec3::Y, 0.8, SIZE);
    rig.draw(&mut r, &canvas);
    let wall_px = canvas.read();
    assert_rgb_near(pixel_linear(&wall_px, 64, 64), [0.2, 0.2, 0.2], 0.03, "decal does not smear on vertical wall");
    assert_rgb_near(pixel_linear(&wall_px, 64, 4), [0.0, 0.0, 0.0], 0.02, "decal skips sky");

    // Angled 35-degree ramp inside the decal box receives the decal cleanly.
    let ramp = rig.place(
        1,
        Mat4::from_translation(Vec3::new(-0.5, 0.3, 0.0))
            * Mat4::from_quat(Quat::from_rotation_x(-FRAC_PI_2 + 0.6))
            * Mat4::from_scale(Vec3::splat(1.2)),
    );
    rig.camera = camera(rig.camera.entity, Vec3::new(-0.5, 2.5, 2.2), Vec3::new(-0.5, 0.3, 0.0), Vec3::Y, 0.9, SIZE);
    rig.draw(&mut r, &canvas);
    let (ax, ay) = project(&rig.camera, Vec3::new(-0.5, 0.3, 0.0));
    assert_rgb_near(pixel_linear(&canvas.read(), ax, ay), [1.0, 0.0, 0.0], 0.05, "decal on angled surface");
    rig.meshes.retain(|m| m.entity != ramp);

    // Turned-away underside (normal -Y) does not receive the downward decal.
    let under = rig.place(
        1,
        Mat4::from_translation(Vec3::new(0.0, 0.8, 0.0))
            * Mat4::from_quat(Quat::from_rotation_x(FRAC_PI_2))
            * Mat4::from_scale(Vec3::splat(2.0)),
    );
    rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 0.2, 0.0), Vec3::new(0.0, 0.8, 0.0), Vec3::Z, 0.8, SIZE);
    rig.draw(&mut r, &canvas);
    assert_rgb_near(pixel_linear(&canvas.read(), 64, 64), [0.2, 0.2, 0.2], 0.03, "decal skips turned-away face");
    rig.meshes.retain(|m| m.entity != under);

    // Camera inside the decal box still renders the decal on the floor.
    rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 0.4, 0.4), Vec3::new(0.0, -0.5, 0.0), Vec3::Y, 0.9, SIZE);
    rig.draw(&mut r, &canvas);
    assert_rgb_near(pixel_linear(&canvas.read(), 64, 64), [1.0, 0.0, 0.0], 0.05, "camera inside decal box");

    // Resize and draw a second window with the same renderer.
    let small = device.canvas(0, (64, 64));
    let other = device.canvas(1, (96, 96));
    r.resize(&small.gpu());
    let small_cam = camera(rig.camera.entity, Vec3::new(0.0, 3.0, 2.0), Vec3::ZERO, Vec3::Y, 0.9, (64, 64));
    rig.camera = small_cam.clone();
    rig.draw(&mut r, &small);
    let (rx_s, ry_s) = project(&small_cam, Vec3::new(-0.5, 0.0, 0.0));
    let other_cam = camera(rig.camera.entity, Vec3::new(0.0, 3.0, 2.0), Vec3::ZERO, Vec3::Y, 0.9, (96, 96));
    rig.camera = other_cam.clone();
    rig.draw(&mut r, &other);
    let (sx, sy) = project(&other_cam, Vec3::new(-0.5, 0.0, 0.0));
    assert_rgb_near(pixel_linear(&small.read(), rx_s, ry_s), [1.0, 0.0, 0.0], 0.05, "resized decal");
    assert_rgb_near(pixel_linear(&other.read(), sx, sy), [1.0, 0.0, 0.0], 0.05, "window 2 decal");

    // Standalone material with image builds cleanly.
    let mut assets = Assets3D::default();
    let img = Image::new(1, 1, vec![0, 255, 255, 255]).unwrap();
    let mat = MaterialAsset { base_image: Some(TextureRef { image: 0, sampler: Sampler::default() }), unlit: true, ..Default::default() };
    assert!(assets.add_material_with_images(mat, vec![img]).is_ok());
}

/// A scene without transparency, billboards, particles, or decals allocates no effect pipelines.
pub fn default_scene_allocates_no_effect_resources(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    rig.size = SIZE;
    rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    rig.model(1, fixtures::cube(), unlit([0.5, 0.5, 0.5, 1.0]), Vec::new());
    rig.place(1, Mat4::IDENTITY);
    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    let view = rig.draw(&mut r, &canvas);
    assert!(view.transparent_batches.is_empty());
    assert!(view.particle_draws.is_empty());
    assert!(view.decal_draws.is_empty());
    assert!(view.decal_pass.is_none());
    assert_eq!(r.residency().pipelines, 1);
}

/// Opaque particles draw in the opaque pass before sky and decals, write depth, and output alpha
/// `1.0` even when particle/material alpha is below `1.0`.
pub fn opaque_particles_draw_with_opaques_before_sky_and_decals_and_force_alpha_one(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
    rig.size = SIZE;
    rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    rig.camera.clear_color = [0.0, 0.0, 0.0, 0.0];

    let emitter_entity = rig.place(0, Mat4::IDENTITY);
    // Single opaque particle with fractional alpha (0.25) facing the camera at the origin.
    rig.scene.particle_pool = vec![ParticleSnapshot { pos: [0.0, 0.0, 0.0], size: 2.0, color: [0.2, 0.8, 0.1, 0.25], roll: 0.0 }];
    rig.scene.particle_emitters = vec![ExtractedEmitter {
        entity: emitter_entity,
        first: 0,
        count: 1,
        material: 0,
        blend: BlendMode::Opaque,
        billboard: BillboardMode::Spherical,
        world: Mat4::IDENTITY.to_cols_array_2d(),
        world_space: true,
    }];

    // First verify without decals: opaque particle is excluded from `transparent_order` and writes alpha 255.
    let (px_plain, view_plain) = rig.render(device);
    assert!(
        view_plain.transparent_order.is_empty(),
        "opaque particles must not enter transparent_order: {:?}",
        view_plain.transparent_order
    );
    let c = (SIZE.0 / 2, SIZE.1 / 2);
    let idx = ((c.1 * SIZE.0 + c.0) * 4) as usize;
    assert_eq!(px_plain.rgba[idx + 3], 255, "opaque particle must force output alpha to 1.0");
    assert_rgb_near(pixel_linear(&px_plain, c.0, c.1), [0.2, 0.8, 0.1], 0.04, "opaque particle color");

    // Now project a magenta decal box onto the opaque particle. Because opaque particles run before
    // decals and write depth, the decal must appear on the particle face.
    solid_mat(&mut rig, 1, [1.0, 0.0, 1.0, 1.0], BlendMode::Alpha);
    let decal_world = Mat4::from_rotation_x(FRAC_PI_2) * Mat4::from_scale(Vec3::new(1.0, 2.0, 1.0));
    rig.scene.decals = vec![ExtractedDecal {
        entity: emitter_entity,
        material: 1,
        layer: 0,
        normal_fade: 0.0,
        opacity: 1.0,
        world: decal_world.to_cols_array_2d(),
    }];
    let (px_decal, _) = rig.render(device);
    let d_rgb = pixel_linear(&px_decal, c.0, c.1);
    assert!(d_rgb[0] > 0.7 && d_rgb[2] > 0.7 && d_rgb[1] < 0.1, "decal must project onto opaque particle: {d_rgb:?}");

    // Now place an alpha-blended blue quad behind the particle (z = -1) and a red alpha quad in front (z = 1)
    // in the left/right halves — check that the opaque particle occludes the back quad (depth test).
    rig.scene.decals.clear();
    rig.model(
        2,
        quad(),
        MaterialAsset { base_color: [0.0, 0.0, 1.0, 0.8], unlit: true, double_sided: true, blend: BlendMode::Alpha, ..Default::default() },
        Vec::new(),
    );
    rig.place(2, Mat4::from_translation(Vec3::new(0.0, 0.0, -1.0)) * Mat4::from_scale(Vec3::splat(3.0)));
    let (px_occ, _) = rig.render(device);
    assert_rgb_near(pixel_linear(&px_occ, c.0, c.1), [0.2, 0.8, 0.1], 0.04, "opaque particle occludes alpha quad behind it");
}
