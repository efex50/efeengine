//! Custom full-screen effects and materials on real Vulkan and GL adapters with WebGL2 limits.

use std::sync::Arc;

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::render::Image;
use efeengine_core::scripting::ModuleId;
use efeengine_render3d::contract::{MaterialAsset, PublishedMaterial};
use efeengine_render3d::{Render3DStatus, ShaderAccess, ShaderDesc, ShaderId, ShaderKind, ShaderRegistry, ShaderStatus, Stages};

use crate::cpu::encode;
use crate::harness::{Device, assert_near};
use crate::scene::{Scene, model, nearest, quad, renderer, unlit};

const EFFECT_HEADER: &str = r"
struct EffectIn {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}
struct Params {
    slots: array<vec4<f32>, 16>,
}
@group(1) @binding(0) var scene_color: texture_2d<f32>;
@group(1) @binding(1) var scene_depth: texture_2d<f32>;
@group(1) @binding(2) var scene_sampler: sampler;
@group(1) @binding(3) var<uniform> params: Params;
";

pub(super) fn effect_desc(name: &str, order: i16, body: &str, params: Vec<[f32; 4]>) -> ShaderDesc {
    ShaderDesc {
        name: name.to_owned(),
        kind: ShaderKind::Effect { order },
        wgsl: Arc::from(format!("{EFFECT_HEADER}\n{body}")),
        vertex: None,
        fragment: Some("fs_main".to_owned()),
        compute: None,
        params,
        textures: Vec::new(),
    }
}

pub(super) fn register_effect(reg: &ShaderRegistry, name: &str, order: i16, body: &str, params: Vec<[f32; 4]>) -> ShaderId {
    let id = reg.register("test", effect_desc(name, order, body, params)).expect("valid effect");
    assert_eq!(reg.enable(id), ShaderStatus::Pending);
    id
}

pub(super) fn linear(c: [f64; 3]) -> [u8; 3] {
    encode(c.into())
}

pub(super) fn filled(size: (u32, u32), color: [f32; 4]) -> Scene {
    let mut scene = Scene::front(size, 2.0);
    scene.add(1, model(vec![quad()], vec![unlit(color)], Vec::new()));
    scene.draw(1, 0, 0, &[Mat4::from_scale(Vec3::splat(5.0))]);
    scene
}

fn quadrants_scene(size: (u32, u32)) -> Scene {
    let mut scene = Scene::front(size, 4.0);
    let mats = vec![
        unlit([1.0, 0.0, 0.0, 1.0]), // top-left red
        unlit([0.0, 1.0, 0.0, 1.0]), // top-right green
        unlit([0.0, 0.0, 1.0, 1.0]), // bottom-left blue
        unlit([1.0, 1.0, 1.0, 1.0]), // bottom-right white
    ];
    scene.add(1, model(vec![quad()], mats, Vec::new()));
    for (x, y, m) in [(-1.75, 1.0, 0), (1.75, 1.0, 1), (-1.75, -1.0, 2), (1.75, -1.0, 3)] {
        scene.draw(1, 0, m, &[Mat4::from_translation(Vec3::new(x, y, 0.0)) * Mat4::from_scale(Vec3::new(3.5, 2.0, 1.0))]);
    }
    scene
}

fn add_standalone_material(scene: &mut Scene, id: u32, mat: MaterialAsset) {
    Arc::make_mut(&mut scene.frame.assets)
        .materials
        .insert(id, Arc::new(PublishedMaterial { revision: 1, material: mat, images: Vec::new() }));
}

pub(super) fn draw_standalone_quad(scene: &mut Scene, model_id: u32, mat_id: u32, mat: MaterialAsset, transform: Mat4) {
    use efeengine_render3d::contract::*;
    add_standalone_material(scene, mat_id, mat.clone());
    let published = &scene.frame.assets.models[&model_id];
    scene.view.batches.push(Batch {
        pipeline: DrawKey {
            shading: if cfg!(feature = "pbr") && !mat.unlit { Shading::Pbr } else { Shading::Unlit },
            alpha: if mat.alpha_cutoff.is_some() { AlphaMode::Mask } else { AlphaMode::Opaque },
            blend: mat.blend,
            cull: if mat.double_sided { CullMode::None } else { CullMode::Back },
            mirrored: transform.determinant() < 0.0,
            vertex: VertexKind::Static,
        },
        geometry: GeometryKey { model: model_id, revision: published.revision, geometry: 0 },
        material: MaterialKey { owner: mat_id, revision: 1, material: 0, standalone: true },
        first_instance: scene.view.instances.len() as u32,
        instance_count: 1,
        index_count: published.model.geometries[0].indices.len() as u32,
        joints: 0,
    });
    let linear = efeengine_core::glam::Mat3::from_mat4(transform);
    let n = linear.inverse().transpose();
    let sign = linear.determinant().signum();
    scene.view.instances.push(InstanceGpu {
        model: transform.to_cols_array_2d(),
        normal: [n.x_axis.extend(sign).into(), n.y_axis.extend(0.0).into(), n.z_axis.extend(0.0).into()],
    });
}

