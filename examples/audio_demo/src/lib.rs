//! Audio demo: a looping music voice plus a panned sound effect every half second.
//! Keys: Space plays the effect, N plays the notification (also every 5 s: listen to it while
//! alt-tabbed or minimized: by default all other audio is silent while unfocused or hidden), M toggles the music bus mute,
//! B toggles the music bus background policy between the default (mute) and keep, Up/Down change the master volume,
//! Escape quits.
//!
//! Positional audio (A.9): the blue square is the listener (an `AudioListener` on the camera entity at the
//! origin) and the orange square an `AudioEmitter` with a looping tone: it pans left/right with its
//! horizontal offset and gets quieter with distance (linear rolloff, full volume within 80 units, silent
//! from 600). It orbits the listener on its own; W/A/S/D move it by hand (which stops the orbit), O starts
//! the orbit again. Bus effects: F toggles a low-pass (250 Hz) on the master bus, R toggles a reverb on the
//! sfx bus (the tone, the effect beeps, and the positional tone). Once a second it logs `[audio_demo] output: frames=.. played=.. underruns=..`.
//! Native: `AUDIO_DEMO_SECS=<n>` quits after n seconds (automated runs; not on the web) and the exit
//! logs the total underruns. Web: build with `scripts/web.py` and open the page; click once to
//! start (the browser keeps audio locked until a click or key press; voices advance silently until then).
use efeengine_audio::{
    Audio, AudioEmitter, AudioEvent, AudioListener, AudioPlugin, BackgroundPolicy, Bus, ClipMode, Clips, LowPass, PlayParams, Reverb,
    Rolloff, Spatial,
};
use efeengine_core::ecs::WindowActivity;
use efeengine_core::prelude::*;

const MUSIC: &[u8] = include_bytes!("../../../crates/audio/tests/fixtures/sine440_stereo.opus");
const SFX: &[u8] = include_bytes!("../../../crates/audio/tests/fixtures/sine440_mono_44k.ogg");

