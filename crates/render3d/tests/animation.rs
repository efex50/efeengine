//! Skins and clips from file to draw list: what comes out of the importer, the poses against
//! skinning done by hand, batching, culling, and the playback in an engine.

mod common;
mod prepare_common;
#[path = "common/skin.rs"]
mod skin;

use std::sync::Arc;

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
