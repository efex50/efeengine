//! The name tags over the players. They belong to the scene, so they are world-space text.

use efeengine_core::prelude::*;
use efeengine_multiplayer::ClientSession;
use efeengine_world_ui::Text2D;

use crate::client::ZOOM;
use crate::hud::Board;
use crate::{Input, Player};

pub const TAG_SIZE: f32 = 14.0;
/// How far above its player a name tag sits.
pub const TAG_LIFT: f32 = 24.0;

/// Name the players, leaving out tags that would cover the leaderboard or a tag already placed:
/// the own player's first, then by slot.
pub fn name_tags(cx: &mut Ctx<'_>) {
    let avatar = cx.resources.get::<ClientSession<Input>>().and_then(|s| s.avatar());
    // screen pixels (logical) per world unit
    let scale = (cx.window.scale_factor as f32).max(0.01);
    let (camera, zoom) = cx.world.query::<(&Camera, &Transform)>().iter().next().map_or((Vec2::ZERO, ZOOM), |(c, t)| (t.position, c.zoom));
    let zoom = zoom / scale;
    let (width, height) = cx.window.logical_size();
    let middle = vec2(width, height) / 2.0;
    let board = cx.resources.get::<Board>().and_then(|b| b.covers());

    let mut tags: Vec<(bool, u32, Entity, String, Vec2)> = cx
        .world
        .query::<(Entity, &Player, &Transform)>()
        .iter()
        .map(|(e, p, t)| {
            let from_camera = t.position - camera;
            let at = middle + vec2(from_camera.x, -from_camera.y) * zoom - vec2(0.0, TAG_LIFT);
            (Some(e) != avatar, p.slot, e, p.display_name(), at)
        })
        .collect();
    tags.sort_by_key(|t| (t.0, t.1));
    let mut placed: Vec<(Vec2, f32)> = Vec::new();
    for (_, _, entity, name, at) in tags {
        // about the width of the bold face
        let width = name.len() as f32 * TAG_SIZE * 0.6;
        let under_board = board.is_some_and(|(left, bottom)| at.x + width / 2.0 > left && at.y - TAG_SIZE / 2.0 < bottom);
        let free =
            !under_board && placed.iter().all(|&(other, w)| (other.x - at.x).abs() * 2.0 > width + w || (other.y - at.y).abs() > TAG_SIZE);
        if free {
            placed.push((at, width));
        }
        if let Ok(mut text) = cx.world.get::<&mut Text2D>(entity) {
            text.text = if free { name } else { String::new() };
        }
    }
}
