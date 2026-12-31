//! Selected province panel: stats, recruit controls, move/attack mode, and foreign diplomacy.

use efeengine_ui::view::*;
use efeengine_ui::{Align, Border, Color, Justify, Size, column, row};

use crate::sim::{RECRUIT_MANPOWER_COST_UNITS, RECRUIT_MONEY_COST_UNITS};
use crate::text::format_area;

use super::{HudState, UiMsg, swatch};

pub(super) fn province_panel_view(hud: &HudState) -> El<UiMsg> {
    let lang = hud.lang;
    let touch = hud.is_touch;
    let Some(sel) = &hud.selected else {
        return container();
    };

    let occ_text = match &sel.occupier {
        Some((name, code)) => format!("{name} ({code})"),
        None => lang.none().to_string(),
    };
    let panel_w = if hud.panel_width >= 260.0 { hud.panel_width } else { 360.0 };

    let mut meta_parts = vec![
        format!("{}: {}", lang.value_label(), sel.value),
        format!("{}: {}", lang.troops_label(), sel.troops),
        format!("{}: {}", lang.neighbours(), sel.neighbours),
    ];
    if sel.is_coastal {
        meta_parts.push(lang.coastal_badge().to_string());
    }
    if sel.integration < 100 {
        meta_parts.push(format!("{}: %{}", lang.integration_label(), sel.integration));
    }

    let mut body = column![
        row![
            column![
                text(sel.name.clone()).key("name").bold(true).font_size(18.0),
                text(format!("{} · {}", sel.id, format_area(sel.area_km2))).key("id").class("muted").font_size(12.0),
            ]
            .gap(2.0),
            button("×").key("close").width(Size::Px(40.0)).height(Size::Px(40.0)).font_size(18.0).on_click(UiMsg::ClosePanel),
        ]
        .width(Size::Fill)
        .justify(Justify::SpaceBetween)
        .align(Align::Start),
        column![
            row![
                swatch(sel.owner_color, 13.0),
                text(format!("{}: {} ({})", lang.owner(), sel.owner_name, sel.owner_code)).key("owner").font_size(13.0),
            ]
            .gap(7.0)
            .align(Align::Center),
            text(format!("{}: {occ_text}", lang.occupier())).key("occupier").font_size(13.0),
            text(meta_parts.join(" · ")).key("meta").class("muted").font_size(12.0),
        ]
        .gap(4.0),
    ]
    .gap(8.0)
    .width(Size::Px(panel_w));

    if sel.multi_selected_count > 1 {
        body =
            body.child(text(lang.multi_selected(sel.multi_selected_count)).key("multi").font_size(12.0).text_color(Color::hex(0x7dd3fc)));
    }

    if let Some((atk, def, sea)) = sel.battle {
        body =
            body.child(text(lang.battle_status(atk, def, sea)).key("battle").bold(true).font_size(13.0).text_color(Color::hex(0xfca5a5)));
    }

    if sel.is_player_controlled {
        // Recruit controls (own unoccupied provinces only).
        if sel.can_recruit {
            let max_amt = sel.max_recruit;
            let cost_hint = format!(
                "{} (1 = {RECRUIT_MONEY_COST_UNITS} {} / {RECRUIT_MANPOWER_COST_UNITS} {})",
                lang.recruit_title(),
                lang.money_short(),
                lang.manpower_short()
            );
            body = body.child(text(cost_hint).class("muted").font_size(12.0)).child(
                row![
                    button("+1")
                        .key("recruit_1")
                        .width(Size::Portion(1))
                        .height(Size::Px(40.0))
                        .enabled(max_amt >= 1)
                        .on_click(UiMsg::Recruit(1)),
                    button("+10")
                        .key("recruit_10")
                        .width(Size::Portion(1))
                        .height(Size::Px(40.0))
                        .enabled(max_amt >= 10)
                        .on_click(UiMsg::Recruit(10)),
                    button(format!("{} ({max_amt})", lang.max_short()))
                        .key("recruit_max")
                        .width(Size::Portion(2))
                        .height(Size::Px(40.0))
                        .enabled(max_amt >= 1)
                        .on_click(UiMsg::Recruit(u32::MAX)),
                ]
                .gap(6.0)
                .width(Size::Fill),
            );
        }

        // Move ratio + Move/Attack mode toggle (touch-friendly and mouse-friendly).
        let mut r50 = button("50%").key("ratio_50").width(Size::Px(56.0)).height(Size::Px(40.0)).on_click(UiMsg::SetMoveRatio(50));
        let mut r100 = button("100%").key("ratio_100").width(Size::Px(64.0)).height(Size::Px(40.0)).on_click(UiMsg::SetMoveRatio(100));
        let active_bg = Color::rgba(0.24, 0.52, 0.88, 0.95);
        let active_bd = Border::new(1.0, Color::rgba(0.75, 0.88, 1.0, 0.8), 6.0);
        if hud.move_ratio_pct == 50 {
            r50 = r50.background(active_bg).border(active_bd);
        } else {
            r100 = r100.background(active_bg).border(active_bd);
        }
        let mut move_btn = button(lang.move_mode_button(hud.move_mode))
            .key("move_mode")
            .width(Size::Fill)
            .height(Size::Px(40.0))
            .enabled(sel.troops > 0 || hud.move_mode)
            .on_click(UiMsg::ToggleMoveMode);
        if hud.move_mode {
            move_btn = move_btn.background(Color::rgba(0.75, 0.35, 0.14, 0.92));
        }
        body = body.child(row![move_btn, r50, r100].gap(6.0).width(Size::Fill));
        if hud.move_mode {
            body = body.child(text(lang.move_mode_hint()).key("move_hint").font_size(12.0).text_color(Color::hex(0xf5b942)));
        }
    }

    if sel.can_move_target {
        body = body.child(
            button(lang.move_target_button()).key("move_target").width(Size::Fill).height(Size::Px(40.0)).on_click(UiMsg::MoveToSelected),
        );
    }

    if let Some(dip) = &sel.diplomacy {
        let status = lang.diplomacy_status(dip.at_war, dip.allied, dip.truce_date.as_deref());
        let mut dip_col = column![
            text(format!("{} ({}) — {status}", dip.country_name, dip.country_code)).key("dip_header").bold(true).font_size(14.0),
            text(format!(
                "{}: {:+} · {}: {} · {}: {} / {}",
                lang.relation_label(),
                dip.relation,
                lang.aggression_label(),
                dip.aggressiveness,
                lang.strength_label(),
                dip.player_army,
                dip.target_army_with_allies,
            ))
            .key("dip_stats")
            .class("muted")
            .font_size(12.0),
        ]
        .gap(6.0)
        .width(Size::Fill);

        if let Some(is_annex) = dip.incoming_offer_is_annex {
            dip_col =
                dip_col.child(text(lang.incoming_peace_offer(is_annex)).bold(true).font_size(13.0).text_color(Color::hex(0xf5b942))).child(
                    row![
                        button(lang.accept_btn())
                            .key("accept_offer")
                            .width(Size::Portion(1))
                            .height(Size::Px(38.0))
                            .on_click(UiMsg::AcceptPeaceOffer),
                        button(lang.reject_btn())
                            .key("reject_offer")
                            .width(Size::Portion(1))
                            .height(Size::Px(38.0))
                            .on_click(UiMsg::RejectPeaceOffer),
                    ]
                    .gap(6.0)
                    .width(Size::Fill),
                );
        }

        if dip.border_recruit_provinces > 0 {
            dip_col = dip_col.child(
                button(lang.recruit_on_border(&dip.country_name, dip.border_recruit_provinces))
                    .key("recruit_border")
                    .width(Size::Fill)
                    .height(Size::Px(36.0))
                    .enabled(dip.max_recruit_for_player >= 1)
                    .on_click(UiMsg::RecruitAlongBorder),
            );
        }

        if dip.at_war {
            let white_color = if dip.accepts_white_peace { Color::hex(0x4ade80) } else { Color::hex(0xf87171) };
            let annex_color = if dip.occupied_by_player == 0 {
                Color::rgba(0.68, 0.74, 0.82, 0.72)
            } else if dip.accepts_annex_peace {
                Color::hex(0x4ade80)
            } else {
                Color::hex(0xf87171)
            };
            dip_col = dip_col
                .child(
                    text(lang.war_score_label(dip.war_score))
                        .key("war_score")
                        .bold(true)
                        .font_size(13.0)
                        .text_color(Color::hex(if dip.war_score < 0 { 0xfca5a5 } else { 0x86efac })),
                )
                .child(
                    button(lang.attack_along_front(dip.front_attack_ready))
                        .key("attack_front")
                        .width(Size::Fill)
                        .height(Size::Px(36.0))
                        .enabled(dip.front_attack_ready > 0)
                        .on_click(UiMsg::AttackAlongFront),
                )
                .child(
                    column![
                        button(lang.white_peace()).key("white_peace").width(Size::Fill).height(Size::Px(36.0)).on_click(UiMsg::WhitePeace),
                        text(lang.will_accept(dip.accepts_white_peace)).key("white_peace_status").font_size(11.0).text_color(white_color),
                    ]
                    .gap(2.0)
                    .width(Size::Fill),
                )
                .child(
                    column![
                        button(lang.annex_occupied_peace(dip.occupied_by_player))
                            .key("annex_peace")
                            .width(Size::Fill)
                            .height(Size::Px(36.0))
                            .enabled(dip.occupied_by_player > 0)
                            .on_click(UiMsg::AnnexPeace),
                        text(lang.will_accept(dip.accepts_annex_peace)).key("annex_peace_status").font_size(11.0).text_color(annex_color),
                    ]
                    .gap(2.0)
                    .width(Size::Fill),
                );
        } else {
            dip_col = dip_col.child(
                button(lang.declare_war())
                    .key("declare_war")
                    .width(Size::Fill)
                    .height(Size::Px(40.0))
                    .enabled(dip.can_declare_war)
                    .on_click(UiMsg::DeclareWar),
            );
        }

        body = body.child(dip_col);
    }

    if let Some(err) = &hud.action_error {
        body = body.child(text(err.clone()).key("error").font_size(12.0).text_color(Color::hex(0xf87171)));
    }
    if !touch {
        body = body.child(text(lang.controls_hint()).class("muted").font_size(11.0));
    }
    body.class("panel")
}
