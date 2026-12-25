//! Advances every [`AnimationPlayer`] by the frame's time step, which a capture fixes.

use efeengine_core::prelude::*;

use crate::assets::Assets3D;
use crate::components::AnimationPlayer;
use crate::prepare::clip_time;

/// Runs in `PostUpdate`, so that what the game set in `Update` is what moves.
pub(super) fn advance_animations(cx: &mut Ctx<'_>) {
    let delta = cx.time.delta();
    let Some(assets) = cx.resources.get::<Assets3D>() else { return };
    for (player, mesh) in &mut cx.world.query::<(&mut AnimationPlayer, &MeshHandle)>() {
        if player.playing != 0 {
            advance(player, delta, assets.clips(*mesh).iter().map(|c| c.duration));
        }
    }
}

/// One step of `delta` seconds; `durations` are the model's clips.
fn advance(player: &mut AnimationPlayer, delta: f32, mut durations: impl Iterator<Item = f32> + Clone) {
    let step = delta * player.speed;
    if !step.is_finite() {
        return;
    }
    let looping = player.looping != 0;
    // a model that is still loading keeps the time it was given
    let Some(duration) = durations.clone().nth(player.clip as usize) else { return };
    let next = player.time + step;
    player.time = clip_time(next, duration, looping);
    if !looping && ((step > 0.0 && next >= duration) || (step < 0.0 && next <= 0.0)) {
        player.playing = 0;
    }
    if player.blend > 0.0
        && let Some(other) = durations.nth(player.blend_clip as usize)
    {
        player.blend_time = clip_time(player.blend_time + step, other, looping);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_wrap_or_stop() {
        let durations = [2.0, 0.5].into_iter();
        let mut p = AnimationPlayer { time: 1.5, blend: 0.5, blend_clip: 1, blend_time: 0.4, ..Default::default() };
        advance(&mut p, 1.0, durations.clone());
        assert_eq!((p.time, p.playing), (0.5, 1));
        assert!((p.blend_time - 0.4).abs() < 1e-6, "{}", p.blend_time);
        let mut p = AnimationPlayer { time: 1.5, looping: 0, ..Default::default() };
        advance(&mut p, 1.0, durations.clone());
        assert_eq!((p.time, p.playing), (2.0, 0));
        let mut p = AnimationPlayer { time: 0.25, speed: -1.0, ..Default::default() };
        advance(&mut p, 0.5, durations.clone());
        assert_eq!(p.time, 1.75);
        let mut p = AnimationPlayer { clip: 7, time: 0.25, ..Default::default() };
        advance(&mut p, 0.5, durations.clone());
        assert_eq!((p.time, p.playing), (0.25, 1), "unknown clip");
        let mut p = AnimationPlayer { speed: f32::NAN, time: 1.0, ..Default::default() };
        advance(&mut p, 0.5, durations);
        assert_eq!(p.time, 1.0);
    }
}
