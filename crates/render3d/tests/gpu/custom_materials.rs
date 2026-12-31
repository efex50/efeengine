//! Custom material, failure-fallback, lifecycle and GL depth-read GPU tests.

use std::sync::Arc;

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::scripting::ModuleId;
use efeengine_render3d::contract::{MaterialAsset, PublishedMaterial};
use efeengine_render3d::{MaterialHandle, Render3DStatus, ShaderAccess, ShaderDesc, ShaderKind, ShaderRegistry, ShaderStatus, Stages};

use crate::custom::{draw_standalone_quad, effect_desc, filled, linear, register_effect};
use crate::harness::{Device, assert_near};
use crate::rig::Rig;
use crate::scene::{Scene, model, quad, renderer, unlit};

pub fn custom_pipeline_failure_fallback(device: &Device) {
    let size = (96, 96);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);
    let mut scene = Scene::front(size, 2.0);
    scene.add(1, model(vec![quad()], vec![unlit([1.0, 1.0, 1.0, 1.0])], Vec::new()));
    draw_standalone_quad(&mut scene, 1, 50, unlit([0.0, 1.0, 0.0, 1.0]), Mat4::from_scale(Vec3::splat(5.0)));

    // Passes naga and ABI v1 validation, fails wgpu pipeline validation due to flat/perspective mismatch.
    let bad_wgsl = r"
struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) model0: vec4<f32>,
    @location(5) model1: vec4<f32>,
    @location(6) model2: vec4<f32>,
    @location(7) model3: vec4<f32>,
    @location(8) normal0: vec4<f32>,
    @location(9) normal1: vec4<f32>,
    @location(10) normal2: vec4<f32>,
}
struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
}
struct FsIn {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
}
@vertex fn vs_main(v: VertexIn) -> VsOut {
    let m = mat4x4<f32>(v.model0, v.model1, v.model2, v.model3);
    let w = m * vec4<f32>(v.position, 1.0);
    return VsOut(w, w.xyz, v.normal, v.tangent, v.uv);
}
@fragment fn fs_main(in: FsIn) -> @location(0) vec4<f32> {
    return vec4<f32>(in.world, 1.0);
}
";
    let reg = ShaderRegistry::default();
    let id = reg
        .register(
            "test",
            ShaderDesc {
                name: "bad_interp".to_owned(),
                kind: ShaderKind::Material,
                wgsl: Arc::from(bad_wgsl),
                vertex: Some("vs_main".to_owned()),
                fragment: Some("fs_main".to_owned()),
                compute: None,
                params: Vec::new(),
                textures: Vec::new(),
            },
        )
        .expect("passes naga and ABI v1");
    assert!(reg.set_material(id, MaterialHandle { id: 50 }));
    assert_eq!(reg.enable(id), ShaderStatus::Pending);

    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    assert_eq!(reg.status(id), ShaderStatus::Pipeline);
    assert_eq!(r.diagnostics().status(), Render3DStatus::Ready);
    assert_eq!(r.residency().custom_pipelines, 0);
    assert_near(canvas.read().at(48, 48), [0, 255, 0], 1, "fallback material drawn");

    // Second frame does not retry.
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    assert_eq!(reg.status(id), ShaderStatus::Pipeline);
    assert_eq!(r.residency().custom_pipelines, 0);
    assert_near(canvas.read().at(48, 48), [0, 255, 0], 1, "fallback persists");
}

pub fn custom_material_with_and_without_vertex(device: &Device) {
    let size = (160, 120);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);
    let mut scene = Scene::front(size, 4.0);
    scene.add(1, model(vec![quad()], vec![unlit([1.0; 4])], Vec::new()));
    draw_standalone_quad(&mut scene, 1, 10, unlit([0.5, 1.0, 1.0, 1.0]), Mat4::from_translation(Vec3::new(-1.0, 0.0, 0.0)));
    draw_standalone_quad(&mut scene, 1, 20, unlit([0.0, 0.0, 0.0, 1.0]), Mat4::from_translation(Vec3::new(0.2, 0.0, 0.0)));

    let frag_only = r"
