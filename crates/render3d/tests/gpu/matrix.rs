//! GPU matrix covering transparent PBR meshes, skinned transparent meshes, and particles across
//! every combination of sky, decals, shadows, environment lighting, and viewmodel layer.
//! Catches wgpu validation errors via error scopes and checks blended pixel output on Vulkan & GL.

use std::sync::Arc;

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::render::CameraView;
#[cfg(feature = "sky")]
use efeengine_core::render::Image;
use efeengine_core::wgpu;
use efeengine_render3d::Render3DStatus;
#[cfg(feature = "sky")]
use efeengine_render3d::contract::Cubemap;
#[cfg(feature = "sky")]
use efeengine_render3d::contract::PublishedCubemap;
#[cfg(feature = "pbr")]
use efeengine_render3d::contract::{BRDF_LUT_SIZE, EnvironmentLight};
use efeengine_render3d::contract::{
    BillboardMode, BlendMode, DebugLineVertex, ExtractedDecal, ExtractedEmitter, MaterialAsset, ParticleSnapshot, PublishedMaterial, Sky,
};
#[cfg(feature = "skinning")]
use efeengine_render3d::contract::{ModelAsset, ModelNode, ModelPart, Rig as ModelRig, Skin, SkinVertex};

use crate::harness::{Device, Pixels};
use crate::rig::{Rig, camera};
use crate::scene::{quad, renderer, unlit};

const SIZE: (u32, u32) = (128, 128);
const CLEAR: [f32; 4] = [0.05, 0.05, 0.08, 1.0];

const STATIC_POS: Vec3 = Vec3::new(-1.3, 0.4, 0.2);
const SKINNED_POS: Vec3 = Vec3::new(0.0, 0.4, 0.0);
const PARTICLE_POS: Vec3 = Vec3::new(1.3, 0.4, -0.2);
const WALL_POS: Vec3 = Vec3::new(0.0, -1.4, -1.5);
const VM_POS: Vec3 = Vec3::new(1.6, -1.2, 2.5);
const LINE_Y: f32 = 1.15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineCase {
    None,
    Depth,
    OnTop,
}

#[derive(Clone, Copy, Debug)]
enum SkyCase {
    None,
    #[cfg(feature = "sky")]
    Gradient,
    #[cfg(feature = "sky")]
    Cube,
}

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

fn assert_rgb_near(got: [f32; 3], want: [f32; 3], tol: f32, what: &str) {
    for (c, ch) in [(0, "R"), (1, "G"), (2, "B")] {
        assert!((got[c] - want[c]).abs() <= tol, "{what} {ch}: got {got:?}, want {want:?} (tol {tol})");
    }
}

fn blend_alpha(src: [f32; 3], alpha: f32, bg: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|c| src[c] * alpha + bg[c] * (1.0 - alpha))
}

#[cfg(feature = "skinning")]
fn skinned_quad(material: MaterialAsset) -> ModelAsset {
    let mut geom = quad();
    geom.skin = vec![SkinVertex { joints: [0, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] }; geom.vertices.len()];
    ModelAsset {
        geometries: vec![geom],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![material],
        rig: ModelRig {
            skins: vec![Skin { joints: vec![0], inverse_bind: vec![Mat4::IDENTITY.to_cols_array_2d()] }],
            skinned_nodes: vec![(0, 0)],
            ..ModelRig::default()
        },
        ..ModelAsset::default()
    }
}

