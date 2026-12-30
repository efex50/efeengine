//! Skins and clips from file to draw list: what comes out of the importer, the poses against
//! skinning done by hand, batching, culling, and the playback in an engine.

mod common;
mod prepare_common;
#[path = "common/skin.rs"]
mod skin;

use std::sync::Arc;

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::engine::config::EngineConfig;
use efeengine_core::glam::{Mat4, Quat, Vec3};
use efeengine_core::prelude::*;
use efeengine_render3d::components::AnimationPlayer;
use efeengine_render3d::contract::*;
use efeengine_render3d::prepare::PoseBuilder;
use efeengine_render3d::{Assets3D, PrepareScratch, Render3DPlugin, fixtures, import_glb, prepare_view};
use prepare_common::{camera, entities, mesh};

const ARM: u32 = 1;
const CHAIN: u32 = 2;

fn published(model: ModelAsset) -> Arc<PublishedModel> {
    Arc::new(PublishedModel::new(1, model))
}

/// Through the file and back.
fn imported(model: &ModelAsset) -> ModelAsset {
    let imported = import_glb(&fixtures::write_glb(model), &ImportLimits::trusted()).unwrap();
    assert_eq!(imported.warnings, []);
    imported.model
}

#[test]
fn the_fixtures_come_back_from_their_files() {
    for model in [fixtures::character(), fixtures::chain(128, 6)] {
        let back = imported(&model);
        assert_eq!(back.geometries, model.geometries);
        assert_eq!(back.nodes, model.nodes);
        assert_eq!(back.parts, model.parts);
        assert_eq!(back.materials, model.materials);
        assert_eq!(back.rig.skins, model.rig.skins);
        assert_eq!(back.rig.skinned_nodes, model.rig.skinned_nodes);
        assert_eq!(back.rig.targets, model.rig.targets);
        assert_eq!(back.rig.clips, model.rig.clips);
        assert_eq!(back, model);
    }
}

fn pose_of(model: &Arc<PublishedModel>, player: Option<&AnimationPlayer>) -> (Poses, Pose) {
    let e = entities(1)[0];
    let (mut builder, mut poses) = (PoseBuilder::default(), Poses::default());
    builder.begin(&mut poses);
    builder.add(&mut poses, e, ARM, model, player);
    builder.finish(&mut poses);
    let pose = *poses.of(e, ARM, model.revision).expect("posed");
    (poses, pose)
}

fn matrices(poses: &Poses, pose: &Pose, joints: usize) -> Vec<Mat4> {
    let start = poses.skins[pose.skins as usize].start as usize;
    poses.joints[start..start + joints]
        .iter()
        .map(|j| {
            let [a, b, c] = j.rows.map(efeengine_core::glam::Vec4::from_array);
            Mat4::from_cols(a, b, c, efeengine_core::glam::Vec4::W).transpose()
        })
        .collect()
}

#[track_caller]
fn close(got: &[Mat4], want: &[Mat4], tolerance: f32) {
    assert_eq!(got.len(), want.len());
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert!(g.abs_diff_eq(*w, tolerance), "joint {i}: {g} is not {w}");
    }
}

fn playing(clip: u32, time: f32) -> AnimationPlayer {
    AnimationPlayer { clip, time, ..AnimationPlayer::default() }
}

#[test]
fn poses_match_skinning_by_hand() {
    let arm = published(imported(&fixtures::character()));
    let (poses, pose) = pose_of(&arm, None);
    assert_eq!(pose.nodes, None);
    close(&matrices(&poses, &pose, 3), &[Mat4::IDENTITY; 3], 1e-6);

    for time in [0.0, 0.2, 0.5, 0.77, 1.0] {
        let (poses, pose) = pose_of(&arm, Some(&playing(0, time)));
        close(&matrices(&poses, &pose, 3), &skin::arm_joints(0.0, skin::bend(time)), 1e-5);
        // the cube is moved by its node alone
        let cube = Mat4::from_cols_array_2d(&poses.node_globals[pose.nodes.unwrap() as usize + 5]);
        assert!(cube.abs_diff_eq(skin::cube_in_bend(time), 1e-5), "{time}: {cube}");
    }
    // the shoulder moves everything below it
    let (poses, pose) = pose_of(&arm, Some(&playing(1, 0.25)));
    close(&matrices(&poses, &pose, 3), &skin::arm_joints(0.3, 0.0), 1e-5);

    let chain = published(imported(&fixtures::chain(128, 4)));
    for time in [0.25, 0.9] {
        let (poses, pose) = pose_of(&chain, Some(&playing(0, time)));
        close(&matrices(&poses, &pose, 128), &skin::chain_joints(128, time), 2e-4);
    }
}

