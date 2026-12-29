//! 3D positional audio end to end through the headless engine.

use efeengine_audio::{
    Audio, AudioEmitter, AudioEmitter3D, AudioListener3D, AudioPlugin, ClipHandle, Clips, HeadlessHandle, ListenerPose3D, PlayParams,
    Rolloff, Spatial, Spatial3D,
};
use efeengine_core::math::Quat;
use efeengine_core::prelude::*;

struct Rig {
    engine: Engine,
    clip: ClipHandle,
}

fn rig() -> Rig {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    engine.add_plugin(AudioPlugin::headless()).unwrap();
    let clip = engine.resources_mut().get_mut::<Clips>().unwrap().add_pcm(vec![0.5; 48_000], 48_000, 1);
    Rig { engine, clip }
}

impl Rig {
    fn audio<R>(&self, f: impl FnOnce(&Audio) -> R) -> R {
        f(&self.engine.resources().get::<Audio>().unwrap())
    }
    fn step(&mut self, n: usize) {
        self.engine.run_frames(n, 1.0 / 60.0);
    }
    /// Last stereo frame after the 20 ms spatial ramps have settled.
    fn level(&mut self) -> (f32, f32) {
        let h = self.engine.resources().get::<HeadlessHandle>().unwrap().clone();
        h.render(4800);
        let out = h.render(256);
        (out[out.len() - 2], out[out.len() - 1])
    }
    fn spawn_listener(&mut self, pos: Vec3, rot: Quat) -> Entity {
        let mut t = Transform3D::from_position(pos);
        t.set_rotation(rot);
        self.engine.world_mut().spawn((t, AudioListener3D))
    }
    fn spawn_emitter(&mut self, v: efeengine_audio::VoiceId, pos: Vec3, spatial: Spatial3D) -> Entity {
        self.engine.world_mut().spawn((Transform3D::from_position(pos), AudioEmitter3D::new(v).with_spatial(spatial)))
    }
    fn play_loop(&self) -> efeengine_audio::VoiceId {
        self.audio(|a| a.play(self.clip, PlayParams::new().looping(true)))
    }
}

const LINEAR_3D: Spatial3D =
    Spatial3D { min_distance: 1.0, max_distance: 11.0, rolloff: Rolloff::Linear, rolloff_factor: 1.0, occlusion: None };

#[test]
fn emitter_3d_pans_and_turning_listener_moves_the_pan() {
    let mut r = rig();
    let listener = r.spawn_listener(Vec3::ZERO, Quat::IDENTITY);
    let v = r.play_loop();
    // Listener faces -Z, right is +X: source at +X is hard right.
    r.spawn_emitter(v, Vec3::new(6.0, 0.0, 0.0), LINEAR_3D);
    r.step(3);
    let (l, rr) = r.level();
    assert!(rr > 0.2 && l < 0.05 * rr, "right of listener: {l} {rr}");

    // Turn +90 deg around Y: faces -X, right is -Z, so +X is now straight behind (centred).
    r.engine
        .world_mut()
        .query_one_mut::<&mut Transform3D>(listener)
        .unwrap()
        .set_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
    r.step(3);
    let (l, rr) = r.level();
    assert!((l - rr).abs() < 1e-4 && l > 0.1, "behind turned listener: {l} {rr}");

    // Turn -90 deg around Y: faces +X, right is +Z, source at +X is straight ahead (centred).
    // Turn 180 deg around Y: faces +Z, right is -X, so +X is now hard left!
    r.engine.world_mut().query_one_mut::<&mut Transform3D>(listener).unwrap().set_rotation(Quat::from_rotation_y(std::f32::consts::PI));
    r.step(3);
    let (l, rr) = r.level();
    assert!(l > 0.2 && rr < 0.05 * l, "left of turned listener: {l} {rr}");
}

