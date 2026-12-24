//! Positional audio and bus effects through the engine (headless backend, no codecs needed).

use efeengine_audio::{
    Audio, AudioEmitter, AudioListener, AudioPlugin, Bus, ClipHandle, Clips, HeadlessHandle, LowPass, PlayParams, Rolloff, Spatial,
};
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
    /// The last frame of a short render, after the ramps settled.
    fn level(&mut self) -> (f32, f32) {
        let h = self.engine.resources().get::<HeadlessHandle>().unwrap().clone();
        h.render(4800);
        let out = h.render(256);
        (out[out.len() - 2], out[out.len() - 1])
    }
    fn play_loop(&self) -> efeengine_audio::VoiceId {
        self.audio(|a| a.play(self.clip, PlayParams::new().looping(true)))
    }
    fn spawn_listener(&mut self, at: Vec2) -> Entity {
        self.engine.world_mut().spawn((Transform::from_position(at), AudioListener))
    }
    fn spawn_emitter(&mut self, v: efeengine_audio::VoiceId, at: Vec2, spatial: Spatial) -> Entity {
        self.engine.world_mut().spawn((Transform::from_position(at), AudioEmitter::new(v).with_spatial(spatial)))
    }
    fn move_emitter(&mut self, to: Vec2) {
        for (t, _) in self.engine.world_mut().query_mut::<(&mut Transform, &AudioEmitter)>() {
            t.position = to;
        }
    }
}

const DEFAULT: Spatial = Spatial { min_distance: 100.0, max_distance: 1000.0, rolloff: Rolloff::Linear, rolloff_factor: 1.0 };

#[test]
fn an_emitter_pans_towards_its_side_and_follows_its_entity() {
    let mut r = rig();
    r.spawn_listener(Vec2::ZERO);
    let v = r.play_loop();
    r.spawn_emitter(v, Vec2::new(400.0, 0.0), DEFAULT);
    r.step(3);
    let (l, rr) = r.level();
    assert!(rr > 0.2 && l < 0.05 * rr, "right of the listener: {l} {rr}");
    r.move_emitter(Vec2::new(-400.0, 0.0));
    r.step(3);
    let (l, rr) = r.level();
    assert!(l > 0.2 && rr < 0.05 * l, "moved to the left: {l} {rr}");
    // Straight ahead at the same distance: centred, both channels equal, same total gain.
    r.move_emitter(Vec2::new(0.0, 400.0));
    r.step(3);
    let (l, rr) = r.level();
    assert!((l - rr).abs() < 1e-5, "{l} {rr}");
}

#[test]
fn distance_attenuates_between_min_and_max() {
    let mut r = rig();
    r.spawn_listener(Vec2::ZERO);
    let v = r.play_loop();
    r.spawn_emitter(v, Vec2::new(0.0, 50.0), DEFAULT);
    r.step(3);
    let near = r.level().0;
    assert!((near - 0.5).abs() < 1e-4, "inside the minimum distance: full gain {near}");
    r.move_emitter(Vec2::new(0.0, 550.0));
    r.step(3);
    let mid = r.level().0;
    assert!((mid - 0.25).abs() < 1e-3, "linear halfway: {mid}");
    r.move_emitter(Vec2::new(0.0, 5000.0));
    r.step(3);
    assert!(r.level().0.abs() < 1e-6, "beyond the maximum: silent");
}

#[test]
fn the_listener_moving_changes_the_mix_and_the_user_volume_is_kept() {
    let mut r = rig();
    let listener = r.spawn_listener(Vec2::ZERO);
    let v = r.play_loop();
    r.audio(|a| a.set_volume(v, 0.5));
    r.spawn_emitter(v, Vec2::new(0.0, 50.0), DEFAULT);
    r.step(3);
    assert!((r.level().0 - 0.25).abs() < 1e-4, "user volume 0.5 times full spatial gain");
    // Listener far away on the other side: quieter, and the emitter is now to its right.
    r.engine.world_mut().query_one_mut::<&mut Transform>(listener).unwrap().position = Vec2::new(-500.0, 50.0);
    r.step(3);
    let (l, rr) = r.level();
    assert!(rr > l && rr < 0.25 && rr > 0.05, "{l} {rr}");
}

#[test]
fn no_listener_means_no_spatialisation_and_the_camera_is_the_fallback() {
    let mut r = rig();
    let v = r.play_loop();
    r.spawn_emitter(v, Vec2::new(5000.0, 0.0), DEFAULT);
    r.step(3);
    let (l, rr) = r.level();
    assert!((l - 0.5).abs() < 1e-4 && (rr - 0.5).abs() < 1e-4, "{l} {rr}");
    // An active 2D camera becomes the listener.
    r.engine.world_mut().spawn((Transform::from_position(Vec2::new(5400.0, 0.0)), Camera::new_2d()));
    r.step(3);
    let (l, rr) = r.level();
    assert!(l > rr, "emitter is left of the camera: {l} {rr}");
    assert!(l > 0.3, "{l}");
}

#[test]
fn direct_positions_work_without_entities_and_play_at_starts_positioned() {
    let mut r = rig();
    r.audio(|a| {
        a.set_listener(Vec2::ZERO, 0.0);
        a.set_default_spatial(DEFAULT);
    });
    let v = r.play_loop();
    r.audio(|a| a.set_voice_position(v, Vec2::new(-300.0, 0.0)));
    r.step(2);
    let (l, rr) = r.level();
    assert!(l > 0.3 && rr < 0.05, "{l} {rr}");
    // play_at: the very first block is already panned.
    let h = r.engine.resources().get::<HeadlessHandle>().unwrap().clone();
    r.audio(|a| a.stop_all());
    r.step(2);
    h.render(4800);
    let v2 = r.audio(|a| a.play_at(r.clip, PlayParams::new().bus(Bus::SFX), Vec2::new(1000.0, 0.0), DEFAULT));
    r.step(1);
    let first = h.render(64);
    assert!(first[0].abs() < 1e-3 && first[1].abs() < 1e-3, "attenuated from the start: {:?}", &first[..2]);
    r.audio(|a| a.clear_voice_position(v2));
}

#[test]
fn bus_effects_through_the_audio_resource() {
    let mut r = rig();
    let h = r.engine.resources().get::<HeadlessHandle>().unwrap().clone();
    let hi: Vec<f32> = (0..48_000).map(|i| 0.5 * (2.0 * std::f32::consts::PI * 8000.0 * i as f32 / 48_000.0).sin()).collect();
    let clip = r.engine.resources_mut().get_mut::<Clips>().unwrap().add_pcm(hi, 48_000, 1);
    r.audio(|a| {
        a.play(clip, PlayParams::new().looping(true));
        a.set_bus_effect(Bus::SFX, Some(LowPass::new(500.0).into()));
        // Same kind again: parameters only.
        a.set_bus_effect(Bus::SFX, Some(LowPass::new(400.0).into()));
        // Not finite: ignored.
        a.set_bus_effect(Bus::SFX, Some(LowPass::new(f32::NAN).into()));
    });
    r.step(2);
    h.render(9600);
    let out = h.render(4800);
    let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
    assert!(rms < 0.01, "8 kHz through a 400 Hz low-pass: {rms}");
    r.audio(|a| a.clear_bus_effect(Bus::SFX));
    r.step(2);
    h.render(9600);
    let out = h.render(4800);
    let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
    assert!((rms - 0.5 * std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01, "dry again: {rms}");
}
