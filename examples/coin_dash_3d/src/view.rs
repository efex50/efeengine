//! The entities that show the game: walkers with their clips, the coins and the camera.

use std::collections::HashMap;

use efeengine_core::glam::Quat;
use efeengine_core::prelude::*;
use efeengine_render3d::AnimationPlayer;

use crate::camera;
use crate::look::{ENEMY_WALK, Look, PLAYER_IDLE, PLAYER_RUN};
use crate::rules::Sim;
use crate::session::Session;

// The speeds, in m/s, at which the clips play at their own pace.
pub const PLAYER_RUN_FIT_SPEED: f32 = 4.6;
pub const ENEMY_WALK_FIT_SPEED: f32 = 1.8;
/// Slower than this the player stands.
const MOVING: f32 = 0.5;
const BLEND_SECONDS: f32 = 0.15;
const COIN_HEIGHT: f32 = 0.55;
/// Seconds between the changes of a blinking player.
const BLINK: f32 = 0.08;
const SHAKE_METRES: f32 = 0.35;
/// Seconds a hit shakes the camera.
pub const SHAKE: f32 = 0.35;

/// Resource.
pub struct View {
    pub player: Entity,
    pub enemies: [Entity; 3],
    pub coins: HashMap<u32, Entity>,
    pub camera: Entity,
    /// The 2D camera of the labels and the stick.
    pub overlay: Entity,
    pub target: Vec2,
}

/// The transform of something standing at `at` on the ground, turned by `yaw`.
fn standing(at: Vec2, height: f32, yaw: f32) -> Transform3D {
    let mut t = Transform3D::from_position(vec3(at.x, height, at.y));
    t.set_rotation(Quat::from_rotation_y(yaw));
    t
}

/// Cross-fade the player toward `wanted`; the engine mixes, this ramps.
pub fn blend_to(player: &mut AnimationPlayer, wanted: u32, dt: f32) {
    let step = dt / BLEND_SECONDS;
    if player.blend <= 0.0 {
        if player.clip != wanted {
            (player.blend_clip, player.blend_time, player.blend) = (wanted, 0.0, step.min(0.99));
        }
    } else if player.blend_clip == wanted {
        player.blend += step;
        if player.blend >= 1.0 {
            (player.clip, player.time, player.blend) = (wanted, player.blend_time, 0.0);
        }
    } else {
        player.blend = (player.blend - step).max(0.0);
    }
}

pub(crate) fn setup(engine: &mut Engine, look: Look, sim: &Sim) {
    let world = engine.world_mut();
    let player = world.spawn((look.player, Transform3D::default(), AnimationPlayer::default(), Visibility::VISIBLE));
    let enemies = sim.enemies.map(|e| {
        let player = AnimationPlayer { clip: ENEMY_WALK, ..AnimationPlayer::default() };
        world.spawn((look.enemy, standing(e.pos(), 0.0, e.yaw), player))
    });
    let (eye, rotation) = camera::pose(Vec2::ZERO, 16.0 / 9.0);
    let mut at = Transform3D::from_position(eye);
    at.set_rotation(rotation);
    let lens = Camera { near: 0.5, far: 150.0, fov_y: camera::FOV, ..Camera::perspective_3d() };
    let camera = world.spawn((lens, at));
    let overlay = world.spawn((Camera::new_2d(), Transform::default()));
    engine.insert_resource(View { player, enemies, coins: HashMap::new(), camera, overlay, target: Vec2::ZERO });
}

/// Mirror the game into the world.
pub(crate) fn sync(cx: &mut Ctx<'_>) {
    let Some(look) = cx.resources.get::<Look>().map(|l| *l) else { return };
    let Some(session) = cx.resources.get::<Session>() else { return };
    let (sim, playing, shake) = (session.sim.clone(), session.playing(), session.shake);
    drop(session);
    let (time, dt) = (cx.time.elapsed() as f32, cx.time.delta());
    let size = vec2(cx.window.size.0 as f32, cx.window.size.1 as f32);
    let aspect = if size.y > 0.0 { size.x / size.y } else { 1.0 };
    let scale = (cx.window.scale_factor as f32).max(0.01);
    let Some(view) = cx.resources.get_mut::<View>() else { return };
    let world = &mut cx.world;

    let speed = sim.player.vel.length();
    if let Ok((t, anim, visible)) = world.query_one_mut::<(&mut Transform3D, &mut AnimationPlayer, &mut Visibility)>(view.player) {
        *t = standing(sim.player.pos, 0.0, sim.player.yaw);
        visible.visible = u32::from(sim.immune <= 0.0 || ((sim.immune / BLINK) as u32).is_multiple_of(2));
        anim.playing = u32::from(playing);
        if playing {
            blend_to(anim, if speed > MOVING { PLAYER_RUN } else { PLAYER_IDLE }, dt);
        }
        let running = anim.clip == PLAYER_RUN || (anim.blend > 0.0 && anim.blend_clip == PLAYER_RUN);
        anim.speed = if running { (speed / PLAYER_RUN_FIT_SPEED).clamp(0.4, 1.4) } else { 1.0 };
    }
    for (enemy, &entity) in sim.enemies.iter().zip(&view.enemies) {
        if let Ok((t, anim)) = world.query_one_mut::<(&mut Transform3D, &mut AnimationPlayer)>(entity) {
            *t = standing(enemy.pos(), 0.0, enemy.yaw);
            anim.playing = u32::from(playing);
            anim.speed = (enemy.speed.abs() / ENEMY_WALK_FIT_SPEED).max(0.4);
        }
    }

    view.coins.retain(|id, entity| {
        let keep = sim.coins.iter().any(|c| c.id == *id);
        if !keep {
            let _ = world.despawn(*entity);
        }
        keep
    });
    for coin in &sim.coins {
        let entity = *view.coins.entry(coin.id).or_insert_with(|| world.spawn((look.coin, Transform3D::default())));
        let turn = coin.phase * std::f32::consts::TAU;
        let height = COIN_HEIGHT + (time * 3.0 + turn).sin() * 0.08;
        if let Ok(mut t) = world.get::<&mut Transform3D>(entity) {
            *t = standing(coin.pos, height, time * 2.5 + turn);
        }
    }

    // the menu looks at the start from where the game will begin
    let wanted = camera::target_for(sim.player.pos, aspect);
    view.target = camera::follow(view.target, wanted, dt);
    let (mut eye, rotation) = camera::pose(view.target, aspect);
    if shake > 0.0 {
        let strength = SHAKE_METRES * shake / SHAKE;
        eye += vec3((time * 61.0).sin(), (time * 47.0).cos(), 0.0) * strength;
    }
    if let Ok(mut t) = world.get::<&mut Transform3D>(view.camera) {
        t.position = eye.to_array();
        t.set_rotation(rotation);
    }
    if let Ok(mut c) = world.get::<&mut Camera>(view.overlay) {
        c.zoom = scale;
    }
}