#[test]
fn one_shot_play_at_3d_follows_a_moving_and_turning_listener() {
    let mut r = rig();
    let listener = r.spawn_listener(Vec3::ZERO, Quat::IDENTITY);
    r.step(2);
    // Start a 1 s one-shot at (6, 0, 0): right ear, gain 0.5 (linear halfway 1..11).
    let h = r.engine.resources().get::<HeadlessHandle>().unwrap().clone();
    r.audio(|a| a.play_at_3d(r.clip, Vec3::new(6.0, 0.0, 0.0), LINEAR_3D, PlayParams::new()));
    r.step(1);
    let first = h.render(64);
    assert!(first[0].abs() < 1e-3 && (first[1] - 0.25).abs() < 1e-3, "initial right-ear mix: {:?}", &first[..2]);

    // Move listener to (12, 0, 0) and keep facing -Z: the fixed one-shot is now 6 m to the LEFT.
    r.engine.world_mut().query_one_mut::<&mut Transform3D>(listener).unwrap().position = [12.0, 0.0, 0.0];
    r.step(3);
    let (l, rr) = r.level();
    assert!(l > 0.2 && rr < 0.05 * l, "one-shot moved to left ear: {l} {rr}");

    // Turn listener 180 deg (right is -X): the one-shot at (6, 0, 0) is now to the RIGHT again.
    r.engine.world_mut().query_one_mut::<&mut Transform3D>(listener).unwrap().set_rotation(Quat::from_rotation_y(std::f32::consts::PI));
    r.step(3);
    let (l, rr) = r.level();
    assert!(rr > 0.2 && l < 0.05 * rr, "one-shot followed listener turn: {l} {rr}");
}

#[test]
fn camera_3d_is_the_fallback_and_coexists_with_a_2d_camera() {
    let mut r = rig();
    let v3 = r.play_loop();
    r.spawn_emitter(v3, Vec3::new(20.0, 0.0, 0.0), LINEAR_3D);
    r.step(3);
    // No 3D listener or 3D camera yet: unspatialised.
    let (l, rr) = r.level();
    assert!((l - 0.5).abs() < 1e-4 && (rr - 0.5).abs() < 1e-4, "no listener: {l} {rr}");

    // Both an active 2D camera (at x = 0) and an active 3D camera (at x = 26) exist together.
    r.engine.world_mut().spawn((Transform::from_position(Vec2::ZERO), Camera::orthographic_2d()));
    r.engine.world_mut().spawn((Transform3D::from_position(Vec3::new(26.0, 0.0, 0.0)), Camera::perspective_3d()));
    let v2 = r.play_loop();
    r.engine.world_mut().spawn((
        Transform::from_position(Vec2::new(400.0, 0.0)),
        AudioEmitter::new(v2).with_spatial(Spatial::new(100.0, 1000.0).rolloff(Rolloff::Linear)),
    ));
    r.step(3);
    let (l, rr) = r.level();
    // 3D source at x=20 is 6 m LEFT of 3D camera at x=26 (gain 0.5 -> L = 0.25, R = 0).
    // 2D source at x=400 is RIGHT of 2D camera at x=0 (gain 2/3 -> R = 0.333, L = 0).
    assert!(l > 0.2 && rr > 0.25, "both 2D and 3D listeners stayed active independently: {l} {rr}");
    assert!(r.audio(|a| a.listener()).is_some());
    assert!(r.audio(|a| a.listener_3d()).is_some());
    assert!((r.audio(|a| a.listener_3d()).unwrap().position - Vec3::new(26.0, 0.0, 0.0)).length() < 1e-5);
}

#[test]
fn despawned_emitter_leaves_voice_at_last_mix() {
    let mut r = rig();
    r.spawn_listener(Vec3::ZERO, Quat::IDENTITY);
    let v = r.play_loop();
    let e = r.spawn_emitter(v, Vec3::new(6.0, 0.0, 0.0), LINEAR_3D);
    r.step(3);
    let before = r.level();
    assert!(before.1 > 0.2 && before.0 < 0.05 * before.1, "before despawn: {before:?}");

    r.engine.world_mut().despawn(e).unwrap();
    r.step(4);
    let after = r.level();
    assert!((after.0 - before.0).abs() < 1e-4 && (after.1 - before.1).abs() < 1e-4, "after despawn: {before:?} -> {after:?}");
}

