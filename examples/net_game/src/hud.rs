//! What is drawn over the arena: the leaderboard, the name tags, the status line and the
//! connection message. Sizes are logical pixels, so they do not change with the zoom.

use efeengine_core::prelude::*;
use efeengine_multiplayer::{ClientSession, ClientStatus, client_system};
use efeengine_world_ui::{Anchor2D, Container2D, Rect2D, Text2D};

use crate::client::{Retry, Seen, Settings, ZOOM, message};
use crate::{HALF, Input, Player};

pub const TAG_SIZE: f32 = 14.0;
/// How far above its player a name tag sits.
pub const TAG_LIFT: f32 = 24.0;
/// Rows of the leaderboard, not counting the own one below them.
const ROWS: usize = 8;
const SIZE: f32 = 15.0;
/// The height of a line of text of [`SIZE`].
const LINE: f32 = SIZE * 1.3;
const GAP: f32 = 2.0;
const PAD: f32 = 8.0;
/// Widths of the rank, name and score columns and the space between them.
const COLUMNS: [f32; 3] = [28.0, 124.0, 28.0];
const COLUMN_GAP: f32 = 6.0;
const ROW_WIDTH: f32 = COLUMNS[0] + COLUMNS[1] + COLUMNS[2] + 2.0 * COLUMN_GAP;
const WIDTH: f32 = ROW_WIDTH + 2.0 * PAD;
const INSET: f32 = 8.0;
/// The web page has its fullscreen button in the same corner, 10 px from the top and 36 px high.
const INSET_TOP: f32 = if cfg!(target_family = "wasm") { 10.0 + 36.0 + INSET } else { INSET };

const OFFLINE: &str = "This game needs a connection, and its server cannot be reached.";

const TEXT: [f32; 4] = [0.92, 0.94, 0.96, 1.0];
const OWN_TEXT: [f32; 4] = [1.0, 0.9, 0.35, 1.0];
const OWN_BACK: [f32; 4] = [1.0, 0.85, 0.2, 0.25];
const BACK: [f32; 4] = [0.02, 0.03, 0.06, 0.62];

#[derive(Clone, Copy)]
struct BoardRow {
    row: Entity,
    texts: [Entity; 3],
}

#[derive(Clone, Copy)]
pub struct Hud {
    board: Entity,
    title: Entity,
    /// The top rows, then the own one.
    rows: [BoardRow; ROWS + 1],
    divider: Entity,
    status: Entity,
    message: Entity,
    hint: Entity,
}

impl Hud {
    pub fn spawn(world: &mut World) -> Self {
        let text = |size: f32| Text2D { size, color: TEXT, bold: true, ..Default::default() };
        let strut = |width: f32, color: [f32; 4], height: f32| Rect2D { size: vec2(width, height), color, ..Default::default() };
        let title = world.spawn((text(SIZE),));
        let rows = std::array::from_fn(|_| {
            let mut texts = [title; 3];
            // a column as wide as its strut, so that the rows line up
            let cells: Vec<Entity> = texts
                .iter_mut()
                .zip(COLUMNS)
                .map(|(t, width)| {
                    *t = world.spawn((text(SIZE),));
                    let strut = world.spawn((strut(width, [0.0; 4], 0.0),));
                    world.spawn((Container2D { children: vec![*t, strut], vertical: true, ..Default::default() },))
                })
                .collect();
            let row = world.spawn((Container2D { children: cells, gap: COLUMN_GAP, ..Default::default() },));
            BoardRow { row, texts }
        });
        let divider = world.spawn((strut(ROW_WIDTH, [1.0, 1.0, 1.0, 0.3], 1.0),));
        let board = world.spawn((Anchor2D::point(HALF), Container2D { vertical: true, gap: GAP, padding: PAD, ..Default::default() }));
        let mut line = |y: f32, size: f32| world.spawn((Anchor2D::point(vec2(0.0, y)), text(size)));
        Self { board, title, rows, divider, status: line(-HALF.y - 10.0, 16.0), message: line(10.0, 22.0), hint: line(-20.0, 16.0) }
    }
}

