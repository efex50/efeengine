//! The models as the importer gives them back, the sounds and the project file.

use std::path::Path;

use coin_dash_3d::level::{HALF, OBSTACLES};
use coin_dash_3d::look::{self, ENEMY_WALK, ENEMY_WALK_SPEED, Look, PLAYER_IDLE, PLAYER_RUN, PLAYER_RUN_SPEED};
use coin_dash_3d::sfx;
use efeengine_core::glam::{Mat4, Quat, Vec2, Vec3};
use efeengine_core::prelude::*;
use efeengine_render3d::contract::{ChannelValues, ModelAsset};
use efeengine_render3d::{Assets3D, Render3DPlugin};

fn installed() -> (Engine, Look) {
    let config = EngineConfig { headless: true, ..EngineConfig::new("coin_dash_3d look") };
    let mut engine = Engine::with_config(config).expect("headless engine");
    engine.add_plugin(Render3DPlugin::default()).expect("3D");
    let look = look::install(&mut engine);
    (engine, look)
}

fn model(engine: &Engine, handle: MeshHandle) -> ModelAsset {
    assert_ne!(handle.id, 0, "a model was refused");
    let assets = engine.resources().get::<Assets3D>().expect("assets");
    assert!(assets.warnings(handle).is_empty(), "{:?}", assets.warnings(handle));
    assets.snapshot().models.get(&handle.id).expect("published").model.clone()
}

/// The meshes spawned by `install`.
fn statics(engine: &mut Engine) -> Vec<MeshHandle> {
    engine.world_mut().query::<&MeshHandle>().iter().copied().collect()
}

/// Every vertex where its node puts it (the bind pose of a skinned mesh).
fn points(model: &ModelAsset) -> Vec<Vec3> {
    let mut out = Vec::new();
    for part in &model.parts {
        let skinned = model.rig.skin_of(part.node).is_some();
        let node = &model.nodes[part.node as usize];
        let place = if skinned { Mat4::IDENTITY } else { Mat4::from_cols_array_2d(&node.local) };
        out.extend(model.geometries[part.geometry as usize].vertices.iter().map(|v| place.transform_point3(v.position.into())));
    }
    out
}

fn bounds(model: &ModelAsset) -> (Vec3, Vec3) {
    points(model).into_iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), p| (lo.min(p), hi.max(p)))
}

fn triangles(model: &ModelAsset) -> usize {
    model.parts.iter().map(|p| model.geometries[p.geometry as usize].indices.len() / 3).sum()
}

/// The skinned mesh at key `key` of clip `clip`.
fn posed(model: &ModelAsset, clip: usize, key: usize) -> Vec<Vec3> {
    let mut locals: Vec<Mat4> = model.nodes.iter().map(|n| Mat4::from_cols_array_2d(&n.local)).collect();
    let mut targets: Vec<_> = model.rig.targets.iter().map(|t| (t.node as usize, t.rest)).collect();
    for channel in &model.rig.clips[clip].channels {
        let trs = &mut targets[channel.target as usize].1;
        match &channel.values {
            ChannelValues::Translation(v) => trs.translation = v[key],
            ChannelValues::Rotation(v) => trs.rotation = Quat::from_array(v[key]).normalize().to_array(),
            ChannelValues::Scale(v) => trs.scale = v[key],
        }
    }
    for (node, trs) in targets {
        locals[node] = trs.matrix();
    }
    let mut globals: Vec<Mat4> = Vec::new();
    for (node, local) in model.nodes.iter().zip(locals) {
        let global = node.parent.map_or(local, |p| globals[p as usize] * local);
        globals.push(global);
    }
    let skin = &model.rig.skins[0];
    let geometry = &model.geometries[0];
    geometry
        .vertices
        .iter()
        .zip(&geometry.skin)
        .map(|(v, s)| {
            (0..4)
                .filter(|&i| s.weights[i] > 0.0)
                .map(|i| {
                    let joint = usize::from(s.joints[i]);
                    let matrix = globals[skin.joints[joint] as usize] * Mat4::from_cols_array_2d(&skin.inverse_bind[joint]);
                    matrix.transform_point3(v.position.into()) * s.weights[i]
                })
                .sum()
        })
        .collect()
}