#[test]
fn occlusion_lowers_gain_and_lowpasses_high_frequencies() {
    let mut r = rig();
    let h = r.engine.resources().get::<HeadlessHandle>().unwrap().clone();
    let hi: Vec<f32> = (0..48_000).map(|i| 0.5 * (2.0 * std::f32::consts::PI * 8000.0 * i as f32 / 48_000.0).sin()).collect();
    let clip = r.engine.resources_mut().get_mut::<Clips>().unwrap().add_pcm(hi, 48_000, 1);

    r.spawn_listener(Vec3::ZERO, Quat::IDENTITY);
    r.step(2);

    let v_dry = r.audio(|a| a.play_at_3d(clip, Vec3::new(0.0, 0.0, -1.0), LINEAR_3D, PlayParams::new().looping(true)));
    r.step(2);
    h.render(4800);
    let dry_out = h.render(4800);
    let dry_rms = (dry_out.iter().map(|x| x * x).sum::<f32>() / dry_out.len() as f32).sqrt();
    assert!(dry_rms > 0.3, "unoccluded 8 kHz tone: {dry_rms}");
    r.audio(|a| a.stop(v_dry));
    r.step(2);
    h.render(4800);

    r.audio(|a| a.play_at_3d(clip, Vec3::new(0.0, 0.0, -1.0), LINEAR_3D.occlusion(1.0), PlayParams::new().looping(true)));
    r.step(2);
    h.render(4800);
    let wet_out = h.render(4800);
    let wet_rms = (wet_out.iter().map(|x| x * x).sum::<f32>() / wet_out.len() as f32).sqrt();
    // Occlusion lowers gain (0.25x) AND low-passes 8 kHz through ~400 Hz, so RMS drops well below gain alone.
    assert!(wet_rms < 0.01, "occluded 8 kHz tone should be muffled strongly: {wet_rms}");
}

#[test]
fn listener_at_exact_source_produces_no_nan_and_removing_listener_clears_it() {
    let mut r = rig();
    let listener = r.spawn_listener(Vec3::new(3.0, 4.0, 5.0), Quat::IDENTITY);
    let v = r.play_loop();
    r.spawn_emitter(v, Vec3::new(3.0, 4.0, 5.0), LINEAR_3D);
    r.step(3);
    let (l, rr) = r.level();
    assert!(l.is_finite() && rr.is_finite() && (l - 0.5).abs() < 1e-4 && (rr - 0.5).abs() < 1e-4, "{l} {rr}");

    r.engine.world_mut().despawn(listener).unwrap();
    r.step(2);
    assert!(r.audio(|a| a.listener_3d()).is_none());
}

#[test]
fn parented_3d_emitter_uses_global_transform_3d() {
    let mut r = rig();
    r.spawn_listener(Vec3::ZERO, Quat::IDENTITY);
    let parent = r.engine.world_mut().spawn((Transform3D::from_position(Vec3::new(6.0, 0.0, 0.0)),));
    let v = r.play_loop();
    r.engine.world_mut().spawn((
        Transform3D::from_position(Vec3::ZERO),
        Parent::new(parent),
        AudioEmitter3D::new(v).with_spatial(LINEAR_3D),
    ));
    r.step(4);
    let (l, rr) = r.level();
    assert!(rr > 0.2 && l < 0.05 * rr, "parent offset to +X should pan right: {l} {rr}");
    // Manual set_listener_3d persists when there is no AudioListener3D or 3D camera.
    let mut r2 = rig();
    r2.audio(|a| a.set_listener_3d(ListenerPose3D::default()));
    r2.step(2);
    assert_eq!(r2.audio(|a| a.listener_3d()), Some(ListenerPose3D::default()));
}
