# Audio

Register a sound once with the `Clips` resource, play it with the `Audio` resource.

```rust
use efeengine_audio::{Audio, AudioEvent, AudioPlugin, Bus, Clips, HeadlessHandle, PlayParams};
use efeengine_core::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    engine.add_plugin(AudioPlugin::new()).unwrap();

    // A synthesized 0.1 s beep: mono f32 samples in -1..1.
    let samples: Vec<f32> = (0..4410).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin() * 0.3).collect();
    let beep = engine.resources_mut().get_mut::<Clips>().unwrap().add_pcm(samples, 44_100, 1);

    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
        for event in cx.events::<AudioEvent>().iter() {
            if let AudioEvent::Finished(_) = event {
                flag.store(true, Ordering::Relaxed);
            }
        }
    });

    engine.resources().get::<Audio>().unwrap().play(beep, PlayParams::new().bus(Bus::SFX));
    // Headless only: nothing is mixed until asked.
    let mix = engine.resources().get::<HeadlessHandle>().unwrap().render_secs(0.5);
    assert!(mix.iter().any(|s| *s != 0.0));
    engine.run_frames(2, 1.0 / 60.0);
    assert!(done.load(Ordering::Relaxed));
}
```

In a game: `engine.add_plugin(AudioPlugin::new())` picks SDL3 natively and Web Audio in the browser. If no device opens, it logs a warning and runs silently.

## Clips

| Call on `Clips` (`&mut`) | For |
|---|---|
| `add_bytes(include_bytes!(..).as_slice())` | Ogg Opus or Ogg Vorbis, streamed (music) |
| `add_bytes_with(bytes, ClipMode::Preload)` | decoded once (short effects played often) |
| `add_pcm(samples, rate, channels)` | interleaved `f32` you generate (see `examples/coin_dash_3d/src/sfx.rs`) |
| `remove(clip)`, `info(clip)` | |

`add_bytes` returns `Err` for other formats: no WAV or MP3 decoder is built in (`add_decoder` registers your own).

## Playing: `Audio` (all `&self`)

- `play(clip, PlayParams)` returns a `VoiceId`, valid at once. Then `stop`, `pause`, `resume`, `set_volume`, `set_pan`, `set_speed`, `seek`, `fade_to`, `fade_out`, `set_looping`, `position`.
- `PlayParams::new()` with `.volume(v) .pan(p) .speed(s) .bus(b) .looping(true) .start(secs) .fade_in(secs) .priority(n) .tag("name") .background(policy)`.
- Buses: `Bus::MASTER`, `MUSIC`, `SFX`, `VOICE`, `UI`, `NOTIFY`, or `Bus::new("name")`. `set_bus_volume`, `set_bus_mute`, `stop_all`.
- Tags (up to 4 per voice) group voices across buses: `stop_tag`, `pause_tag`, `resume_tag`, `set_tag_volume`.
- At most 64 voices (`AudioPlugin::new().max_voices(n)`). Over the limit, the lowest-priority oldest voice is stolen if the new one's priority is at least as high.

Events (`cx.events::<AudioEvent>()`): `Ready(clip)`, `Finished(voice)` (exactly once, whatever ended it), `Error(clip, message)`, `Underrun(n)`.

## Unfocused window

Every bus except `NOTIFY` goes silent while the window is unfocused or hidden, and keeps its position. Change it with `set_bus_background(bus, BackgroundPolicy::new(unfocused, hidden))`, `set_tag_background`, or per voice with `PlayParams::background`. Actions: `Keep`, `Duck(gain)`, `Mute`, `Pause`, `Stop`.

In the browser sound starts only after the first click, touch or key press.

## Effects

`set_bus_effect(bus, Some(LowPass::new(800.0).into()))` or `Some(Reverb::new().room_size(0.8).mix(0.3).into())`; `None` or `clear_bus_effect(bus)` removes it. One effect per bus. Safe to call every frame.

## Positional audio

### 2D

- The listener is the entity with `AudioListener`, else the active 2D camera.
- Start positioned: `play_at(clip, params, position, Spatial::DEFAULT)`. Move: `set_voice_position(voice, position)`.
- Or give an entity with a `Transform` an `AudioEmitter::new(voice)`: the sound follows it.
- `Spatial::new(min_distance, max_distance)`; the default is 100 to 1000 world units.
- Rolloff curves (`Rolloff`): `Inverse` (default), `Linear`, and `Exponential`.

### 3D

- The 3D listener is the entity with `AudioListener3D` (`GlobalTransform3D` or `Transform3D`, right-handed, +Y up, identity faces `-Z` with right `+X`), else the active perspective 3D camera.
- 2D and 3D listeners are independent: when a scene has both an active 2D camera and an active 3D camera, 2D emitters / `play_at` follow the 2D camera and 3D emitters / `play_at_3d` follow the 3D camera.
- Start positioned: `play_at_3d(clip, position, Spatial3D::DEFAULT, params)`. One-shot voices stay tracked until they finish, so they follow a moving or turning listener while they play. Move: `set_voice_position_3d(voice, position)` or `set_voice_spatial_3d(voice, position, spatial)`.
- Or give an entity with a `Transform3D` an `AudioEmitter3D::new(voice).with_spatial(spatial)`: the sound follows it. Despawning the entity stops updating its position (the voice stays at its last world position).
- `Spatial3D::new(min_distance, max_distance)` defaults to 1 to 50 world units, `Rolloff::Inverse`, no occlusion. Call `.occlusion(0.0..=1.0)` to muffle a source: occlusion lowers gain (down to 0.25 at 1.0) and sweeps a per-voice low-pass filter from 20 kHz down to 400 Hz inside the pure-Rust mixer, so it behaves the same natively, headlessly, and on the web (AudioWorklet).
- Pure math helpers: `spatial_mix_3d`, `attenuation_3d`, `pan_3d`, `occlusion_gain`, `occlusion_cutoff_hz`, and `ListenerPose3D`.

## Scripts and mods

The plugin registers the `audio` namespace. Scripts play by path: register game files with the resource `AudioScripts` (`add_asset("coin.ogg", bytes)`); a mod's own `.ogg` / `.opus` assets are loaded for it. A game script may also read native files. Mods are limited (8 voices; `set_mod_voice_limit`, `allow_mod_bus_volume`, `allow_mod_notify`). Grant `audio` in the [mod policy](../scripting/mods.md).

Full signatures: [plugin](../../reference/rust/audio/plugin.md), [audio](../../reference/rust/audio/audio.md), [clip](../../reference/rust/audio/clip.md), [types](../../reference/rust/audio/types.md), [effects](../../reference/rust/audio/effects.md), [spatial](../../reference/rust/audio/spatial.md), [headless](../../reference/rust/audio/headless.md), [scripting](../../reference/rust/audio/scripting.md) (and `spatial3d` after reference regeneration).
