//! GPU tests for immediate-mode `DebugLines3D`: exact pixel position & colour, depth testing vs
//! `on_top`, clearing on the next frame, steady buffer reuse, zero-cost when unused, decal-only
//! pass with lines, two windows, and post-processing order.

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::render::CameraView;
use efeengine_core::wgpu;
use efeengine_render3d::contract::DebugLineVertex;
use efeengine_render3d::{Render3DStatus, fixtures};

use crate::harness::{Device, Pixels};
use crate::rig::{Rig, camera};
use crate::scene::{quad, renderer, unlit};

const SIZE: (u32, u32) = (128, 128);
const CLEAR: [f32; 4] = [0.05, 0.05, 0.08, 1.0];

fn srgb_to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn pixel_lin(px: &Pixels, x: u32, y: u32) -> [f32; 3] {
    let [r, g, b] = px.at(x, y);
    [srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b)]
}

fn project(cam: &CameraView, world: Vec3) -> (u32, u32) {
    let vp = Mat4::from_cols_array_2d(&cam.view_projection);
    let clip = vp * world.extend(1.0);
    let ndc = clip.truncate() / clip.w;
    let x = ((ndc.x * 0.5 + 0.5) * cam.viewport.0 as f32).clamp(0.0, (cam.viewport.0 - 1) as f32) as u32;
    let y = ((0.5 - ndc.y * 0.5) * cam.viewport.1 as f32).clamp(0.0, (cam.viewport.1 - 1) as f32) as u32;
    (x, y)
}

fn line_verts(a: Vec3, b: Vec3, color: [f32; 4]) -> [DebugLineVertex; 2] {
    [DebugLineVertex { position: a.to_array(), color }, DebugLineVertex { position: b.to_array(), color }]
}

fn assert_rgb_near(got: [f32; 3], want: [f32; 3], tol: f32, what: &str) {
    for (c, ch) in [(0, "R"), (1, "G"), (2, "B")] {
        assert!((got[c] - want[c]).abs() <= tol, "{what} {ch}: got {got:?}, want {want:?} (tol {tol})");
    }
}

fn has_color_near(px: &Pixels, cx: u32, cy: u32, want: [f32; 3], tol: f32) -> Option<[f32; 3]> {
    for dy in -1i32..=1 {
        for dx in -1i32..=1 {
            let x = (cx as i32 + dx).clamp(0, SIZE.0 as i32 - 1) as u32;
            let y = (cy as i32 + dy).clamp(0, SIZE.1 as i32 - 1) as u32;
            let got = pixel_lin(px, x, y);
            if (0..3).all(|c| (got[c] - want[c]).abs() <= tol) {
                return Some(got);
            }
        }
    }
    None
}

fn draw_checked(
    device: &Device,
    rig: &Rig,
    r: &mut efeengine_render3d::ForwardRenderer,
    canvas: &crate::harness::Canvas<'_>,
    label: &str,
) -> (efeengine_render3d::contract::PreparedView, Pixels) {
    let scope = device.handle.push_error_scope(wgpu::ErrorFilter::Validation);
    let view = rig.draw(r, canvas);
    device.handle.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let err = pollster::block_on(scope.pop());
    assert!(err.is_none(), "{label}: wgpu validation error: {err:?}");
    assert_eq!(r.diagnostics().status(), Render3DStatus::Ready, "{label}: renderer status not ready");
    (view, canvas.read())
}