#[test]
fn step_loops_clamps_and_blends() {
    let arm = published(fixtures::character());
    let cube_height = |player: AnimationPlayer| {
        let (poses, pose) = pose_of(&arm, Some(&player));
        poses.node_globals[pose.nodes.unwrap() as usize + 5][3][1]
    };
    for (time, height) in [(0.0, 0.25), (0.49, 0.25), (0.5, 1.25), (0.99, 1.25), (1.0, 2.25), (1.6, 1.25)] {
        assert_eq!(cube_height(playing(2, time)), height, "at {time}");
    }
    assert_eq!(cube_height(AnimationPlayer { looping: 0, ..playing(2, 7.0) }), 2.25, "the last pose stays");
    assert_eq!(cube_height(playing(2, -0.25)), 1.25, "a loop counts backwards too");

    // halfway between the bent elbow and the swung shoulder
    let player = AnimationPlayer { blend_clip: 1, blend_time: 0.5, blend: 0.5, ..playing(0, 1.0) };
    let (poses, pose) = pose_of(&arm, Some(&player));
    close(&matrices(&poses, &pose, 3), &skin::arm_joints(0.3, std::f32::consts::FRAC_PI_4), 1e-5);
    // weights outside [0, 1], unknown clips
    let player = AnimationPlayer { blend: 9.0, blend_time: 0.5, blend_clip: 1, ..playing(0, 1.0) };
    let (poses, pose) = pose_of(&arm, Some(&player));
    close(&matrices(&poses, &pose, 3), &skin::arm_joints(0.6, 0.0), 1e-5);
    let (_, pose) = pose_of(&arm, Some(&playing(9, 0.3)));
    assert_eq!(pose.nodes, None, "a clip the model does not have is the rest pose");
    let (poses, pose) = pose_of(&arm, Some(&AnimationPlayer { time: f32::NAN, blend: f32::NAN, ..playing(0, 0.0) }));
    close(&matrices(&poses, &pose, 3), &[Mat4::IDENTITY; 3], 1e-6);
}

/// `character` with the elbow's turn replaced.
fn elbow(times: Vec<f32>, interpolation: Interpolation, values: Vec<[f32; 4]>) -> Arc<PublishedModel> {
    let mut model = fixtures::character();
    let channel = &mut model.rig.clips[0].channels[0];
    (channel.times, channel.interpolation, channel.values) = (times, interpolation, ChannelValues::Rotation(values));
    published(imported(&model))
}

fn elbow_angle(model: &Arc<PublishedModel>, time: f32) -> f32 {
    let (poses, pose) = pose_of(model, Some(&playing(0, time)));
    let m = matrices(&poses, &pose, 3)[1];
    m.x_axis.y.atan2(m.x_axis.x)
}

#[test]
fn rotations_take_the_short_way() {
    let q = Quat::from_rotation_z(1.0);
    for end in [q, -q] {
        let model = elbow(vec![0.0, 1.0], Interpolation::Linear, vec![[0.0, 0.0, 0.0, 1.0], end.to_array()]);
        assert!((elbow_angle(&model, 0.5) - 0.5).abs() < 1e-5);
    }
}

#[test]
fn cubic_splines_follow_their_tangents() {
    // z and w of a spline from 0 to 1 rad with a tangent at each end, over 2 s
    let (a, b) = ([0.0, 0.0, 0.0, 1.0f32], Quat::from_rotation_z(1.0).to_array());
    let (out, into) = ([0.0, 0.0, 0.4, 0.0f32], [0.0, 0.0, -0.2, 0.1]);
    let zero = [0.0; 4];
    let model = elbow(vec![1.0, 3.0], Interpolation::CubicSpline, vec![zero, a, out, into, b, zero]);
    let hermite = |u: f32| {
        let (u2, u3) = (u * u, u * u * u);
        let q: [f32; 4] = std::array::from_fn(|i| {
            (2.0 * u3 - 3.0 * u2 + 1.0) * a[i]
                + (u3 - 2.0 * u2 + u) * 2.0 * out[i]
                + (3.0 * u2 - 2.0 * u3) * b[i]
                + (u3 - u2) * 2.0 * into[i]
        });
        let q = Quat::from_array(q).normalize();
        2.0 * q.z.atan2(q.w)
    };
    for time in [1.0, 1.4, 2.0, 2.9, 3.0] {
        assert!((elbow_angle(&model, time) - hermite((time - 1.0) / 2.0)).abs() < 1e-4, "at {time}");
    }
    // before the first key and after the last one the values hold
    assert!(elbow_angle(&model, 0.5).abs() < 1e-5);
}

fn scene(poses: impl FnOnce(&mut PoseBuilder, &mut Poses, &AssetSnapshot)) -> Scene3DFrame {
    let mut assets = AssetSnapshot::default();
    assets.models.insert(ARM, published(fixtures::character()));
    assets.models.insert(CHAIN, published(fixtures::chain(40, 6)));
    let mut scene = Scene3DFrame { assets: Arc::new(assets), ..Scene3DFrame::default() };
    let (mut builder, mut out) = (PoseBuilder::default(), Poses::default());
    builder.begin(&mut out);
    poses(&mut builder, &mut out, &scene.assets);
    builder.finish(&mut out);
    scene.poses = out;
    scene
}

