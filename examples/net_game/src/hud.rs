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

use crate::client::{AdmissionDriver, Retry, Seen, Settings, message_with_failure};
use crate::{Input, Player};

/// Seconds between two updates of the status line: it is for reading.
const STATUS_EVERY: f64 = 0.25;
const INSET: f32 = 8.0;
/// The web page has its fullscreen button in the same corner, 10 px from the top and 36 px high.
const INSET_TOP: f32 = if cfg!(target_family = "wasm") { 10.0 + 36.0 + INSET } else { INSET };
const GAP: f32 = 1.0;
const PAD: f32 = 6.0;
const COLUMN_GAP: f32 = 4.0;
/// Total width of the rank, name and score columns in em (gaps excluded).
/// Fits a 10-digit `u32::MAX` score plus rank and a readable name while leaving the middle of the
/// smallest supported window (`480x270`, 11 px font) free.
const ROW_EM: f32 = 13.5;
const ELLIPSIS: char = '\u{2026}';
const ELLIPSIS_EM: f32 = 1.02;
const MESSAGE_WIDTH: f32 = 440.0;
/// Conservative advance width in em for printable ASCII characters and ellipsis (bounds Inter Bold).
fn char_em(c: char) -> f32 {
    match c {
        ELLIPSIS => ELLIPSIS_EM,
        '!' | '\'' | ',' | '.' | ':' | ';' | 'I' | 'i' | 'j' | 'l' => 0.36,
        '(' | ')' | '-' | '/' | '1' | '[' | '\\' | ']' | '^' | '_' | '`' | 'f' | 'r' | 't' | '{' | '|' | '}' => 0.50,
        '%' | '@' | 'M' | 'W' | 'm' | 'w' => 1.05,
        'A' | 'C' | 'D' | 'G' | 'H' | 'K' | 'N' | 'O' | 'Q' | 'U' | 'V' | 'X' | 'Y' => 0.79,
        c if c.is_ascii_graphic() => 0.68,
        _ => 1.05,
    }
}