struct Material { base_color: vec4<f32>, factors: vec4<f32>, flags: vec4<u32> }
struct Params { slots: array<vec4<f32>, 16> }
@group(1) @binding(0) var<uniform> material: Material;
@group(2) @binding(0) var<uniform> params: Params;
@fragment fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(material.base_color.rgb * params.slots[0].rgb, 1.0);
}
";
    let with_vertex = r"
struct Light { position_kind: vec4<f32>, direction_range: vec4<f32>, color_intensity: vec4<f32> }
struct View { view_projection: mat4x4<f32>, view: mat4x4<f32>, eye_exposure: vec4<f32>, ambient: vec4<f32>, counts: vec4<u32>, lights: array<Light, 16>, sky: vec4<f32> }
struct Params { slots: array<vec4<f32>, 16> }
struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) model0: vec4<f32>,
    @location(5) model1: vec4<f32>,
    @location(6) model2: vec4<f32>,
    @location(7) model3: vec4<f32>,
    @location(8) normal0: vec4<f32>,
    @location(9) normal1: vec4<f32>,
    @location(10) normal2: vec4<f32>,
}
struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
}
@group(0) @binding(0) var<uniform> view: View;
@group(2) @binding(0) var<uniform> params: Params;
@vertex fn vs_custom(v: VertexIn) -> VertexOut {
    let model = mat4x4<f32>(v.model0, v.model1, v.model2, v.model3);
    let world = model * vec4<f32>(v.position + vec3<f32>(params.slots[0].x, 0.0, 0.0), 1.0);
    return VertexOut(view.view_projection * world, world.xyz, v.normal, v.tangent, v.uv);
}
@fragment fn fs_custom() -> @location(0) vec4<f32> {
    return params.slots[1];
}
";
    let reg = ShaderRegistry::default();
    let m_frag = reg
        .register(
            "test",
            ShaderDesc {
                name: "frag_only".to_owned(),
                kind: ShaderKind::Material,
                wgsl: Arc::from(frag_only),
                vertex: None,
                fragment: Some("fs_main".to_owned()),
                compute: None,
                params: vec![[1.0, 0.0, 0.0, 1.0]],
                textures: Vec::new(),
            },
        )
        .unwrap();
    let m_vert = reg
        .register(
            "test",
            ShaderDesc {
                name: "with_vert".to_owned(),
                kind: ShaderKind::Material,
                wgsl: Arc::from(with_vertex),
                vertex: Some("vs_custom".to_owned()),
                fragment: Some("fs_custom".to_owned()),
                compute: None,
                params: vec![[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 1.0]],
                textures: Vec::new(),
            },
        )
        .unwrap();
    assert!(reg.set_material(m_frag, MaterialHandle { id: 10 }));
    assert!(reg.set_material(m_vert, MaterialHandle { id: 20 }));
    reg.enable(m_frag);
    reg.enable(m_vert);

    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    let px = canvas.read();
    assert_eq!(reg.status(m_frag), ShaderStatus::Ready);
    assert_eq!(reg.status(m_vert), ShaderStatus::Ready);
    let left_px = scene.pixel(Vec3::new(-1.0, 0.0, 0.0), size);
    let old_px = scene.pixel(Vec3::new(0.2, 0.0, 0.0), size);
    let moved_px = scene.pixel(Vec3::new(1.2, 0.0, 0.0), size);
    assert_near(px.at(left_px.0, left_px.1), linear([0.5, 0.0, 0.0]), 2, "frag-only modulated");
    assert_near(px.at(old_px.0, old_px.1), [0, 0, 0], 1, "original position cleared");
    assert_near(px.at(moved_px.0, moved_px.1), [0, 255, 0], 1, "displaced custom vertex");

    let pipelines = r.residency().custom_pipelines;
    assert_eq!(pipelines, 2);
    reg.set_param(m_frag, 0, [0.0, 1.0, 0.0, 1.0]);
    reg.set_param(m_vert, 1, [0.0, 0.0, 1.0, 1.0]);
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    let px = canvas.read();
    assert_near(px.at(left_px.0, left_px.1), [0, 255, 0], 1, "frag-only param updated");
    assert_near(px.at(moved_px.0, moved_px.1), [0, 0, 255], 1, "vert+frag param updated");
    assert_eq!(r.residency().custom_pipelines, pipelines);
}

