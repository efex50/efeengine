//! Skinned and animated meshes through `prepare_view`, against the same skinning done on the CPU
//! (`common/skin.rs`): silhouettes, lit colours and shadows.

use std::f32::consts::FRAC_PI_2;

use efeengine_core::glam::{Mat3, Mat4, Vec2, Vec3};
use efeengine_render3d::components::AnimationPlayer;
use efeengine_render3d::contract::*;
use efeengine_render3d::fixtures;

use crate::cpu::{Difference, Surface, shade, shade_in_shadow};
use crate::harness::{Device, Pixels};
use crate::rig::Rig;
use crate::scene::{quad, renderer};
use crate::skin_reference::{arm_joints, bend, chain_joints, cube_in_bend, skinned};

const ARM: u32 = 1;
const FLOOR: u32 = 2;

fn at(time: f32) -> AnimationPlayer {
    AnimationPlayer { time, ..AnimationPlayer::default() }
}

/// `fixtures::character` with flat colours.
fn unlit_character() -> ModelAsset {
    let mut model = fixtures::character();
    for material in &mut model.materials {
        material.unlit = true;
    }
    model
}

type Triangles = Vec<[Vec3; 3]>;

fn triangles(positions: &[Vec3], indices: &[u32], world: Mat4) -> Triangles {
    indices.as_chunks::<3>().0.iter().map(|t| t.map(|i| world.transform_point3(positions[i as usize]))).collect()
}

/// The arm and the cube of one entity of `model` at `time` of `bend`, in the world.
fn posed(model: &ModelAsset, time: f32, world: Mat4) -> Triangles {
    let arm = skinned(model, 0, &arm_joints(0.0, bend(time)));
    let cube = &model.geometries[1];
    let corners: Vec<Vec3> = cube.vertices.iter().map(|v| Vec3::from_array(v.position)).collect();
    let mut out = triangles(&arm, &model.geometries[0].indices, world);
    out.extend(triangles(&corners, &cube.indices, world * cube_in_bend(time)));
    out
}

/// Which pixel centres the triangles cover on screen.
fn coverage(rig: &Rig, triangles: &Triangles) -> Vec<bool> {
    let (w, h) = rig.size;
    let m = Mat4::from_cols_array_2d(&rig.camera.view_projection);
    let screen = |p: Vec3| {
        let c = m.project_point3(p);
        Vec2::new((c.x * 0.5 + 0.5) * w as f32, (0.5 - c.y * 0.5) * h as f32)
    };
    let mut covered = vec![false; (w * h) as usize];
    for t in triangles {
        let [a, b, c] = t.map(screen);
        let (lo, hi) = (a.min(b).min(c).floor().max(Vec2::ZERO), a.max(b).max(c).ceil().min(Vec2::new(w as f32, h as f32)));
        for y in lo.y as u32..hi.y as u32 {
            for x in lo.x as u32..hi.x as u32 {
                let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let sides = [(b - a).perp_dot(p - a), (c - b).perp_dot(p - b), (a - c).perp_dot(p - c)];
                if sides.iter().all(|&s| s >= 0.0) || sides.iter().all(|&s| s <= 0.0) {
                    covered[(y * w + x) as usize] = true;
                }
            }
        }
    }
    covered
}

/// Pixels two or more from the reference's outline must be drawn exactly where it says.
#[track_caller]
fn silhouette(px: &Pixels, want: &[bool], name: &str) -> u32 {
    let (w, h) = px.size;
    let want_at = |x: u32, y: u32| want[(y * w + x) as usize];
    let (mut judged, mut wrong) = (0, 0);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let inside = want_at(x, y);
            let edge = (0..9).any(|i| want_at(x + i % 3 - 1, y + i / 3 - 1) != inside);
            if !edge {
                judged += u32::from(inside);
                wrong += u32::from((px.at(x, y) != [0, 0, 0]) != inside);
            }
        }
    }
    assert_eq!(wrong, 0, "{name}: {wrong} pixels differ from the reference, {judged} covered");
    judged
}