/// Shortens `name` with an ellipsis so it stays on one line within `max_width` logical pixels on
/// backends without CSS ellipsis (iced and fallback).
fn shorten_name(name: &str, max_width: f32, size: f32) -> String {
    if size <= 0.0 || max_width <= 0.0 {
        return String::new();
    }
    let width_of = |s: &str| s.chars().map(char_em).sum::<f32>() * size;
    if width_of(name) <= max_width {
        return name.to_owned();
    }
    let budget = max_width - ELLIPSIS_EM * size;
    if budget < 0.0 {
        return ELLIPSIS.to_string();
    }
    let mut out = String::new();
    let mut used = 0.0;
    for ch in name.chars() {
        let w = char_em(ch) * size;
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push(ELLIPSIS);
    out
}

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

    fn columns_total(self) -> f32 {
        (self.size * ROW_EM).round()
    }

    /// Widths of the rank, name and score columns for the widest displayed rank and score.
    /// `rank` and `score` reserve what they need first; `name` takes the rest.
    fn columns(self, rank_digits: usize, score_digits: usize) -> [f32; 3] {
        let min_side = (self.size * 1.75).ceil();
        let rank = ((rank_digits as f32 * 0.70 + 0.40) * self.size).ceil().max(min_side);
        let score = ((score_digits as f32 * 0.70 + 0.15) * self.size).ceil().max(min_side);
        let name = (self.columns_total() - rank - score).max(0.0);
        [rank, name, score]
    }

    fn row_width(self) -> f32 {
        self.columns_total() + 2.0 * COLUMN_GAP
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

    fn columns(&self) -> [f32; 3] {
        let max_rank = self.own.as_ref().map_or_else(|| self.top.iter().map(|s| s.rank).max().unwrap_or(1), |s| s.rank);
        let max_score_digits = self.top.iter().chain(self.own.iter()).map(|s| s.score.to_string().len()).max().unwrap_or(1);
        self.look.columns(max_rank.to_string().len(), max_score_digits)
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
    /// Show the "Retry now" button.
    retry: bool,
    /// Retrying runs automatically on a timer (false for explicit admission refusals).
    auto_retry: bool,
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

fn board_row(look: Look, columns: [f32; 3], key: String, standing: &Standing) -> El<HudMsg> {
    let color = if standing.own { OWN_TEXT } else { TEXT };
    let [rank, name_w, score] = columns;
    // In the browser CSS handles single-line ellipsis against the active web font.
    let shown_name = if cfg!(target_family = "wasm") { standing.name.clone() } else { shorten_name(&standing.name, name_w, look.size) };
    let line = row![
        text(format!("{}.", standing.rank)).class("hud-rank").width(Size::Px(rank)).font_size(look.size).bold(true).text_color(color),
        text(shown_name).class("hud-name").width(Size::Fill).font_size(look.size).bold(true).text_color(color),
        text(standing.score.to_string())
            .class("hud-score")
            .width(Size::Px(score))
            .font_size(look.size)
            .bold(true)
            .text_color(color)
            .text_align(TextAlign::End),
    ]
    .width(Size::Px(look.row_width()))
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
    let columns = board.columns();
    let title = format!("{} player{}", board.players, if board.players == 1 { "" } else { "s" });
    let mut list = column()
        .key("list")
        .class("hud-list")
        .gap(GAP)
        .children(board.top.iter().enumerate().map(|(i, standing)| board_row(look, columns, format!("row{i}"), standing)));
    if let Some(standing) = &board.own {
        let divider = container().key("divider").class("hud-divider").width(Size::Px(look.row_width())).height(Size::Px(1.0));
        list = list.child(divider.background(Color::rgba(1.0, 1.0, 1.0, 0.3))).child(board_row(look, columns, "own".into(), standing));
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
        if message.retry {
            let hint = if message.auto_retry { "Retrying every few seconds." } else { "Press Retry now to request a fresh ticket." };
            said = said.child(line("hint", hint, message.size * 0.75));
        }
    }
    let mut panel = column![said].key("panel").class("hud-pass").gap(8.0).align(Align::Center);
    if !message.text.is_empty() {
        panel = panel.padding(2.0 * PAD).background(BACK);
    }
    if message.retry {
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

    let failure = cx.resources.get::<AdmissionDriver>().and_then(|d| d.current_failure());
    let fetching = cx.resources.get::<AdmissionDriver>().is_some_and(|d| d.is_fetching());
    let retry_res = cx.resources.get::<Retry>().map(|r| (r.offline, r.auto_retry));
    let retry = retry_res.is_some_and(|(offline, _)| offline) && !matches!(status, ClientStatus::Playing | ClientStatus::Rejected(_));
    let auto_retry = retry_res.is_some_and(|(_, auto)| auto);
    let text = if retry && auto_retry && failure.is_none() {
        OFFLINE.to_owned()
    } else if retry && let Some(f) = &failure {
        f.message.clone()
    } else {
        cx.resources
            .get::<Seen>()
            .and_then(|seen| {
                message_with_failure(status, seen.played, &cx.resources.get::<Settings>()?.address, failure.as_ref(), fetching)
            })
            .unwrap_or_default()
    };
    let size = if look.size < 15.0 { 14.0 } else { 22.0 };
    let width = message_width(look, board.size());
    publish(cx, board);
    publish(cx, Message { text, retry, auto_retry, width, size });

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

    #[test]
    fn large_scores_and_long_names_stay_inside_the_board_columns() {
        let scores = [0, 99, 12_345, 987_654, u32::MAX];
        let names = ["a", "player1", "WWWWWWWWWWWW", "MMMMMMMMMMMM", "123456789012"];
        for window in [(960.0, 680.0), (800.0, 360.0), (480.0, 270.0)] {
            for &score in &scores {
                let list: Vec<(u32, String, u32)> = (0..120u32)
                    .map(|i| {
                        let s = if i == 0 { score } else { score.saturating_sub(i) };
                        (i, names[i as usize % names.len()].to_owned(), s)
                    })
                    .collect();
                let board = Board::new(list, Some(119), Look::of(window));
                let [rank_w, name_w, score_w] = board.columns();
                assert_eq!(rank_w + name_w + score_w + 2.0 * COLUMN_GAP, board.look.row_width());
                // Score column must hold every digit of the widest displayed score.
                let score_str = score.to_string();
                let max_digit_w = score_str.len() as f32 * 0.68 * board.look.size;
                assert!(score_w >= max_digit_w, "{window:?} score={score}: score_w={score_w} < {max_digit_w}");
                // Name shortens cleanly to stay inside `name_w`.
                for name in names {
                    let shown = shorten_name(name, name_w, board.look.size);
                    let w: f32 = shown.chars().map(char_em).sum::<f32>() * board.look.size;
                    assert!(w <= name_w + 0.01, "{window:?} score={score} name={name:?} shown={shown:?}: {w} > {name_w}");
                    if name.chars().map(char_em).sum::<f32>() * board.look.size > name_w {
                        assert!(shown.ends_with('\u{2026}'), "expected ellipsis for {name:?} in {name_w}px, got {shown:?}");
                    }
                }
                // Board still leaves the middle and bottom of the window free even at u32::MAX.
                let (left, bottom) = board.covers().unwrap();
                let below = bottom - INSET_TOP + 54.0;
                assert!(left > window.0 / 2.0 + 60.0 && below < window.1 * 0.85, "{window:?}: {left} {below}");
            }
        }
    }

    #[cfg(all(feature = "fallback", not(target_arch = "wasm32")))]
    fn board_tree(board: Board) -> Engine {
        let (w, h) = board.look.window;
        let mut engine = Engine::with_config(EngineConfig { size: (w as u32, h as u32), ..EngineConfig::headless() }).unwrap();
        engine.add_plugin(UiPlugin::headless()).unwrap();
        engine.insert_resource(board);
        engine
            .add_plugin(UiView::new("hud-board", board_view).layer(Layer::top_right(1).offset(INSET, INSET_TOP)).when(changed::<Board>()))
            .unwrap();
        engine.run_frames(1, 1.0 / 60.0);
        engine
    }

    #[cfg(all(feature = "fallback", not(target_arch = "wasm32")))]
    fn check_pixels_stay_inside_board(name: &str, size: (u32, u32), rgba: &[u8], board_right: u32, board_bottom: u32) {
        // Any bright pixel to the right of the board panel (background is black) means text overflowed.
        let mut leaked = None;
        for y in 0..board_bottom.min(size.1) {
            for x in board_right..size.0 {
                let i = ((y * size.0 + x) * 4) as usize;
                let max_c = rgba[i].max(rgba[i + 1]).max(rgba[i + 2]);
                if max_c > 40 {
                    leaked = Some((x, y, [rgba[i], rgba[i + 1], rgba[i + 2]]));
                    break;
                }
            }
            if leaked.is_some() {
                break;
            }
        }
        assert!(leaked.is_none(), "{name}: text overflowed past board right edge {board_right}: {leaked:?}");
        // Also confirm score text actually rendered inside the right end of the board.
        let mut right_ink = false;
        let left_check = board_right.saturating_sub(40);
        for y in 0..board_bottom.min(size.1) {
            for x in left_check..board_right {
                let i = ((y * size.0 + x) * 4) as usize;
                if rgba[i] > 180 && rgba[i + 1] > 180 && rgba[i + 2] > 180 {
                    right_ink = true;
                    break;
                }
            }
            if right_ink {
                break;
            }
        }
        assert!(right_ink, "{name}: expected bright score pixels near the right edge of the board");
    }

    #[cfg(all(feature = "fallback", not(target_arch = "wasm32")))]
    #[test]
    fn fallback_and_metrics_keep_u32_max_score_and_long_names_inside_board() {
        use efeengine_ui::text_kit::text::{TextCell, TextSpec, TextSystem};

        let mut text_sys = TextSystem::new(false);
        let mut cell = TextCell::new();
        for window in [(960.0, 680.0), (480.0, 270.0)] {
            let look = Look::of(window);
            let board = Board::new(
                vec![(0, "WWWWWWWWWWWW".into(), u32::MAX), (1, "MMMMMMMMMMMM".into(), 4_044_444_444), (2, "player1".into(), 12_345)],
                Some(0),
                look,
            );
            let [rank_w, name_w, score_w] = board.columns();
            for s in &board.top {
                let shown = shorten_name(&s.name, name_w, look.size);
                for (label, value, avail) in
                    [("rank", format!("{}.", s.rank), rank_w), ("name", shown, name_w), ("score", s.score.to_string(), score_w)]
                {
                    let spec =
                        TextSpec { text: value.clone(), size: look.size, font: None, bold: true, align: TextAlign::Start, wrap: false };
                    let (tw, _) = text_sys.layout(&mut cell, &spec, None);
                    assert!(tw <= avail, "{window:?} {label} {value:?}: measured {tw}px > column {avail}px");
                }
            }
            let worst_score =
                TextSpec { text: "4444444444".into(), size: look.size, font: None, bold: true, align: TextAlign::End, wrap: false };
            let (tw, _) = text_sys.layout(&mut cell, &worst_score, None);
            assert!(tw <= score_w, "{window:?} 10 widest digits: measured {tw}px > score_w {score_w}px");

            let board_size = board.size().unwrap();
            let size = (window.0 as u32, window.1 as u32);
            let engine = board_tree(board);
            let tree = engine.resources().get::<efeengine_ui::UiTree>().unwrap();
            let shot = efeengine_ui::fallback::offscreen::render_sdl(&tree, &[], size, 1.0, [0.0, 0.0, 0.0]).unwrap();
            let board_right = (window.0 - INSET).ceil() as u32;
            let board_bottom = (INSET_TOP + board_size.y + 4.0).ceil() as u32;
            check_pixels_stay_inside_board(&format!("fallback {window:?}"), size, &shot.rgba, board_right, board_bottom);
        }
    }

    #[cfg(all(feature = "fallback", feature = "iced", not(target_arch = "wasm32")))]
    #[test]
    fn iced_keeps_u32_max_score_and_long_names_inside_board() {
        if let Err(e) = efeengine_core::render::OffscreenGpu::new((4, 4)) {
            println!("no GPU adapter here, skipped: {e}");
            return;
        }
        for window in [(960.0, 680.0), (480.0, 270.0)] {
            let look = Look::of(window);
            let board = Board::new(vec![(0, "WWWWWWWWWWWW".into(), u32::MAX), (1, "player1".into(), 12_345)], Some(0), look);
            let board_size = board.size().unwrap();
            let size = (window.0 as u32, window.1 as u32);
            let engine = board_tree(board);
            let tree = engine.resources().get::<efeengine_ui::UiTree>().unwrap();
            let shot = efeengine_ui::native::offscreen::render_offscreen(&tree, &[], size, 1.0, [0.0, 0.0, 0.0], None).unwrap();
            let board_right = (window.0 - INSET).ceil() as u32;
            let board_bottom = (INSET_TOP + board_size.y + 4.0).ceil() as u32;
            check_pixels_stay_inside_board(&format!("iced {window:?}"), size, &shot.rgba, board_right, board_bottom);
        }
    }
}