#[test]
fn walkers_have_their_clips_and_size() {
    let (engine, look) = installed();
    for (handle, height, clips) in
        [(look.player, 1.1, &[(PLAYER_IDLE, "idle"), (PLAYER_RUN, "run")][..]), (look.enemy, 1.0, &[(ENEMY_WALK, "walk")][..])]
    {
        let model = model(&engine, handle);
        assert_eq!(model.rig.clips.len(), clips.len());
        for &(index, name) in clips {
            assert_eq!(model.rig.clips[index as usize].name, name);
        }
        let (lo, hi) = bounds(&model);
        assert!(lo.y.abs() < 0.02, "feet at {}", lo.y);
        assert!((hi.y - height).abs() < 0.15, "height {}", hi.y);
    }
}

/// While a sole is down it goes back at the speed the body goes forward.
#[test]
fn feet_do_not_slide() {
    let (engine, look) = installed();
    for (handle, clip, speed) in [(look.player, PLAYER_RUN, PLAYER_RUN_SPEED), (look.enemy, ENEMY_WALK, ENEMY_WALK_SPEED)] {
        let model = model(&engine, handle);
        let clip = clip as usize;
        let keys = model.rig.clips[clip].channels[0].times.clone();
        let poses: Vec<Vec<Vec3>> = (0..keys.len()).map(|k| posed(&model, clip, k)).collect();
        let rest = points(&model);
        let soles: Vec<usize> = (0..rest.len()).filter(|&i| rest[i].y < 0.012).collect();
        assert!(!soles.is_empty());
        let mut steps = 0;
        for &i in &soles {
            for k in 1..keys.len() {
                let (a, b) = (poses[k - 1][i], poses[k][i]);
                if a.y - rest[i].y < 0.004 && b.y - rest[i].y < 0.004 {
                    let moved = (b.z - a.z) / (keys[k] - keys[k - 1]);
                    assert!((moved + speed).abs() < speed * 0.2, "sole {i} at {moved} m/s, key {k}");
                    steps += 1;
                }
            }
        }
        assert!(steps > soles.len(), "the soles never stay down");
        let lowest = poses.iter().flatten().fold(f32::INFINITY, |m, p| m.min(p.y));
        assert!(lowest > -0.03, "a foot goes {lowest} into the ground");
    }
}

#[test]
fn coin_and_spark_are_centred() {
    let (engine, look) = installed();
    for (handle, size) in [(look.coin, 0.6), (look.spark, 0.1)] {
        let (lo, hi) = bounds(&model(&engine, handle));
        assert!((lo + hi).length() < 0.04, "{lo} {hi}");
        assert!(((hi - lo).y - size).abs() < 0.04, "{}", (hi - lo).y);
    }
}

#[test]
fn obstacles_stay_in_their_circles() {
    let (mut engine, _) = installed();
    let mut filled = [false; OBSTACLES.len()];
    for handle in statics(&mut engine) {
        for p in points(&model(&engine, handle)) {
            let at = Vec2::new(p.x, p.z);
            // what is lower is underfoot (flagstones, grass), what is higher overhead
            if !(0.2..0.8).contains(&p.y) || at.abs().cmpge(HALF).any() {
                continue;
            }
            let inside = OBSTACLES.iter().position(|o| at.distance(o.at) <= o.radius + 0.01);
            assert!(inside.is_some(), "{p} stands in the walkers' way");
            filled[inside.unwrap_or(0)] = true;
        }
    }
    assert_eq!(filled, [true; OBSTACLES.len()], "an obstacle that cannot be seen");
}

#[test]
fn the_scene_fits_a_phone() {
    let (mut engine, look) = installed();
    let scenery: usize = statics(&mut engine).into_iter().map(|h| triangles(&model(&engine, h))).sum();
    let [player, enemy, coin, spark] = [look.player, look.enemy, look.coin, look.spark].map(|h| triangles(&model(&engine, h)));
    let total = scenery + player + 3 * enemy + 30 * coin + 40 * spark;
    println!("scenery {scenery}, player {player}, enemy {enemy}, coin {coin}, spark {spark}: {total}");
    assert!(total < 62_000, "{total} triangles");
}

#[test]
fn sounds_start_and_end_silent_without_clipping() {
    for (i, samples) in sfx::sounds().iter().enumerate() {
        let peak = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!((0.1..=0.8).contains(&peak), "sound {i}: peak {peak}");
        assert!(samples[0].abs() < 0.01, "sound {i} starts with a step");
        assert!(samples[samples.len() - 100..].iter().all(|s| s.abs() < 0.02), "sound {i} is cut off");
    }
}

#[test]
fn the_project_file_is_valid() {
    let issues = efeengine_project::check(Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(issues.is_empty(), "{issues:?}");
}
