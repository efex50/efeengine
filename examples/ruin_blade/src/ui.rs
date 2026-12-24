//! Menus, HUD, Merchant Shop, and Victory overlay built with `efeengine-ui`'s view layer.

use efeengine_core::prelude::*;
use efeengine_ui::view::*;
use efeengine_ui::{Align, Color, Justify, Layer, Size, Style, TextAlign, UiPlugin, UiViews, column, row};

use crate::settings::{self, Settings};
use crate::touch::{Button, TouchPad};
use crate::{Game, POTION_COST, POTION_HEAL, PlayerStats, WIND_BOOTS_COST, sfx};

const GREETING: &str = "Spend your coins on steel, magic, or Wind Boots.";

/// Active screen/overlay state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Main,
    Playing,
    Paused,
    Shop,
    Victory,
}

/// UI state resource.
#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub screen: Screen,
    pub shop_notice: String,
    pub show_shop_hint: bool,
}

impl Menu {
    pub fn new(start_playing: bool) -> Self {
        Self { screen: if start_playing { Screen::Playing } else { Screen::Main }, shop_notice: GREETING.into(), show_shop_hint: false }
    }

    pub fn is_running(&self) -> bool {
        self.screen == Screen::Playing
    }
}

/// Messages sent by UI buttons.
#[derive(Clone, Debug, PartialEq)]
pub enum UiMsg {
    Play,
    Resume,
    MainMenu,
    Quit,
    CloseShop,
    BuyPotion,
    BuySword,
    BuyMagic,
    BuyVitality,
    BuyBoots,
    RestSanctuary,
    KeepExploring,
    NewRun,
    ToggleSound,
}

/// Run condition for gameplay systems: active only during `Screen::Playing`.
pub fn running(cx: &RunCtx<'_>) -> bool {
    cx.res::<Menu>().is_none_or(|m| m.is_running())
}

fn modal_screen(title: &str, width: f32, body: El<UiMsg>) -> El<UiMsg> {
    container()
        .width(Size::Fill)
        .height(Size::Fill)
        .align(Align::Center)
        .justify(Justify::Center)
        .background(Color::rgba(0.02, 0.03, 0.06, 0.72))
        .child(
            column![text(title).class("title").key("title").width(Size::Fill).text_align(TextAlign::Center), body,]
                .class("panel")
                .gap(12.0)
                .align(Align::Center)
                .style(Style::new().width(Size::Px(width))),
        )
}

fn wide(b: El<UiMsg>) -> El<UiMsg> {
    b.width(Size::Fill)
}

fn sound_button(cx: &ViewCx) -> El<UiMsg> {
    let label = cx.res::<Settings>().map_or("Sound: On", |s| s.sound_label());
    wide(button(label).key("sound").on_click(UiMsg::ToggleSound))
}

/// Whether the window is too low for the full menus.
fn short(cx: &ViewCx) -> bool {
    cx.res::<TouchPad>().is_some_and(|p| p.short)
}

fn main_menu(cx: &ViewCx) -> El<UiMsg> {
    let mut body =
        column![text("A mini Metroidvania of sword, magic, and gold.").class("muted").width(Size::Fill).text_align(TextAlign::Center)];
    if !short(cx) {
        body = body.child(
            text("Explore the ruins, slay Stalkers & Void Wisps, upgrade at the Merchant, and claim the Relic Crown.")
                .class("muted")
                .width(Size::Fill)
                .text_align(TextAlign::Center),
        );
    }
    body = body
        .child(wide(button("Play").key("play").on_click(UiMsg::Play)))
        .child(sound_button(cx))
        .child(wide(button("Quit").key("quit").on_click(UiMsg::Quit)));
    modal_screen("Ruin Blade", 360.0, body.gap(10.0).width(Size::Fill))
}

fn pause_menu(cx: &ViewCx) -> El<UiMsg> {
    modal_screen(
        "Paused",
        320.0,
        column![
            wide(button("Resume").key("resume").on_click(UiMsg::Resume)),
            wide(button("New Run").key("new_run").on_click(UiMsg::NewRun)),
            sound_button(cx),
            wide(button("Main Menu").key("main").on_click(UiMsg::MainMenu)),
            wide(button("Quit").key("quit").on_click(UiMsg::Quit)),
        ]
        .gap(8.0)
        .width(Size::Fill),
    )
}

