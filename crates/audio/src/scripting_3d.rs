//! 3D positional audio host functions for Büke scripts (`audio.set_position_3d`).
//!
//! Lives in its own module so `scripting.rs` does not grow further. Dependency direction is
//! strictly one-way (`scripting_3d -> scripting`).

use efeengine_core::efevm::{ApiType as T, HostFn, HostOk};
use efeengine_core::prelude::Engine;

use crate::scripting::{AudioScripts, Inner, MAX_POSITION, NS, Op, STATUS_BAD_ARG, Who, run};

/// Validates and clamps a 3D position to `[-MAX_POSITION, MAX_POSITION]`. Returns `None` if any
/// coordinate is non-finite.
fn clamp_position_3d(x: f32, y: f32, z: f32) -> Option<(f32, f32, f32)> {
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return None;
    }
    Some((x.clamp(-MAX_POSITION, MAX_POSITION), y.clamp(-MAX_POSITION, MAX_POSITION), z.clamp(-MAX_POSITION, MAX_POSITION)))
}

/// Queues `Op::SetPosition3D` after checking finiteness, ownership and the per-frame op quota.
fn set_position_3d(g: &mut Inner, w: &Who, handle: i64, x: f32, y: f32, z: f32) -> i32 {
    let Some((x, y, z)) = clamp_position_3d(x, y, z) else {
        return g.deny(w, "set_position_3d", STATUS_BAD_ARG);
    };
    g.control(w, "set_position_3d", handle, Op::SetPosition3D { handle, x, y, z })
}

/// Registers `audio.set_position_3d(voice, x, y, z) -> status` in the already-open `audio`
/// namespace created by [`crate::scripting::register`].
pub(crate) fn register(engine: &mut Engine, scripts: &AudioScripts) -> Result<(), String> {
    let s = scripts.shared.clone();
    engine
        .register_host_fn(
            HostFn::new(NS, "set_position_3d")
                .doc(
                    "Place `voice` at 3D world position (x, y, z) for positional audio: its pan, gain and occlusion follow the 3D listener (the entity with AudioListener3D, else the active 3D camera) and the default Spatial3D model. Call it again to move the voice. Returns a status code.",
                )
                .param("voice", T::I64)
                .param("x", T::F32)
                .param("y", T::F32)
                .param("z", T::F32)
                .result("status", T::I32),
            move |c, a, r| {
                let (h, x, y, z) = (a.i64(0)?, a.f32(1)?, a.f32(2)?, a.f32(3)?);
                let st = run(c, &s, |g, w| set_position_3d(g, w, h, x, y, z))?;
                r.set_i32(0, st)?;
                Ok(HostOk::Continue)
            },
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Audio, AudioPlugin, ListenerPose3D, Rolloff, Spatial3D,
        commands::AudioCommand,
        mixer::{Mixer, MixerConfig},
        ring,
        scripting::{STATUS_BAD_HANDLE, STATUS_OK},
        types::VoiceId,
    };
    use efeengine_core::prelude::EngineConfig;

    #[test]
    fn registers_set_position_3d_through_audio_plugin() {
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        engine.add_plugin(AudioPlugin::headless()).expect("audio plugin");
        let index = engine.api_index();
        assert!(index.function(NS, "set_position_3d").is_some(), "missing audio.set_position_3d");
    }

    #[test]
    fn clamp_and_reject_non_finite_coordinates() {
        assert_eq!(clamp_position_3d(1.0, -2.0, 3.0), Some((1.0, -2.0, 3.0)));
        assert_eq!(clamp_position_3d(1e12, f32::MIN, -1e12), Some((MAX_POSITION, -MAX_POSITION, -MAX_POSITION)));
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(clamp_position_3d(bad, 0.0, 0.0), None);
            assert_eq!(clamp_position_3d(0.0, bad, 0.0), None);
            assert_eq!(clamp_position_3d(0.0, 0.0, bad), None);
        }
    }

    #[test]
    fn set_position_3d_enforces_ownership_and_reaches_audio() {
        let scripts = AudioScripts::new();
        scripts.add_asset("coin.ogg", std::sync::Arc::<[u8]>::from(b"x".as_slice()));
        let (a, b, game) = (
            Who { id: 1, name: "alpha".into(), trusted: false },
            Who { id: 2, name: "beta".into(), trusted: false },
            Who { id: 3, name: "game".into(), trusted: true },
        );
        let (tx, rx) = flume::unbounded();
        let (ev_tx, _ev_rx) = flume::unbounded();
        let mixer = Mixer::new(MixerConfig::default(), ev_tx);
        let (_w, reader) = ring::channel(1024, 2);
        let audio = Audio::new(tx, mixer.positions(), reader.stats(), 48_000);
        audio.set_listener_3d(ListenerPose3D::default());
        audio.set_default_spatial_3d(Spatial3D::new(1.0, 50.0).rolloff(Rolloff::Linear).occlusion(0.5));

        let (h, ops): (i64, Vec<Op>) = {
            let mut g = scripts.lock();
            // Insert a mock owned voice record via the normal handle format so we do not need
            // to widen `Inner::play` visibility.
            let handle = (2_i64 << 32) | 1;
            g.insert_test_voice(handle, 1);
            assert_eq!(set_position_3d(&mut g, &a, handle, 10.0, 0.0, 0.0), STATUS_OK);
            assert_eq!(set_position_3d(&mut g, &a, handle, f32::NAN, 0.0, 0.0), STATUS_BAD_ARG);
            assert_eq!(set_position_3d(&mut g, &b, handle, 1.0, 0.0, 0.0), STATUS_BAD_HANDLE);
            assert_eq!(set_position_3d(&mut g, &a, 0, 1.0, 0.0, 0.0), STATUS_BAD_HANDLE);
            assert_eq!(set_position_3d(&mut g, &game, handle, -10.0, 0.0, 0.0), STATUS_OK);
            assert_eq!(Op::SetPosition3D { handle, x: 0.0, y: 0.0, z: 0.0 }.control_handle(), Some(handle));
            let ops = g.drain_test_ops();
            (handle, ops)
        };
        scripts.bind_test_voice(h, VoiceId(9));
        for op in &ops {
            assert!(crate::scripting::apply(&scripts, &audio, op));
        }
        let cmds: Vec<AudioCommand> = rx.try_iter().collect();
        assert!(
            matches!(&cmds[0], AudioCommand::SetSpatial { voice, pan, gain } if *voice == VoiceId(9) && (*pan - 1.0).abs() < 1e-4 && *gain < 1.0),
            "{cmds:?}"
        );
        assert!(
            matches!(&cmds[1], AudioCommand::SetSpatialOcclusion { voice, occlusion } if *voice == VoiceId(9) && (*occlusion - 0.5).abs() < 1e-4),
            "{cmds:?}"
        );
        assert!(
            matches!(&cmds[2], AudioCommand::SetSpatial { voice, pan, .. } if *voice == VoiceId(9) && (*pan + 1.0).abs() < 1e-4),
            "{cmds:?}"
        );
    }
}