#[main]
fn main() {
    let mut engine = match Engine::new("audio demo") {
        Ok(e) => e,
        Err(e) => {
            eprintln!("engine init failed: {e}");
            return;
        }
    };
    engine.add_plugin(AudioPlugin::new()).expect("audio plugin");

    engine.set_renderer_2d(SpriteRenderer::new());

    let (music, sfx, notify) = {
        let clips = engine.resources_mut().get_mut::<Clips>().expect("Clips resource");
        (
            clips.add_bytes(MUSIC).expect("music clip"),
            clips.add_bytes_with(SFX, ClipMode::Preload).expect("sfx clip"),
            clips.add_bytes_with(MUSIC, ClipMode::Preload).expect("notify clip"),
        )
    };

    // The listener is the camera at the origin; the emitter plays a looping tone at its position.
    let spatial = Spatial::new(80.0, 600.0).rolloff(Rolloff::Linear);
    let start = Vec2::new(420.0, 0.0);
    let tone = engine.resources().get::<Audio>().expect("Audio resource").play_at(
        sfx,
        PlayParams::new().bus(Bus::SFX).volume(0.4).looping(true),
        start,
        spatial,
    );
    let world = engine.world_mut();
    world.spawn((
        Transform::default(),
        Camera::new_2d(),
        AudioListener,
        Sprite { color: [0.3, 0.6, 1.0, 1.0], layer: 1, auto_size: 0, ..Sprite::default() }.with_size(Vec2::splat(28.0)),
    ));
    world.spawn((
        Transform::from_position(start),
        AudioEmitter::new(tone).with_spatial(spatial),
        Sprite { color: [1.0, 0.55, 0.1, 1.0], layer: 2, auto_size: 0, ..Sprite::default() }.with_size(Vec2::splat(20.0)),
    ));
    let (mut orbit, mut lowpass, mut reverb) = (true, false, false);

    #[cfg(not(target_arch = "wasm32"))]
    let quit_after: Option<f64> = std::env::var("AUDIO_DEMO_SECS").ok().and_then(|s| s.parse().ok());
    #[cfg(target_arch = "wasm32")]
    let quit_after: Option<f64> = None;
    let mut next_log = 1.0_f64;
    let (mut next_sfx, mut next_notify, mut last_activity) = (0.0_f64, 5.0_f64, WindowActivity::Focused);
    let (mut side, mut muted, mut master) = (1.0_f32, false, 1.0_f32);
    let mut music_keep = false;

    engine.add_system(Stage::Startup, move |cx: &mut Ctx<'_>| {
        let audio = cx.resources.get::<Audio>().expect("Audio resource");
        audio.play(music, PlayParams::new().bus(Bus::MUSIC).volume(0.5).looping(true));
        global_info("[audio_demo] Space: effect, N: notification (every 5 s), M: mute music, B: music background default/keep, Up/Down: master volume, W/A/S/D: move the positional emitter, O: orbit, F: low-pass, R: reverb, Escape: quit");
    });

    engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
        let audio = cx.resources.get::<Audio>().expect("Audio resource");
        let now = cx.time.elapsed();
        let mut play = cx.input.just_pressed(KeyCode::Space);
        if now >= next_sfx {
            next_sfx = now + 0.5;
            play = true;
        }
        if play {
            side = -side;
            audio.play(sfx, PlayParams::new().bus(Bus::SFX).pan(0.7 * side));
        }
        if cx.input.just_pressed(KeyCode::N) || now >= next_notify {
            next_notify = now + 5.0;
            audio.play(notify, PlayParams::new().bus(Bus::NOTIFY).volume(0.6));
            global_info("[audio_demo] notification");
        }
        if now >= next_log {
            next_log = now + 1.0;
            global_info(&format!(
                "[audio_demo] output: frames={} played={} underruns={}",
                audio.output_frames(),
                audio.played_frames(),
                audio.underruns()
            ));
        }
        let activity = cx.windows.activity();
        if activity != last_activity {
            last_activity = activity;
            global_info(&format!("[audio_demo] activity: {activity:?}"));
        }
        // Positional emitter: orbits the listener, or W/A/S/D by hand.
        let held = |k: KeyCode| cx.input.pressed(k) as i32 as f32;
        let dir = Vec2::new(held(KeyCode::D) - held(KeyCode::A), held(KeyCode::W) - held(KeyCode::S));
        if cx.input.just_pressed(KeyCode::O) {
            orbit = true;
        }
        if dir != Vec2::ZERO {
            orbit = false;
        }
        let dt = cx.time.delta();
        for (t, _) in cx.query::<(&mut Transform, &AudioEmitter)>().iter() {
            if orbit {
                t.position = Vec2::new(420.0 * (0.5 * now as f32).cos(), 220.0 * (0.8 * now as f32).sin());
            } else {
                t.position += dir.normalize_or_zero() * 350.0 * dt;
            }
        }
        for (key, name) in [(KeyCode::F, "low-pass (master)"), (KeyCode::R, "reverb (sfx)")] {
            if !cx.input.just_pressed(key) {
                continue;
            }
            let (on, bus, effect) = if key == KeyCode::F {
                lowpass = !lowpass;
                (lowpass, Bus::MASTER, LowPass::new(250.0).q(1.0).into())
            } else {
                reverb = !reverb;
                (reverb, Bus::SFX, Reverb::new().room_size(0.85).damping(0.4).mix(0.35).into())
            };
            audio.set_bus_effect(bus, on.then_some(effect));
            global_info(&format!("[audio_demo] {name}: {}", if on { "on" } else { "off" }));
        }
        if cx.input.just_pressed(KeyCode::M) {
            muted = !muted;
            audio.set_bus_mute(Bus::MUSIC, muted);
            global_info(&format!("[audio_demo] music muted: {muted}"));
        }
        if cx.input.just_pressed(KeyCode::B) {
            music_keep = !music_keep;
            let policy = if music_keep { BackgroundPolicy::KEEP } else { BackgroundPolicy::DEFAULT };
            audio.set_bus_background(Bus::MUSIC, policy);
            global_info(&format!("[audio_demo] music background: {}", if music_keep { "keep" } else { "default (mute)" }));
        }
        for (key, step) in [(KeyCode::Up, 0.1), (KeyCode::Down, -0.1)] {
            if cx.input.just_pressed(key) {
                master = (master + step).clamp(0.0, 1.0);
                audio.set_bus_volume(Bus::MASTER, master);
                global_info(&format!("[audio_demo] master volume {master:.1}"));
            }
        }
        for ev in cx.events::<AudioEvent>().iter() {
            match ev {
                AudioEvent::Finished(v) => global_info(&format!("[audio_demo] finished {v:?}")),
                AudioEvent::Underrun(n) => global_warn(&format!("[audio_demo] underrun x{n}")),
                AudioEvent::Error(_, msg) => global_warn(&format!("[audio_demo] error: {msg}")),
                AudioEvent::Ready(c) => global_info(&format!("[audio_demo] ready {c:?}")),
            }
        }
        if cx.input.just_pressed(KeyCode::Escape) || quit_after.is_some_and(|s| now >= s) {
            cx.commands.quit();
        }
    });

    engine.add_system(Stage::Shutdown, |cx: &mut Ctx<'_>| {
        if let Some(audio) = cx.resources.get::<Audio>() {
            global_info(&format!("audio_demo: underruns = {}", audio.underruns()));
        }
    });

    engine.game_loop();
}