/// A player's line on the leaderboard.
#[derive(Debug, Clone, PartialEq)]
struct Standing {
    rank: usize,
    name: String,
    score: u32,
    own: bool,
}

/// The best [`ROWS`] by score (ties by slot), and the own line when it is not among them.
/// `players` is `(slot, name, score)`.
fn standings(mut players: Vec<(u32, String, u32)>, own: Option<u32>) -> (Vec<Standing>, Option<Standing>) {
    players.sort_by_key(|p| (std::cmp::Reverse(p.2), p.0));
    let mut all =
        players.into_iter().enumerate().map(|(i, (slot, name, score))| Standing { rank: i + 1, name, score, own: Some(slot) == own });
    let top: Vec<Standing> = all.by_ref().take(ROWS).collect();
    (top, all.find(|s| s.own))
}

fn board_height(players: usize, extra: bool) -> f32 {
    let lines = 1 + players.min(ROWS) + usize::from(extra);
    let divider = if extra { 1.0 + GAP } else { 0.0 };
    2.0 * PAD + lines as f32 * (LINE + GAP) - GAP + divider
}

fn everyone(world: &World) -> Vec<(u32, String, u32)> {
    world.query::<&Player>().iter().map(|p| (p.slot, p.display_name(), p.score)).collect()
}

fn avatar(cx: &Ctx<'_>) -> Option<Entity> {
    cx.resources.get::<ClientSession<Input>>().and_then(|s| s.avatar())
}

/// Screen pixels (logical) per world unit.
fn pixels_per_unit(cx: &Ctx<'_>) -> f32 {
    let zoom = cx.world.query::<&Camera>().iter().next().map_or(ZOOM, |c| c.zoom);
    zoom / (cx.window.scale_factor as f32).max(0.01)
}

