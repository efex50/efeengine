//! Video demo: plays an embedded AV1 + Opus WebM video on a centered 2D sprite.
//!
//! Keys:
//! - `Space`: pause / resume
//! - `L`: toggle looping
//! - `R`: seek to 0.0 s
//! - `Left` / `Right`: seek -0.5 / +0.5 s
//! - `M`: mute / unmute `Bus::MUSIC`
//! - `Escape`: quit (`VIDEO_DEMO_SECS=<n>` quits automatically after `n` seconds)

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use efeengine_audio::{Audio, AudioPlugin, Bus};
use efeengine_core::prelude::*;
use efeengine_video::{PlayVideo, PlaybackState, PlayerId, VideoEvent, VideoPlugin, Videos};

const VIDEO: &[u8] = include_bytes!("../../../crates/video/tests/fixtures/av1_opus.webm");

#[main]
fn main() {
    let mut engine = match Engine::new("video demo") {
        Ok(e) => e,
        Err(e) => {
            eprintln!("engine init failed: {e}");
            return;
        }
    };
    engine.add_plugin(AudioPlugin::new()).expect("audio plugin");
    engine.add_plugin(VideoPlugin::new()).expect("video plugin");

    let clip = {
        let videos = engine
            .resources_mut()
            .get_mut::<Videos>()
            .expect("Videos resource");
        videos.add_bytes(VIDEO).expect("video clip")
    };

    let quit_after: Option<f64> = std::env::var("VIDEO_DEMO_SECS")
        .ok()
        .and_then(|s| s.parse().ok());
    let player_slot = Arc::new(AtomicU64::new(0));
    let startup_slot = Arc::clone(&player_slot);

    engine.add_system(Stage::Startup, move |cx: &mut Ctx<'_>| {
        let videos = cx
            .resources
            .get_mut::<Videos>()
            .expect("Videos resource");
        let player = videos.play(clip, PlayVideo::new().looping(true).bus(Bus::MUSIC));
        let tex = videos.texture(player);
        startup_slot.store(player.0, Ordering::Relaxed);

        cx.world
            .spawn((Transform::default(), Camera::orthographic_2d().zoom(40.0)));
        cx.world.spawn((
            Transform::default(),
            Sprite::new(tex).with_size(Vec2::new(16.0, 9.0)),
        ));
        global_info(
            "[video_demo] Space: pause/resume, L: toggle loop, R: restart, Left/Right: seek -/+0.5s, M: mute music, Escape: quit",
        );
    });

    let mut looping = true;
    let mut muted = false;
    let mut next_log = 1.0_f64;

    engine.add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
        let raw_id = player_slot.load(Ordering::Relaxed);
        if raw_id != 0 {
            let player = PlayerId(raw_id);
            if let Some(videos) = cx.resources.get_mut::<Videos>() {
                if cx.input.just_pressed(KeyCode::Space) {
                    if videos.state(player) == Some(PlaybackState::Paused) {
                        videos.resume(player);
                        global_info("[video_demo] resumed");
                    } else {
                        videos.pause(player);
                        global_info("[video_demo] paused");
                    }
                }
                if cx.input.just_pressed(KeyCode::L) {
                    looping = !looping;
                    videos.set_looping(player, looping);
                    global_info(&format!("[video_demo] looping: {looping}"));
                }
                if cx.input.just_pressed(KeyCode::R) {
                    videos.seek(player, 0.0);
                    global_info("[video_demo] seek -> 0.0 s");
                }
                for (key, delta) in [(KeyCode::Left, -0.5_f64), (KeyCode::Right, 0.5_f64)] {
                    if cx.input.just_pressed(key) {
                        let cur = videos.position(player).unwrap_or(0.0);
                        let target = (cur + delta).max(0.0);
                        videos.seek(player, target);
                        global_info(&format!("[video_demo] seek -> {target:.2} s"));
                    }
                }
            }
        }

        if cx.input.just_pressed(KeyCode::M)
            && let Some(audio) = cx.resources.get::<Audio>()
        {
            muted = !muted;
            audio.set_bus_mute(Bus::MUSIC, muted);
            global_info(&format!("[video_demo] music muted: {muted}"));
        }

        for ev in cx.events::<VideoEvent>().iter() {
            match ev {
                VideoEvent::Started(p) => {
                    global_info(&format!("[video_demo] started {p:?}"));
                }
                VideoEvent::Finished(p) => {
                    global_info(&format!("[video_demo] finished {p:?}"));
                }
                VideoEvent::Skipped(p) => {
                    global_info(&format!("[video_demo] skipped {p:?}"));
                }
                VideoEvent::Error(p, err) => {
                    global_warn(&format!("[video_demo] error on {p:?}: {err}"));
                }
            }
        }

        let now = cx.time.elapsed();
        if now >= next_log {
            next_log = now + 1.0;
            let player = PlayerId(player_slot.load(Ordering::Relaxed));
            if let Some(videos) = cx.resources.get::<Videos>() {
                global_info(&format!(
                    "[video_demo] state={:?} pos={:.2}",
                    videos.state(player),
                    videos.position(player).unwrap_or(-1.0)
                ));
            }
        }
        if cx.input.just_pressed(KeyCode::Escape) || quit_after.is_some_and(|s| now >= s) {
            cx.commands.quit();
        }
    });

    engine.game_loop();
}