fn apply_sky(rig: &mut Rig, sky_case: SkyCase) {
    match sky_case {
        SkyCase::None => rig.scene.settings.sky = Sky::None,
        #[cfg(feature = "sky")]
        SkyCase::Gradient => {
            rig.scene.settings.sky = Sky::Gradient { top: [0.1, 0.2, 0.55], bottom: [0.35, 0.22, 0.12] };
        }
        #[cfg(feature = "sky")]
        SkyCase::Cube => {
            let cube = Cubemap::from_faces(std::array::from_fn(|_| Image::solid(4, 4, [90, 150, 190, 255]))).unwrap();
            let average = cube.average();
            Arc::make_mut(&mut rig.scene.assets).cubemaps.insert(1, Arc::new(PublishedCubemap { revision: 1, cubemap: cube, average }));
            rig.scene.settings.sky = Sky::Cube { cubemap: efeengine_render3d::CubemapHandle { id: 1 }, intensity: 1.0 };
        }
    }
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

#[cfg(feature = "pbr")]
fn pbr_source_color(base: [f32; 3], roughness: f32, world: Vec3, view: &efeengine_render3d::contract::ViewGpu, env_on: bool) -> [f32; 3] {
    if !env_on {
        let s = crate::cpu::Surface { base, metallic: 0.0, roughness, normal: Vec3::Z, world };
        let rgb = crate::cpu::shade(view, &s);
        return rgb.map(srgb_to_linear);
    }
    let lut = efeengine_render3d::prepare::ibl::generate_brdf_lut(BRDF_LUT_SIZE);
    let eye = Vec3::new(view.eye_exposure[0], view.eye_exposure[1], view.eye_exposure[2]);
    let exposure = view.eye_exposure[3];
    let n = Vec3::Z;
    let v = (eye - world).normalize();
    let n_v = n.dot(v).max(1e-4);
    let r = (n * (2.0 * n.dot(v)) - v).normalize();
    let sky = [0.4f32, 0.5, 0.7];
    let ground = [0.3f32, 0.25, 0.2];
    let f0 = [0.04f32; 3];
    let diff_t = 0.5 + 0.5 * n.y;
    let diff = [0, 1, 2].map(|c| ground[c] + (sky[c] - ground[c]) * diff_t);
    let band = (roughness * roughness).max(0.03);
    let rt = ((r.y + band) / (2.0 * band)).clamp(0.0, 1.0);
    let smooth = rt * rt * (3.0 - 2.0 * rt);
    let pref = [0, 1, 2].map(|c| ground[c] + (sky[c] - ground[c]) * smooth);
    let s = BRDF_LUT_SIZE as usize;
    let fx = (n_v.clamp(0.5 / 64.0, 63.5 / 64.0) * s as f32 - 0.5).clamp(0.0, (s - 1) as f32);
    let fy = (roughness.clamp(0.5 / 64.0, 63.5 / 64.0) * s as f32 - 0.5).clamp(0.0, (s - 1) as f32);
    let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
    let p = (y0 * s + x0) * 4;
    let (scale, bias) = (lut[p] as f32 / 255.0, lut[p + 1] as f32 / 255.0);
    let f_ibl = (1.0 - roughness).max(0.04);
    let f_ibl = 0.04 + (f_ibl - 0.04) * (1.0 - n_v).powi(5);
    let kd = 1.0 - f_ibl;
    let mut color = [0, 1, 2].map(|c| kd * base[c] * diff[c] + pref[c] * (f0[c] * scale + bias));
    // Add the single directional light at slot 0: direction (0, 0, -1), intensity 2.0, white.
    let l = Vec3::Z;
    let n_l = n.dot(l).max(0.0);
    let h = (v + l).normalize();
    let n_h = n.dot(h).clamp(0.0, 1.0);
    let v_h = v.dot(h).clamp(0.0, 1.0);
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = (1.0 - n_h * n_h) + n_h * n_h * a2;
    let d = a2 / (std::f32::consts::PI * (denom * denom).max(1e-20));
    let sv = n_l * (n_v * n_v * (1.0 - a2) + a2).sqrt();
    let sl = n_v * (n_l * n_l * (1.0 - a2) + a2).sqrt();
    let vis = 0.5 / (sv + sl).max(1e-7);
    let f = 0.04 + 0.96 * (1.0 - v_h).powi(5);
    let spec = f * d * vis;
    for c in 0..3 {
        color[c] += ((1.0 - f) * base[c] / std::f32::consts::PI + spec) * 2.0 * n_l;
        color[c] *= exposure;
    }
    let x = color[0].min(color[1]).min(color[2]);
    let off = if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
    let mut m = color.map(|c| c - off);
    let peak = m[0].max(m[1]).max(m[2]);
    if peak >= 0.76 {
        let d_tm = 1.0 - 0.76;
        let new_peak = 1.0 - d_tm * d_tm / (peak + d_tm - 0.76);
        m = m.map(|c| c * (new_peak / peak));
        let g = 1.0 - 1.0 / (0.15 * (peak - new_peak) + 1.0);
        m = m.map(|c| c + (new_peak - c) * g);
    }
    m
}

pub fn transparent_matrix(device: &Device) {
    let canvas = device.canvas(0, SIZE);
    let mut r = renderer(&canvas);

    let static_base = [0.9f32, 0.2, 0.1];
    #[cfg(feature = "skinning")]
    let skinned_base = [0.1f32, 0.9, 0.2];
    let particle_color = [0.1f32, 0.3, 1.0, 0.5];
    let roughness = 0.6f32;

    let sky_cases: &[SkyCase] = &[
        SkyCase::None,
        #[cfg(feature = "sky")]
        SkyCase::Gradient,
        #[cfg(feature = "sky")]
        SkyCase::Cube,
    ];
    #[cfg(feature = "shadows")]
    let shadow_cases: &[bool] = &[false, true];
    #[cfg(not(feature = "shadows"))]
    let shadow_cases: &[bool] = &[false];
    #[cfg(feature = "pbr")]
    let env_cases: &[bool] = &[false, true];
    #[cfg(not(feature = "pbr"))]
    let env_cases: &[bool] = &[false];

    // Capture true background pixels for each sky mode (without transparents/particles/decals/viewmodel).
    let mut bg_rig = Rig::new(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO);
    bg_rig.size = SIZE;
    bg_rig.camera = camera(bg_rig.camera.entity, Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
    bg_rig.camera.clear_color = CLEAR;
    let static_px = project(&bg_rig.camera, STATIC_POS);
    let skinned_px = project(&bg_rig.camera, SKINNED_POS);
    let particle_px = project(&bg_rig.camera, PARTICLE_POS);
    let wall_px = project(&bg_rig.camera, WALL_POS);
    let vm_px = project(&bg_rig.camera, VM_POS);
    let line_px = project(&bg_rig.camera, Vec3::new(0.0, LINE_Y, 0.5));
    let behind_wall_px = project(&bg_rig.camera, Vec3::new(-1.8, WALL_POS.y + 0.1, WALL_POS.z - 0.5));

    let mut backgrounds = Vec::new();
    for &sky_case in sky_cases {
        apply_sky(&mut bg_rig, sky_case);
        let (_, px) = draw_checked(device, &bg_rig, &mut r, &canvas, &format!("bg {sky_case:?}"));
        backgrounds.push((
            pixel_lin(&px, static_px.0, static_px.1),
            pixel_lin(&px, skinned_px.0, skinned_px.1),
            pixel_lin(&px, particle_px.0, particle_px.1),
        ));
    }

    for (sky_idx, &sky_case) in sky_cases.iter().enumerate() {
        #[cfg_attr(not(feature = "skinning"), allow(unused_variables))]
        let (bg_static, bg_skinned, bg_particle) = backgrounds[sky_idx];
        for &decals_on in &[false, true] {
            for &shadows_on in shadow_cases {
                for &env_on in env_cases {
                    for &vm_on in &[false, true] {
                        for &line_case in &[LineCase::None, LineCase::Depth, LineCase::OnTop] {
                            let label = format!(
                                "sky={sky_case:?} decals={decals_on} shadows={shadows_on} env={env_on} vm={vm_on} lines={line_case:?}"
                            );
                            let mut rig = Rig::new(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO);
                            rig.size = SIZE;
                            rig.camera = camera(rig.camera.entity, Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, Vec3::Y, 0.8, SIZE);
                            rig.camera.clear_color = CLEAR;
                            rig.scene.settings.ambient = [0.15; 3];
                            rig.scene.settings.exposure = 1.0;
                            apply_sky(&mut rig, sky_case);
                            #[cfg(feature = "pbr")]
                            {
                                rig.scene.settings.environment = if env_on {
                                    EnvironmentLight::Hemisphere { sky: [0.4, 0.5, 0.7], ground: [0.3, 0.25, 0.2], intensity: 1.0 }
                                } else {
                                    EnvironmentLight::Off
                                };
                            }

                            // Lower opaque wall so decals project onto it without hiding the transparent patches.
                            rig.model(1, quad(), unlit([0.2, 0.2, 0.2, 1.0]), Vec::new());
                            let wall_e = rig.place(1, Mat4::from_translation(WALL_POS) * Mat4::from_scale(Vec3::new(6.0, 1.2, 1.0)));

                            // Static transparent PBR mesh.
                            let static_mat = MaterialAsset {
                                base_color: [static_base[0], static_base[1], static_base[2], 0.5],
                                metallic: 0.0,
                                roughness,
                                unlit: false,
                                double_sided: true,
                                blend: BlendMode::Alpha,
                                ..MaterialAsset::default()
                            };
                            rig.model(2, quad(), static_mat, Vec::new());
                            let _static_e = rig.place(2, Mat4::from_translation(STATIC_POS) * Mat4::from_scale(Vec3::splat(0.95)));

                            // Skinned transparent PBR mesh.
                            #[cfg(feature = "skinning")]
                            {
                                let skinned_mat = MaterialAsset {
                                    base_color: [skinned_base[0], skinned_base[1], skinned_base[2], 0.5],
                                    metallic: 0.0,
                                    roughness,
                                    unlit: false,
                                    double_sided: true,
                                    blend: BlendMode::Alpha,
                                    ..MaterialAsset::default()
                                };
                                rig.asset(3, skinned_quad(skinned_mat));
                                rig.play(3, Mat4::from_translation(SKINNED_POS) * Mat4::from_scale(Vec3::splat(0.95)), None);
                            }

                            // Alpha particle placed farthest so it draws BEFORE the transparent PBR meshes.
                            rig.scene.particle_pool =
                                vec![ParticleSnapshot { pos: PARTICLE_POS.to_array(), size: 1.0, color: particle_color, roll: 0.0 }];
                            rig.scene.particle_emitters = vec![ExtractedEmitter {
                                entity: wall_e,
                                first: 0,
                                count: 1,
                                material: 0,
                                blend: BlendMode::Alpha,
                                billboard: BillboardMode::Spherical,
                                world: Mat4::IDENTITY.to_cols_array_2d(),
                                world_space: true,
                            }];

                            // Decal projected onto the lower wall.
                            if decals_on {
                                let dmat = MaterialAsset {
                                    base_color: [1.0, 0.0, 1.0, 1.0],
                                    unlit: true,
                                    double_sided: true,
                                    blend: BlendMode::Alpha,
                                    ..MaterialAsset::default()
                                };
                                Arc::make_mut(&mut rig.scene.assets)
                                    .materials
                                    .insert(10, Arc::new(PublishedMaterial { revision: 1, material: dmat, images: Vec::new() }));
                                let decal_world = Mat4::from_translation(WALL_POS)
                                    * Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2)
                                    * Mat4::from_scale(Vec3::new(2.0, 1.0, 1.0));
                                rig.scene.decals = vec![ExtractedDecal {
                                    entity: wall_e,
                                    material: 10,
                                    layer: 0,
                                    normal_fade: 0.0,
                                    opacity: 1.0,
                                    world: decal_world.to_cols_array_2d(),
                                }];
                            }

                            // Directional light (shadow-casting when shadows_on).
                            let caster_e = if shadows_on {
                                rig.model(4, quad(), unlit([0.1, 0.1, 0.1, 1.0]), Vec::new());
                                Some(rig.place(4, Mat4::from_translation(Vec3::new(0.0, 4.0, -3.0))))
                            } else {
                                None
                            };
                            rig.sun(Vec3::new(0.0, 0.0, -1.0), 2.0, shadows_on);
                            let _ = caster_e;

                            // Viewmodel corner quad.
                            if vm_on {
                                rig.model(5, quad(), unlit([1.0, 1.0, 0.0, 1.0]), Vec::new());
                                let vm_e = rig.place(5, Mat4::from_translation(VM_POS) * Mat4::from_scale(Vec3::splat(0.5)));
                                rig.scene.viewmodels = vec![vm_e];
                            }

                            if line_case != LineCase::None {
                                let cyan = [0.0, 1.0, 1.0, 1.0];
                                let red = [1.0, 0.0, 0.0, 1.0];
                                rig.scene.debug_lines_on_top = line_case == LineCase::OnTop;
                                rig.scene.debug_lines = vec![
                                    DebugLineVertex { position: [-2.0, LINE_Y, 0.5], color: cyan },
                                    DebugLineVertex { position: [2.0, LINE_Y, 0.5], color: cyan },
                                    DebugLineVertex { position: [-2.6, WALL_POS.y + 0.1, WALL_POS.z - 0.5], color: red },
                                    DebugLineVertex { position: [-1.0, WALL_POS.y + 0.1, WALL_POS.z - 0.5], color: red },
                                ];
                            }

                            let (view, px) = draw_checked(device, &rig, &mut r, &canvas, &label);
                            if shadows_on {
                                assert!(view.shadow.is_some(), "{label}: expected active shadow pass");
                                assert!(r.residency().shadow_map > 0, "{label}: expected shadow atlas");
                            }

                            #[cfg(feature = "pbr")]
                            let want_static_src = pbr_source_color(static_base, roughness, STATIC_POS, &view.uniform, env_on);
                            #[cfg(not(feature = "pbr"))]
                            let want_static_src = static_base;
                            assert_rgb_near(
                                pixel_lin(&px, static_px.0, static_px.1),
                                blend_alpha(want_static_src, 0.5, bg_static),
                                0.05,
                                &format!("{label} static transparent"),
                            );

                            #[cfg(feature = "skinning")]
                            {
                                #[cfg(feature = "pbr")]
                                let want_skin_src = pbr_source_color(skinned_base, roughness, SKINNED_POS, &view.uniform, env_on);
                                #[cfg(not(feature = "pbr"))]
                                let want_skin_src = skinned_base;
                                assert_rgb_near(
                                    pixel_lin(&px, skinned_px.0, skinned_px.1),
                                    blend_alpha(want_skin_src, 0.5, bg_skinned),
                                    0.05,
                                    &format!("{label} skinned transparent"),
                                );
                            }

                            assert_rgb_near(
                                pixel_lin(&px, particle_px.0, particle_px.1),
                                blend_alpha([particle_color[0], particle_color[1], particle_color[2]], particle_color[3], bg_particle),
                                0.04,
                                &format!("{label} alpha particle"),
                            );

                            let wall = pixel_lin(&px, wall_px.0, wall_px.1);
                            if decals_on {
                                assert!(wall[0] > 0.7 && wall[2] > 0.7 && wall[1] < 0.1, "{label}: decal missing on wall: {wall:?}");
                            } else {
                                assert_rgb_near(wall, [0.2, 0.2, 0.2], 0.04, &format!("{label} bare wall"));
                            }

                            let vm = pixel_lin(&px, vm_px.0, vm_px.1);
                            if vm_on {
                                assert_rgb_near(vm, [1.0, 1.0, 0.0], 0.04, &format!("{label} viewmodel corner"));
                            } else {
                                assert!(vm[0] < 0.5 || vm[1] < 0.5, "{label}: unexpected viewmodel pixel: {vm:?}");
                            }

                            let line_hit = (-1i32..=1).any(|dy| {
                                let y = (line_px.1 as i32 + dy).clamp(0, SIZE.1 as i32 - 1) as u32;
                                let c = pixel_lin(&px, line_px.0, y);
                                c[0] < 0.1 && c[1] > 0.85 && c[2] > 0.85
                            });
                            let behind_red = (-1i32..=1).any(|dy| {
                                let y = (behind_wall_px.1 as i32 + dy).clamp(0, SIZE.1 as i32 - 1) as u32;
                                let c = pixel_lin(&px, behind_wall_px.0, y);
                                c[0] > 0.85 && c[1] < 0.1 && c[2] < 0.1
                            });
                            match line_case {
                                LineCase::None => {
                                    assert!(!line_hit, "{label}: unexpected cyan line");
                                    assert!(!behind_red, "{label}: unexpected red line");
                                }
                                LineCase::Depth => {
                                    assert!(line_hit, "{label}: cyan line missing");
                                    assert!(!behind_red, "{label}: depth-tested red line leaked through wall");
                                }
                                LineCase::OnTop => {
                                    assert!(line_hit, "{label}: cyan line missing");
                                    assert!(behind_red, "{label}: on_top red line missing over wall");
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