#[cfg(feature = "shadows")]
pub fn custom_mixed_with_shadows(device: &Device) {
    use efeengine_core::glam::Quat;
    use efeengine_render3d::fixtures;
    use std::f32::consts::FRAC_PI_2;

    let mut rig = Rig::new(Vec3::new(0.0, 7.0, 9.0), Vec3::ZERO);
    rig.scene.settings.ambient = [0.06; 3];
    rig.sun(Vec3::new(0.3, -1.0, -0.2), 2.5, true);

    let matte = MaterialAsset { base_color: [0.7, 0.7, 0.7, 1.0], metallic: 0.0, roughness: 0.9, ..MaterialAsset::default() };
    rig.model(1, quad(), matte.clone(), Vec::new());
    rig.model(2, fixtures::cube(), matte.clone(), Vec::new());

    // Standalone handles force batch order: built-in (1) -> custom (10) -> built-in (100).
    let mats = &mut Arc::make_mut(&mut rig.scene.assets).materials;
    mats.insert(1, Arc::new(PublishedMaterial { revision: 1, material: matte.clone(), images: Vec::new() }));
    mats.insert(10, Arc::new(PublishedMaterial { revision: 1, material: matte.clone(), images: Vec::new() }));
    mats.insert(100, Arc::new(PublishedMaterial { revision: 1, material: matte, images: Vec::new() }));

    let floor = rig.place(1, Mat4::from_quat(Quat::from_rotation_x(-FRAC_PI_2)) * Mat4::from_scale(Vec3::splat(14.0)));
    let cube_before = rig.place(2, Mat4::from_translation(Vec3::new(-2.5, 2.0, 0.0)) * Mat4::from_scale(Vec3::splat(1.2)));
    let cube_custom = rig.place(2, Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)) * Mat4::from_scale(Vec3::splat(1.2)));
    let cube_after = rig.place(2, Mat4::from_translation(Vec3::new(2.5, 2.0, 0.0)) * Mat4::from_scale(Vec3::splat(1.2)));
    rig.scene.overrides = vec![
        (floor, MaterialHandle { id: 100 }),
        (cube_before, MaterialHandle { id: 1 }),
        (cube_custom, MaterialHandle { id: 10 }),
        (cube_after, MaterialHandle { id: 100 }),
    ];
    rig.scene.overrides.sort_by_key(|(e, _)| e.id());

    let reg = ShaderRegistry::default();
    let custom_id = reg
        .register(
            "test",
            ShaderDesc {
                name: "pink".to_owned(),
                kind: ShaderKind::Material,
                wgsl: Arc::from("@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0, 0.0, 1.0, 1.0); }"),
                vertex: None,
                fragment: Some("fs_main".to_owned()),
                compute: None,
                params: Vec::new(),
                textures: Vec::new(),
            },
        )
        .unwrap();
    assert!(reg.set_material(custom_id, MaterialHandle { id: 10 }));
    reg.enable(custom_id);
    rig.scene.shaders = reg.snapshot();

    let canvas = device.canvas(0, rig.size);
    let mut r = renderer(&canvas);
    rig.draw(&mut r, &canvas);
    let px = canvas.read();

    let custom_px = rig.pixel(Vec3::new(0.0, 2.0, 0.61)).expect("custom cube visible");
    let lit_floor = rig.pixel(Vec3::new(0.0, 0.0, 2.8)).expect("lit floor visible");
    let shadow_floor = rig.pixel(Vec3::new(0.6, 0.0, -0.4)).expect("shadowed floor visible");
    let after_px = rig.pixel(Vec3::new(2.5, 2.61, 0.0)).expect("after cube visible");

    assert_near(px.at(custom_px.0, custom_px.1), [255, 0, 255], 1, "custom cube magenta");
    assert!(px.at(shadow_floor.0, shadow_floor.1)[0] + 40 < px.at(lit_floor.0, lit_floor.1)[0], "custom cube casts shadow on floor");
    assert!(px.at(after_px.0, after_px.1)[0] > 120, "built-in shadowed cube after custom stays lit");
}