/// Name the players, leaving out tags that would cover the leaderboard or a tag already placed:
/// the own player's first, then by slot.
pub fn name_tags(cx: &mut Ctx<'_>) {
    let avatar = avatar(cx);
    let zoom = pixels_per_unit(cx);
    let own = avatar.and_then(|e| cx.world.get::<&Player>(e).ok().map(|p| p.slot));
    let players = everyone(cx.world);
    let count = players.len();
    let height = board_height(count, standings(players, own).1.is_some());
    // screen coordinates around the world's origin, y down
    let corner = vec2(HALF.x, -HALF.y) * zoom;
    let board_left = corner.x - INSET - WIDTH;
    let board_bottom = corner.y + INSET_TOP + height;

    let mut tags: Vec<(bool, u32, Entity, String, Vec2)> = cx
        .world
        .query::<(Entity, &Player, &Transform)>()
        .iter()
        .map(|(e, p, t)| {
            let at = vec2(t.position.x, -t.position.y) * zoom - vec2(0.0, TAG_LIFT);
            (Some(e) != avatar, p.slot, e, p.display_name(), at)
        })
        .collect();
    tags.sort_by_key(|t| (t.0, t.1));
    let mut placed: Vec<(Vec2, f32)> = Vec::new();
    for (_, _, entity, name, at) in tags {
        // about the width of the bold face
        let width = name.len() as f32 * TAG_SIZE * 0.6;
        let under_board = at.x + width / 2.0 > board_left && at.y - TAG_SIZE / 2.0 < board_bottom;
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

/// The round trip, estimated from how far the client runs ahead of the newest server state it
/// has: that is the round trip plus the two ticks of margin it keeps.
fn ping_ms(session: &ClientSession<Input>, dt: f32) -> u32 {
    let lead = session.server_tick().map_or(0, |s| session.tick().wrapping_sub(s) as i32);
    ((lead - 2).max(0) as f32 * dt * 1000.0).round() as u32
}

fn set_text(world: &World, entity: Entity, value: String, color: [f32; 4]) {
    if let Ok(mut t) = world.get::<&mut Text2D>(entity) {
        (t.text, t.color) = (value, color);
    }
}

fn update_board(world: &World, hud: &Hud, own: Option<u32>) {
    let players = everyone(world);
    let count = players.len();
    let (top, extra) = standings(players, own);
    set_text(world, hud.title, format!("{count} player{}", if count == 1 { "" } else { "s" }), TEXT);
    let mut children = vec![hud.title];
    let fill = |slot: &BoardRow, standing: &Standing| {
        let color = if standing.own { OWN_TEXT } else { TEXT };
        let values = [format!("{}.", standing.rank), standing.name.clone(), standing.score.to_string()];
        for (entity, value) in slot.texts.into_iter().zip(values) {
            set_text(world, entity, value, color);
        }
        if let Ok(mut row) = world.get::<&mut Container2D>(slot.row) {
            row.background = standing.own.then_some(OWN_BACK);
        }
        slot.row
    };
    children.extend(hud.rows.iter().zip(&top).map(|(slot, standing)| fill(slot, standing)));
    if let Some(standing) = &extra {
        children.push(hud.divider);
        children.push(fill(&hud.rows[ROWS], standing));
    }
    if count == 0 {
        children.clear();
    }
    let height = board_height(count, extra.is_some());
    if let Ok((anchor, board)) = world.query_one::<(&mut Anchor2D, &mut Container2D)>(hud.board).get() {
        anchor.offset = vec2(-WIDTH / 2.0 - INSET, height / 2.0 + INSET_TOP);
        board.background = (count > 0).then_some(BACK);
        board.children = children;
    }
}

#[client_system(stage = PostUpdate)]
pub fn update_hud(cx: &mut Ctx<'_>) {
    let Some(hud) = cx.resources.get::<Hud>().map(|h| *h) else { return };
    let dt = cx.time.fixed_delta();
    let Some((status, tick, corrections, ping, avatar)) =
        cx.resources.get::<ClientSession<Input>>().map(|s| (s.status(), s.tick(), s.stats().corrections, ping_ms(&s, dt), s.avatar()))
    else {
        return;
    };
    let text = cx.resources.get::<Seen>().and_then(|seen| {
        let address = cx.resources.get::<Settings>()?.address.clone();
        message(status, seen.played, &address)
    });
    let own = avatar.and_then(|e| cx.world.get::<&Player>(e).ok().map(|p| p.slot));
    update_board(cx.world, &hud, own);
    set_text(cx.world, hud.status, format!("ping ~{ping} ms  |  tick {tick}  |  corrections {corrections}"), TEXT);
    let offline = cx.resources.get::<Retry>().is_some_and(|r| r.offline);
    let (text, hint) = if offline && !matches!(status, ClientStatus::Playing | ClientStatus::Rejected(_)) {
        (OFFLINE.to_owned(), "Retrying every few seconds. Tap, click or press Enter to retry now.".to_owned())
    } else {
        (text.unwrap_or_default(), String::new())
    };
    set_text(cx.world, hud.message, text, TEXT);
    set_text(cx.world, hud.hint, hint, TEXT);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn players(count: u32) -> Vec<(u32, String, u32)> {
        (0..count).map(|i| (i, format!("p{i}"), i % 10)).collect()
    }

    fn line(s: &Standing) -> (usize, &str, u32, bool) {
        (s.rank, s.name.as_str(), s.score, s.own)
    }

    #[test]
    fn the_leaderboard_is_the_best_by_score_and_the_own_rank_below() {
        let (top, own) = standings(players(51), Some(0));
        assert_eq!(top.len(), ROWS);
        assert_eq!(line(&top[0]), (1, "p9", 9, false));
        assert_eq!(line(&top[7]), (8, "p28", 8, false));
        assert_eq!(own.as_ref().map(line), Some((46, "p0", 0, true)));

        let (top, own) = standings(players(2), Some(0));
        assert_eq!(top.iter().map(line).collect::<Vec<_>>(), [(1, "p1", 1, false), (2, "p0", 0, true)]);
        assert_eq!(own, None);
    }

    #[test]
    fn the_board_is_about_square_when_full() {
        let ratio = board_height(51, false) / WIDTH;
        assert!((0.8..1.2).contains(&ratio), "{ratio}");
    }
}