fn victory_menu(cx: &ViewCx) -> El<UiMsg> {
    let summary = cx
        .res::<Game>()
        .map(|g| {
            format!("Gold: {}G   Foes Slain: {}   Sword Lv.{}   Magic Lv.{}", g.stats.gold, g.kills, g.stats.sword_lv, g.stats.magic_lv)
        })
        .unwrap_or_default();
    modal_screen(
        "Relic Crown Claimed!",
        380.0,
        column![
            text("You conquered the ruins and claimed the ancient crown!").width(Size::Fill).text_align(TextAlign::Center),
            text(summary).class("muted").key("summary").width(Size::Fill).text_align(TextAlign::Center),
            wide(button("Keep Exploring").key("keep").on_click(UiMsg::KeepExploring)),
            wide(button("New Run").key("new_run").on_click(UiMsg::NewRun)),
            wide(button("Quit").key("quit").on_click(UiMsg::Quit)),
        ]
        .gap(10.0)
        .width(Size::Fill),
    )
}

fn shop_view(cx: &ViewCx) -> El<UiMsg> {
    let stats = cx.res::<Game>().map(|g| g.stats.clone()).unwrap_or_default();
    let notice = cx.res::<Menu>().map(|m| m.shop_notice.clone()).unwrap_or_default();

    let can_potion = stats.gold >= POTION_COST && stats.hp < stats.max_hp();
    let potion_label = if stats.hp >= stats.max_hp() {
        format!("Health Potion (+{POTION_HEAL} HP) — HP Full")
    } else {
        format!("Health Potion (+{POTION_HEAL} HP) — {POTION_COST}G")
    };

    let (sword_label, can_sword) = match stats.sword_upgrade_cost() {
        Some(cost) => {
            (format!("Sharpen Blade (Lv.{} -> {}, +8 Sword DMG) — {}G", stats.sword_lv, stats.sword_lv + 1, cost), stats.gold >= cost)
        }
        None => (format!("Sharpen Blade — MAX (Lv.{})", stats.sword_lv), false),
    };

    let (magic_label, can_magic) = match stats.magic_upgrade_cost() {
        Some(cost) => {
            (format!("Arcane Focus (Lv.{} -> {}, +10 Magic & +20 MP) — {}G", stats.magic_lv, stats.magic_lv + 1, cost), stats.gold >= cost)
        }
        None => (format!("Arcane Focus — MAX (Lv.{})", stats.magic_lv), false),
    };

    let (vit_label, can_vit) = match stats.vitality_upgrade_cost() {
        Some(cost) => {
            (format!("Vitality Heart (Lv.{} -> {}, +25 Max HP) — {}G", stats.vitality_lv, stats.vitality_lv + 1, cost), stats.gold >= cost)
        }
        None => (format!("Vitality Heart — MAX (Lv.{})", stats.vitality_lv), false),
    };

    let (boots_label, can_boots) = if stats.double_jump {
        ("Wind Boots (Double Jump) — OWNED".to_string(), false)
    } else {
        (format!("Wind Boots (Unlock Double Jump!) — {WIND_BOOTS_COST}G"), stats.gold >= WIND_BOOTS_COST)
    };

    let header =
        format!("Gold: {}G   |   HP: {}/{}   |   MP: {:.0}/{:.0}", stats.gold, stats.hp, stats.max_hp(), stats.mp.floor(), stats.max_mp());
    let gear = format!(
        "Sword: {} DMG (Lv.{})   |   Magic: {} DMG (Lv.{})   |   {}",
        stats.sword_damage(),
        stats.sword_lv,
        stats.magic_damage(),
        stats.magic_lv,
        if stats.double_jump { "Wind Boots" } else { "No Double Jump" }
    );

    let short = short(cx);
    let leave = if cx.res::<TouchPad>().is_some_and(|p| p.visible) { "Leave Shop" } else { "Leave Shop [E/Esc]" };
    let offers = [
        wide(button(potion_label).key("buy_potion").enabled(can_potion).on_click(UiMsg::BuyPotion)),
        wide(button(sword_label).key("buy_sword").enabled(can_sword).on_click(UiMsg::BuySword)),
        wide(button(magic_label).key("buy_magic").enabled(can_magic).on_click(UiMsg::BuyMagic)),
        wide(button(vit_label).key("buy_vitality").enabled(can_vit).on_click(UiMsg::BuyVitality)),
        wide(button(boots_label).key("buy_boots").enabled(can_boots).on_click(UiMsg::BuyBoots)),
    ];
    let mut body = column![text(header).key("header").width(Size::Fill).text_align(TextAlign::Center)];
    if !short {
        body = body.child(text(gear).class("muted").key("gear").width(Size::Fill).text_align(TextAlign::Center));
    }
    // a low window has room for what a purchase said, not for the greeting
    if !short || notice != GREETING {
        body = body.child(text(notice).class("muted").key("notice").width(Size::Fill).text_align(TextAlign::Center));
    }
    let rest = wide(button("Rest & Respawn Foes (Free)").key("rest").on_click(UiMsg::RestSanctuary));
    let close = wide(button(leave).key("close").on_click(UiMsg::CloseShop));
    if short {
        let mut entries = offers.into_iter().chain([rest]);
        while let Some(first) = entries.next() {
            let pair = std::iter::once(first).chain(entries.next());
            body = body.child(pair.fold(row![], El::child).gap(8.0).width(Size::Fill));
        }
        body = body.child(close);
    } else {
        for offer in offers {
            body = body.child(offer);
        }
        body = body.child(row![rest, close].gap(8.0).width(Size::Fill));
    }

    modal_screen("Merchant's Lantern", if short { 720.0 } else { 470.0 }, body.gap(8.0).width(Size::Fill))
}