pub fn custom_removal_frees_targets(device: &Device) {
    let size = (96, 96);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);
    let mut scene = filled(size, [1.0, 0.0, 0.0, 1.0]);

    scene.draw_with(&mut r, &canvas);
    let base_bytes = r.residency().bytes;
    assert_eq!(r.residency().post_targets, 0);
    assert_eq!(r.residency().custom_pipelines, 0);

    let reg = ShaderRegistry::default();
    let e1 = register_effect(
        &reg,
        "e1",
        10,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
        Vec::new(),
    );
    let e2 = register_effect(
        &reg,
        "e2",
        20,
        "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
        Vec::new(),
    );
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    let extra = {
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
    };
    assert_eq!(r.residency().post_targets, 3 + extra);
    assert_eq!(r.residency().custom_pipelines, 2);
    assert!(r.residency().bytes > base_bytes);

    // Disable keeps compiled pipelines warm but frees post targets immediately.
    reg.disable(e1);
    reg.disable(e2);
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    assert_eq!(r.residency().post_targets, 0);
    assert_eq!(r.residency().custom_pipelines, 2);

    // Remove frees pipelines, param buffer, and restores exact baseline bytes.
    reg.remove(e1);
    reg.remove(e2);
    scene.frame.shaders = reg.snapshot();
    scene.draw_with(&mut r, &canvas);
    assert_eq!(r.residency().post_targets, 0);
    assert_eq!(r.residency().custom_pipelines, 0);
    assert_eq!(r.residency().bytes, base_bytes);
}

#[cfg(feature = "skinning")]
pub fn custom_skinned_fallback(device: &Device) {
    use efeengine_render3d::fixtures;
    let mut rig = Rig::new(Vec3::new(0.0, 1.5, 5.0), Vec3::new(0.0, 1.0, 0.0));
    let mut model = fixtures::character();
    for m in &mut model.materials {
        m.unlit = true;
    }
    // Keep only the skinned arm part (part 0) so the rigid cube (part 1) does not add red pixels.
    model.parts.truncate(1);
    rig.asset(1, model);
    let fallback_green = unlit([0.0, 1.0, 0.0, 1.0]);
    Arc::make_mut(&mut rig.scene.assets)
        .materials
        .insert(10, Arc::new(PublishedMaterial { revision: 1, material: fallback_green, images: Vec::new() }));
    let entity = rig.play(1, Mat4::IDENTITY, None);
    rig.scene.overrides = vec![(entity, MaterialHandle { id: 10 })];

    let reg = ShaderRegistry::default();
    let id = reg
        .register(
            "test",
            ShaderDesc {
                name: "red_custom".to_owned(),
                kind: ShaderKind::Material,
                wgsl: Arc::from("@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0, 0.0, 0.0, 1.0); }"),
                vertex: None,
                fragment: Some("fs_main".to_owned()),
                compute: None,
                params: Vec::new(),
                textures: Vec::new(),
            },
        )
        .unwrap();
    assert!(reg.set_material(id, MaterialHandle { id: 10 }));
    reg.enable(id);
    rig.scene.shaders = reg.snapshot();

    let canvas = device.canvas(0, rig.size);
    let mut r = renderer(&canvas);
    rig.draw(&mut r, &canvas);
    let px = canvas.read();

    let mut green_pixels = 0u32;
    let mut red_pixels = 0u32;
    for y in 0..rig.size.1 {
        for x in 0..rig.size.0 {
            let c = px.at(x, y);
            if c[1] > 200 && c[0] < 30 {
                green_pixels += 1;
            }
            if c[0] > 200 && c[1] < 30 {
                red_pixels += 1;
            }
        }
    }
    assert!(green_pixels > 50 && red_pixels == 0, "skinned mesh must fall back to green, got green={green_pixels} red={red_pixels}");
}

