//! The screen-space HUD, built with `efeengine-ui` (HTML in the browser, iced or the fallback
//! backend natively): the leaderboard, the status line and the connection message.
//!
//! [`update_hud`] writes [`Board`], [`Status`] and [`Message`] only when they differ, and each
//! view runs only when its resource changed. Sizes are logical pixels.

use efeengine_core::ecs::PluginError;
use efeengine_core::prelude::*;
use efeengine_multiplayer::{ClientSession, ClientStatus, client_system};
use efeengine_ui::view::*;
use efeengine_ui::{Align, Color, Justify, Layer, Size, TextAlign, UiPlugin, column, row};

use crate::client::{Retry, Seen, Settings, message};
use crate::{Input, Player};

/// Seconds between two updates of the status line: it is for reading.
const STATUS_EVERY: f64 = 0.25;
const INSET: f32 = 8.0;
/// The web page has its fullscreen button in the same corner, 10 px from the top and 36 px high.
const INSET_TOP: f32 = if cfg!(target_family = "wasm") { 10.0 + 36.0 + INSET } else { INSET };
const GAP: f32 = 1.0;
const PAD: f32 = 6.0;
const COLUMN_GAP: f32 = 4.0;
const MESSAGE_WIDTH: f32 = 440.0;

const OFFLINE: &str = "This game needs a connection, and its server cannot be reached.";

const TEXT: Color = Color::rgba(0.92, 0.94, 0.96, 1.0);
const OWN_TEXT: Color = Color::rgba(1.0, 0.9, 0.35, 1.0);
const OWN_BACK: Color = Color::rgba(1.0, 0.85, 0.2, 0.25);
const BACK: Color = Color::rgba(0.02, 0.03, 0.06, 0.62);

/// The HUD's sizes for a window of some size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Look {
    size: f32,
    /// Rows of the leaderboard, not counting the own one below them.
    rows: usize,
    window: (f32, f32),
}

impl Look {
    pub(crate) fn of(window: (f32, f32)) -> Self {
        let (width, height) = window;
        let (size, rows) = if height < 320.0 {
            (11.0, 5)
        } else if height < 600.0 || width < 900.0 {
            (11.0, 8)
        } else {
            (15.0, 8)
        };
        Self { size, rows, window }
    }

    /// Widths of the rank, name and score columns.
    fn columns(self) -> [f32; 3] {
        [1.75, 7.6, 1.75].map(|em| (self.size * em).round())
    }

    fn row_width(self) -> f32 {
        self.columns().iter().sum::<f32>() + 2.0 * COLUMN_GAP
    }

    fn line(self) -> f32 {
        self.size * 1.3
    }
}

/// A player's line on the leaderboard.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Standing {
    rank: usize,
    name: String,
    score: u32,
    own: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Board {
    players: usize,
    top: Vec<Standing>,
    /// The own line, when it is not among `top`.
    own: Option<Standing>,
    look: Look,
}

impl Board {
    fn new(players: Vec<(u32, String, u32)>, own: Option<u32>, look: Look) -> Self {
        let count = players.len();
        let (top, own) = standings(players, own, look.rows);
        Self { players: count, top, own, look }
    }

    /// Width and height on screen; `None` while there is nothing to show.
    fn size(&self) -> Option<Vec2> {
        if self.players == 0 {
            return None;
        }
        let lines = 1 + self.top.len() + usize::from(self.own.is_some());
        let divider = if self.own.is_some() { 1.0 + GAP } else { 0.0 };
        let height = 2.0 * PAD + lines as f32 * (self.look.line() + GAP) - GAP + divider;
        Some(vec2(self.look.row_width() + 2.0 * PAD, height))
    }