fn depth_extra(canvas: &super::harness::Canvas) -> usize {
    use efeengine_core::wgpu;
    let gpu = canvas.gpu();
    usize::from(
        gpu.backend == wgpu::Backend::Gl
            && gpu
                .adapter
                .get_texture_format_features(wgpu::TextureFormat::R32Float)
                .allowed_usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT),
    )
}

pub fn custom_identity_effect(device: &Device) {
    let size = (160, 120);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);

    let swatches: [([f32; 4], bool); 6] = [
        ([0.18, 0.18, 0.18, 1.0], false),
        ([0.5, 0.25, 0.75, 1.0], false),
        ([0.0, 0.0, 0.0, 1.0], false),
        ([1.0, 1.0, 1.0, 1.0], false),
        ([0.9, 0.04, 0.4, 1.0], false),
        ([0.5, 0.5, 0.5, 1.0], true),
    ];
    let mut materials: Vec<MaterialAsset> = swatches.iter().map(|&(c, _)| unlit(c)).collect();
    materials[5].base_image = nearest(0);
    let mut scene = Scene::front(size, 4.0);
    scene.clear = [0.18, 0.5, 0.0, 1.0];
    scene.add(1, model(vec![quad()], materials, vec![Image::solid(2, 2, [128, 128, 128, 255])]));
    for i in 0..swatches.len() {
        let pos = Vec3::new((i % 3) as f32 - 1.0, 0.5 - (i / 3) as f32, 0.0);
        scene.draw(1, 0, i as u32, &[Mat4::from_translation(pos) * Mat4::from_scale(Vec3::splat(0.6))]);
    }

    scene.draw_with(&mut r, &canvas);
    assert_eq!(r.residency().post_targets, 0);
    let direct = canvas.read();

    let reg = ShaderRegistry::default();
    let id = register_effect(
        &reg,
        "identity",
        0,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
        Vec::new(),
    );
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    let effected = canvas.read();

    assert_eq!(reg.status(id), ShaderStatus::Ready);
    assert_eq!(r.residency().post_targets, 2 + depth_extra(&canvas));
    assert_eq!(r.diagnostics().status(), Render3DStatus::Ready);
    for y in 0..size.1 {
        for x in 0..size.0 {
            assert_near(effected.at(x, y), direct.at(x, y), 1, &format!("identity pixel {x},{y}"));
        }
    }
}

pub fn custom_uv_orientation(device: &Device) {
    let size = (160, 120);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);

    let reg = ShaderRegistry::default();
    let uv_id = register_effect(
        &reg,
        "show_uv",
        0,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return vec4<f32>(input.uv.x, input.uv.y, 0.0, 1.0); }",
        Vec::new(),
    );
    let mut scene = quadrants_scene(size);
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    let px = canvas.read();
    let uv_at = |x: u32, y: u32| linear([(x as f64 + 0.5) / size.0 as f64, (y as f64 + 0.5) / size.1 as f64, 0.0]);
    for (x, y, label) in [
        (2, 2, "top-left uv"),
        (size.0 - 3, 2, "top-right uv"),
        (2, size.1 - 3, "bottom-left uv"),
        (size.0 - 3, size.1 - 3, "bottom-right uv"),
    ] {
        assert_near(px.at(x, y), uv_at(x, y), 2, label);
    }

    reg.remove(uv_id);
    register_effect(
        &reg,
        "sample_uv",
        0,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
        Vec::new(),
    );
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    let px = canvas.read();
    assert_near(px.at(20, 20), [255, 0, 0], 1, "top-left scene red");
    assert_near(px.at(size.0 - 20, 20), [0, 255, 0], 1, "top-right scene green");
    assert_near(px.at(20, size.1 - 20), [0, 0, 255], 1, "bottom-left scene blue");
    assert_near(px.at(size.0 - 20, size.1 - 20), [255, 255, 255], 1, "bottom-right scene white");
}

