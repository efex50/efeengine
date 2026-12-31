//! Responsive top bar: country badge, date, pause/speed controls, automatic defence toggle,
//! economy stats, occupied-loss warning, and actions.

use efeengine_ui::view::*;
use efeengine_ui::{Align, Border, Color, Edges, Justify, Size, column, row};

use super::{HudState, UiMsg, swatch};

fn top_button(label: impl Into<String>, key: &'static str, width: f32, msg: UiMsg) -> El<UiMsg> {
    button(label).key(key).width(Size::Px(width)).height(Size::Px(34.0)).padding(Edges::symmetric(5.0, 4.0)).on_click(msg)
}

fn speed_button(label: &'static str, key: &'static str, active: bool, width: f32, msg: UiMsg) -> El<UiMsg> {
    let mut b = button(label).key(key).width(Size::Px(width)).height(Size::Px(34.0)).padding(Edges::symmetric(3.0, 4.0)).on_click(msg);
    if active {
        b = b.background(Color::rgba(0.24, 0.52, 0.88, 0.95)).border(Border::new(1.0, Color::rgba(0.75, 0.88, 1.0, 0.8), 6.0));
    }
    b
}

fn auto_defense_button(hud: &HudState, width: f32, compact: bool) -> El<UiMsg> {
    let mut b = button(hud.lang.auto_defense_toggle(hud.auto_defense, compact))
        .key("auto_defense")
        .width(Size::Px(width))
        .height(Size::Px(34.0))
        .padding(Edges::symmetric(5.0, 4.0))
        .on_click(UiMsg::ToggleAutoDefense);
    if hud.auto_defense {
        b = b.background(Color::rgba(0.16, 0.50, 0.34, 0.95)).border(Border::new(1.0, Color::rgba(0.55, 0.92, 0.72, 0.78), 6.0));
    }
    b
}

pub(super) fn top_bar_view(hud: &HudState) -> El<UiMsg> {
    let lang = hud.lang;
    let touch = hud.is_touch;

    let country = row![
        swatch(hud.player_color, 13.0),
        text(format!("{} ({})", hud.player_name, hud.player_code)).key("country").bold(true).font_size(13.0),
    ]
    .gap(5.0)
    .align(Align::Center);

    let pause_lbl = if hud.paused { "▶" } else { "II" };
    let spd_w = if hud.phone { 30.0 } else { 32.0 };
    let time_controls = row![
        text(hud.date.clone()).key("date").bold(true).font_size(12.0),
        speed_button(pause_lbl, "pause", hud.paused, spd_w, UiMsg::TogglePause),
        speed_button("1", "speed_1", !hud.paused && hud.speed == 1, spd_w, UiMsg::SetSpeed(1)),
        speed_button("2", "speed_2", !hud.paused && hud.speed == 2, spd_w, UiMsg::SetSpeed(2)),
        speed_button("3", "speed_3", !hud.paused && hud.speed == 3, spd_w, UiMsg::SetSpeed(3)),
    ]
    .gap(3.0)
    .align(Align::Center);

    let money_sign = if hud.net_money_day >= 0 { "+" } else { "" };
    let stats_str = if hud.phone || hud.compact {
        format!(
            "{}: {} ({}{}) · {}: {} · {}: {}",
            lang.money_short(),
            hud.money,
            money_sign,
            hud.net_money_day,
            lang.manpower_short(),
            hud.manpower,
            lang.army_short(),
            hud.army_total,
        )
    } else {
        format!(
            "{}: {} ({}{}) · {}: {} (+{}) · {}: {} · {}: {} · {}",
            lang.money_short(),
            hud.money,
            money_sign,
            hud.net_money_day,
            lang.manpower_short(),
            hud.manpower,
            hud.manpower_day,
            lang.army_short(),
            hud.army_total,
            lang.provinces(),
            hud.province_count,
            lang.world_share_short(hud.world_share_pct),
        )
    };
    let stats_color = if hud.net_money_day < 0 { Color::hex(0xfca5a5) } else { Color::rgba(0.84, 0.89, 0.95, 0.92) };
    let mut stats_row = row![text(stats_str).key("stats").font_size(12.0).text_color(stats_color)].gap(8.0).align(Align::Center);
    if hud.occupied_lost_count > 0 {
        stats_row = stats_row.child(
            text(lang.occupied_lost_badge(hud.occupied_lost_count))
                .key("occupied_lost")
                .bold(true)
                .font_size(12.0)
                .text_color(Color::hex(0xf87171)),
        );
    }

    if hud.phone {
        let mut action_row = row![
            top_button(lang.quick_save(true), "save", 54.0, UiMsg::QuickSave),
            top_button(lang.quick_load(true), "load", 48.0, UiMsg::QuickLoad),
            top_button(lang.menu_button(), "menu", 46.0, UiMsg::OpenMenu),
            top_button(lang.code(), "lang", 34.0, UiMsg::ToggleLang),
        ]
        .gap(3.0)
        .align(Align::Center);
        if hud.has_multiple_maps {
            action_row = action_row.child(top_button(lang.maps_button(), "maps", 56.0, UiMsg::OpenMapPicker));
        }
        let mut col = column![
            row![country, action_row].gap(6.0).align(Align::Center).justify(Justify::SpaceBetween).width(Size::Fill),
            row![time_controls, auto_defense_button(hud, 94.0, true)]
                .gap(6.0)
                .align(Align::Center)
                .justify(Justify::SpaceBetween)
                .width(Size::Fill),
            stats_row,
        ]
        .class("panel")
        .gap(5.0)
        .padding(Edges::symmetric(8.0, 6.0));
        if hud.show_paused_hint {
            col = col.child(text(lang.paused_hint(true)).key("paused_hint").font_size(11.0).text_color(Color::hex(0xf5b942)));
        }
        return col;
    }

    let save_w = if touch || hud.compact { 62.0 } else { 88.0 };
    let load_w = if touch || hud.compact { 56.0 } else { 84.0 };
    let mut actions = row![
        auto_defense_button(hud, if hud.compact { 92.0 } else { 104.0 }, hud.compact),
        top_button(lang.quick_save(touch || hud.compact), "save", save_w, UiMsg::QuickSave),
        top_button(lang.quick_load(touch || hud.compact), "load", load_w, UiMsg::QuickLoad),
        top_button(lang.menu_button(), "menu", 50.0, UiMsg::OpenMenu),
        top_button("?", "help", 32.0, UiMsg::ToggleHelp),
    ]
    .gap(4.0)
    .align(Align::Center);
    if hud.has_multiple_maps {
        actions = actions.child(top_button(lang.maps_button(), "maps", 66.0, UiMsg::OpenMapPicker));
    }
    actions = actions.child(top_button(lang.code(), "lang", 36.0, UiMsg::ToggleLang));

    let bar = if hud.compact {
        column![row![country, time_controls, actions].gap(8.0).align(Align::Center), stats_row]
            .class("panel")
            .gap(5.0)
            .padding(Edges::symmetric(10.0, 6.0))
    } else {
        row![country, time_controls, stats_row, actions]
            .class("panel")
            .gap(9.0)
            .align(Align::Center)
            .justify(Justify::Start)
            .padding(Edges::symmetric(10.0, 6.0))
    };

    if hud.show_paused_hint {
        return column![
            bar,
            container()
                .class("panel")
                .padding(Edges::symmetric(10.0, 5.0))
                .child(text(lang.paused_hint(touch)).key("paused_hint").font_size(12.0).text_color(Color::hex(0xf5b942))),
        ]
        .gap(5.0)
        .align(Align::Start);
    }
    bar
}