#[cfg(feature = "skinning")]
#[test]
fn only_equal_poses_share_a_batch() {
    let e = entities(4);
    let players = [playing(0, 0.5), playing(0, 0.5), playing(0, 0.7)];
    let scene = scene(|builder, poses, assets| {
        for (&entity, player) in e.iter().zip(&players) {
            builder.add(poses, entity, ARM, &assets.models[&ARM], Some(player));
        }
        builder.add(poses, e[3], ARM, &assets.models[&ARM], None);
    });
    assert_eq!(scene.poses.poses.len(), 3);
    let meshes: Vec<_> = e.iter().map(|&e| mesh(e, ARM, Mat4::IDENTITY)).collect();
    let view = prepare_view(&camera(Vec3::new(0.0, 1.0, 8.0)), &meshes, &scene, &mut PrepareScratch::default()).unwrap();
    let of = |vertex: VertexKind| {
        let mut counts: Vec<u32> = view.batches.iter().filter(|b| b.pipeline.vertex == vertex).map(|b| b.instance_count).collect();
        counts.sort_unstable();
        counts
    };
    assert_eq!(of(VertexKind::Skinned), [1, 1, 2]);
    // the cube's instances differ by their matrices only
    assert_eq!(of(VertexKind::Static), [4]);
    for batch in view.batches.iter().filter(|b| b.pipeline.vertex == VertexKind::Skinned) {
        assert!(batch.joints.is_multiple_of(PALETTE_ALIGN as u32));
        assert!(batch.joints as usize + MAX_JOINTS <= scene.poses.joints.len());
    }
    // the mesh node's own transform (x + 5) does not place a skinned mesh
    assert_eq!(view.instances.iter().filter(|i| i.model == Mat4::IDENTITY.to_cols_array_2d()).count(), 4);
}

#[test]
fn a_skinned_mesh_without_a_pose_is_counted_missing() {
    let e = entities(1)[0];
    let scene = scene(|_, _, _| {});
    let meshes = [mesh(e, CHAIN, Mat4::IDENTITY)];
    let view = prepare_view(&camera(Vec3::new(0.0, 1.0, 8.0)), &meshes, &scene, &mut PrepareScratch::default()).unwrap();
    assert_eq!((view.batches.len(), view.stats.missing_assets), (0, 1));
}

#[test]
fn bounds_hold_every_skinned_vertex() {
    for (model, clips) in [(fixtures::character(), 3), (fixtures::chain(64, 8), 1)] {
        let model = published(model);
        for step in 0..60 {
            let player = AnimationPlayer {
                clip: step % clips,
                time: step as f32 * 0.093,
                blend_clip: (step + 1) % clips,
                blend_time: step as f32 * 0.041,
                blend: (step % 7) as f32 / 6.0,
                ..AnimationPlayer::default()
            };
            let (poses, pose) = pose_of(&model, Some(&player));
            let joints = matrices(&poses, &pose, model.model.rig.skins[0].joints.len());
            let bounds = poses.bounds[pose.bounds as usize];
            for p in skin::skinned(&model.model, 0, &joints) {
                let distance = p.distance(Vec3::from_array(bounds.center));
                assert!(distance <= bounds.radius * (1.0 + 1e-5), "step {step}: {p} is {distance} out, radius {}", bounds.radius);
            }
        }
    }
}

#[cfg(feature = "skinning")]
#[test]
fn culling_follows_the_pose() {
    let e = entities(1)[0];
    // standing it is outside the view; bent, its tip reaches back in
    let meshes = [mesh(e, CHAIN, Mat4::from_translation(Vec3::new(11.4, 0.0, 0.0)))];
    let camera = camera(Vec3::new(0.0, 0.0, 8.0));
    let culled = |time: f32| {
        let scene = scene(|b, p, a| b.add(p, e, CHAIN, &a.models[&CHAIN], Some(&playing(0, time))));
        let view = prepare_view(&camera, &meshes, &scene, &mut PrepareScratch::default()).unwrap();
        view.stats.culled_parts == 1
    };
    assert!(culled(0.0));
    assert!(!culled(1.0));
}

fn engine() -> Engine {
    let mut engine = Engine::with_config(EngineConfig { headless: true, ..EngineConfig::new("render3d animation") }).unwrap();
    engine.add_plugin(Render3DPlugin::default()).unwrap();
    engine
}

#[test]
fn the_engine_time_advances_players_and_assets_may_change_under_them() {
    let mut engine = engine();
    let bytes = fixtures::write_glb(&fixtures::character());
    let handle = engine.resources_mut().get_mut::<Assets3D>().unwrap().add_glb(&bytes).unwrap();
    let assets = engine.resources().get::<Assets3D>().unwrap();
    let clips: Vec<(&str, f32)> = assets.clips(handle).iter().map(|c| (c.name.as_str(), c.duration)).collect();
    assert_eq!(clips, [("bend", 1.0), ("wave", 1.0), ("hop", 1.0)]);
    assert_eq!(assets.find_clip(handle, "hop"), Some(2));
    assert_eq!(assets.find_clip(handle, "run"), None);
    drop(assets);

    let looping = engine.world_mut().spawn((handle, AnimationPlayer { speed: 2.0, ..AnimationPlayer::default() }));
    let once = engine.world_mut().spawn((handle, AnimationPlayer { looping: 0, ..AnimationPlayer::default() }));
    let time = |engine: &Engine, e| engine.world().get::<&AnimationPlayer>(e).unwrap().time;
    engine.run_frames(1, 1.0 / 60.0);
    engine.world_mut().get::<&mut AnimationPlayer>(looping).unwrap().time = 0.0;
    engine.world_mut().get::<&mut AnimationPlayer>(once).unwrap().time = 0.0;
    engine.run_frames(45, 1.0 / 60.0);
    assert!((time(&engine, looping) - 0.5).abs() < 1e-4, "{}", time(&engine, looping));
    assert!((time(&engine, once) - 0.75).abs() < 1e-4);
    engine.run_frames(30, 1.0 / 60.0);
    let player = *engine.world().get::<&AnimationPlayer>(once).unwrap();
    assert_eq!((player.time, player.playing), (1.0, 0));

    // replaced by a model without the clip, then removed, while playing
    let plain = fixtures::test_glb();
    engine.resources_mut().get_mut::<Assets3D>().unwrap().replace_glb(handle, &plain).unwrap();
    let kept = time(&engine, looping);
    engine.run_frames(5, 1.0 / 60.0);
    assert_eq!(time(&engine, looping), kept);
    engine.resources_mut().get_mut::<Assets3D>().unwrap().remove(handle);
    engine.run_frames(5, 1.0 / 60.0);
    assert!(engine.resources().get::<Assets3D>().unwrap().clips(handle).is_empty());
}