/// Depth-tested vs `on_top` lines against a cube, clearing on the next frame, steady buffer
/// reuse, zero-cost before first line, decal-only Pass 4 path, and two-window drawing.
pub fn debug_lines_depth_ontop_and_clear(device: &Device) {
    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);

    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    rig.size = SIZE;
    rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    rig.camera.clear_color = CLEAR;
    rig.model(1, fixtures::cube(), unlit([0.2, 0.2, 0.25, 1.0]), Vec::new());
    rig.place(1, Mat4::IDENTITY);

    // 1. Frame with no lines: zero line buffer allocation, zero extra pipeline.
    let (_, base_px) = draw_checked(device, &rig, &mut r, &canvas, "no lines");
    assert_eq!(r.debug_lines_buffer_capacity(), 0, "no line buffer before first push");
    let base_pipelines = r.residency().pipelines;
    let base_draws = r.diagnostics().stats(0).unwrap().draw_calls;

    // Cube spans x,y,z in [-0.5, 0.5].
    let green = [0.0, 1.0, 0.0, 1.0];
    let red = [1.0, 0.0, 0.0, 1.0];
    let front_px = project(&rig.camera, Vec3::new(0.0, 0.2, 0.8));
    let back_inside_px = project(&rig.camera, Vec3::new(0.0, -0.2, -0.8));
    let back_outside_px = project(&rig.camera, Vec3::new(1.2, -0.2, -0.8));
    let center_cube = pixel_lin(&base_px, back_inside_px.0, back_inside_px.1);
    assert_rgb_near(center_cube, [0.2, 0.2, 0.25], 0.03, "cube base");

    // 2. Depth-tested: green in front is visible, red behind cube is hidden inside cube silhouette
    //    and visible outside it.
    rig.scene.debug_lines_on_top = false;
    rig.scene.debug_lines.extend(line_verts(Vec3::new(-1.5, 0.2, 0.8), Vec3::new(1.5, 0.2, 0.8), green));
    rig.scene.debug_lines.extend(line_verts(Vec3::new(-1.5, -0.2, -0.8), Vec3::new(1.5, -0.2, -0.8), red));
    let (_, depth_px) = draw_checked(device, &rig, &mut r, &canvas, "depth tested");
    let cap = r.debug_lines_buffer_capacity();
    assert!(cap > 0, "line buffer allocated on first draw");
    assert_eq!(r.residency().pipelines, base_pipelines + 1, "one depth-tested line pipeline");
    assert_eq!(r.diagnostics().stats(0).unwrap().draw_calls, base_draws + 1, "one line draw call");
    assert!(has_color_near(&depth_px, front_px.0, front_px.1, [0.0, 1.0, 0.0], 0.05).is_some(), "front green line missing");
    assert!(
        has_color_near(&depth_px, back_inside_px.0, back_inside_px.1, [1.0, 0.0, 0.0], 0.2).is_none(),
        "back red line leaked through cube"
    );
    assert_rgb_near(pixel_lin(&depth_px, back_inside_px.0, back_inside_px.1), [0.2, 0.2, 0.25], 0.03, "cube hides back line");
    assert!(
        has_color_near(&depth_px, back_outside_px.0, back_outside_px.1, [1.0, 0.0, 0.0], 0.05).is_some(),
        "back red line missing outside cube"
    );

    // 3. On top: red line behind cube now draws OVER the cube. Buffer capacity stays steady.
    rig.scene.debug_lines_on_top = true;
    let (_, ontop_px) = draw_checked(device, &rig, &mut r, &canvas, "on top");
    assert_eq!(r.debug_lines_buffer_capacity(), cap, "steady line buffer does not reallocate");
    assert!(
        has_color_near(&ontop_px, back_inside_px.0, back_inside_px.1, [1.0, 0.0, 0.0], 0.05).is_some(),
        "on_top red line missing over cube"
    );

    // 4. Next frame with empty lines: nothing left over, no line draw call.
    rig.scene.debug_lines.clear();
    rig.scene.debug_lines_on_top = false;
    let (_, cleared_px) = draw_checked(device, &rig, &mut r, &canvas, "cleared next frame");
    assert_eq!(r.diagnostics().stats(0).unwrap().draw_calls, base_draws, "no line draw call when empty");
    assert!(has_color_near(&cleared_px, front_px.0, front_px.1, [0.0, 1.0, 0.0], 0.2).is_none(), "green line lingered on next frame");
    assert!(
        has_color_near(&cleared_px, back_inside_px.0, back_inside_px.1, [1.0, 0.0, 0.0], 0.2).is_none(),
        "red line lingered on next frame"
    );

    // 5. Two windows sharing the same scene with lines both draw cleanly.
    let canvas1 = device.canvas(1, SIZE);
    rig.scene.debug_lines.extend(line_verts(Vec3::new(-1.5, 0.2, 0.8), Vec3::new(1.5, 0.2, 0.8), green));
    let (_, px0) = draw_checked(device, &rig, &mut r, &canvas, "window 0");
    let (_, px1) = draw_checked(device, &rig, &mut r, &canvas1, "window 1");
    assert!(has_color_near(&px0, front_px.0, front_px.1, [0.0, 1.0, 0.0], 0.05).is_some(), "win0 line missing");
    assert!(has_color_near(&px1, front_px.0, front_px.1, [0.0, 1.0, 0.0], 0.05).is_some(), "win1 line missing");

    // 6. Decal-only (no transparents) + lines exercises Pass 4 line rendering.
    let mut decal_rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    decal_rig.size = SIZE;
    decal_rig.camera = camera(decal_rig.camera.entity, Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    decal_rig.camera.clear_color = CLEAR;
    decal_rig.model(1, quad(), unlit([0.2, 0.2, 0.25, 1.0]), Vec::new());
    let wall_e = decal_rig.place(1, Mat4::from_scale(Vec3::new(4.0, 4.0, 1.0)));
    let dmat = efeengine_render3d::contract::MaterialAsset {
        base_color: [0.0, 0.0, 1.0, 1.0],
        unlit: true,
        double_sided: true,
        blend: efeengine_render3d::contract::BlendMode::Alpha,
        ..Default::default()
    };
    std::sync::Arc::make_mut(&mut decal_rig.scene.assets).materials.insert(
        9,
        std::sync::Arc::new(efeengine_render3d::contract::PublishedMaterial { revision: 1, material: dmat, images: Vec::new() }),
    );
    decal_rig.scene.decals = vec![efeengine_render3d::contract::ExtractedDecal {
        entity: wall_e,
        material: 9,
        layer: 0,
        normal_fade: 0.0,
        opacity: 1.0,
        world: (Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2) * Mat4::from_scale(Vec3::new(2.0, 1.0, 2.0))).to_cols_array_2d(),
    }];
    decal_rig.scene.debug_lines.extend(line_verts(Vec3::new(-1.5, 0.2, 0.5), Vec3::new(1.5, 0.2, 0.5), green));
    let (_, decal_px) = draw_checked(device, &decal_rig, &mut r, &canvas, "decal + lines (no transparents)");
    assert!(has_color_near(&decal_px, front_px.0, front_px.1, [0.0, 1.0, 0.0], 0.05).is_some(), "green line missing after decal-only pass");
}