    /// The area covered, as its left and bottom edges from the window's top left corner.
    pub(crate) fn covers(&self) -> Option<(f32, f32)> {
        self.size().map(|size| (self.look.window.0 - INSET - size.x, INSET_TOP + size.y))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Status {
    line: String,
    size: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Message {
    text: String,
    /// The connection failed and is retried: say so and offer to try now.
    offline: bool,
    width: f32,
    size: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum HudMsg {
    Retry,
}

/// The best `rows` by score (ties by slot), and the own line when it is not among them.
/// `players` is `(slot, name, score)`.
fn standings(mut players: Vec<(u32, String, u32)>, own: Option<u32>, rows: usize) -> (Vec<Standing>, Option<Standing>) {
    players.sort_by_key(|p| (std::cmp::Reverse(p.2), p.0));
    let mut all =
        players.into_iter().enumerate().map(|(i, (slot, name, score))| Standing { rank: i + 1, name, score, own: Some(slot) == own });
    let top: Vec<Standing> = all.by_ref().take(rows).collect();
    (top, all.find(|s| s.own))
}

/// As wide as it may be without reaching under a leaderboard of the given size.
fn message_width(look: Look, board: Option<Vec2>) -> f32 {
    let side = board.map_or(INSET, |size| size.x + 2.0 * INSET);
    (look.window.0 - 2.0 * side).clamp(160.0, MESSAGE_WIDTH)
}

fn board_row(look: Look, key: String, standing: &Standing) -> El<HudMsg> {
    let color = if standing.own { OWN_TEXT } else { TEXT };
    let cell = |value: String, width: f32| text(value).width(Size::Px(width)).font_size(look.size).bold(true).text_color(color);
    let [rank, name, score] = look.columns();
    let line = row![
        cell(format!("{}.", standing.rank), rank),
        cell(standing.name.clone(), name),
        cell(standing.score.to_string(), score).text_align(TextAlign::End),
    ]
    .gap(COLUMN_GAP)
    .key(key)
    .class("hud-row");
    if standing.own { line.class("hud-own").background(OWN_BACK) } else { line }
}

fn board_view(board: &Board) -> El<HudMsg> {
    if board.players == 0 {
        return column().key("board");
    }
    let look = board.look;
    let title = format!("{} player{}", board.players, if board.players == 1 { "" } else { "s" });
    let mut list = column()
        .key("list")
        .class("hud-list")
        .gap(GAP)
        .children(board.top.iter().enumerate().map(|(i, standing)| board_row(look, format!("row{i}"), standing)));
    if let Some(standing) = &board.own {
        let divider = container().key("divider").class("hud-divider").width(Size::Px(look.row_width())).height(Size::Px(1.0));
        list = list.child(divider.background(Color::rgba(1.0, 1.0, 1.0, 0.3))).child(board_row(look, "own".into(), standing));
    }
    column![text(title).key("title").font_size(look.size).bold(true).text_color(TEXT), list]
        .key("board")
        .class("hud-board")
        .class("hud-pass")
        .gap(GAP)
        .padding(PAD)
        .background(BACK)
}

/// A full-window box that puts its child at the bottom or in the middle and takes no input.
fn placed(justify: Justify, child: El<HudMsg>) -> El<HudMsg> {
    container().width(Size::Fill).height(Size::Fill).align(Align::Center).justify(justify).child(child)
}

fn status_view(status: &Status) -> El<HudMsg> {
    let line = text(status.line.clone())
        .key("status")
        .class("hud-status")
        .class("hud-pass")
        .font_size(status.size)
        .bold(true)
        .text_color(TEXT)
        .background(BACK)
        .padding((6.0, 0.0));
    placed(Justify::End, line)
}

fn message_view(message: &Message) -> El<HudMsg> {
    let width = message.width;
    let line = |key: &str, value: &str, size: f32| {
        text(value).key(key).width(Size::Px(width - 4.0 * PAD)).font_size(size).bold(true).text_color(TEXT).text_align(TextAlign::Center)
    };
    // The box for screen readers is there even while empty, so that they notice what appears in it.
    let mut said = column().key("live").class("hud-live").gap(4.0).align(Align::Center);
    if !message.text.is_empty() {
        said = said.child(line("text", &message.text, message.size));
        if message.offline {
            said = said.child(line("hint", "Retrying every few seconds.", message.size * 0.75));
        }
    }
    let mut panel = column![said].key("panel").class("hud-pass").gap(8.0).align(Align::Center);
    if !message.text.is_empty() {
        panel = panel.padding(2.0 * PAD).background(BACK);
    }
    if message.offline {
        panel = panel.child(
            button("Retry now")
                .key("retry")
                .class("hud-retry")
                .font_size(message.size)
                .bold(true)
                .padding((18.0, 6.0))
                .on_click(HudMsg::Retry),
        );
    }
    placed(Justify::Center, panel)
}

pub(crate) fn setup(engine: &mut Engine) -> Result<(), String> {
    let added = |e: PluginError| e.to_string();
    engine.add_plugin(UiPlugin::new()).map_err(added)?;
    let board = UiView::new("hud-board", board_view).layer(Layer::top_right(1).offset(INSET, INSET_TOP)).when(changed::<Board>());
    engine.add_plugin(board).map_err(added)?;
    engine.add_plugin(UiView::new("hud-status", status_view).layer(Layer::fill(0)).when(changed::<Status>())).map_err(added)?;
    engine.add_plugin(UiView::new("hud-message", message_view).layer(Layer::fill(2)).when(changed::<Message>())).map_err(added)?;
    Ok(())
}

/// The measured round trip ([`ClientSession::round_trip`]), once there is one.
fn ping_text(session: &ClientSession<Input>) -> String {
    session.round_trip().map_or_else(|| "-".to_owned(), |t| format!("{} ms", t.as_millis()))
}

/// Insert `value` unless it is what is there already, which would rebuild its view.
fn publish<T: PartialEq + Send + Sync + 'static>(cx: &mut Ctx<'_>, value: T) {
    if cx.resources.get::<T>().is_none_or(|old| *old != value) {
        cx.resources.insert(value);
    }
}

/// When the status line was last written.
struct StatusAt(f64);

#[client_system(stage = PostUpdate)]
pub fn update_hud(cx: &mut Ctx<'_>) {
    let Some((status, tick, corrections, ping, avatar)) =
        cx.resources.get::<ClientSession<Input>>().map(|s| (s.status(), s.tick(), s.stats().corrections, ping_text(&s), s.avatar()))
    else {
        return;
    };
    let look = Look::of(cx.window.logical_size());
    let players = cx.world.query::<&Player>().iter().map(|p| (p.slot, p.display_name(), p.score)).collect();
    let own = avatar.and_then(|e| cx.world.get::<&Player>(e).ok().map(|p| p.slot));
    let board = Board::new(players, own, look);

    let offline =
        cx.resources.get::<Retry>().is_some_and(|r| r.offline) && !matches!(status, ClientStatus::Playing | ClientStatus::Rejected(_));
    let text = if offline {
        OFFLINE.to_owned()
    } else {
        cx.resources
            .get::<Seen>()
            .and_then(|seen| message(status, seen.played, &cx.resources.get::<Settings>()?.address))
            .unwrap_or_default()
    };
    let size = if look.size < 15.0 { 14.0 } else { 22.0 };
    let width = message_width(look, board.size());
    publish(cx, board);
    publish(cx, Message { text, offline, width, size });

    let now = cx.time.elapsed();
    if cx.resources.get::<StatusAt>().is_none_or(|at| now - at.0 >= STATUS_EVERY) {
        cx.resources.insert(StatusAt(now));
        let line = format!("ping {ping}  |  tick {tick}  |  corrections {corrections}");
        publish(cx, Status { line, size: if look.size < 15.0 { 11.0 } else { 16.0 } });
    }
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
        let (top, own) = standings(players(51), Some(0), 8);
        assert_eq!(top.len(), 8);
        assert_eq!(line(&top[0]), (1, "p9", 9, false));
        assert_eq!(line(&top[7]), (8, "p28", 8, false));
        assert_eq!(own.as_ref().map(line), Some((46, "p0", 0, true)));

        let (top, own) = standings(players(2), Some(0), 8);
        assert_eq!(top.iter().map(line).collect::<Vec<_>>(), [(1, "p1", 1, false), (2, "p0", 0, true)]);
        assert_eq!(own, None);
    }

    #[test]
    fn a_full_board_leaves_the_middle_and_the_bottom_of_any_window_free() {
        for window in [(960.0, 680.0), (800.0, 360.0), (480.0, 270.0)] {
            let board = Board::new(players(51), Some(0), Look::of(window));
            let (left, bottom) = board.covers().unwrap();
            // 46 px of the page's fullscreen button are kept free above it in the browser
            let below = bottom - INSET_TOP + 54.0;
            assert!(left > window.0 / 2.0 + 60.0 && below < window.1 * 0.85, "{window:?}: {left} {below}");
            let message = message_width(board.look, board.size());
            assert!((window.0 + message) / 2.0 <= left || message <= 160.0, "{window:?}: the message is under the board");
        }
    }

    #[test]
    fn an_empty_arena_has_no_board() {
        assert_eq!(Board::new(Vec::new(), None, Look::of((960.0, 680.0))).covers(), None);
    }
}