pub fn custom_depth_read(device: &Device) {
    let size = (160, 120);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);

    let mut scene = Scene::front(size, 4.0);
    scene.add(1, model(vec![quad()], vec![unlit([0.5, 0.5, 0.5, 1.0])], Vec::new()));
    // Left quad at z = 1.0 (distance 3.0 from eye), right quad at z = -2.0 (distance 6.0 from eye).
    scene.draw(1, 0, 0, &[Mat4::from_translation(Vec3::new(-0.8, 0.3, 1.0)) * Mat4::from_scale(Vec3::splat(1.2))]);
    scene.draw(1, 0, 0, &[Mat4::from_translation(Vec3::new(1.2, 0.5, -2.0)) * Mat4::from_scale(Vec3::splat(2.0))]);

    let near_depth = scene.view_projection.project_point3(Vec3::new(-0.8, 0.3, 1.0)).z;
    let far_depth = scene.view_projection.project_point3(Vec3::new(1.2, 0.5, -2.0)).z;
    assert!(near_depth < far_depth && far_depth < 1.0, "{near_depth} vs {far_depth}");
    let mid = f32::midpoint(near_depth, far_depth);

    let reg = ShaderRegistry::default();
    let id = register_effect(
        &reg,
        "depth_viz",
        0,
        r"@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> {
            let d = textureLoad(scene_depth, vec2<i32>(input.position.xy), 0).x;
            if (d >= 0.9999) { return vec4<f32>(0.0, 0.0, 1.0, 1.0); }
            if (d > params.slots[0].x) { return vec4<f32>(0.0, 1.0, 0.0, 1.0); }
            return vec4<f32>(1.0, 0.0, 0.0, 1.0);
        }",
        vec![[mid, 0.0, 0.0, 0.0]],
    );
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    let px = canvas.read();
    let near_px = scene.pixel(Vec3::new(-0.8, 0.3, 1.0), size);
    let far_px = scene.pixel(Vec3::new(1.2, 0.5, -2.0), size);
    assert_eq!(reg.status(id), ShaderStatus::Ready);
    assert_eq!(r.residency().post_targets, 2 + depth_extra(&canvas));
    assert_near(px.at(near_px.0, near_px.1), [255, 0, 0], 1, "near depth red");
    assert_near(px.at(far_px.0, far_px.1), [0, 255, 0], 1, "far depth green");
    assert_near(px.at(size.0 / 2, size.1 - 5), [0, 0, 255], 1, "background depth blue");
}

pub fn custom_one_and_three_effects_order(device: &Device) {
    let size = (96, 96);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);
    let mut scene = filled(size, [0.2, 0.4, 0.6, 1.0]);

    let reg = ShaderRegistry::default();
    // Register in scrambled order: order 30, 10, 20.
    let e3 = reg
        .register(
            "test",
            effect_desc(
                "e3",
                30,
                "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { let c = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); return vec4<f32>(c.r, c.g * 0.5, c.b + 0.05, 1.0); }",
                Vec::new(),
            ),
        )
        .unwrap();
    let e1 = register_effect(
        &reg,
        "e1",
        10,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { let c = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); return vec4<f32>(c.r + 0.1, c.g, c.b, 1.0); }",
        Vec::new(),
    );
    let e2 = reg
        .register(
            "test",
            effect_desc(
                "e2",
                20,
                "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { let c = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); return vec4<f32>(c.g, c.r, c.b, 1.0); }",
                Vec::new(),
            ),
        )
        .unwrap();

    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    assert_eq!(r.residency().post_targets, 2 + depth_extra(&canvas), "one effect allocates A and depth (plus GL R32Float copy)");
    let one = canvas.read().at(size.0 / 2, size.1 / 2);
    assert_near(one, linear([0.3, 0.4, 0.6]), 2, "single effect e1");

    assert_eq!(reg.enable(e3), ShaderStatus::Pending);
    assert_eq!(reg.enable(e2), ShaderStatus::Pending);
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    assert_eq!(reg.status(e1), ShaderStatus::Ready);
    assert_eq!(reg.status(e2), ShaderStatus::Ready);
    assert_eq!(reg.status(e3), ShaderStatus::Ready);
    assert_eq!(r.residency().post_targets, 3 + depth_extra(&canvas), "three effects allocate A, B and depth (plus GL R32Float copy)");
    // e1: (0.3, 0.4, 0.6) -> e2: (0.4, 0.3, 0.6) -> e3: (0.4, 0.15, 0.65)
    let three = canvas.read().at(size.0 / 2, size.1 / 2);
    assert_near(three, linear([0.4, 0.15, 0.65]), 2, "ordered e3(e2(e1(scene)))");
}