fn hud_view(cx: &ViewCx) -> El<UiMsg> {
    let touch = cx.res::<TouchPad>().is_some_and(|p| p.visible);
    let (stats_line, gear_line, zone_line) = match cx.res::<Game>() {
        Some(g) => {
            let s = &g.stats;
            let stats = format!("HP {}/{}   MP {:.0}/{:.0}   Gold {}G", s.hp, s.max_hp(), s.mp.floor(), s.max_mp(), s.gold);
            let gear = format!(
                "Sword Lv.{} ({})   Magic Lv.{} ({})   {}",
                s.sword_lv,
                s.sword_damage(),
                s.magic_lv,
                s.magic_damage(),
                if s.double_jump { "Double Jump: ON" } else { "Double Jump: Shop (40G)" }
            );
            let shop_prompt = if g.near_merchant && !touch { "   |   [E] Open Shop" } else { "" };
            let zone = format!("Zone: {}   Foes: {}/{}{}", g.current_zone, g.enemies_alive, g.enemies_total, shop_prompt);
            (stats, gear, zone)
        }
        None => (String::new(), String::new(), String::new()),
    };

    let mut lines =
        column![text(stats_line).key("stats"), text(gear_line).class("muted").key("gear"), text(zone_line).class("muted").key("zone"),];
    if !touch {
        lines = lines.child(text("A/D Move  Space Jump  J/LMB Sword  K/RMB Magic  E Shop  Esc Pause").class("muted").key("controls"));
    }
    lines.class("panel").gap(3.0).style(Style::new().opacity(0.82))
}