pub fn bent_arms_match_the_reference(device: &Device) {
    let model = unlit_character();
    // three entities: two in the same pose, one in another, each with its own palette offset
    let places: [(f32, f32); 3] = [(-2.6, 0.0), (0.2, 0.6), (3.0, 0.6)];
    let worlds = places.map(|(x, _)| Mat4::from_translation(Vec3::new(x, -1.0, 0.0)));
    let mut previous = Vec::new();
    for time in [0.0, 0.35, 1.0] {
        let mut rig = Rig::new(Vec3::new(0.0, 0.0, 9.0), Vec3::ZERO);
        rig.asset(ARM, model.clone());
        let times = places.map(|(_, offset)| (time + offset).min(1.0));
        for (world, time) in worlds.into_iter().zip(times) {
            rig.play(ARM, world, Some(&at(time)));
        }
        let (px, view) = rig.render(device);
        assert_eq!(view.stats.instances, 6);
        let want = coverage(&rig, &worlds.iter().zip(times).flat_map(|(&w, t)| posed(&model, t, w)).collect());
        assert!(silhouette(&px, &want, &format!("arm at {time}")) > 1000);
        assert_ne!(want, previous, "the pose did not change");
        previous = want;
        px.save(&format!("arm-{}", (time * 100.0) as u32), device);
    }
}

pub fn a_long_chain_matches_the_reference(device: &Device) {
    let mut model = fixtures::chain(128, 10);
    model.materials[0].unlit = true;
    // mirrored entities too: the other winding, the same silhouette
    let world = Mat4::from_translation(Vec3::new(1.0, -6.0, 0.0));
    let mirrored = Mat4::from_translation(Vec3::new(1.5, -6.0, 0.0)) * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
    for time in [0.4, 1.0] {
        let mut rig = Rig::new(Vec3::new(0.0, 0.0, 17.0), Vec3::ZERO);
        rig.asset(ARM, model.clone());
        rig.play(ARM, world, Some(&at(time)));
        rig.play(ARM, mirrored, Some(&at(time)));
        let (px, view) = rig.render(device);
        assert_eq!((view.batches.len(), view.stats.culled_parts), (2, 0));
        let positions = skinned(&model, 0, &chain_joints(128, time));
        let mut want = triangles(&positions, &model.geometries[0].indices, world);
        want.extend(triangles(&positions, &model.geometries[0].indices, mirrored));
        assert!(silhouette(&px, &coverage(&rig, &want), "chain") > 300);
        px.save(&format!("chain-{}", (time * 100.0) as u32), device);
    }
}

/// Where the ray meets the triangle, with the barycentric weights of its corners.
fn intersect(origin: Vec3, direction: Vec3, [a, b, c]: [Vec3; 3]) -> Option<(f32, [f32; 3])> {
    let (e1, e2) = (b - a, c - a);
    let p = direction.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let s = origin - a;
    let u = s.dot(p) / det;
    let q = s.cross(e1);
    let v = direction.dot(q) / det;
    let t = e2.dot(q) / det;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && t > 1e-4).then_some((t, [1.0 - u - v, u, v]))
}