pub fn custom_params_no_new_pipelines(device: &Device) {
    let size = (96, 64);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);
    let mut scene = filled(size, [0.0, 0.0, 0.0, 1.0]);

    let reg = ShaderRegistry::default();
    let left = register_effect(
        &reg,
        "left_bar",
        10,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { if (input.uv.x < 0.5) { return params.slots[0]; } return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
        vec![[1.0, 0.0, 0.0, 1.0]],
    );
    let right = register_effect(
        &reg,
        "right_bar",
        20,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { if (input.uv.x >= 0.5) { return params.slots[0]; } return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
        vec![[0.0, 1.0, 0.0, 1.0]],
    );

    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    let px = canvas.read();
    assert_near(px.at(12, 32), [255, 0, 0], 1, "left red");
    assert_near(px.at(size.0 - 12, 32), [0, 255, 0], 1, "right green");
    let custom_count = r.residency().custom_pipelines;
    let total_count = r.residency().pipelines;
    assert_eq!(custom_count, 2);

    assert_eq!(reg.set_param(left, 0, [0.0, 0.0, 1.0, 1.0]), ShaderStatus::Ready);
    assert_eq!(reg.set_param(right, 0, [1.0, 1.0, 0.0, 1.0]), ShaderStatus::Ready);
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    let px = canvas.read();
    assert_near(px.at(12, 32), [0, 0, 255], 1, "left blue");
    assert_near(px.at(size.0 - 12, 32), [255, 255, 0], 1, "right yellow");
    assert_eq!(r.residency().custom_pipelines, custom_count);
    assert_eq!(r.residency().pipelines, total_count);
}

pub fn custom_resize(device: &Device) {
    use efeengine_core::render::Renderer3D;
    let mut r = renderer(&device.canvas(0, (8, 8)));
    let reg = ShaderRegistry::default();
    register_effect(
        &reg,
        "id",
        10,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
        Vec::new(),
    );
    register_effect(
        &reg,
        "tint",
        20,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { let c = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); return vec4<f32>(c.g, c.b, c.r, 1.0); }",
        Vec::new(),
    );

    for (call_resize, size) in [(true, (200, 150)), (true, (320, 200)), (false, (240, 160))] {
        let canvas = device.canvas(0, size);
        if call_resize {
            r.resize(&canvas.gpu());
        }
        let mut scene = quadrants_scene(size);
        scene.frame.shaders = reg.snapshot();
        scene.draw_with(&mut r, &canvas);
        let px = canvas.read();
        // (r, g, b) -> (g, b, r): red->blue, green->red, blue->green
        assert_near(px.at(20, 20), [0, 0, 255], 1, &format!("{size:?} top-left"));
        assert_near(px.at(size.0 - 20, 20), [255, 0, 0], 1, &format!("{size:?} top-right"));
        assert_near(px.at(20, size.1 - 20), [0, 255, 0], 1, &format!("{size:?} bottom-left"));
        assert_eq!(r.residency().post_targets, 3 + depth_extra(&canvas));
    }
}