/// Lines render before post-processing effects, so a tint/invert effect transforms them too.
#[cfg(feature = "shader-registry")]
pub fn debug_lines_run_before_post_effects(device: &Device) {
    use efeengine_render3d::ShaderRegistry;

    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    rig.size = SIZE;
    rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    rig.camera.clear_color = CLEAR;

    let registry = ShaderRegistry::default();
    let _fx = crate::custom::register_effect(
        &registry,
        "swap_rb",
        0,
        "@fragment fn fs_main(in: EffectIn) -> @location(0) vec4<f32> { let c = textureSample(scene_color, scene_sampler, in.uv); return vec4<f32>(c.b, c.g, c.r, 1.0); }",
        Vec::new(),
    );
    rig.scene.shaders = registry.snapshot();

    // Red line drawn into scene before post effect; swap_rb turns red into blue!
    rig.scene.debug_lines.extend(line_verts(Vec3::new(-1.5, 0.0, 0.0), Vec3::new(1.5, 0.0, 0.0), [1.0, 0.0, 0.0, 1.0]));
    let (_, px) = draw_checked(device, &rig, &mut r, &canvas, "post effect swaps line R/B");
    let mid = project(&rig.camera, Vec3::ZERO);
    assert!(
        has_color_near(&px, mid.0, mid.1, [0.0, 0.0, 1.0], 0.08).is_some(),
        "expected red line to become blue after R/B swap post effect"
    );
}