pub fn custom_untrusted_one_per_frame(device: &Device) {
    let size = (64, 64);
    let canvas = device.canvas(0, size);
    let mut r = renderer(&canvas);
    let mut scene = filled(size, [1.0, 0.0, 0.0, 1.0]);

    let reg = ShaderRegistry::default();
    let e1 = reg
        .register_mod(
            ModuleId(1),
            1,
            "mod_a",
            ShaderAccess::stages(Stages::FRAGMENT),
            effect_desc(
                "u1",
                10,
                "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
                Vec::new(),
            ),
        )
        .unwrap();
    let e2 = reg
        .register_mod(
            ModuleId(1),
            1,
            "mod_a",
            ShaderAccess::stages(Stages::FRAGMENT),
            effect_desc(
                "u2",
                20,
                "@fragment fn fs_main(input: EffectIn) -> @location(0) vec4<f32> { return textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0); }",
                Vec::new(),
            ),
        )
        .unwrap();
    reg.enable(e1);
    reg.enable(e2);
    scene.frame.shaders = reg.snapshot();

    scene.frame.frame = 1;
    scene.draw_with(&mut r, &canvas);
    assert_eq!(r.residency().custom_pipelines, 1, "at most one untrusted compile starts per frame");

    scene.frame.frame = 2;
    scene.draw_with(&mut r, &canvas);
    assert_eq!(r.residency().custom_pipelines, 2);
    assert_eq!(reg.status(e1), ShaderStatus::Ready);
    assert_eq!(reg.status(e2), ShaderStatus::Ready);
}

pub fn depth32float_unfilterable_float_read(device: &Device) {
    use efeengine_core::wgpu;
    let d = &device.handle;
    let depth_tex = d.create_texture(&wgpu::TextureDescriptor {
        label: Some("probe depth"),
        size: wgpu::Extent3d { width: 4, height: 4, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let bgl = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    });
    let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&depth_view) }],
    });
    let wgsl = "@group(0) @binding(0) var d: texture_2d<f32>;\n\
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {\n\
    return vec4<f32>(vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0.0, 1.0);\n\
}\n\
@fragment fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {\n\
    let v = textureLoad(d, vec2<i32>(p.xy), 0).x;\n\
    return vec4<f32>(v, 1.0 - v, 0.0, 1.0);\n\
}";
    let shader = d.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(wgsl.into()) });
    let pl =
        d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
    let pipe = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&pl),
        vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(crate::harness::FORMAT.into())],
        }),
        multiview_mask: None,
        cache: None,
    });
    let canvas = device.canvas(0, (4, 4));
    let mut enc = d.create_command_encoder(&Default::default());
    enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &depth_view,
            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.25), store: wgpu::StoreOp::Store }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
    {
        let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &canvas.view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        p.set_pipeline(&pipe);
        p.set_bind_group(0, &bg, &[]);
        p.draw(0..3, 0..1);
    }
    device.queue.submit([enc.finish()]);
    assert_near(canvas.read().at(1, 1), linear([0.25, 0.75, 0.0]), 2, "depth32float read via texture_2d<f32>");
}
