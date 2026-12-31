//! Start screen, notifications stack, victory/defeat overlay, toast, and async map loader UI.

use efeengine_ui::view::*;
use efeengine_ui::{Align, Border, Color, Edges, Justify, Size, column, row};

use crate::sim::Difficulty;
use crate::text::format_progress;

use super::{HudState, LoaderPhase, LoaderState, UiMsg, swatch};

pub(super) fn start_screen_view(hud: &HudState) -> El<UiMsg> {
    let lang = hud.lang;
    let Some(start) = &hud.start_screen else {
        return container();
    };
    let card_w = if hud.phone { (hud.panel_width).clamp(270.0, 370.0) } else { 370.0 };

    let mut diff_row = row![].gap(6.0).width(Size::Fill);
    for d in Difficulty::ALL {
        let key = match d {
            Difficulty::Easy => "diff_easy",
            Difficulty::Normal => "diff_normal",
            Difficulty::Hard => "diff_hard",
        };
        let mut b =
            button(lang.difficulty_label(d)).key(key).width(Size::Portion(1)).height(Size::Px(38.0)).on_click(UiMsg::SelectDifficulty(d));
        if start.difficulty == d {
            b = b.background(Color::rgba(0.24, 0.52, 0.88, 0.95)).border(Border::new(1.0, Color::rgba(0.75, 0.88, 1.0, 0.85), 6.0));
        }
        diff_row = diff_row.child(b);
    }

    let mut col = column![
        row![
            column![
                text(lang.game_title()).key("title").bold(true).font_size(20.0),
                text(start.map_name.clone()).key("map_name").class("muted").font_size(12.0),
            ]
            .gap(2.0),
            button(lang.code()).key("lang").width(Size::Px(46.0)).height(Size::Px(36.0)).on_click(UiMsg::ToggleLang),
        ]
        .width(Size::Fill)
        .justify(Justify::SpaceBetween)
        .align(Align::Center),
        text(lang.start_pick_country()).class("muted").font_size(12.0),
        row![
            swatch(start.country_color, 18.0),
            column![
                text(format!("{} ({})", start.country_name, start.country_code)).key("country").bold(true).font_size(16.0),
                text(format!(
                    "{}: {} · {}: {} · {}: {}",
                    lang.provinces(),
                    start.province_count,
                    lang.value_label(),
                    start.total_value,
                    lang.army_short(),
                    start.starting_troops,
                ))
                .key("country_stats")
                .class("muted")
                .font_size(12.0),
            ]
            .gap(2.0),
        ]
        .gap(10.0)
        .align(Align::Center),
        text(lang.difficulty()).font_size(12.0).class("muted"),
        diff_row,
        button(lang.start_game())
            .key("start")
            .width(Size::Fill)
            .height(Size::Px(44.0))
            .font_size(16.0)
            .background(Color::rgba(0.18, 0.56, 0.34, 0.96))
            .on_click(UiMsg::StartGame),
    ]
    .gap(8.0)
    .width(Size::Px(card_w));

    if let Some(cont) = &start.continue_info {
        col = col.child(
            button(format!("{} ({} · {})", lang.continue_game(), cont.country_name, cont.date))
                .key("continue")
                .width(Size::Fill)
                .height(Size::Px(40.0))
                .on_click(UiMsg::ContinueGame),
        );
    }
    if start.has_multiple_maps {
        col = col.child(button(lang.maps_button()).key("maps").width(Size::Fill).height(Size::Px(38.0)).on_click(UiMsg::OpenMapPicker));
    }
    col = col.child(button(lang.help_button()).key("help").width(Size::Fill).height(Size::Px(36.0)).on_click(UiMsg::ToggleHelp));
    col.class("panel").padding(Edges::all(14.0))
}