pub fn custom_two_windows(device: &Device) {
    let (main, second) = (device.canvas(0, (160, 120)), device.canvas(3, (96, 96)));
    let mut r = renderer(&main);
    let reg = ShaderRegistry::default();
    register_effect(
        &reg,
        "swap_rg",
        10,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { let c = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); return vec4<f32>(c.g, c.r, c.b, 1.0); }",
        Vec::new(),
    );

    let mut red = filled(main.size, [1.0, 0.0, 0.0, 1.0]);
    let mut green = Scene::front(second.size, 2.0);
    green.add(2, model(vec![quad()], vec![unlit([0.0, 1.0, 0.0, 1.0])], Vec::new()));
    green.draw(2, 0, 0, &[Mat4::from_scale(Vec3::splat(5.0))]);
    let assets = Arc::make_mut(&mut red.frame.assets);
    assets.models.extend(green.frame.assets.models.clone());
    green.frame.assets = red.frame.assets.clone();
    red.frame.live_windows = vec![0, 3];
    green.frame.live_windows = vec![0, 3];
    let snap = reg.snapshot();
    red.frame.shaders = snap.clone();
    green.frame.shaders = snap;

    red.draw_with(&mut r, &main);
    green.draw_with(&mut r, &second);
    assert_near(main.read().at(80, 60), [0, 255, 0], 1, "main swapped red->green");
    assert_near(second.read().at(48, 48), [255, 0, 0], 1, "second swapped green->red");
    assert_eq!(r.residency().post_targets, 4 + 2 * depth_extra(&main));

    let two_win_bytes = r.residency().bytes;
    // Close window 3.
    red.frame.live_windows = vec![0];
    red.draw_with(&mut r, &main);
    assert_eq!(r.residency().post_targets, 2 + depth_extra(&main));
    assert!(r.residency().bytes < two_win_bytes, "closing window frees post-target bytes");
}

pub fn custom_budget_fallback(device: &Device) {
    let size = (64, 64);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);
    let mut scene = filled(size, [1.0, 0.0, 0.0, 1.0]);

    let reg = ShaderRegistry::default();
    register_effect(
        &reg,
        "invert",
        0,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { let c = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); return vec4<f32>(1.0 - c.rgb, 1.0); }",
        Vec::new(),
    );
    scene.frame.shaders = reg.snapshot();

    // Fits the tiny quad (216 B) and params (256 B), far below A + depth (32,768 B).
    scene.frame.settings.max_gpu_bytes = 4096;
    scene.draw_with(&mut r, &canvas);
    assert_eq!(r.residency().post_targets, 0);
    assert_near(canvas.read().at(32, 32), [255, 0, 0], 1, "direct fallback red");

    // Second frame stays quiet and draws directly.
    scene.draw_with(&mut r, &canvas);
    assert_eq!(r.residency().post_targets, 0);

    // Restore budget: effect takes over.
    scene.frame.settings.max_gpu_bytes = 64 << 20;
    scene.draw_with(&mut r, &canvas);
    assert_eq!(r.residency().post_targets, 2 + depth_extra(&canvas));
    assert_near(canvas.read().at(32, 32), [0, 255, 255], 1, "effect active cyan");
}

pub fn custom_loop_shader_requires_grant_and_draws(device: &Device) {
    let size = (64, 64);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);
    let mut scene = filled(size, [1.0, 0.0, 0.0, 1.0]);

    let body = r"
@fragment
fn fs_main(input: EffectIn) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0);
    var acc = 0.0;
    for (var i = 0; i < 4; i++) {
        acc += 0.25;
    }
    return vec4<f32>(c.r * (1.0 - acc), acc * 0.5, 0.0, 1.0);
}
";
    let reg = ShaderRegistry::default();
    let desc = effect_desc("loop_fx", 10, body, Vec::new());

    let denied = reg.register_mod(ModuleId(1), 1, "loop_mod", ShaderAccess::stages(Stages::FRAGMENT), desc.clone()).unwrap();
    assert_eq!(reg.enable(denied), ShaderStatus::Denied);
    let reports = reg.drain_reports();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert!(reports[0].contains("shader.loops"), "{}", reports[0]);

    scene.frame.shaders = reg.snapshot();
    scene.frame.frame = 1;
    scene.draw_with(&mut r, &canvas);
    assert_eq!(r.residency().custom_pipelines, 0, "denied loop shader must create no pipeline");
    assert_near(canvas.read().at(32, 32), [255, 0, 0], 1, "denied loop leaves scene red");

    let granted = reg
        .register_mod(ModuleId(2), 1, "loop_mod_ok", ShaderAccess { stages: Stages::FRAGMENT, loops: true, textures: false }, desc)
        .unwrap();
    assert_eq!(reg.enable(granted), ShaderStatus::Pending);
    scene.frame.shaders = reg.snapshot();
    scene.frame.frame = 2;
    scene.draw_with(&mut r, &canvas);
    assert_eq!(reg.status(granted), ShaderStatus::Ready);
    assert_eq!(r.residency().custom_pipelines, 1);
    assert_near(canvas.read().at(32, 32), linear([0.0, 0.5, 0.0]), 2, "bounded loop draws green");
}