fn named_character() -> ModelAsset {
    let mut model = fixtures::character();
    model.node_names = ["root", "arm_mesh", "shoulder", "elbow", "wrist", "cube"].map(String::from).to_vec();
    model
}

#[test]
fn node_names_roundtrip_and_rig_queries() {
    let mut model = named_character();
    // Mixed named/unnamed plus a >128-character name truncated on import and validation.
    let long_name = "x".repeat(160);
    model.node_names[1] = String::new();
    model.node_names[5] = long_name;
    let back = imported(&model);
    assert_eq!(back.node_names.len(), 6);
    assert_eq!(back.node_names[0], "root");
    assert_eq!(back.node_names[1], "");
    assert_eq!(back.node_names[4], "wrist");
    assert_eq!(back.node_names[5].len(), 128);

    // Unnamed GLB keeps `node_names` empty.
    assert!(imported(&fixtures::character()).node_names.is_empty());

    let mut engine = engine();
    let assets = engine.resources_mut().get_mut::<Assets3D>().unwrap();
    let mut too_many = named_character();
    too_many.node_names.push("extra".into());
    assert!(assets.add_model(too_many).is_err());

    let mut truncated_model = named_character();
    truncated_model.node_names[5] = "y".repeat(150);
    let handle = assets.add_model(truncated_model).unwrap();
    assert_eq!(assets.nodes(handle)[5].len(), 128);
    assert_eq!(assets.find_node(handle, "arm_mesh"), Some(1));
    assert_eq!(assets.find_node(handle, "wrist"), Some(4));
    assert_eq!(assets.find_node(handle, ""), None);
    assert_eq!(assets.find_node(handle, "missing"), None);

    // `arm_mesh` (node 1) and `cube` (node 5) are not skin joints; `elbow` (3) and `wrist` (4) are.
    assert_eq!(assets.find_joint(handle, "arm_mesh"), None);
    assert_eq!(assets.find_joint(handle, "cube"), None);
    assert_eq!(assets.find_joint(handle, "shoulder"), Some(2));
    assert_eq!(assets.find_joint(handle, "wrist"), Some(4));
    assert_eq!(assets.find_joint(handle, ""), None);

    let elbow_mask = assets.subtree_mask(handle, 3);
    assert!(elbow_mask.contains(3) && elbow_mask.contains(4));
    assert!(!elbow_mask.contains(0) && !elbow_mask.contains(1) && !elbow_mask.contains(2) && !elbow_mask.contains(5));
    assert_eq!(assets.subtree_mask(handle, 99), BoneMask::EMPTY);
    assert_eq!(assets.subtree_mask(handle, MAX_MASK_NODES as u32), BoneMask::EMPTY);
}

#[test]
fn crossfade_ramps_and_promotes_and_legacy_blend_unchanged() {
    let mut engine = engine();
    let handle = engine.resources_mut().get_mut::<Assets3D>().unwrap().add_model(named_character()).unwrap();
    let e = engine.world_mut().spawn((handle, AnimationPlayer { clip: 0, time: 0.0, speed: 2.0, looping: 0, ..Default::default() }));
    // Frame 0 establishes the clock origin (delta == 0.0).
    engine.run_frames(1, 0.2);
    engine.world_mut().get::<&mut AnimationPlayer>(e).unwrap().crossfade_to(1, 0.4, true);
    engine.run_frames(1, 0.2);
    let p = *engine.world().get::<&AnimationPlayer>(e).unwrap();
    assert!(p.is_crossfading());
    assert!((p.blend - 0.5).abs() < 1e-5, "{}", p.blend);
    assert_eq!((p.clip, p.blend_clip, p.playing), (0, 1, 1));
    // Re-calling with the same target clip is idempotent.
    engine.world_mut().get::<&mut AnimationPlayer>(e).unwrap().crossfade_to(1, 2.0, false);
    engine.run_frames(1, 0.2);
    let p = *engine.world().get::<&AnimationPlayer>(e).unwrap();
    assert!(!p.is_crossfading());
    assert_eq!((p.clip, p.looping, p.blend, p.blend_duration), (1, 1, 0.0, 0.0));
    assert!((p.time - 0.8).abs() < 1e-5, "{}", p.time);

    // Manual blend (`blend_duration == 0.0`) still does not ramp `blend`.
    let m = engine
        .world_mut()
        .spawn((handle, AnimationPlayer { clip: 0, blend_clip: 1, blend: 0.3, blend_duration: 0.0, ..Default::default() }));
    engine.run_frames(5, 0.1);
    assert!((engine.world().get::<&AnimationPlayer>(m).unwrap().blend - 0.3).abs() < 1e-6);
}