pub(super) fn help_view(hud: &HudState) -> El<UiMsg> {
    if !hud.show_help {
        return container();
    }
    let lang = hud.lang;
    let width = if hud.phone { hud.panel_width.clamp(270.0, 372.0) } else { 420.0 };
    let mut lines = column![].gap(6.0).width(Size::Fill);
    for (i, line) in lang.help_lines().iter().enumerate() {
        let key = match i {
            0 => "h0",
            1 => "h1",
            2 => "h2",
            3 => "h3",
            4 => "h4",
            5 => "h5",
            _ => "h6",
        };
        lines = lines.child(text(*line).key(key).font_size(13.0));
    }
    column![
        row![
            text(lang.help_title()).key("title").bold(true).font_size(18.0),
            button(lang.close()).key("close").width(Size::Px(72.0)).height(Size::Px(34.0)).on_click(UiMsg::CloseHelp),
        ]
        .width(Size::Fill)
        .justify(Justify::SpaceBetween)
        .align(Align::Center),
        lines,
    ]
    .gap(12.0)
    .width(Size::Px(width))
    .class("panel")
    .padding(Edges::all(18.0))
}

pub(super) fn autosave_sign_view(hud: &HudState) -> El<UiMsg> {
    if !hud.show_autosave_sign || hud.in_start_screen {
        return container();
    }
    container()
        .background(Color::rgba(0.06, 0.09, 0.14, 0.62))
        .border(Border::new(1.0, Color::rgba(0.55, 0.65, 0.78, 0.22), 6.0))
        .padding(Edges::symmetric(8.0, 3.0))
        .child(text(hud.lang.autosave_short()).key("text").font_size(10.5).text_color(Color::rgba(0.78, 0.84, 0.92, 0.80)))
}

pub(super) fn outcome_view(hud: &HudState) -> El<UiMsg> {
    let lang = hud.lang;
    let Some(out) = &hud.outcome else {
        return container();
    };
    let (title, body, title_color) = if out.is_victory {
        (lang.victory_title(), lang.victory_body(out.share_pct, out.province_count), Color::hex(0x4ade80))
    } else {
        (lang.defeat_title(), lang.defeat_body(&out.date), Color::hex(0xf87171))
    };

    let mut col =
        column![text(title).key("title").bold(true).font_size(26.0).text_color(title_color), text(body).key("body").font_size(15.0),]
            .gap(12.0)
            .width(Size::Px(340.0))
            .align(Align::Center);

    if out.is_victory {
        col = col.child(
            button(lang.continue_forever())
                .key("continue_forever")
                .width(Size::Fill)
                .height(Size::Px(44.0))
                .on_click(UiMsg::ContinueForever),
        );
    }
    col = col.child(button(lang.new_game()).key("new_game").width(Size::Fill).height(Size::Px(44.0)).on_click(UiMsg::NewGame));
    if out.can_load_save {
        col = col
            .child(button(lang.quick_load(hud.is_touch)).key("load").width(Size::Fill).height(Size::Px(40.0)).on_click(UiMsg::QuickLoad));
    }
    col.class("panel").padding(Edges::all(20.0))
}

pub(super) fn notifications_view(hud: &HudState) -> El<UiMsg> {
    if hud.notifications.is_empty() || hud.in_start_screen {
        return container();
    }
    let width = if hud.phone { 260.0 } else { 330.0 };
    let mut col = column![].gap(6.0).width(Size::Px(width));
    for (i, item) in hud.notifications.iter().enumerate() {
        let key = match i {
            0 => "n0",
            1 => "n1",
            2 => "n2",
            _ => "n3",
        };
        if item.focus_pos.is_some() {
            col = col.child(
                button(item.text.clone())
                    .key(key)
                    .width(Size::Fill)
                    .padding(Edges::symmetric(10.0, 6.0))
                    .font_size(12.0)
                    .background(Color::rgba(0.08, 0.12, 0.17, 0.94))
                    .border(Border::new(1.0, Color::rgba(0.55, 0.65, 0.78, 0.42), 8.0))
                    .on_click(UiMsg::FocusNotification(i)),
            );
        } else {
            col = col.child(
                container()
                    .class("panel")
                    .width(Size::Fill)
                    .padding(Edges::symmetric(10.0, 6.0))
                    .child(text(item.text.clone()).key(key).font_size(12.0)),
            );
        }
    }
    col
}

