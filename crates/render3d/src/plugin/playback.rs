//! Advances every [`AnimationPlayer`] and [`AnimationLayers`] by the frame's time step, which a
//! capture fixes.

use efeengine_core::prelude::*;

use crate::assets::Assets3D;
use crate::components::AnimationPlayer;
use crate::contract::{AnimationLayer, AnimationLayers, MAX_ANIM_LAYERS};
use crate::prepare::clip_time;

/// Runs in `PostUpdate`, so that what the game set in `Update` is what moves.
pub(super) fn advance_animations(cx: &mut Ctx<'_>) {
    let delta = cx.time.delta();
    let Some(assets) = cx.resources.get::<Assets3D>() else { return };
    for (player, mesh) in &mut cx.world.query::<(&mut AnimationPlayer, &MeshHandle)>() {
        if player.playing != 0 {
            advance_player(player, delta, assets.clips(*mesh).iter().map(|c| c.duration));
        }
    }
    for (layers, mesh) in &mut cx.world.query::<(&mut AnimationLayers, &MeshHandle)>() {
        let clips = assets.clips(*mesh);
        for layer in layers.layers.iter_mut().take(MAX_ANIM_LAYERS) {
            if layer.playing {
                advance_layer(layer, delta, clips.iter().map(|c| c.duration));
            }
        }
    }
}

struct TrackState<'a> {
    clip: &'a mut u32,
    time: &'a mut f32,
    speed: f32,
    looping: &'a mut bool,
    playing: &'a mut bool,
    blend_clip: &'a mut u32,
    blend_time: &'a mut f32,
    blend: &'a mut f32,
    blend_duration: &'a mut f32,
    blend_looping: bool,
}

fn advance_player(player: &mut AnimationPlayer, delta: f32, durations: impl Iterator<Item = f32> + Clone) {
    let (mut looping, mut playing) = (player.looping != 0, player.playing != 0);
    advance_track(
        TrackState {
            clip: &mut player.clip,
            time: &mut player.time,
            speed: player.speed,
            looping: &mut looping,
            playing: &mut playing,
            blend_clip: &mut player.blend_clip,
            blend_time: &mut player.blend_time,
            blend: &mut player.blend,
            blend_duration: &mut player.blend_duration,
            blend_looping: player.blend_looping != 0,
        },
        delta,
        durations,
    );
    player.looping = u32::from(looping);
    player.playing = u32::from(playing);
}

fn advance_layer(layer: &mut AnimationLayer, delta: f32, durations: impl Iterator<Item = f32> + Clone) {
    advance_track(
        TrackState {
            clip: &mut layer.clip,
            time: &mut layer.time,
            speed: layer.speed,
            looping: &mut layer.looping,
            playing: &mut layer.playing,
            blend_clip: &mut layer.blend_clip,
            blend_time: &mut layer.blend_time,
            blend: &mut layer.blend,
            blend_duration: &mut layer.blend_duration,
            blend_looping: layer.blend_looping,
        },
        delta,
        durations,
    );
}

