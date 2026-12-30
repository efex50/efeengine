//! Procedural meshes, PBR materials, sky/environment/sun shadows, trigger lighting, sparks,
//! script-entity mesh attachment, and `DebugLines3D` wireframe bridge.

use std::sync::Arc;

use efeengine_core::math::{Mat4, Quat, Vec3, vec3};
use efeengine_core::prelude::*;
use efeengine_core::render::Image;
use efeengine_physics3d::{DebugRenderFlags3D, Physics3D};
use efeengine_render3d::contract::{
    BillboardMode, BlendMode, EnvironmentLight, Geometry, MaterialAsset, ModelAsset, ModelNode, ModelPart, ParticleEmitter, Sampler, Sky,
    Sphere, TexFilter, TextureRef, Vertex, Wrap,
};
use efeengine_render3d::{Assets3D, DebugLines3D, DirectionalLight, MaterialHandle, Render3DSettings, ShadowCaster, ShadowLight, fixtures};

use crate::level::{
    ARENA_HALF, BALL_RADIUS, BOX_HALF, DOMINO_HALF, FLOOR_THICKNESS, FOUNTAIN_BALL_RADIUS, FOUNTAIN_BASE, PLATFORM_HALF, RAMP_X,
    SEESAW_FULCRUM_HALF, SEESAW_PLANK_HALF, THROW_BALL_RADIUS, TRIGGER_HALF, ramp_vertices, stair_steps, wall_specs,
};
use crate::sim::{ArenaTag, Playground, ScriptVisual};

/// Marker on the opaque floor pad under the translucent trigger zone.
struct TriggerPadVisual;

/// Cached mesh and material handles for every arena piece.
#[derive(Clone, Copy)]
pub struct Look {
    pub floor: MeshHandle,
    pub wall_long: MeshHandle,
    pub wall_short: MeshHandle,
    pub box_orange: MeshHandle,
    pub box_amber: MeshHandle,
    pub balls: [MeshHandle; 4],
    pub thrown_ball: MeshHandle,
    pub fountain_ball: MeshHandle,
    pub patrol_bot: MeshHandle,
    pub domino_ivory: MeshHandle,
    pub domino_crimson: MeshHandle,
    pub stairs: [MeshHandle; 6],
    pub platform: MeshHandle,
    pub ramp: MeshHandle,
    pub fulcrum: MeshHandle,
    pub plank: MeshHandle,
    pub fountain_rim: MeshHandle,
    pub fountain_column: MeshHandle,
    pub trigger_pad: MeshHandle,
    pub trigger_volume: MeshHandle,
    pub trigger_mat_idle: MaterialHandle,
    pub trigger_mat_active: MaterialHandle,
    pub trigger_pad_idle: MaterialHandle,
    pub trigger_pad_active: MaterialHandle,
    pub spark_entity: Entity,
}

fn mat_pbr(color: [f32; 3], roughness: f32) -> MaterialAsset {
    MaterialAsset { base_color: [color[0], color[1], color[2], 1.0], metallic: 0.0, roughness, ..MaterialAsset::default() }
}

fn model_of(geometry: Geometry, material: MaterialAsset, images: Vec<Arc<Image>>) -> ModelAsset {
    ModelAsset {
        geometries: vec![geometry],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![material],
        images,
        ..ModelAsset::default()
    }
}

fn scaled_cube(hx: f32, hy: f32, hz: f32) -> Geometry {
    let mut g = fixtures::cube();
    for v in &mut g.vertices {
        v.position = [v.position[0] * hx * 2.0, v.position[1] * hy * 2.0, v.position[2] * hz * 2.0];
    }
    g.bounds = Sphere::of(&g.vertices);
    g
}

fn floor_mesh(half: f32, thickness: f32) -> Geometry {
    let mut g = scaled_cube(half, thickness * 0.5, half);
    for v in &mut g.vertices {
        if v.normal[1] > 0.5 {
            v.uv = [v.position[0] * 0.5 + half * 0.5, v.position[2] * 0.5 + half * 0.5];
        }
    }
    g
}

fn checker_image() -> Image {
    let size = 128u32;
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let cell = ((x / 64) + (y / 64)) % 2 == 0;
            let border = x % 64 < 2 || y % 64 < 2;
            let rgb = if border {
                [150, 142, 130]
            } else if cell {
                [220, 214, 198]
            } else {
                [192, 184, 168]
            };
            data.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    Image::new(size, size, data).expect("checker image")
}