#[test]
fn bone_masked_layers_override_only_masked_nodes() {
    let model = published(named_character());
    let e = entities(2);
    let base = AnimationPlayer { clip: 1, time: 0.5, ..Default::default() }; // shoulder swung 0.6 rad
    let mut elbow_mask = BoneMask::EMPTY;
    elbow_mask.include(3); // elbow only (target 0); shoulder is node 2 (target 2)
    elbow_mask.include(4);
    elbow_mask.include(MAX_MASK_NODES as u32 + 10); // ignored safely
    assert!(!elbow_mask.contains(MAX_MASK_NODES as u32 + 10));
    let mut union = elbow_mask.union(BoneMask::EMPTY);
    assert!(union.contains(3));
    union = union.difference({
        let mut d = BoneMask::EMPTY;
        d.include(4);
        d
    });
    assert!(union.contains(3) && !union.contains(4));

    let layers = AnimationLayers {
        layers: vec![
            AnimationLayer { clip: 0, time: 1.0, weight: 1.0, mask: elbow_mask, ..Default::default() }, // elbow bent 90 deg
            // Extra layers beyond MAX_ANIM_LAYERS must be ignored.
            AnimationLayer { clip: 2, time: 1.0, weight: 0.0, mask: BoneMask::ALL, ..Default::default() },
            AnimationLayer { clip: 2, time: 1.0, weight: 0.0, mask: BoneMask::ALL, ..Default::default() },
            AnimationLayer { clip: 2, time: 1.0, weight: 0.0, mask: BoneMask::ALL, ..Default::default() },
            AnimationLayer { clip: 2, time: 1.0, weight: 1.0, mask: BoneMask::ALL, ..Default::default() },
        ],
    };

    let (mut builder, mut poses) = (PoseBuilder::default(), Poses::default());
    builder.begin(&mut poses);
    builder.add(&mut poses, e[0], ARM, &model, Some(&base));
    builder.add_layered(&mut poses, e[1], ARM, &model, Some(&base), Some(&layers));
    builder.finish(&mut poses);

    let p_base = *poses.of(e[0], ARM, model.revision).unwrap();
    let p_layered = *poses.of(e[1], ARM, model.revision).unwrap();
    let j_base = matrices(&poses, &p_base, 3);
    let j_layered = matrices(&poses, &p_layered, 3);
    // Shoulder stays identical to base (`wave` at 0.5 s = 0.6 rad).
    close(&j_layered[..1], &j_base[..1], 1e-6);
    // Elbow and wrist match `wave` shoulder + `bend` elbow.
    close(&j_layered, &skin::arm_joints(0.6, std::f32::consts::FRAC_PI_2), 1e-5);
    // Cube (node 5) is outside the mask so it stays at rest, matching base.
    let c_base = Mat4::from_cols_array_2d(&poses.node_globals[p_base.nodes.unwrap() as usize + 5]);
    let c_layered = Mat4::from_cols_array_2d(&poses.node_globals[p_layered.nodes.unwrap() as usize + 5]);
    assert!(c_layered.abs_diff_eq(c_base, 1e-6));
}