pub(super) fn toast_view(hud: &HudState) -> El<UiMsg> {
    match &hud.toast {
        Some(msg) => container().class("panel").padding(Edges::symmetric(16.0, 10.0)).child(text(msg.clone()).key("text").font_size(14.0)),
        None => container(),
    }
}

fn progress_bar(loaded: u64, total: Option<u64>) -> El<UiMsg> {
    let track_w = 300.0;
    let fill_w = match total {
        Some(t) if t > 0 => (loaded as f32 / t as f32).clamp(0.0, 1.0) * track_w,
        _ => track_w * 0.25,
    };
    container()
        .width(Size::Px(track_w))
        .height(Size::Px(10.0))
        .background(Color::rgba(1.0, 1.0, 1.0, 0.14))
        .border(Border::new(0.0, Color::TRANSPARENT, 5.0))
        .child(container().width(Size::Px(fill_w)).height(Size::Px(10.0)).background(Color::hex(0x5ea0ff)).border(Border::new(
            0.0,
            Color::TRANSPARENT,
            5.0,
        )))
}

pub(super) fn loader_view(state: &LoaderState) -> El<UiMsg> {
    let lang = state.lang;
    let lang_btn = button(lang.code()).key("lang").width(Size::Px(52.0)).height(Size::Px(40.0)).on_click(UiMsg::ToggleLang);

    let card = match &state.phase {
        LoaderPhase::Hidden => return container(),
        LoaderPhase::LoadingCatalog => column![
            row![text(lang.loading_catalog()).bold(true).font_size(18.0), lang_btn]
                .width(Size::Fill)
                .justify(Justify::SpaceBetween)
                .align(Align::Center),
            progress_bar(0, None),
        ]
        .gap(14.0)
        .width(Size::Px(360.0)),
        LoaderPhase::SelectingMap(entries) => {
            let mut col = column![
                row![text(lang.select_map_title()).key("title").bold(true).font_size(20.0), lang_btn]
                    .width(Size::Fill)
                    .justify(Justify::SpaceBetween)
                    .align(Align::Center),
            ]
            .gap(12.0)
            .width(Size::Px(360.0));
            for (i, entry) in entries.iter().enumerate() {
                let key = if i == 0 { "map_0" } else { "map_n" };
                col = col.child(
                    button(entry.display_name(lang))
                        .key(key)
                        .width(Size::Fill)
                        .height(Size::Px(48.0))
                        .font_size(16.0)
                        .on_click(UiMsg::SelectMap(i)),
                );
            }
            col
        }
        LoaderPhase::LoadingMap { name, loaded, total } => column![
            row![text(lang.loading_map(name)).key("loading_title").bold(true).font_size(18.0), lang_btn]
                .width(Size::Fill)
                .justify(Justify::SpaceBetween)
                .align(Align::Center),
            progress_bar(*loaded, *total),
            text(format_progress(*loaded, *total)).key("progress").class("muted").font_size(14.0),
        ]
        .gap(12.0)
        .width(Size::Px(360.0)),
        LoaderPhase::Error { message, can_back } => {
            let mut col = column![
                row![
                    text(lang.map_load_error_title()).key("error_title").bold(true).font_size(18.0).text_color(Color::hex(0xf87171)),
                    lang_btn,
                ]
                .width(Size::Fill)
                .justify(Justify::SpaceBetween)
                .align(Align::Center),
                text(message.clone()).key("error_message").font_size(14.0),
                button(lang.retry()).key("retry").width(Size::Fill).height(Size::Px(44.0)).on_click(UiMsg::RetryLoad),
            ]
            .gap(12.0)
            .width(Size::Px(360.0));
            if *can_back {
                col = col
                    .child(button(lang.back_to_maps()).key("back").width(Size::Fill).height(Size::Px(44.0)).on_click(UiMsg::OpenMapPicker));
            }
            col
        }
    };

    card.class("panel").padding(Edges::all(20.0))
}