/// One step of `delta` seconds; `durations` are the model's clips.
fn advance_track(track: TrackState<'_>, delta: f32, mut durations: impl Iterator<Item = f32> + Clone) {
    let step = delta * track.speed;
    if !(delta.is_finite() && step.is_finite()) {
        return;
    }
    let looping = *track.looping;
    // a model that is still loading (or has no clips) keeps the state it was given
    if durations.clone().next().is_none() {
        return;
    }
    let crossfading = track.blend_duration.is_finite() && *track.blend_duration > 0.0;
    let Some(duration) = durations.clone().nth(*track.clip as usize) else {
        if crossfading {
            if let Some(other) = durations.nth(*track.blend_clip as usize) {
                let next_blend = *track.blend_time + step;
                *track.clip = *track.blend_clip;
                *track.time = clip_time(next_blend, other, track.blend_looping);
                *track.looping = track.blend_looping;
                let target_finished = !track.blend_looping && ((step > 0.0 && next_blend >= other) || (step < 0.0 && next_blend <= 0.0));
                *track.playing = !target_finished;
            }
            *track.blend = 0.0;
            *track.blend_time = 0.0;
            *track.blend_duration = 0.0;
        }
        return;
    };
    let next = *track.time + step;
    *track.time = clip_time(next, duration, looping);
    let source_finished = !looping && ((step > 0.0 && next >= duration) || (step < 0.0 && next <= 0.0));

    if crossfading {
        if let Some(other) = durations.nth(*track.blend_clip as usize) {
            let next_blend = *track.blend_time + step;
            *track.blend_time = clip_time(next_blend, other, track.blend_looping);
            let base_blend = if track.blend.is_finite() && *track.blend > 0.0 { *track.blend } else { 0.0 };
            *track.blend = base_blend + delta / *track.blend_duration;
            if *track.blend >= 1.0 {
                *track.clip = *track.blend_clip;
                *track.time = *track.blend_time;
                *track.looping = track.blend_looping;
                *track.blend = 0.0;
                *track.blend_time = 0.0;
                *track.blend_duration = 0.0;
                let target_finished = !track.blend_looping && ((step > 0.0 && next_blend >= other) || (step < 0.0 && next_blend <= 0.0));
                *track.playing = !target_finished;
            }
            return;
        }
        // Out-of-range target clip: cancel the fade and fall through so the source can finish.
        *track.blend = 0.0;
        *track.blend_time = 0.0;
        *track.blend_duration = 0.0;
    }

    if source_finished {
        *track.playing = false;
    }
    if *track.blend > 0.0
        && let Some(other) = durations.nth(*track.blend_clip as usize)
    {
        *track.blend_time = clip_time(*track.blend_time + step, other, looping);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_wrap_or_stop() {
        let durations = [2.0, 0.5].into_iter();
        let mut p = AnimationPlayer { time: 1.5, blend: 0.5, blend_clip: 1, blend_time: 0.4, ..Default::default() };
        advance_player(&mut p, 1.0, durations.clone());
        assert_eq!((p.time, p.playing), (0.5, 1));
        assert!((p.blend_time - 0.4).abs() < 1e-6, "{}", p.blend_time);
        let mut p = AnimationPlayer { time: 1.5, looping: 0, ..Default::default() };
        advance_player(&mut p, 1.0, durations.clone());
        assert_eq!((p.time, p.playing), (2.0, 0));
        let mut p = AnimationPlayer { time: 0.25, speed: -1.0, ..Default::default() };
        advance_player(&mut p, 0.5, durations.clone());
        assert_eq!(p.time, 1.75);
        let mut p = AnimationPlayer { clip: 7, time: 0.25, ..Default::default() };
        advance_player(&mut p, 0.5, durations.clone());
        assert_eq!((p.time, p.playing), (0.25, 1), "unknown clip");
        let mut p = AnimationPlayer { speed: f32::NAN, time: 1.0, ..Default::default() };
        advance_player(&mut p, 0.5, durations);
        assert_eq!(p.time, 1.0);
    }

    #[test]
    fn crossfade_uses_real_delta_and_promotes_even_when_source_ends() {
        let durations = [0.2, 2.0].into_iter();
        let mut p = AnimationPlayer { time: 0.1, looping: 0, speed: 2.0, ..Default::default() };
        p.crossfade_to(1, 0.4, true);
        assert!(p.is_crossfading());
        advance_player(&mut p, 0.2, durations.clone());
        // Source finished (0.1 + 0.4 >= 0.2), yet fade stays active and advances blend by real delta.
        assert_eq!((p.playing, p.blend_clip, p.blend_looping), (1, 1, 1));
        assert!((p.blend - 0.5).abs() < 1e-6, "{}", p.blend);
        assert!((p.blend_time - 0.4).abs() < 1e-6, "{}", p.blend_time);
        // Calling crossfade_to the same target is idempotent.
        p.crossfade_to(1, 1.0, false);
        assert!((p.blend - 0.5).abs() < 1e-6);
        assert!((p.blend_duration - 0.4).abs() < 1e-6);
        advance_player(&mut p, 0.2, durations.clone());
        assert!(!p.is_crossfading());
        assert_eq!((p.clip, p.looping, p.blend, p.blend_time), (1, 1, 0.0, 0.0));
        assert!((p.time - 0.8).abs() < 1e-6, "{}", p.time);

        // Layer crossfade follows the same contract.
        let mut l = AnimationLayer { clip: 0, time: 0.0, ..Default::default() };
        l.crossfade_to(1, 0.5, false);
        advance_layer(&mut l, 0.25, durations.clone());
        assert!((l.blend - 0.5).abs() < 1e-6);
        advance_layer(&mut l, 0.25, durations);
        assert_eq!((l.clip, l.looping, l.blend, l.blend_duration), (1, false, 0.0, 0.0));
    }

    #[test]
    fn crossfade_redirect_and_snap_edge_cases() {
        let mut p = AnimationPlayer { clip: 0, time: 0.3, ..Default::default() };
        p.crossfade_to(1, 0.4, true);
        p.blend = 0.25;
        p.blend_time = 0.1;
        // Before halfway: keep clip 0 as source.
        p.crossfade_to(2, 0.5, false);
        assert_eq!((p.clip, p.blend_clip, p.blend, p.blend_time), (0, 2, 0.0, 0.0));
        // At or past halfway: promote clip 2 first.
        p.blend = 0.5;
        p.blend_time = 0.2;
        p.crossfade_to(1, 0.3, true);
        assert_eq!((p.clip, p.time, p.looping, p.blend_clip, p.blend), (2, 0.2, 0, 1, 0.0));
        // Zero and NaN durations snap immediately.
        p.crossfade_to(0, 0.0, false);
        assert_eq!((p.clip, p.time, p.looping, p.blend, p.blend_duration), (0, 0.0, 0, 0.0, 0.0));
        p.crossfade_to(2, f32::NAN, true);
        assert_eq!((p.clip, p.time, p.looping, p.blend, p.blend_duration), (2, 0.0, 1, 0.0, 0.0));
    }

    #[test]
    fn crossfade_handles_invalid_clips_and_resumes_when_paused() {
        let durations = [0.2, 2.0].into_iter();

        // Invalid `blend_clip` clears crossfade and lets a one-shot source finish.
        let mut p = AnimationPlayer { clip: 0, time: 0.1, looping: 0, ..Default::default() };
        p.crossfade_to(99, 0.3, true);
        advance_player(&mut p, 0.25, durations.clone());
        assert!(!p.is_crossfading());
        assert_eq!((p.clip, p.blend, p.blend_time, p.playing), (0, 0.0, 0.0, 0));
        assert!((p.time - 0.2).abs() < 1e-6, "{}", p.time);

        // Invalid source `clip` with valid `blend_clip` promotes the target instead of sticking.
        let mut p = AnimationPlayer { clip: 5, time: 0.3, looping: 0, ..Default::default() };
        p.crossfade_to(1, 0.3, true);
        advance_player(&mut p, 0.1, durations.clone());
        assert!(!p.is_crossfading());
        assert_eq!((p.clip, p.looping, p.playing, p.blend, p.blend_time), (1, 1, 1, 0.0, 0.0));
        assert!((p.time - 0.1).abs() < 1e-6, "{}", p.time);

        // Both clips invalid when clips exist clears the stuck fade without altering source state.
        let mut p = AnimationPlayer { clip: 5, time: 0.3, looping: 1, ..Default::default() };
        p.crossfade_to(99, 0.3, true);
        advance_player(&mut p, 0.1, durations.clone());
        assert!(!p.is_crossfading());
        assert_eq!((p.clip, p.blend, p.blend_time, p.playing), (5, 0.0, 0.0, 1));
        assert!((p.time - 0.3).abs() < 1e-6, "{}", p.time);

        // Empty clip list (model still loading) keeps the pending crossfade intact.
        let mut p = AnimationPlayer { clip: 0, time: 0.1, ..Default::default() };
        p.crossfade_to(1, 0.3, true);
        advance_player(&mut p, 0.1, std::iter::empty());
        assert!(p.is_crossfading());
        assert_eq!((p.clip, p.blend_clip, p.blend), (0, 1, 0.0));
        assert!((p.time - 0.1).abs() < 1e-6, "{}", p.time);

        // Calling `crossfade_to` with the active target while paused resumes playback.
        let mut p = AnimationPlayer { clip: 0, time: 0.1, ..Default::default() };
        p.crossfade_to(1, 0.4, true);
        p.blend = 0.25;
        p.playing = 0;
        p.crossfade_to(1, 1.0, false);
        assert_eq!(p.playing, 1);
        assert!((p.blend - 0.25).abs() < 1e-6);
        assert!((p.blend_duration - 0.4).abs() < 1e-6);

        let mut l = AnimationLayer { clip: 0, time: 0.1, ..Default::default() };
        l.crossfade_to(1, 0.4, true);
        l.blend = 0.25;
        l.playing = false;
        l.crossfade_to(1, 1.0, false);
        assert!(l.playing);
        assert!((l.blend - 0.25).abs() < 1e-6);
        assert!((l.blend_duration - 0.4).abs() < 1e-6);

        // Layer invalid source/target follow the same contract.
        let mut l = AnimationLayer { clip: 0, time: 0.1, looping: false, ..Default::default() };
        l.crossfade_to(99, 0.3, true);
        advance_layer(&mut l, 0.25, durations.clone());
        assert!(!l.is_crossfading());
        assert!(!l.playing);
        let mut l = AnimationLayer { clip: 5, time: 0.3, ..Default::default() };
        l.crossfade_to(1, 0.3, false);
        advance_layer(&mut l, 0.1, durations);
        assert!(!l.is_crossfading());
        assert_eq!((l.clip, l.looping, l.playing), (1, false, true));
    }
}