#[test]
fn bone_sockets_follow_rig_with_zero_frame_lag() {
    use efeengine_render3d::{BoneSocket, query_joint_transform, query_joint_transform_by_name};

    let mut engine = engine();
    let handle = engine.resources_mut().get_mut::<Assets3D>().unwrap().add_model(named_character()).unwrap();
    let wrist = engine.resources().get::<Assets3D>().unwrap().find_joint(handle, "wrist").unwrap();

    let hero = engine.world_mut().spawn((
        handle,
        Transform3D::from_position(Vec3::new(2.0, 1.0, -3.0)),
        AnimationPlayer { clip: 0, time: 0.5, playing: 0, ..Default::default() },
    ));
    let mut elbow_mask = BoneMask::EMPTY;
    elbow_mask.include(2); // shoulder
    engine
        .world_mut()
        .insert_one(
            hero,
            AnimationLayers {
                layers: vec![AnimationLayer { clip: 1, time: 0.5, weight: 1.0, playing: false, mask: elbow_mask, ..Default::default() }],
            },
        )
        .unwrap();

    let offset_pos = [0.25, -0.1, 0.5];
    let offset_rot = Quat::from_rotation_y(0.4);
    let offset_scale = [1.5, 0.5, 2.0];
    let offset = Mat4::from_scale_rotation_translation(Vec3::from_array(offset_scale), offset_rot, Vec3::from_array(offset_pos));
    let make_socket = |target, node| BoneSocket {
        offset_position: offset_pos,
        offset_rotation: offset_rot.to_array(),
        offset_scale,
        ..BoneSocket::new(target, node)
    };

    let parented = engine.world_mut().spawn((Transform3D::default(), Parent::new(hero), make_socket(hero, wrist)));
    let free = engine.world_mut().spawn((Transform3D::default(), make_socket(hero, wrist)));
    let other_parent = engine.world_mut().spawn((Transform3D::from_position(Vec3::new(-4.0, 2.0, 1.0)),));
    let cross_parented = engine.world_mut().spawn((Transform3D::default(), Parent::new(other_parent), make_socket(hero, wrist)));
    let child = engine.world_mut().spawn((Transform3D::from_position(Vec3::new(0.0, 1.0, 0.0)), Parent::new(free)));

    // Edge cases: disabled, despawned, out-of-range node, self-socket, cycle, singular scale.
    let disabled =
        engine.world_mut().spawn((Transform3D::from_position(Vec3::X * 9.0), BoneSocket { enabled: 0, ..BoneSocket::new(hero, wrist) }));
    let dead = engine.world_mut().spawn(());
    engine.world_mut().despawn(dead).unwrap();
    let bad_target = engine.world_mut().spawn((Transform3D::from_position(Vec3::X * 8.0), BoneSocket::new(dead, wrist)));
    let bad_node = engine.world_mut().spawn((Transform3D::from_position(Vec3::X * 7.0), BoneSocket::new(hero, 99)));
    let self_sock = engine.world_mut().spawn((Transform3D::from_position(Vec3::X * 6.0), BoneSocket::default()));
    engine.world_mut().get::<&mut BoneSocket>(self_sock).unwrap().target = entity_to_bits(self_sock);
    let cyc_a = engine.world_mut().spawn((handle, Transform3D::from_position(Vec3::X), BoneSocket::default()));
    let cyc_b = engine.world_mut().spawn((handle, Transform3D::from_position(Vec3::Y), BoneSocket::new(cyc_a, 0)));
    engine.world_mut().get::<&mut BoneSocket>(cyc_a).unwrap().target = entity_to_bits(cyc_b);
    let singular = engine
        .world_mut()
        .spawn((Transform3D::from_position(Vec3::X * 5.0), BoneSocket { offset_scale: [0.0; 3], ..BoneSocket::new(hero, wrist) }));

    // Exact same frame (`run_frames(1, dt)`): zero 1-frame lag.
    engine.run_frames(1, 1.0 / 60.0);

    let want_joint = {
        let assets = engine.resources().get::<Assets3D>().unwrap();
        let by_id = query_joint_transform(engine.world(), &assets, hero, wrist).unwrap();
        let by_name = query_joint_transform_by_name(engine.world(), &assets, hero, "wrist").unwrap();
        assert!(by_id.abs_diff_eq(by_name, 1e-6));
        assert!(query_joint_transform(engine.world(), &assets, hero, 99).is_none());
        assert!(query_joint_transform(engine.world(), &assets, dead, wrist).is_none());
        by_id
    };
    let expected = Mat4::from_translation(Vec3::new(2.0, 1.0, -3.0))
        * skin::arm_joints(0.6, skin::bend(0.5))[2]
        * Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0));
    assert!(want_joint.abs_diff_eq(expected, 1e-5), "{want_joint} vs {expected}");

    let want_socket = want_joint * offset;
    for entity in [parented, free, cross_parented] {
        let got = engine.world().get::<&GlobalTransform3D>(entity).unwrap().to_mat4();
        assert!(got.abs_diff_eq(want_socket, 1e-4), "{got} vs {want_socket}");
    }
    let child_got = engine.world().get::<&GlobalTransform3D>(child).unwrap().to_mat4();
    assert!(child_got.abs_diff_eq(want_socket * Mat4::from_translation(Vec3::Y), 1e-4));

    assert_eq!(engine.world().get::<&Transform3D>(disabled).unwrap().position, [9.0, 0.0, 0.0]);
    assert_eq!(engine.world().get::<&Transform3D>(bad_target).unwrap().position, [8.0, 0.0, 0.0]);
    assert_eq!(engine.world().get::<&Transform3D>(bad_node).unwrap().position, [7.0, 0.0, 0.0]);
    assert_eq!(engine.world().get::<&Transform3D>(self_sock).unwrap().position, [6.0, 0.0, 0.0]);
    assert_eq!(engine.world().get::<&Transform3D>(singular).unwrap().position, [5.0, 0.0, 0.0]);
    assert!(engine.world().get::<&GlobalTransform3D>(cyc_a).unwrap().to_mat4().is_finite());
    assert!(engine.world().get::<&GlobalTransform3D>(cyc_b).unwrap().to_mat4().is_finite());
}