fn apply_purchase(stats: &mut PlayerStats, msg: &UiMsg) -> Option<String> {
    match msg {
        UiMsg::BuyPotion => {
            if stats.gold >= POTION_COST && stats.hp < stats.max_hp() {
                stats.gold -= POTION_COST;
                stats.hp = (stats.hp + POTION_HEAL).min(stats.max_hp());
                Some(format!("Drank Health Potion! HP is now {}/{}.", stats.hp, stats.max_hp()))
            } else {
                None
            }
        }
        UiMsg::BuySword => {
            let cost = stats.sword_upgrade_cost()?;
            if stats.gold >= cost {
                stats.gold -= cost;
                stats.sword_lv += 1;
                Some(format!("Blade sharpened to Lv.{} ({} DMG)!", stats.sword_lv, stats.sword_damage()))
            } else {
                None
            }
        }
        UiMsg::BuyMagic => {
            let cost = stats.magic_upgrade_cost()?;
            if stats.gold >= cost {
                stats.gold -= cost;
                stats.magic_lv += 1;
                stats.mp = stats.max_mp();
                Some(format!("Arcane Focus Lv.{} ({} DMG, {:.0} MP)!", stats.magic_lv, stats.magic_damage(), stats.max_mp()))
            } else {
                None
            }
        }
        UiMsg::BuyVitality => {
            let cost = stats.vitality_upgrade_cost()?;
            if stats.gold >= cost {
                stats.gold -= cost;
                stats.vitality_lv += 1;
                stats.hp = stats.max_hp();
                Some(format!("Vitality Heart Lv.{} (Max HP {})!", stats.vitality_lv, stats.max_hp()))
            } else {
                None
            }
        }
        UiMsg::BuyBoots => {
            if !stats.double_jump && stats.gold >= WIND_BOOTS_COST {
                stats.gold -= WIND_BOOTS_COST;
                stats.double_jump = true;
                Some("Wind Boots equipped! Press Jump mid-air to Double Jump!".into())
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Process menu/shop button messages and Esc/E shortcuts.
fn menu_update(cx: &mut Ctx<'_>) {
    let msgs: Vec<UiMsg> = cx.events::<UiMsg>().iter().cloned().collect();
    let tapped = |b| cx.resources.get::<TouchPad>().is_some_and(|p| p.just_pressed(b));
    let esc = cx.input.just_pressed(KeyCode::Escape) || tapped(Button::Pause);
    let e_key = cx.input.just_pressed(KeyCode::E) || tapped(Button::Shop);

    let near_merchant = cx.resources.get::<Game>().is_some_and(|g| g.near_merchant);
    let victory_triggered = cx.resources.get_mut::<Game>().is_some_and(|g| {
        if g.pending_victory {
            g.pending_victory = false;
            true
        } else {
            false
        }
    });

    let mut need_rest = false;
    let mut need_new_run = false;
    let mut played_buy = false;

    let before_running = cx.resources.get::<Menu>().is_none_or(|m| m.is_running());

    for msg in msgs {
        match msg {
            UiMsg::Play | UiMsg::Resume | UiMsg::CloseShop | UiMsg::KeepExploring => {
                if let Some(m) = cx.resources.get_mut::<Menu>() {
                    m.screen = Screen::Playing;
                }
            }
            UiMsg::MainMenu => {
                if let Some(m) = cx.resources.get_mut::<Menu>() {
                    m.screen = Screen::Main;
                }
            }
            UiMsg::Quit => cx.commands.quit(),
            UiMsg::ToggleSound => settings::toggle_sound(cx),
            UiMsg::RestSanctuary => {
                need_rest = true;
                if let Some(m) = cx.resources.get_mut::<Menu>() {
                    m.shop_notice = "Rested at Sanctuary! HP & MP restored, foes returned.".into();
                }
            }
            UiMsg::NewRun => {
                need_new_run = true;
                if let Some(m) = cx.resources.get_mut::<Menu>() {
                    m.screen = Screen::Playing;
                    m.shop_notice = GREETING.into();
                }
            }
            purchase @ (UiMsg::BuyPotion | UiMsg::BuySword | UiMsg::BuyMagic | UiMsg::BuyVitality | UiMsg::BuyBoots) => {
                let bought = cx.resources.get_mut::<Game>().and_then(|g| apply_purchase(&mut g.stats, &purchase));
                if let Some(note) = bought {
                    played_buy = true;
                    if let Some(m) = cx.resources.get_mut::<Menu>() {
                        m.shop_notice = note;
                    }
                }
            }
        }
    }

    if victory_triggered && let Some(m) = cx.resources.get_mut::<Menu>() {
        m.screen = Screen::Victory;
    }

    if let Some(m) = cx.resources.get_mut::<Menu>() {
        m.show_shop_hint = near_merchant && m.screen == Screen::Playing;
        if esc {
            match m.screen {
                Screen::Playing => m.screen = Screen::Paused,
                Screen::Paused | Screen::Shop | Screen::Victory => m.screen = Screen::Playing,
                Screen::Main => {}
            }
        } else if e_key {
            match m.screen {
                Screen::Playing if near_merchant => {
                    m.screen = Screen::Shop;
                }
                Screen::Shop => {
                    m.screen = Screen::Playing;
                }
                _ => {}
            }
        }
    }

    if played_buy {
        sfx::play(cx, |s| s.buy, 0.55);
    }
    if need_rest {
        crate::rest_at_sanctuary(cx);
        sfx::play(cx, |s| s.buy, 0.45);
    }
    if need_new_run {
        crate::reset_run(cx);
    }

    let now_screen = cx.resources.get::<Menu>().map(|m| m.screen).unwrap_or(Screen::Playing);
    let now_running = now_screen == Screen::Playing;
    if now_running != before_running {
        cx.schedule().set_enabled("velocity", now_running);
    }

    if let Some(views) = cx.resources.get_mut::<UiViews>() {
        views.set_enabled("main_menu", now_screen == Screen::Main);
        views.set_enabled("pause", now_screen == Screen::Paused);
        views.set_enabled("shop", now_screen == Screen::Shop);
        views.set_enabled("victory", now_screen == Screen::Victory);
        views.set_enabled("hud", now_screen == Screen::Playing || now_screen == Screen::Shop);
    }
}

pub fn setup(engine: &mut Engine, start_playing: bool) {
    engine.insert_resource(Menu::new(start_playing));
    let _ = engine.set_system_enabled("velocity", start_playing);
    let modal = |z| Layer::fill(z).modal();
    engine.add_plugin(UiView::with("main_menu", main_menu).layer(modal(30)).enabled(!start_playing)).expect("main menu view");
    engine.add_plugin(UiView::with("pause", pause_menu).layer(modal(30)).enabled(false)).expect("pause view");
    engine.add_plugin(UiView::with("shop", shop_view).layer(modal(32)).enabled(false)).expect("shop view");
    engine.add_plugin(UiView::with("victory", victory_menu).layer(modal(33)).enabled(false)).expect("victory view");
    engine.add_plugin(UiView::with("hud", hud_view).layer(Layer::top_left(10).offset(8.0, 8.0)).enabled(start_playing)).expect("hud view");
    engine.add_system(Stage::Update, menu_update).order(order::EARLY).name("ruin_blade_menu");
}

pub fn plugin() -> UiPlugin {
    UiPlugin::new()
}