/// Joints scaled unevenly: the normals need the inverse transpose of the blended matrix.
pub fn normals_follow_uneven_joint_scales(device: &Device) {
    let mut model = fixtures::character();
    model.rig.clips[0].channels.push(Channel {
        target: 0,
        times: vec![0.0, 1.0],
        interpolation: Interpolation::Linear,
        values: ChannelValues::Scale(vec![[1.0; 3], [2.4, 1.0, 0.5]]),
    });
    let scale = Vec3::new(2.4, 1.0, 0.5);
    let y = Mat4::from_translation(Vec3::Y);
    let upper = y * Mat4::from_rotation_z(FRAC_PI_2) * Mat4::from_scale(scale) * y.inverse();
    let joints = [Mat4::IDENTITY, upper, upper];
    let world = Mat4::from_translation(Vec3::new(1.0, -1.0, 0.0)) * Mat4::from_rotation_y(0.7);

    let mut rig = Rig::new(Vec3::new(0.0, 1.0, 5.0), Vec3::ZERO);
    rig.scene.settings.ambient = [0.05; 3];
    rig.asset(ARM, model.clone());
    rig.sun(Vec3::new(-0.6, -0.5, -0.6), 2.5, false);
    rig.play(ARM, world, Some(&at(1.0)));
    let (px, view) = rig.render(device);
    px.save("uneven-scale", device);

    let geometry = &model.geometries[0];
    let positions: Vec<Vec3> = skinned(&model, 0, &joints).iter().map(|&p| world.transform_point3(p)).collect();
    let normals: Vec<Vec3> = geometry
        .vertices
        .iter()
        .zip(&geometry.skin)
        .map(|(v, s)| {
            let blend = s.joints.iter().zip(s.weights).fold(Mat3::ZERO, |m, (&j, w)| m + Mat3::from_mat4(joints[usize::from(j)]) * w);
            (Mat3::from_mat4(world) * (blend.inverse().transpose() * Vec3::from_array(v.normal)).normalize()).normalize()
        })
        .collect();
    let eye = Mat4::from_cols_array_2d(&rig.camera.view).inverse().w_axis.truncate();
    let inverse = Mat4::from_cols_array_2d(&rig.camera.view_projection).inverse();
    let material = &model.materials[0];
    let mut difference = Difference::default();
    for y in (1..rig.size.1 - 1).step_by(3) {
        for x in (1..rig.size.0 - 1).step_by(3) {
            let ndc = |v: u32, n: u32| (v as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let far = inverse.project_point3(Vec3::new(ndc(x, rig.size.0), -ndc(y, rig.size.1), 1.0));
            let ray = (far - eye).normalize();
            let hit = geometry
                .indices
                .as_chunks::<3>()
                .0
                .iter()
                .filter_map(|t| Some((t, intersect(eye, ray, t.map(|i| positions[i as usize]))?)))
                .min_by(|a, b| a.1.0.total_cmp(&b.1.0));
            let Some((corners, (t, weights))) = hit else { continue };
            // away from edges, creases and grazing angles
            if weights.iter().any(|&w| w < 0.08) {
                continue;
            }
            let normal: Vec3 = corners.iter().zip(weights).map(|(&i, w)| normals[i as usize] * w).sum::<Vec3>().normalize();
            // the arm is open and double-sided: the far wall shows its back
            let facing = if normal.dot(ray) < 0.0 { normal } else { -normal };
            if facing.dot(-ray) < 0.25 || px.at(x, y) == [0, 0, 0] {
                continue;
            }
            let surface = Surface {
                base: [material.base_color[0], material.base_color[1], material.base_color[2]],
                metallic: material.metallic,
                roughness: material.roughness,
                normal: facing,
                world: eye + ray * t,
            };
            difference.add(px.at(x, y), shade(&view.uniform, &surface));
        }
    }
    assert!(difference.samples > 100, "{}", difference.samples);
    difference.check("skinned normals");
}

const FLOOR_Y: f32 = 0.0;
const MARGIN: f32 = 0.12;
const FLOOR_BASE: [f32; 3] = [0.7; 3];

fn blocked(casters: &Triangles, from: Vec3, to: Vec3) -> bool {
    casters.iter().any(|&t| intersect(from, to, t).is_some())
}

pub fn the_shadow_bends_with_the_arm(device: &Device) {
    let mut model = fixtures::character();
    // a masked caster takes the other shadow pipeline: cutoff below the alpha, so whole
    model.materials[1].alpha_cutoff = Some(0.5);
    let world = Mat4::from_translation(Vec3::new(0.5, 0.6, 0.0)) * Mat4::from_scale(Vec3::splat(1.8));
    let direction = Vec3::new(0.25, -1.0, -0.35).normalize();
    let canvas = device.canvas(0, crate::rig::SIZE);
    let mut r = renderer(&canvas);
    let (mut difference, mut strip) = (Difference::default(), Vec::new());
    let mut shadows = Vec::new();
    for time in [0.0, 0.25, 0.5, 0.75, 1.0] {
        let mut rig = Rig::new(Vec3::new(0.0, 6.0, 7.5), Vec3::new(0.0, 1.0, 0.0));
        rig.scene.settings.ambient = [0.08; 3];
        let matte = MaterialAsset { base_color: [0.7, 0.7, 0.7, 1.0], metallic: 0.0, roughness: 0.9, ..MaterialAsset::default() };
        rig.model(FLOOR, quad(), matte, Vec::new());
        rig.asset(ARM, model.clone());
        rig.place(FLOOR, Mat4::from_rotation_x(-FRAC_PI_2) * Mat4::from_scale(Vec3::new(16.0, 16.0, 1.0)));
        rig.sun(direction, 2.5, true);
        rig.play(ARM, world, Some(&at(time)));
        let view = rig.draw(&mut r, &canvas);
        assert_eq!(view.stats.shadow_instances, 3, "floor, arm and cube");
        let px = canvas.read();
        px.save(&format!("skin-shadow-{}", (time * 100.0) as u32), device);

        let casters = posed(&model, time, world);
        let hidden = coverage(&rig, &casters);
        let mut shadowed = Vec::new();
        for y in (0..rig.size.1).step_by(2) {
            for x in (0..rig.size.0).step_by(2) {
                let Some(p) = rig.on_floor((x, y), FLOOR_Y) else { continue };
                let around = (0..9).map(|i| (x.wrapping_add(i % 3 * 2).wrapping_sub(2), y.wrapping_add(i / 3 * 2).wrapping_sub(2)));
                if p.x.abs() > 7.0
                    || p.z.abs() > 7.0
                    || around.into_iter().any(|(x, y)| x < rig.size.0 && y < rig.size.1 && hidden[(y * rig.size.0 + x) as usize])
                {
                    continue;
                }
                let offsets =
                    [(0.0, 0.0), (1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (0.7, 0.7), (-0.7, -0.7), (0.7, -0.7), (-0.7, 0.7)];
                let shadow =
                    offsets.map(|(dx, dz)| blocked(&casters, p + Vec3::new(dx, 1e-3, dz) * Vec3::new(MARGIN, 1.0, MARGIN), -direction));
                if shadow.iter().any(|&s| s != shadow[0]) {
                    continue;
                }
                let surface = Surface { base: FLOOR_BASE, metallic: 0.0, roughness: 0.9, normal: Vec3::Y, world: p };
                difference.add(px.at(x, y), shade_in_shadow(&view.uniform, &surface, shadow[0].then_some(0)));
                if shadow[0] {
                    shadowed.push((x, y));
                }
            }
        }
        assert!(shadowed.len() > 40, "{time}: {}", shadowed.len());
        shadows.push(shadowed);
        strip.push(px);
    }
    // the shadow of the bent arm is elsewhere than that of the straight one
    let moved = shadows[4].iter().filter(|p| !shadows[0].contains(p)).count();
    assert!(moved > 40, "{moved}");
    difference.check("skinned shadows");
    save_strip(&strip, device, "skin-strip");
}

/// A file from elsewhere: `EFE_RENDER3D_GLB=<file.glb>`. Imports it, prints what it holds and
/// draws its first clip at five times into one strip (`EFE_RENDER3D_OUT`).
pub fn external_file(device: &Device) {
    let Some(path) = std::env::var_os("EFE_RENDER3D_GLB") else { return };
    let bytes = std::fs::read(&path).unwrap();
    let imported = efeengine_render3d::import_glb(&bytes, &ImportLimits::trusted()).unwrap();
    let rig = &imported.model.rig;
    println!("measured file: warnings {:?}", imported.warnings);
    println!("measured file: skins {:?}", rig.skins.iter().map(|s| s.joints.len()).collect::<Vec<_>>());
    println!("measured file: clips {:?}", rig.clips.iter().map(|c| (&c.name, c.duration, c.channels.len())).collect::<Vec<_>>());
    let duration = rig.clips.first().map_or(0.0, |c| c.duration);
    let mut frames = Vec::new();
    for step in 0..5 {
        let mut rig = Rig::new(Vec3::new(1.5, 2.0, 6.0), Vec3::new(0.0, 0.8, 0.0));
        rig.scene.settings.ambient = [0.15; 3];
        rig.asset(ARM, imported.model.clone());
        rig.sun(Vec3::new(-0.4, -0.6, -0.7), 2.5, false);
        let player = AnimationPlayer { looping: 0, ..at(duration * step as f32 / 4.0) };
        rig.play(ARM, Mat4::IDENTITY, Some(&player));
        let (px, view) = rig.render(device);
        assert!(view.stats.instances > 0 && px.rgba.chunks(4).any(|p| p[..3] != [0, 0, 0]), "nothing drawn");
        frames.push(px);
    }
    assert!(frames[0] != frames[2], "the file's animation shows no movement");
    save_strip(&frames, device, "external");
}

/// A socketed weapon cube driven by `BoneSocket` + `render3d_sockets` follows the animated arm tip
/// on the very same frame without lag.
pub fn socketed_cube_follows_the_arm_tip(device: &Device) {
    use efeengine_core::engine::config::EngineConfig;
    use efeengine_core::prelude::{Engine, GlobalTransform3D, Transform3D};
    use efeengine_render3d::{Assets3D, BoneSocket, Render3DPlugin};

    let mut arm_model = unlit_character();
    arm_model.node_names = ["root", "arm_mesh", "shoulder", "elbow", "wrist", "cube"].map(String::from).to_vec();
    let weapon_model = ModelAsset {
        geometries: vec![fixtures::cube()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        node_names: vec!["weapon_root".into()],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![MaterialAsset { base_color: [1.0, 0.0, 0.0, 1.0], unlit: true, ..MaterialAsset::default() }],
        ..ModelAsset::default()
    };

    let mut engine = Engine::with_config(EngineConfig { headless: true, ..EngineConfig::new("socket gpu") }).unwrap();
    engine.add_plugin(Render3DPlugin::default()).unwrap();
    let (arm_handle, weapon_handle) = {
        let assets = engine.resources_mut().get_mut::<Assets3D>().unwrap();
        (assets.add_model(arm_model.clone()).unwrap(), assets.add_model(weapon_model.clone()).unwrap())
    };
    let wrist = engine.resources().get::<Assets3D>().unwrap().find_joint(arm_handle, "wrist").unwrap();
    let arm_world = Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0));
    let arm_entity = engine.world_mut().spawn((
        arm_handle,
        Transform3D::from_position(Vec3::new(0.0, -1.0, 0.0)),
        AnimationPlayer { clip: 0, time: 0.0, playing: 0, ..AnimationPlayer::default() },
    ));
    let offset_scale = [0.6; 3];
    let weapon_entity = engine.world_mut().spawn((
        weapon_handle,
        Transform3D::default(),
        BoneSocket { offset_scale, ..BoneSocket::new(arm_entity, wrist) },
    ));

    let mut centers = Vec::new();
    for time in [0.0, 1.0] {
        engine.world_mut().get::<&mut AnimationPlayer>(arm_entity).unwrap().time = time;
        engine.run_frames(1, 1.0 / 60.0);
        let weapon_world = engine.world().get::<&GlobalTransform3D>(weapon_entity).unwrap().to_mat4();
        let expected_tip = arm_world * arm_joints(0.0, bend(time))[2] * Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0));
        assert!(weapon_world.w_axis.truncate().abs_diff_eq(expected_tip.w_axis.truncate(), 1e-4), "{weapon_world} vs {expected_tip}");

        let mut rig = Rig::new(Vec3::new(0.0, 0.0, 9.0), Vec3::ZERO);
        rig.asset(ARM, arm_model.clone());
        rig.asset(3, weapon_model.clone());
        rig.play(ARM, arm_world, Some(&AnimationPlayer { clip: 0, time, playing: 0, ..AnimationPlayer::default() }));
        rig.place(3, weapon_world);
        let (px, _view) = rig.render(device);
        let mut want = posed(&arm_model, time, arm_world);
        let cube = &weapon_model.geometries[0];
        let corners: Vec<Vec3> = cube.vertices.iter().map(|v| Vec3::from_array(v.position)).collect();
        want.extend(triangles(&corners, &cube.indices, weapon_world));
        assert!(silhouette(&px, &coverage(&rig, &want), &format!("socket-{time}")) > 500);

        let vp = Mat4::from_cols_array_2d(&rig.camera.view_projection);
        let clip = vp.project_point3(weapon_world.w_axis.truncate());
        let (sx, sy) = (((clip.x * 0.5 + 0.5) * rig.size.0 as f32) as u32, ((0.5 - clip.y * 0.5) * rig.size.1 as f32) as u32);
        let color = px.at(sx, sy);
        assert!(color[0] > 180 && color[1] < 40 && color[2] < 40, "expected red weapon at ({sx}, {sy}), got {color:?}");
        centers.push((sx, sy));
        px.save(&format!("socket-{}", (time * 100.0) as u32), device);
    }
    assert!(centers[0].0.abs_diff(centers[1].0) > 20, "weapon did not move: {centers:?}");
}

/// The frames side by side.
fn save_strip(frames: &[Pixels], device: &Device, name: &str) {
    let (w, h) = frames[0].size;
    let width = w * frames.len() as u32;
    let mut rgba = Vec::with_capacity((width * h * 4) as usize);
    for y in 0..h as usize {
        for frame in frames {
            let row = w as usize * 4;
            rgba.extend_from_slice(&frame.rgba[y * row..(y + 1) * row]);
        }
    }
    Pixels { size: (width, h), rgba }.save(name, device);
}