#[test]
fn bone_sockets_follow_interpolated_previous_transform_3d() {
    use efeengine_render3d::BoneSocket;

    let mut engine = engine();
    let handle = engine.resources_mut().get_mut::<Assets3D>().unwrap().add_model(named_character()).unwrap();
    let wrist = engine.resources().get::<Assets3D>().unwrap().find_joint(handle, "wrist").unwrap();

    let start = Transform3D::from_position(Vec3::ZERO);
    let end = Transform3D { position: [4.0, 0.0, 0.0], rotation: Quat::from_rotation_y(0.6).to_array(), scale: [1.0; 3] };
    let root = engine
        .world_mut()
        .spawn((Transform3D::from_position(Vec3::ZERO), PreviousTransform3D::new(Transform3D::from_position(Vec3::ZERO))));
    let hero = engine.world_mut().spawn((
        handle,
        start,
        PreviousTransform3D::new(start).with_snap_distance(10.0),
        AnimationPlayer { clip: 0, time: 1.0, playing: 0, ..Default::default() },
    ));
    let parented = engine.world_mut().spawn((Transform3D::default(), Parent::new(hero), BoneSocket::new(hero, wrist)));
    let free = engine.world_mut().spawn((Transform3D::default(), BoneSocket::new(hero, wrist)));

    // Step 1: capture baseline in FixedUpdate (at `start`), then move `hero` to `end` in FixedUpdate.
    engine.add_system(Stage::FixedUpdate, move |cx: &mut Ctx<'_>| {
        if let Ok(mut t) = cx.world.get::<&mut Transform3D>(hero) {
            *t = end;
        }
        if let Ok(mut t) = cx.world.get::<&mut Transform3D>(root) {
            t.position = [0.0, 2.0, 0.0];
        }
    });
    // Step 1: advance with dt = 1/480 (8 frames per 60 Hz fixed step) so intermediate frames have
    // exact fractional `alpha` without triggering another fixed step.
    let dt = 1.0 / 480.0;
    // Frame 0 has delta = 0; frame 8 reaches t = 8/480 = 1/60 (1 fixed step, captures previous=start,
    // sets current=end, parent=None, alpha=0).
    engine.run_frames(9, dt);
    // Four more sub-steps advance accumulator to 4/480 => alpha == 0.5!
    engine.run_frames(4, dt);

    let alpha = engine.time().alpha();
    assert!((alpha - 0.5).abs() < 1e-4, "expected alpha ~0.5, got {alpha}");
    let hero_global = engine.world().get::<&GlobalTransform3D>(hero).unwrap().to_mat4();
    let expected_hero = Mat4::from(interpolate_transform_3d(start, end, alpha).affine());
    assert!(hero_global.abs_diff_eq(expected_hero, 1e-4), "{hero_global} vs {expected_hero}");

    let wrist_local = skin::arm_joints(0.0, skin::bend(1.0))[2] * Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0));
    let want_interpolated = hero_global * wrist_local;
    for entity in [parented, free] {
        let got = engine.world().get::<&GlobalTransform3D>(entity).unwrap().to_mat4();
        assert!(got.abs_diff_eq(want_interpolated, 1e-4), "{got} vs {want_interpolated}");
    }
    // Verify it is actually interpolated, not sitting at `end`.
    let raw_world = Mat4::from(end.affine()) * wrist_local;
    assert!(!engine.world().get::<&GlobalTransform3D>(free).unwrap().to_mat4().abs_diff_eq(raw_world, 1e-2));

    // Reparenting `hero` under `root` invalidates `prev.parent == effective_parent`, so both
    // `propagate_transforms` and unparented `BoneSocket` must snap to the uninterpolated world pose.
    engine.world_mut().insert_one(hero, Parent::new(root)).unwrap();
    engine.run_frames(1, dt);
    assert!(engine.time().alpha() > 0.5, "alpha={}", engine.time().alpha());
    let snapped_hero = engine.world().get::<&GlobalTransform3D>(hero).unwrap().to_mat4();
    let root_y = 2.0 * engine.time().alpha();
    assert!(snapped_hero.w_axis.truncate().abs_diff_eq(Vec3::new(4.0, root_y, 0.0), 1e-4), "{snapped_hero} (root_y={root_y})");
    let snapped_want = snapped_hero * wrist_local;
    for entity in [parented, free] {
        let got = engine.world().get::<&GlobalTransform3D>(entity).unwrap().to_mat4();
        assert!(got.abs_diff_eq(snapped_want, 1e-4), "reparent snap mismatch: {got} vs {snapped_want}");
    }

    // Jumping beyond `snap_distance` (10.0) also snaps both target and unparented socket.
    engine.world_mut().remove_one::<Parent>(hero).unwrap();
    {
        let mut prev = engine.world_mut().get::<&mut PreviousTransform3D>(hero).unwrap();
        prev.previous = start;
        prev.valid = true;
    }
    engine.world_mut().get::<&mut Transform3D>(hero).unwrap().position = [50.0, 0.0, 0.0];
    engine.run_frames(1, dt);
    assert!(engine.time().alpha() > 0.5, "alpha={}", engine.time().alpha());
    let far_hero = engine.world().get::<&GlobalTransform3D>(hero).unwrap().to_mat4();
    assert!((far_hero.w_axis.x - 50.0).abs() < 1e-4);
    for entity in [parented, free] {
        let got = engine.world().get::<&GlobalTransform3D>(entity).unwrap().to_mat4();
        assert!(got.abs_diff_eq(far_hero * wrist_local, 1e-4), "snap_distance mismatch: {got}");
    }
}

/// Centimetre models are drawn at a hundredth or less: small is not singular.
#[test]
fn bone_sockets_follow_tiny_models() {
    use efeengine_render3d::{BoneSocket, query_joint_transform};

    let mut engine = engine();
    let handle = engine.resources_mut().get_mut::<Assets3D>().unwrap().add_model(named_character()).unwrap();
    for scale in [0.01, 0.001] {
        let pose = Transform3D { scale: [scale; 3], ..Transform3D::from_position(Vec3::new(2.0, 1.0, -3.0)) };
        let hero = engine.world_mut().spawn((handle, pose));
        let other = engine.world_mut().spawn((Transform3D { scale: [scale; 3], ..Default::default() },));
        let free = engine.world_mut().spawn((Transform3D::default(), BoneSocket::new(hero, 2)));
        let cross = engine.world_mut().spawn((Transform3D::default(), Parent::new(other), BoneSocket::new(hero, 2)));
        engine.run_frames(1, 1.0 / 60.0);
        let want = query_joint_transform(engine.world(), &engine.resources().get::<Assets3D>().unwrap(), hero, 2).unwrap();
        for entity in [free, cross] {
            let got = Mat4::from(engine.world().get::<&GlobalTransform3D>(entity).unwrap().affine());
            assert!(got.abs_diff_eq(want, 1e-4), "scale {scale}: {got} vs {want}");
        }
    }
}