fn scaled_sphere(radius: f32, segments: u32, rings: u32) -> Geometry {
    let mut g = fixtures::sphere(segments, rings);
    let s = radius * 2.0;
    for v in &mut g.vertices {
        v.position = [v.position[0] * s, v.position[1] * s, v.position[2] * s];
    }
    g.bounds = Sphere::of(&g.vertices);
    g
}

fn cylinder_mesh(half_height: f32, radius: f32, segments: u32) -> Geometry {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (sign, ny) in [(1.0f32, 1.0f32), (-1.0f32, -1.0f32)] {
        let center = vertices.len() as u32;
        let y = sign * half_height;
        vertices.push(Vertex { position: [0.0, y, 0.0], normal: [0.0, ny, 0.0], uv: [0.5, 0.5], tangent: [1.0, 0.0, 0.0, 1.0] });
        for i in 0..=segments {
            let a = i as f32 / segments as f32 * std::f32::consts::TAU;
            let (s, c) = a.sin_cos();
            vertices.push(Vertex {
                position: [c * radius, y, s * radius],
                normal: [0.0, ny, 0.0],
                uv: [0.5 + 0.5 * c, 0.5 + 0.5 * s],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
        }
        for i in 0..segments {
            let a = center + 1 + i;
            let b = center + 2 + i;
            if sign > 0.0 {
                indices.extend([center, b, a]);
            } else {
                indices.extend([center, a, b]);
            }
        }
    }
    let side_start = vertices.len() as u32;
    for i in 0..=segments {
        let u = i as f32 / segments as f32;
        let a = u * std::f32::consts::TAU;
        let (s, c) = a.sin_cos();
        let n = [c, 0.0, s];
        let t = [-s, 0.0, c, 1.0];
        vertices.push(Vertex { position: [c * radius, half_height, s * radius], normal: n, uv: [u, 0.0], tangent: t });
        vertices.push(Vertex { position: [c * radius, -half_height, s * radius], normal: n, uv: [u, 1.0], tangent: t });
    }
    for i in 0..segments {
        let a = side_start + i * 2;
        indices.extend([a, a + 2, a + 1, a + 1, a + 2, a + 3]);
    }
    let bounds = Sphere::of(&vertices);
    Geometry { vertices, indices, bounds, skin: Vec::new() }
}

fn capsule_mesh(half_height: f32, radius: f32, segments: u32, cap_rings: u32) -> Geometry {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let total_rings = cap_rings * 2 + 1;
    let ring_y_r = |ring: u32| -> (f32, f32, f32) {
        if ring <= cap_rings {
            let theta = (ring as f32 / cap_rings as f32) * std::f32::consts::FRAC_PI_2;
            let (s, c) = theta.sin_cos();
            (half_height + c * radius, s * radius, c)
        } else {
            let k = ring - cap_rings - 1;
            let theta = std::f32::consts::FRAC_PI_2 + (k as f32 / cap_rings as f32) * std::f32::consts::FRAC_PI_2;
            let (s, c) = theta.sin_cos();
            (-half_height + c * radius, s * radius, c)
        }
    };
    for r in 0..=total_rings {
        let (y, rad, ny) = ring_y_r(r);
        let nr = (1.0 - ny * ny).max(0.0).sqrt();
        for s in 0..=segments {
            let u = s as f32 / segments as f32;
            let (sin_p, cos_p) = (u * std::f32::consts::TAU).sin_cos();
            vertices.push(Vertex {
                position: [cos_p * rad, y, sin_p * rad],
                normal: [cos_p * nr, ny, sin_p * nr],
                uv: [u, r as f32 / total_rings as f32],
                tangent: [-sin_p, 0.0, cos_p, 1.0],
            });
        }
    }
    let stride = segments + 1;
    for r in 0..total_rings {
        for s in 0..segments {
            let a = r * stride + s;
            let b = a + stride;
            indices.extend([a, a + 1, b, b, a + 1, b + 1]);
        }
    }
    let bounds = Sphere::of(&vertices);
    Geometry { vertices, indices, bounds, skin: Vec::new() }
}

fn push_tri(verts: &mut Vec<Vertex>, idx: &mut Vec<u32>, a: Vec3, b: Vec3, c: Vec3) {
    let n = (b - a).cross(c - a).normalize_or_zero();
    let first = verts.len() as u32;
    for p in [a, b, c] {
        verts.push(Vertex { position: p.to_array(), normal: n.to_array(), uv: [p.x, p.z], tangent: [1.0, 0.0, 0.0, 1.0] });
    }
    idx.extend([first, first + 1, first + 2]);
}

fn ramp_mesh() -> Geometry {
    let [fl, fr, bl, br, tl, tr] = ramp_vertices();
    let mut v = Vec::new();
    let mut i = Vec::new();
    // Sloped top (facing +Y/-Z? No, +Y/+Z towards player at +Z).
    push_tri(&mut v, &mut i, fl, fr, tr);
    push_tri(&mut v, &mut i, fl, tr, tl);
    // Back face (-Z).
    push_tri(&mut v, &mut i, bl, tl, tr);
    push_tri(&mut v, &mut i, bl, tr, br);
    // Bottom (-Y).
    push_tri(&mut v, &mut i, fl, bl, br);
    push_tri(&mut v, &mut i, fl, br, fr);
    // Left (-X).
    push_tri(&mut v, &mut i, bl, fl, tl);
    // Right (+X).
    push_tri(&mut v, &mut i, fr, br, tr);
    let bounds = Sphere::of(&v);
    Geometry { vertices: v, indices: i, bounds, skin: Vec::new() }
}

/// Install sky, lighting, shadows, procedural models, and bind meshes to existing arena entities.
pub fn install(engine: &mut Engine) {
    // Late morning sky, hemisphere IBL via FromSky, and warm sun with crisp shadows.
    let mut sun_tr = Transform3D::default();
    sun_tr.set_rotation(Quat::from_rotation_y(-0.62) * Quat::from_rotation_x(-0.84));
    engine.world_mut().spawn((DirectionalLight { color: [1.0, 0.94, 0.84], intensity: 2.8, enabled: 1 }, ShadowLight::default(), sun_tr));

    if let Some(settings) = engine.resources_mut().get_mut::<Render3DSettings>() {
        settings.frame.sky = Sky::Gradient { top: [0.16, 0.42, 0.84], bottom: [0.78, 0.86, 0.92] };
        settings.frame.environment = EnvironmentLight::Hemisphere { sky: [0.58, 0.72, 0.90], ground: [0.46, 0.42, 0.34], intensity: 0.72 };
        settings.frame.ambient = [0.32, 0.34, 0.38];
        settings.frame.exposure = 1.0;
        settings.frame.shadows.distance = 36.0;
        settings.frame.shadows.map_size = 2048;
    }

    let mut spark_emitter = ParticleEmitter::default();
    spark_emitter.blend = BlendMode::Additive;
    spark_emitter.billboard = BillboardMode::Spherical;
    spark_emitter.max_particles = 96;
    spark_emitter.rate = 0.0;
    spark_emitter.lifetime = [0.12, 0.28];
    spark_emitter.speed = [2.5, 6.5];
    spark_emitter.spread_angle = std::f32::consts::PI;
    spark_emitter.gravity = [0.0, -9.8, 0.0];
    spark_emitter.size_start = 0.16;
    spark_emitter.size_end = 0.02;
    spark_emitter.color_start = [1.0, 0.85, 0.25, 1.0];
    spark_emitter.color_end = [1.0, 0.28, 0.05, 0.0];
    spark_emitter.world_space = true;
    let spark_entity = engine.world_mut().spawn((Transform3D::default(), spark_emitter));

    let look = {
        let assets = engine.resources_mut().get_mut::<Assets3D>().expect("Assets3D");
        let add = |assets: &mut Assets3D, g: Geometry, m: MaterialAsset, imgs: Vec<Arc<Image>>| {
            assets.add_model(model_of(g, m, imgs)).expect("valid procedural model")
        };

        let floor_tex = TextureRef {
            image: 0,
            sampler: Sampler { wrap_u: Wrap::Repeat, wrap_v: Wrap::Repeat, mag: TexFilter::Linear, min: TexFilter::Linear },
        };
        let floor_mat = MaterialAsset { base_image: Some(floor_tex), ..mat_pbr([1.0, 1.0, 1.0], 0.88) };
        let floor = add(assets, floor_mesh(ARENA_HALF, FLOOR_THICKNESS), floor_mat, vec![Arc::new(checker_image())]);

        let wall_mat = mat_pbr([0.52, 0.56, 0.64], 0.82);
        let ws = wall_specs();
        let wall_long = add(assets, scaled_cube(ws[0].1.x, ws[0].1.y, ws[0].1.z), wall_mat.clone(), Vec::new());
        let wall_short = add(assets, scaled_cube(ws[2].1.x, ws[2].1.y, ws[2].1.z), wall_mat, Vec::new());

        let box_orange = add(assets, scaled_cube(BOX_HALF, BOX_HALF, BOX_HALF), mat_pbr([0.90, 0.36, 0.12], 0.62), Vec::new());
        let box_amber = add(assets, scaled_cube(BOX_HALF, BOX_HALF, BOX_HALF), mat_pbr([0.94, 0.68, 0.14], 0.58), Vec::new());

        let ball_colors = [[0.14, 0.44, 0.90], [0.90, 0.24, 0.28], [0.18, 0.78, 0.52], [0.62, 0.32, 0.88]];
        let balls = ball_colors.map(|c| add(assets, scaled_sphere(BALL_RADIUS, 20, 14), mat_pbr(c, 0.32), Vec::new()));
        let thrown_ball = add(assets, scaled_sphere(THROW_BALL_RADIUS, 16, 12), mat_pbr([0.98, 0.82, 0.18], 0.28), Vec::new());
        let fountain_ball = add(assets, scaled_sphere(FOUNTAIN_BALL_RADIUS, 16, 12), mat_pbr([0.12, 0.80, 0.78], 0.30), Vec::new());
        let patrol_bot = add(assets, capsule_mesh(0.55, 0.35, 18, 8), mat_pbr([0.86, 0.22, 0.66], 0.38), Vec::new());

        let domino_ivory =
            add(assets, scaled_cube(DOMINO_HALF.x, DOMINO_HALF.y, DOMINO_HALF.z), mat_pbr([0.92, 0.90, 0.86], 0.55), Vec::new());
        let domino_crimson =
            add(assets, scaled_cube(DOMINO_HALF.x, DOMINO_HALF.y, DOMINO_HALF.z), mat_pbr([0.78, 0.18, 0.22], 0.52), Vec::new());

        let stair_mat = mat_pbr([0.72, 0.55, 0.36], 0.76);
        let stairs_vec: Vec<MeshHandle> =
            stair_steps().into_iter().map(|(_, h)| add(assets, scaled_cube(h.x, h.y, h.z), stair_mat.clone(), Vec::new())).collect();
        let stairs: [MeshHandle; 6] = stairs_vec.try_into().expect("6 stairs");
        let platform =
            add(assets, scaled_cube(PLATFORM_HALF.x, PLATFORM_HALF.y, PLATFORM_HALF.z), mat_pbr([0.66, 0.50, 0.32], 0.78), Vec::new());
        let ramp = add(assets, ramp_mesh(), mat_pbr([0.22, 0.58, 0.64], 0.62), Vec::new());

        let fulcrum = add(
            assets,
            scaled_cube(SEESAW_FULCRUM_HALF.x, SEESAW_FULCRUM_HALF.y, SEESAW_FULCRUM_HALF.z),
            mat_pbr([0.36, 0.40, 0.48], 0.58),
            Vec::new(),
        );
        let plank = add(
            assets,
            scaled_cube(SEESAW_PLANK_HALF.x, SEESAW_PLANK_HALF.y, SEESAW_PLANK_HALF.z),
            mat_pbr([0.28, 0.74, 0.28], 0.52),
            Vec::new(),
        );

        let fountain_rim = add(assets, cylinder_mesh(0.2, 1.35, 24), mat_pbr([0.28, 0.32, 0.38], 0.65), Vec::new());
        let fountain_column = add(assets, cylinder_mesh(1.0, 0.28, 18), mat_pbr([0.16, 0.62, 0.76], 0.42), Vec::new());

        let trigger_mat_idle = assets
            .add_material(MaterialAsset {
                base_color: [0.10, 0.76, 0.90, 0.18],
                unlit: true,
                double_sided: false,
                blend: BlendMode::Alpha,
                ..MaterialAsset::default()
            })
            .expect("trigger idle mat");
        let trigger_mat_active = assets
            .add_material(MaterialAsset {
                base_color: [0.38, 0.94, 0.22, 0.36],
                unlit: true,
                double_sided: false,
                blend: BlendMode::Alpha,
                ..MaterialAsset::default()
            })
            .expect("trigger active mat");
        let trigger_pad_idle = assets
            .add_material(MaterialAsset { base_color: [0.10, 0.66, 0.82, 1.0], unlit: true, ..MaterialAsset::default() })
            .expect("trigger pad idle");
        let trigger_pad_active = assets
            .add_material(MaterialAsset { base_color: [0.42, 0.96, 0.22, 1.0], unlit: true, ..MaterialAsset::default() })
            .expect("trigger pad active");
        let trigger_pad = add(
            assets,
            scaled_cube(TRIGGER_HALF.x, 0.02, TRIGGER_HALF.z),
            MaterialAsset { base_color: [0.10, 0.66, 0.82, 1.0], unlit: true, ..MaterialAsset::default() },
            Vec::new(),
        );
        let trigger_volume = add(
            assets,
            scaled_cube(TRIGGER_HALF.x, TRIGGER_HALF.y, TRIGGER_HALF.z),
            MaterialAsset {
                base_color: [0.10, 0.76, 0.90, 0.18],
                unlit: true,
                double_sided: false,
                blend: BlendMode::Alpha,
                ..MaterialAsset::default()
            },
            Vec::new(),
        );

        Look {
            floor,
            wall_long,
            wall_short,
            box_orange,
            box_amber,
            balls,
            thrown_ball,
            fountain_ball,
            patrol_bot,
            domino_ivory,
            domino_crimson,
            stairs,
            platform,
            ramp,
            fulcrum,
            plank,
            fountain_rim,
            fountain_column,
            trigger_pad,
            trigger_volume,
            trigger_mat_idle,
            trigger_mat_active,
            trigger_pad_idle,
            trigger_pad_active,
            spark_entity,
        }
    };

    engine.insert_resource(look);
    engine.add_system(Stage::Update, attach_visuals).name("pp_attach_visuals");
    engine.add_system(Stage::Update, sync_effects_and_lines).name("pp_debug_lines");
}

/// Attach meshes to arena entities, dynamically spawned balls/dominoes/resets, and Büke script entities.
fn attach_visuals(cx: &mut Ctx<'_>) {
    let Some(look) = cx.resources.get::<Look>().map(|l| *l) else { return };

    // 1. Arena & dynamic entities missing a `MeshHandle`.
    let stair_list = stair_steps();
    let mut need_mesh: Vec<(Entity, ArenaTag, Vec3)> = Vec::new();
    for (e, tag, tr, mesh) in cx.world.query::<(Entity, &ArenaTag, &Transform3D, Option<&MeshHandle>)>().iter() {
        if mesh.is_none() {
            need_mesh.push((e, *tag, Vec3::from_array(tr.position)));
        }
    }
    let mut box_idx = 0usize;
    let mut ball_idx = 0usize;
    let mut dom_idx = 0usize;
    for (e, tag, pos) in need_mesh {
        match tag {
            ArenaTag::Static => {
                let mesh = if pos.y < -0.1 {
                    look.floor
                } else if (pos.x - RAMP_X).abs() < 0.05 && pos.y.abs() < 0.05 {
                    look.ramp
                } else if pos.distance(FOUNTAIN_BASE + vec3(0.0, 0.2, 0.0)) < 0.05 {
                    look.fountain_rim
                } else if pos.distance(FOUNTAIN_BASE + vec3(0.0, 1.2, 0.0)) < 0.05 {
                    look.fountain_column
                } else if pos.y > 0.63 && pos.z.abs() < 1.0 && pos.x < -4.0 {
                    look.platform
                } else if let Some(si) = stair_list.iter().position(|(sp, _)| sp.distance(pos) < 0.05) {
                    look.stairs[si]
                } else if pos.z.abs() > ARENA_HALF - 0.1 {
                    look.wall_long
                } else {
                    look.wall_short
                };
                let _ = cx.world.insert_one(e, mesh);
            }
            ArenaTag::PyramidBox => {
                let mesh = if box_idx.is_multiple_of(2) { look.box_orange } else { look.box_amber };
                box_idx += 1;
                let _ = cx.world.insert_one(e, mesh);
            }
            ArenaTag::LooseBall => {
                let mesh = look.balls[ball_idx % look.balls.len()];
                ball_idx += 1;
                let _ = cx.world.insert_one(e, mesh);
            }
            ArenaTag::ThrownBall => {
                let _ = cx.world.insert_one(e, look.thrown_ball);
            }
            ArenaTag::Domino => {
                let mesh = if dom_idx.is_multiple_of(2) { look.domino_ivory } else { look.domino_crimson };
                dom_idx += 1;
                let _ = cx.world.insert_one(e, mesh);
            }
            ArenaTag::SeesawFulcrum => {
                let _ = cx.world.insert_one(e, look.fulcrum);
            }
            ArenaTag::SeesawPlank => {
                let _ = cx.world.insert_one(e, look.plank);
            }
            ArenaTag::TriggerZone => {
                let _ = cx.world.insert(e, (look.trigger_volume, look.trigger_mat_idle, ShadowCaster { enabled: 0 }));
                // Recessed opaque border pad sitting right on the floor under the translucent trigger.
                cx.world.spawn((
                    Parent::new(e),
                    Transform3D::from_position(vec3(0.0, -TRIGGER_HALF.y + 0.02, 0.0)),
                    look.trigger_pad,
                    look.trigger_pad_idle,
                    TriggerPadVisual,
                    ShadowCaster { enabled: 0 },
                ));
            }
        }
    }

    // 2. Büke script entities marked with `ScriptVisual`.
    let need_script_mesh: Vec<(Entity, u32)> = cx
        .world
        .query::<(Entity, &ScriptVisual, Option<&MeshHandle>)>()
        .iter()
        .filter(|(_, _, m)| m.is_none())
        .map(|(e, sv, _)| (e, sv.kind))
        .collect();
    for (e, kind) in need_script_mesh {
        let mesh = match kind {
            2 => look.patrol_bot,
            _ => look.fountain_ball,
        };
        let _ = cx.world.insert_one(e, mesh);
    }
}

/// Rapier's colours are dark; keep the hue and bring the strongest channel to full brightness.
fn bright(c: [f32; 4]) -> [f32; 4] {
    let top = c[0].max(c[1]).max(c[2]).max(1.0e-3);
    [c[0] / top, c[1] / top, c[2] / top, 1.0]
}

/// Update trigger glow, emit hit sparks, and bridge `Physics3D::debug_lines` + tracers to `DebugLines3D`.
fn sync_effects_and_lines(cx: &mut Ctx<'_>) {
    let Some(look) = cx.resources.get::<Look>().map(|l| *l) else { return };
    let (trigger_e, active, wireframe, tracers, sparks) = match cx.resources.get_mut::<Playground>() {
        Some(pg) => (pg.trigger, pg.is_trigger_active(), pg.wireframe, pg.tracers.clone(), std::mem::take(&mut pg.sparks)),
        None => return,
    };

    // Light up both the translucent trigger volume and its floor pad while occupied.
    let target_mat = if active { look.trigger_mat_active } else { look.trigger_mat_idle };
    if let Ok(mut mat) = cx.world.get::<&mut MaterialHandle>(trigger_e)
        && *mat != target_mat
    {
        *mat = target_mat;
    }
    let pad_mat = if active { look.trigger_pad_active } else { look.trigger_pad_idle };
    for (mat, _) in cx.world.query_mut::<(&mut MaterialHandle, &TriggerPadVisual)>() {
        if *mat != pad_mat {
            *mat = pad_mat;
        }
    }

    // Emit sparks on raycast hits.
    if let Some(last) = sparks.last() {
        if let Ok(mut tr) = cx.world.get::<&mut Transform3D>(look.spark_entity) {
            tr.position = last.position.to_array();
        }
        if let Ok(mut em) = cx.world.get::<&mut ParticleEmitter>(look.spark_entity) {
            em.burst(18);
        }
    }

    // Push collider wireframes (when F1 is ON) and short-lived shot tracers.
    let phys_lines =
        if wireframe { cx.resources.get_mut::<Physics3D>().map(|p| p.debug_lines(DebugRenderFlags3D::COLLIDERS)) } else { None };
    if let Some(lines) = cx.resources.get_mut::<DebugLines3D>() {
        // The lines lie exactly on the surfaces of the meshes: drawn on top they stay complete.
        lines.on_top = wireframe;
        if let Some(pl) = phys_lines {
            lines.extend(pl.into_iter().map(|l| (l.start, l.end, bright(l.color))));
        }
        for tr in tracers {
            let alpha = (tr.ttl / 0.16).clamp(0.0, 1.0);
            lines.line(tr.start, tr.end, [tr.color[0], tr.color[1], tr.color[2], alpha]);
        }
    }
}