/// Chained sockets and sockets parented under another socket must resolve in dependency order
/// with zero frame lag, including on frame 0 when the intermediate socket has no `Transform3D`.
#[test]
fn chained_and_parented_sockets_have_no_lag() {
    use efeengine_render3d::{BoneSocket, query_joint_transform};

    let mut engine = engine();
    let handle = engine.resources_mut().get_mut::<Assets3D>().unwrap().add_model(named_character()).unwrap();
    let (shoulder, wrist) = {
        let assets = engine.resources().get::<Assets3D>().unwrap();
        (assets.find_joint(handle, "shoulder").unwrap(), assets.find_joint(handle, "wrist").unwrap())
    };
    let ref_pose = engine.world_mut().spawn((handle, Transform3D::default()));
    let wrist_rest = {
        let assets = engine.resources().get::<Assets3D>().unwrap();
        query_joint_transform(engine.world(), &assets, ref_pose, wrist).unwrap()
    };

    // Spawn dependents before `weapon` so naive entity-id ordering evaluates them first.
    let muzzle_fx = engine.world_mut().spawn((Transform3D::default(),));
    let charm = engine.world_mut().spawn((Transform3D::default(),));
    let tag = engine.world_mut().spawn((Transform3D::default(),));
    let spark = engine.world_mut().spawn((Transform3D::default(),));
    let mount = engine.world_mut().spawn((handle, Transform3D::from_position(Vec3::new(0.0, 0.5, 0.0))));
    let hero = engine.world_mut().spawn((
        handle,
        Transform3D::from_position(Vec3::new(1.0, 2.0, -3.0)),
        AnimationPlayer { clip: 0, time: 0.5, playing: 0, ..Default::default() },
    ));
    // Intentionally omit `Transform3D` on `weapon` for frame 0.
    let weapon = engine.world_mut().spawn((handle, BoneSocket::new(hero, wrist)));

    engine.world_mut().insert_one(muzzle_fx, BoneSocket::new(weapon, wrist)).unwrap();
    engine.world_mut().insert(charm, (Parent::new(weapon), BoneSocket::new(hero, shoulder))).unwrap();
    engine.world_mut().insert_one(mount, Parent::new(weapon)).unwrap();
    engine.world_mut().insert(tag, (Parent::new(mount), BoneSocket::new(hero, shoulder))).unwrap();
    engine.world_mut().insert_one(spark, BoneSocket::new(mount, wrist)).unwrap();

    for (frame, pos, rot) in [(0, Vec3::new(1.0, 2.0, -3.0), Quat::IDENTITY), (1, Vec3::new(5.0, -1.0, 2.0), Quat::from_rotation_y(0.7))] {
        {
            let mut t = engine.world_mut().get::<&mut Transform3D>(hero).unwrap();
            t.position = pos.to_array();
            t.set_rotation(rot);
        }
        engine.run_frames(1, 1.0 / 60.0);

        let (want_shoulder, want_wrist) = {
            let assets = engine.resources().get::<Assets3D>().unwrap();
            (
                query_joint_transform(engine.world(), &assets, hero, shoulder).unwrap(),
                query_joint_transform(engine.world(), &assets, hero, wrist).unwrap(),
            )
        };
        let want_muzzle = want_wrist * wrist_rest;
        let want_mount = want_wrist * Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0));
        let want_spark = want_mount * wrist_rest;

        for (name, entity, want) in [
            ("weapon", weapon, want_wrist),
            ("muzzle_fx", muzzle_fx, want_muzzle),
            ("charm", charm, want_shoulder),
            ("tag", tag, want_shoulder),
            ("spark", spark, want_spark),
        ] {
            let got = engine.world().get::<&GlobalTransform3D>(entity).unwrap().to_mat4();
            assert!(got.abs_diff_eq(want, 1e-4), "frame {frame} {name}: {got} vs {want}");
        }
    }
}

/// Extreme anisotropic scales with `det == 1.0` must be rejected cleanly without panicking.
/// Note: `glam`'s `glam_assert!` is disabled unless `glam/debug-glam-assert` or `glam/glam-assert`
/// is enabled.
#[test]
fn bone_sockets_ignore_extreme_anisotropic_scales() {
    use efeengine_render3d::BoneSocket;

    let mut engine = engine();
    let handle = engine.resources_mut().get_mut::<Assets3D>().unwrap().add_model(named_character()).unwrap();
    let wrist = engine.resources().get::<Assets3D>().unwrap().find_joint(handle, "wrist").unwrap();

    let hero = engine.world_mut().spawn((handle, Transform3D::default()));
    let extreme_hero = engine.world_mut().spawn((handle, Transform3D { scale: [1e24, 1e-24, 1.0], ..Transform3D::default() }));
    let sentinel = Transform3D::from_position(Vec3::X * 3.0);
    let underflow_offset =
        engine.world_mut().spawn((sentinel, BoneSocket { offset_scale: [1e24, 1e-24, 1.0], ..BoneSocket::new(hero, wrist) }));
    let overflow_offset =
        engine.world_mut().spawn((sentinel, BoneSocket { offset_scale: [1e24, 1e-12, 1e-12], ..BoneSocket::new(hero, wrist) }));
    let extreme_target = engine.world_mut().spawn((sentinel, BoneSocket::new(extreme_hero, wrist)));

    engine.run_frames(1, 1.0 / 60.0);

    for (name, entity) in [("underflow_offset", underflow_offset), ("overflow_offset", overflow_offset), ("extreme_target", extreme_target)]
    {
        assert_eq!(engine.world().get::<&Transform3D>(entity).unwrap().position, [3.0, 0.0, 0.0], "{name}");
    }
}
