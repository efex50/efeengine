//! Classic Counter-Strike 1.6 tactical UI:
//! - Main Menu (Offline vs Bots & WebSocket Multiplayer for Tailscale / Playit)
//! - In-Game HUD (Score/Timer, Killfeed, HP/Armor, Money/Ammo, Bomb/Action prompts)
//! - Buy Menu (`B`, clickable & 1..0 hotkeys)
//! - Scoreboard (`Tab`)
//! - Pause Menu (`Esc`)

use efeengine_core::ecs::PluginError;
use efeengine_core::prelude::*;
use efeengine_multiplayer::{ClientSession, ClientStatus};
use efeengine_ui::view::*;
use efeengine_ui::{Align, Color, Justify, Layer, Size, TextAlign, UiPlugin, UiViews, column, row};

use crate::client::{
    ClientState, Screen, SessionKind, connect_online_ctx, find_local_entity, return_to_menu_ctx,
    start_offline_ctx,
};
use crate::map::ActiveMap;
use crate::protocol::{
    BOMB_DEFUSED, BOMB_EXPLODED, BOMB_PLANTED, MAP_ASSAULT, MAP_DUST2, MODE_DEATHMATCH,
    MODE_DEFUSE, NetMatch, NetPlayer, PHASE_FREEZE, PHASE_MATCH_END, PHASE_ROUND_END, PlayerBody,
    PlayerInput, TEAM_CT, TEAM_T,
};
use crate::weapons::{BuyItem, WeaponId};

// Classic CS 1.6 olive-drab & amber tactical palette
const BG_PANEL: Color = Color::rgba(0.11, 0.13, 0.10, 0.92);
const BG_HUD: Color = Color::rgba(0.05, 0.06, 0.05, 0.68);
const COL_AMBER: Color = Color::rgba(1.0, 0.72, 0.18, 1.0);
const COL_GREEN: Color = Color::rgba(0.36, 0.92, 0.42, 1.0);
const COL_CT: Color = Color::rgba(0.45, 0.76, 1.0, 1.0);
const COL_T: Color = Color::rgba(1.0, 0.56, 0.34, 1.0);
const COL_RED: Color = Color::rgba(1.0, 0.25, 0.22, 1.0);
const COL_TEXT: Color = Color::rgba(0.92, 0.94, 0.90, 1.0);
const COL_MUTED: Color = Color::rgba(0.68, 0.72, 0.66, 1.0);

#[derive(Debug, Clone, PartialEq)]
pub enum UiMsg {
    SetName(String),
    SetServer(String),
    PickMap(u8),
    PickMode(u8),
    PickTeam(u8),
    DeltaBots(i32),
    StartOffline,
    ConnectOnline,
    Resume,
    SwitchTeam(u8),
    DeltaSens(i32),
    BackToMenu,
    Buy(u8),
    CloseBuy,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MenuVm {
    pub name: String,
    pub server_url: String,
    pub map_id: u8,
    pub mode: u8,
    pub bots: usize,
    pub team: u8,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct HudVm {
    pub loc_line: String,
    pub alive_line: String,
    pub in_buy_zone: bool,
    pub top_score: String,
    pub top_timer: String,
    pub top_sub: String,
    pub bomb_alert: String,
    pub streak_banner: String,
    pub banner: String,
    pub action_bar: String,
    pub hint: String,
    pub hp_line: String,
    pub money_line: String,
    pub ammo_line: String,
    pub slots_line: String,
    pub killfeed: Vec<String>,
    pub low_hp: bool,
    pub is_defuse: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BuyVm {
    pub money: u32,
    pub team: u8,
    pub is_dm: bool,
    pub primary_weapon: u8,
    pub secondary_weapon: u8,
    pub armor: u16,
    pub helmet: u8,
    pub has_defuse_kit: u8,
    pub he_count: u8,
    pub flash_count: u8,
    pub smoke_count: u8,
    pub ammo_full: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScoreRow {
    pub name: String,
    pub kills: u16,
    pub deaths: u16,
    pub money: u32,
    pub alive: bool,
    pub is_bot: bool,
    pub has_c4: bool,
    pub is_self: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScoreVm {
    pub header: String,
    pub ping: String,
    pub ct_score: u16,
    pub t_score: u16,
    pub ct_rows: Vec<ScoreRow>,
    pub t_rows: Vec<ScoreRow>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PauseVm {
    pub sens_pct: u32,
    pub mode_label: String,
}

pub fn setup_ui(engine: &mut Engine) -> Result<(), String> {
    let err = |e: PluginError| e.to_string();
    engine.add_plugin(UiPlugin::new()).map_err(err)?;
    engine.insert_resource(MenuVm::default());
    engine.insert_resource(HudVm::default());
    engine.insert_resource(BuyVm::default());
    engine.insert_resource(ScoreVm::default());
    engine.insert_resource(PauseVm::default());

    engine.add_plugin(UiView::new("main_menu", menu_view).layer(Layer::fill(10)).when(changed::<MenuVm>())).map_err(err)?;
    engine.add_plugin(UiView::new("hud", hud_view).layer(Layer::fill(1)).when(changed::<HudVm>())).map_err(err)?;
    engine.add_plugin(UiView::new("buy_menu", buy_view).layer(Layer::fill(8)).when(changed::<BuyVm>())).map_err(err)?;
    engine.add_plugin(UiView::new("scoreboard", score_view).layer(Layer::fill(7)).when(changed::<ScoreVm>())).map_err(err)?;
    engine.add_plugin(UiView::new("pause_menu", pause_view).layer(Layer::fill(9)).when(changed::<PauseVm>())).map_err(err)?;
    Ok(())
}

fn menu_view(vm: &MenuVm) -> El<UiMsg> {
    let map_btn = |id: u8, label: &str, key: &str| {
        let active = vm.map_id == id;
        button(if active { format!("[ {label} ]") } else { label.to_string() })
            .key(key)
            .padding((12.0, 6.0))
            .on_click(UiMsg::PickMap(id))
    };
    let mode_btn = |id: u8, label: &str, key: &str| {
        let active = vm.mode == id;
        button(if active { format!("[ {label} ]") } else { label.to_string() })
            .key(key)
            .padding((12.0, 6.0))
            .on_click(UiMsg::PickMode(id))
    };
    let team_btn = |id: u8, label: &str, key: &str| {
        let active = vm.team == id;
        button(if active { format!("[ {label} ]") } else { label.to_string() })
            .key(key)
            .padding((12.0, 6.0))
            .on_click(UiMsg::PickTeam(id))
    };

    let mut panel = column![
        text("ADANA 1.6").key("title").font_size(32.0).bold(true).text_color(COL_AMBER),
        text("Classic Tactical FPS  •  Native + Web  •  de_dust2 & cs_assault")
            .key("sub")
            .font_size(13.0)
            .text_color(COL_MUTED),
        row![
            text("Name:").key("nlbl").font_size(14.0).text_color(COL_TEXT).width(Size::Px(90.0)),
            text_input(vm.name.clone()).key("name_in").width(Size::Px(260.0)).on_input(UiMsg::SetName),
        ]
        .gap(8.0)
        .align(Align::Center),
        text("--- OFFLINE VS BOTS ---").key("h_off").font_size(14.0).bold(true).text_color(COL_GREEN),
        row![
            text("Map:").key("mlbl").font_size(14.0).text_color(COL_TEXT).width(Size::Px(70.0)),
            map_btn(MAP_DUST2, "de_dust2", "m_d2"),
            map_btn(MAP_ASSAULT, "cs_assault", "m_as"),
        ]
        .gap(8.0)
        .align(Align::Center),
        row![
            text("Mode:").key("glbl").font_size(14.0).text_color(COL_TEXT).width(Size::Px(70.0)),
            mode_btn(MODE_DEFUSE, "Defuse (C4)", "md_def"),
            mode_btn(MODE_DEATHMATCH, "Deathmatch", "md_dm"),
        ]
        .gap(8.0)
        .align(Align::Center),
        row![
            text("Team:").key("tlbl").font_size(14.0).text_color(COL_TEXT).width(Size::Px(70.0)),
            team_btn(TEAM_CT, "Counter-T", "tm_ct"),
            team_btn(TEAM_T, "Terrorist", "tm_t"),
            text(format!("Bots: {}", vm.bots)).key("bcnt").font_size(14.0).text_color(COL_AMBER),
            button("-").key("b_dec").padding((8.0, 4.0)).on_click(UiMsg::DeltaBots(-2)),
            button("+").key("b_inc").padding((8.0, 4.0)).on_click(UiMsg::DeltaBots(2)),
        ]
        .gap(8.0)
        .align(Align::Center),
        button("PLAY OFFLINE WITH BOTS")
            .key("play_off")
            .width(Size::Fill)
            .padding((16.0, 10.0))
            .bold(true)
            .on_click(UiMsg::StartOffline),
        text("--- MULTIPLAYER SERVER (WEBSOCKET / TAILSCALE / PLAYIT) ---")
            .key("h_mp")
            .font_size(14.0)
            .bold(true)
            .text_color(COL_CT),
        row![
            text("Server:").key("slbl").font_size(14.0).text_color(COL_TEXT).width(Size::Px(70.0)),
            text_input(vm.server_url.clone()).key("srv_in").width(Size::Px(280.0)).on_input(UiMsg::SetServer),
        ]
        .gap(8.0)
        .align(Align::Center),
        button("CONNECT TO SERVER")
            .key("play_mp")
            .width(Size::Fill)
            .padding((16.0, 10.0))
            .bold(true)
            .on_click(UiMsg::ConnectOnline),
        text("WASD Move | Mouse Aim | LMB Fire | RMB Scope / Stab | F Inspect | B Buy | E Plant/Defuse | 1-5 Weapons | Tab Score")
            .key("controls")
            .font_size(11.5)
            .text_color(COL_MUTED)
            .text_align(TextAlign::Center),
    ]
    .gap(10.0)
    .padding(22.0)
    .width(Size::Px(540.0))
    .background(BG_PANEL)
    .align(Align::Center);

    if !vm.error.is_empty() {
        panel = panel.child(text(vm.error.clone()).key("err").font_size(13.0).bold(true).text_color(COL_RED));
    }

    container()
        .width(Size::Fill)
        .height(Size::Fill)
        .align(Align::Center)
        .justify(Justify::Center)
        .background(Color::rgba(0.03, 0.04, 0.03, 0.62))
        .child(panel)
}

fn hud_view(vm: &HudVm) -> El<UiMsg> {
    let mut tac_panel = column![
        text(vm.loc_line.clone()).key("loc").font_size(12.5).bold(true).text_color(COL_AMBER),
        text(vm.alive_line.clone()).key("alive").font_size(12.0).bold(true).text_color(COL_TEXT),
    ]
    .key("tac")
    .padding((10.0, 6.0))
    .background(BG_HUD)
    .gap(2.0);
    if vm.in_buy_zone {
        tac_panel = tac_panel.child(
            text("[BUY ZONE - PRESS B]")
                .key("bzone")
                .font_size(11.5)
                .bold(true)
                .text_color(COL_GREEN),
        );
    }

    let top_bar = column![
        row![
            text(vm.top_score.clone()).key("ts").font_size(16.0).bold(true).text_color(COL_AMBER),
            text(vm.top_timer.clone()).key("tt").font_size(18.0).bold(true).text_color(COL_TEXT),
        ]
        .gap(16.0)
        .padding((14.0, 6.0))
        .background(BG_HUD),
        text(vm.top_sub.clone())
            .key("tsub")
            .font_size(12.0)
            .text_color(COL_TEXT)
            .padding((10.0, 2.0))
            .background(BG_HUD),
    ]
    .align(Align::Center)
    .gap(2.0);

    let mut kf = column().key("kf").gap(3.0).align(Align::End);
    for (i, line) in vm.killfeed.iter().enumerate() {
        kf = kf.child(
            text(line.clone())
                .key(format!("kf{i}"))
                .font_size(12.5)
                .bold(true)
                .text_color(COL_TEXT)
                .background(BG_HUD)
                .padding((8.0, 2.0)),
        );
    }

    let mut center_col = column().key("mid").gap(6.0).align(Align::Center);
    if !vm.bomb_alert.is_empty() {
        center_col = center_col.child(
            text(vm.bomb_alert.clone())
                .key("balert")
                .font_size(16.0)
                .bold(true)
                .text_color(COL_RED)
                .background(BG_HUD)
                .padding((12.0, 4.0)),
        );
    }
    if !vm.streak_banner.is_empty() {
        center_col = center_col.child(
            text(vm.streak_banner.clone())
                .key("streak")
                .font_size(24.0)
                .bold(true)
                .text_color(COL_GREEN)
                .background(BG_PANEL)
                .padding((20.0, 6.0)),
        );
    }
    if !vm.banner.is_empty() {
        center_col = center_col.child(
            text(vm.banner.clone())
                .key("banner")
                .font_size(22.0)
                .bold(true)
                .text_color(COL_AMBER)
                .background(BG_PANEL)
                .padding((18.0, 8.0)),
        );
    }
    if !vm.action_bar.is_empty() {
        center_col = center_col.child(
            text(vm.action_bar.clone())
                .key("act")
                .font_size(15.0)
                .bold(true)
                .text_color(COL_GREEN)
                .background(BG_HUD)
                .padding((12.0, 4.0)),
        );
    }

    let hint_box = if !vm.hint.is_empty() {
        text(vm.hint.clone())
            .key("hint")
            .font_size(12.5)
            .text_color(COL_TEXT)
            .background(BG_HUD)
            .padding((10.0, 4.0))
    } else {
        text("").key("hint")
    };

    let hp_color = if vm.low_hp { COL_RED } else { COL_AMBER };
    let bottom_left = column![
        text(vm.hp_line.clone()).key("hp").font_size(22.0).bold(true).text_color(hp_color),
        text(vm.slots_line.clone()).key("slots").font_size(12.0).text_color(COL_MUTED),
    ]
    .padding((12.0, 8.0))
    .background(BG_HUD)
    .gap(2.0);

    let bottom_right = column![
        text(vm.money_line.clone()).key("mon").font_size(17.0).bold(true).text_color(COL_GREEN),
        text(vm.ammo_line.clone()).key("amm").font_size(22.0).bold(true).text_color(COL_AMBER),
    ]
    .padding((12.0, 8.0))
    .background(BG_HUD)
    .align(Align::End)
    .gap(2.0);

    let top_row = row![
        container().width(Size::Px(240.0)).align(Align::Start).child(tac_panel),
        container().width(Size::Fill).align(Align::Center).child(top_bar),
        container().width(Size::Px(260.0)).align(Align::End).child(kf),
    ]
    .width(Size::Fill)
    .padding(10.0);

    let bottom_row = row![
        bottom_left,
        container().width(Size::Fill).align(Align::Center).justify(Justify::End).child(hint_box),
        bottom_right,
    ]
    .width(Size::Fill)
    .padding(12.0)
    .align(Align::End);

    column![
        top_row,
        container().width(Size::Fill).height(Size::Fill).align(Align::Center).justify(Justify::Start).padding((0.0, 28.0)).child(center_col),
        bottom_row,
    ]
    .key("hud_root")
    .class("hud-pass")
    .width(Size::Fill)
    .height(Size::Fill)
}

fn buy_view(vm: &BuyVm) -> El<UiMsg> {
    let is_owned = |item: BuyItem| match item {
        BuyItem::Ak47 => vm.primary_weapon == WeaponId::Ak47 as u8,
        BuyItem::M4a1 => vm.primary_weapon == WeaponId::M4a1 as u8,
        BuyItem::Awp => vm.primary_weapon == WeaponId::Awp as u8,
        BuyItem::Mp5 => vm.primary_weapon == WeaponId::Mp5 as u8,
        BuyItem::Deagle => vm.secondary_weapon == WeaponId::Deagle as u8,
        BuyItem::Usp => vm.secondary_weapon == WeaponId::Usp as u8,
        BuyItem::Glock18 => vm.secondary_weapon == WeaponId::Glock18 as u8,
        BuyItem::Kevlar => vm.armor >= 100,
        BuyItem::KevlarHelmet => vm.armor >= 100 && vm.helmet != 0,
        BuyItem::DefuseKit => vm.has_defuse_kit != 0,
        BuyItem::HeGrenade => vm.he_count >= 1,
        BuyItem::Flashbang => vm.flash_count >= 2,
        BuyItem::SmokeGrenade => vm.smoke_count >= 1,
        BuyItem::PrimaryAmmo => vm.ammo_full,
        BuyItem::None => false,
    };

    let item_btn = |hotkey: &str, item: BuyItem, key: &str| {
        let price = if vm.is_dm { 0 } else { item.price() };
        let owned = is_owned(item);
        let affordable = vm.money >= price;
        let label = if owned {
            format!("[{hotkey}] {}  [OWNED]", item.label())
        } else if price == 0 {
            format!("[{hotkey}] {}  (FREE)", item.label())
        } else {
            format!("[{hotkey}] {}  (${price})", item.label())
        };
        let tc = if owned {
            COL_GREEN
        } else if affordable {
            COL_TEXT
        } else {
            COL_MUTED
        };
        button(label)
            .key(key)
            .width(Size::Px(245.0))
            .padding((10.0, 6.0))
            .text_color(tc)
            .on_click(UiMsg::Buy(item as u8))
    };

    let left_col = column![
        text("RIFLES & SMG").key("bh1").font_size(13.0).bold(true).text_color(COL_AMBER),
        item_btn("1", BuyItem::Ak47, "buy_ak"),
        item_btn("2", BuyItem::M4a1, "buy_m4"),
        item_btn("3", BuyItem::Awp, "buy_awp"),
        item_btn("4", BuyItem::Mp5, "buy_mp5"),
        text("PISTOLS").key("bh2").font_size(13.0).bold(true).text_color(COL_AMBER),
        item_btn("5", BuyItem::Deagle, "buy_dg"),
        item_btn("-", BuyItem::Usp, "buy_usp"),
        item_btn("-", BuyItem::Glock18, "buy_glk"),
    ]
    .gap(6.0);

    let mut right_col = column![
        text("EQUIPMENT").key("bh3").font_size(13.0).bold(true).text_color(COL_AMBER),
        item_btn("6", BuyItem::KevlarHelmet, "buy_kh"),
        item_btn("-", BuyItem::Kevlar, "buy_kv"),
    ]
    .gap(6.0);
    if vm.team == TEAM_CT {
        right_col = right_col.child(item_btn("7", BuyItem::DefuseKit, "buy_kit"));
    }
    right_col = right_col
        .child(text("GRENADES & AMMO").key("bh4").font_size(13.0).bold(true).text_color(COL_AMBER))
        .child(item_btn("8", BuyItem::HeGrenade, "buy_he"))
        .child(item_btn("9", BuyItem::Flashbang, "buy_fl"))
        .child(item_btn("0", BuyItem::SmokeGrenade, "buy_sm"))
        .child(item_btn("-", BuyItem::PrimaryAmmo, "buy_am"));

    let panel = column![
        row![
            text("BUY MENU (Press B or 1-0)").key("bt").font_size(18.0).bold(true).text_color(COL_AMBER),
            text(format!("Cash: ${}", vm.money)).key("bm").font_size(18.0).bold(true).text_color(COL_GREEN),
        ]
        .gap(32.0),
        row![left_col, right_col].gap(20.0),
        button("CLOSE [B / ESC]").key("buy_close").padding((16.0, 6.0)).on_click(UiMsg::CloseBuy),
    ]
    .gap(12.0)
    .padding(18.0)
    .background(BG_PANEL)
    .align(Align::Center);

    container()
        .width(Size::Fill)
        .height(Size::Fill)
        .align(Align::Center)
        .justify(Justify::Center)
        .child(panel)
}

fn score_view(vm: &ScoreVm) -> El<UiMsg> {
    let render_team = |title: String, color: Color, rows: &[ScoreRow], pfx: &str| {
        let mut col = column![text(title).key(format!("{pfx}_h")).font_size(15.0).bold(true).text_color(color)].gap(3.0);
        for (i, r) in rows.iter().enumerate() {
            let tag = if r.has_c4 {
                " [C4]"
            } else if !r.alive {
                " [DEAD]"
            } else {
                ""
            };
            let bot = if r.is_bot { " (BOT)" } else { "" };
            let line = format!("{}{bot}{tag}    K:{}  D:{}   ${}", r.name, r.kills, r.deaths, r.money);
            let tc = if r.is_self { COL_AMBER } else if r.alive { COL_TEXT } else { COL_MUTED };
            col = col.child(text(line).key(format!("{pfx}_{i}")).font_size(13.0).text_color(tc));
        }
        col.width(Size::Px(310.0)).padding(8.0).background(BG_HUD)
    };

    let panel = column![
        row![
            text(vm.header.clone()).key("sh").font_size(18.0).bold(true).text_color(COL_AMBER),
            text(vm.ping.clone()).key("sp").font_size(14.0).text_color(COL_MUTED),
        ]
        .gap(24.0),
        row![
            render_team(format!("COUNTER-TERRORISTS  ({})", vm.ct_score), COL_CT, &vm.ct_rows, "ct"),
            render_team(format!("TERRORISTS  ({})", vm.t_score), COL_T, &vm.t_rows, "t"),
        ]
        .gap(14.0),
    ]
    .gap(12.0)
    .padding(18.0)
    .background(BG_PANEL)
    .align(Align::Center);

    container()
        .width(Size::Fill)
        .height(Size::Fill)
        .align(Align::Center)
        .justify(Justify::Center)
        .class("hud-pass")
        .child(panel)
}

fn pause_view(vm: &PauseVm) -> El<UiMsg> {
    let panel = column![
        text("PAUSED — ADANA 1.6").key("pt").font_size(22.0).bold(true).text_color(COL_AMBER),
        text(vm.mode_label.clone()).key("pm").font_size(13.0).text_color(COL_MUTED),
        button("RESUME GAME").key("p_res").width(Size::Fill).padding((14.0, 8.0)).on_click(UiMsg::Resume),
        row![
            button("JOIN CT").key("p_ct").padding((12.0, 6.0)).on_click(UiMsg::SwitchTeam(TEAM_CT)),
            button("JOIN T").key("p_t").padding((12.0, 6.0)).on_click(UiMsg::SwitchTeam(TEAM_T)),
        ]
        .gap(10.0),
        row![
            text(format!("Mouse Sensitivity: {}%", vm.sens_pct)).key("ps").font_size(14.0).text_color(COL_TEXT),
            button("-").key("s_dn").padding((8.0, 4.0)).on_click(UiMsg::DeltaSens(-1)),
            button("+").key("s_up").padding((8.0, 4.0)).on_click(UiMsg::DeltaSens(1)),
        ]
        .gap(8.0)
        .align(Align::Center),
        button("MAIN MENU / DISCONNECT").key("p_menu").width(Size::Fill).padding((14.0, 8.0)).on_click(UiMsg::BackToMenu),
    ]
    .gap(10.0)
    .padding(22.0)
    .width(Size::Px(360.0))
    .background(BG_PANEL)
    .align(Align::Center);

    container()
        .width(Size::Fill)
        .height(Size::Fill)
        .align(Align::Center)
        .justify(Justify::Center)
        .background(Color::rgba(0.02, 0.03, 0.02, 0.55))
        .child(panel)
}

fn publish<T: PartialEq + Send + Sync + 'static>(cx: &mut Ctx<'_>, value: T) {
    if cx.resources.get::<T>().is_none_or(|old| *old != value) {
        cx.resources.insert(value);
    }
}

pub fn update_ui_system(cx: &mut Ctx<'_>) {
    let msgs: Vec<UiMsg> = cx.events::<UiMsg>().iter().cloned().collect();
    let mut want_offline = false;
    let mut want_online = false;
    let mut want_menu = false;

    if let Some(st) = cx.resources.get_mut::<ClientState>() {
        for msg in msgs {
            match msg {
                UiMsg::SetName(s) => st.player_name = s.chars().take(12).collect(),
                UiMsg::SetServer(s) => st.server_url = s,
                UiMsg::PickMap(m) => st.selected_map = m,
                UiMsg::PickMode(m) => st.selected_mode = m,
                UiMsg::PickTeam(t) => st.selected_team = t,
                UiMsg::DeltaBots(d) => {
                    let next = (st.selected_bots as i32 + d).clamp(0, 12) as usize;
                    st.selected_bots = next;
                }
                UiMsg::StartOffline => want_offline = true,
                UiMsg::ConnectOnline => want_online = true,
                UiMsg::Resume => {
                    st.screen = Screen::Playing;
                    st.buy_menu_open = false;
                    cx.commands.set_cursor_grab(true);
                    cx.commands.set_cursor_visible(false);
                }
                UiMsg::SwitchTeam(t) => {
                    st.pending_team_req = t;
                    st.screen = Screen::Playing;
                    cx.commands.set_cursor_grab(true);
                    cx.commands.set_cursor_visible(false);
                }
                UiMsg::DeltaSens(d) => {
                    st.sensitivity = (st.sensitivity + d as f32 * 0.0004).clamp(0.0008, 0.0080);
                }
                UiMsg::BackToMenu => want_menu = true,
                UiMsg::Buy(item) => {
                    st.pending_buy_req = item;
                    st.buy_menu_open = false;
                    cx.commands.set_cursor_grab(true);
                    cx.commands.set_cursor_visible(false);
                }
                UiMsg::CloseBuy => {
                    st.buy_menu_open = false;
                    cx.commands.set_cursor_grab(true);
                    cx.commands.set_cursor_visible(false);
                }
            }
        }
    }

    if want_offline {
        start_offline_ctx(cx);
    } else if want_online {
        connect_online_ctx(cx);
    } else if want_menu {
        return_to_menu_ctx(cx);
    }

    let local_ent = find_local_entity(cx);
    let local_p = local_ent.and_then(|e| cx.world.get::<&NetPlayer>(e).ok().map(|p| (*p).clone()));
    let local_pos = local_ent.and_then(|e| cx.world.get::<&PlayerBody>(e).ok().map(|b| b.pos()));
    let match_m = cx.world.query::<&NetMatch>().iter().next().cloned();
    let online_status = cx.resources.get::<ClientSession<PlayerInput>>().map(|s| (s.status(), s.round_trip()));

    let (mut ct_alive, mut t_alive) = (0usize, 0usize);
    for p in cx.world.query::<&NetPlayer>().iter() {
        if p.alive != 0 {
            if p.team == TEAM_CT {
                ct_alive += 1;
            } else if p.team == TEAM_T {
                t_alive += 1;
            }
        }
    }
    let (callout, in_buy_zone) = match (cx.resources.get::<ActiveMap>(), local_pos, &local_p) {
        (Some(map), Some(pos), Some(p)) => (
            map.callout_at(pos),
            match_m.as_ref().is_some_and(|m| m.mode == MODE_DEFUSE)
                && p.alive != 0
                && map.in_buy_zone(p.team, pos),
        ),
        _ => ("", false),
    };

    let (
        screen,
        session,
        menu_vm,
        pause_vm,
        buy_open,
        score_open,
        killfeed_lines,
        pointer_locked,
        streak_banner,
    ) = {
        let Some(st) = cx.resources.get::<ClientState>() else { return };
        let menu_vm = MenuVm {
            name: st.player_name.clone(),
            server_url: st.server_url.clone(),
            map_id: st.selected_map,
            mode: st.selected_mode,
            bots: st.selected_bots,
            team: st.selected_team,
            error: st.connect_error.clone(),
        };
        let pause_vm = PauseVm {
            sens_pct: ((st.sensitivity / 0.0024) * 100.0).round() as u32,
            mode_label: match st.session {
                SessionKind::Offline => "Offline vs Bots".into(),
                SessionKind::Online => format!("Server: {}", st.server_url),
                SessionKind::None => String::new(),
            },
        };
        let kf: Vec<String> = st.killfeed.iter().map(|k| k.text.clone()).collect();
        let sb = if st.streak_timer > 0.0 { st.streak_banner.clone() } else { String::new() };
        (
            st.screen,
            st.session,
            menu_vm,
            pause_vm,
            st.buy_menu_open,
            st.scoreboard_open,
            kf,
            st.pointer_locked,
            sb,
        )
    };

    publish(cx, menu_vm);
    publish(cx, pause_vm);

    if let Some(views) = cx.resources.get_mut::<UiViews>() {
        views.set_enabled("main_menu", screen == Screen::Menu);
        views.set_enabled("hud", screen != Screen::Menu);
        views.set_enabled("buy_menu", screen == Screen::Playing && buy_open);
        views.set_enabled("scoreboard", screen == Screen::Playing && score_open);
        views.set_enabled("pause_menu", screen == Screen::Paused);
    }

    if screen == Screen::Menu {
        return;
    }

    // Build HUD ViewModel
    let mut hud = HudVm {
        loc_line: if callout.is_empty() { String::new() } else { format!("LOC: {callout}") },
        alive_line: format!("CT {ct_alive}  |  T {t_alive}"),
        in_buy_zone,
        streak_banner,
        killfeed: killfeed_lines,
        ..Default::default()
    };
    if let Some(m) = &match_m {
        hud.is_defuse = m.mode == MODE_DEFUSE;
        let secs = if m.bomb_state == BOMB_PLANTED { m.bomb_ticks / 60 } else { m.phase_ticks / 60 };
        hud.top_score = format!("CT {}  -  {} T", m.ct_score, m.t_score);
        hud.top_timer = format!("{:02}:{:02}", secs / 60, secs % 60);
        let map_name = if m.map_id == MAP_ASSAULT { "cs_assault" } else { "de_dust2" };
        let mode_name = if m.mode == MODE_DEFUSE { "DEFUSE" } else { "DEATHMATCH" };
        hud.top_sub = format!("{map_name}  •  {mode_name}  •  Round {}", m.round);

        if m.bomb_state == BOMB_PLANTED {
            let site = if m.bomb_site == 1 { "A" } else { "B" };
            hud.bomb_alert = format!("BOMB PLANTED AT SITE {site}!  ({}s)", m.bomb_ticks / 60);
        } else if m.bomb_state == BOMB_DEFUSED {
            hud.bomb_alert = "THE BOMB HAS BEEN DEFUSED".into();
        } else if m.bomb_state == BOMB_EXPLODED {
            hud.bomb_alert = "TARGET DESTROYED!".into();
        }

        hud.banner = match m.phase {
            PHASE_FREEZE => format!("FREEZE TIME — PRESS [B] TO BUY ({}s)", m.phase_ticks / 60 + 1),
            PHASE_ROUND_END => match m.winner_team {
                TEAM_CT => "COUNTER-TERRORISTS WIN!".into(),
                TEAM_T => "TERRORISTS WIN!".into(),
                _ => "ROUND OVER".into(),
            },
            PHASE_MATCH_END => match m.winner_team {
                TEAM_CT => "MATCH OVER — COUNTER-TERRORISTS WIN!".into(),
                TEAM_T => "MATCH OVER — TERRORISTS WIN!".into(),
                _ => "MATCH OVER".into(),
            },
            _ => String::new(),
        };
    } else if session == SessionKind::Online {
        hud.banner = match online_status.map(|(s, _)| s) {
            Some(ClientStatus::Connecting) => "CONNECTING TO SERVER...".into(),
            Some(ClientStatus::Rejected(r)) => format!("REJECTED: {r:?}"),
            Some(ClientStatus::Disconnected(r)) => format!("DISCONNECTED: {r:?}"),
            _ => "JOINING MATCH...".into(),
        };
    }

    if let Some(p) = &local_p {
        let helm = if p.helmet != 0 { "+H" } else { "" };
        let kit = if p.has_defuse_kit != 0 { "  [DEFUSE KIT]" } else { "" };
        let c4 = if p.has_c4 != 0 { "  [C4]" } else { "" };
        hud.hp_line = format!("HP {:>3}   ARMOR {:>3}{helm}{kit}{c4}", p.hp, p.armor);
        hud.low_hp = p.alive != 0 && p.hp < 30;
        hud.money_line = format!("$ {}", p.money);
        let w = p.weapon_id();
        hud.ammo_line = if p.reload_ticks > 0 {
            format!("{}  RELOADING...", w.spec().short_name)
        } else if w.is_gun() {
            format!("{}   {} / {}", w.spec().short_name, p.ammo_mag, p.ammo_reserve)
        } else {
            w.spec().short_name.to_string()
        };
        let p_name = if p.primary_weapon != 0 { WeaponId::from_u8(p.primary_weapon).spec().short_name } else { "-" };
        let s_name = if p.secondary_weapon != 0 { WeaponId::from_u8(p.secondary_weapon).spec().short_name } else { "-" };
        hud.slots_line = format!(
            "[1] {p_name}  [2] {s_name}  [3] KNIFE  [4] HE:{} FL:{} SM:{}",
            p.he_count, p.flash_count, p.smoke_count
        );

        if p.action_kind == 1 {
            hud.action_bar = format!("PLANTING C4... {}%", p.action_progress);
        } else if p.action_kind == 2 {
            hud.action_bar = format!("DEFUSING C4... {}%", p.action_progress);
        } else if p.alive == 0 {
            hud.hint = if match_m.as_ref().is_some_and(|m| m.mode == MODE_DEATHMATCH) {
                format!("RESPAWNING IN {}s...", p.respawn_ticks / 60 + 1)
            } else {
                "ELIMINATED — WAITING FOR NEXT ROUND".into()
            };
        } else if !pointer_locked && !buy_open {
            hud.hint = "Click viewport to lock mouse • [F] Inspect • [RMB] Scope / Stab • [B] Buy • [E] Plant/Defuse • [ESC] Pause".into();
        }

        let ammo_full = !w.is_gun() || p.ammo_reserve >= w.spec().max_reserve;
        publish(
            cx,
            BuyVm {
                money: p.money,
                team: p.team,
                is_dm: match_m.as_ref().is_some_and(|m| m.mode == MODE_DEATHMATCH),
                primary_weapon: p.primary_weapon,
                secondary_weapon: p.secondary_weapon,
                armor: p.armor,
                helmet: p.helmet,
                has_defuse_kit: p.has_defuse_kit,
                he_count: p.he_count,
                flash_count: p.flash_count,
                smoke_count: p.smoke_count,
                ammo_full,
            },
        );
    }

    publish(cx, hud);

    if score_open {
        let mut ct_rows = Vec::new();
        let mut t_rows = Vec::new();
        for (ent, p) in cx.world.query::<(Entity, &NetPlayer)>().iter() {
            let r = ScoreRow {
                name: p.display_name(),
                kills: p.kills,
                deaths: p.deaths,
                money: p.money,
                alive: p.alive != 0,
                is_bot: p.is_bot != 0,
                has_c4: p.has_c4 != 0,
                is_self: Some(ent) == local_ent,
            };
            if p.team == TEAM_CT {
                ct_rows.push(r);
            } else {
                t_rows.push(r);
            }
        }
        ct_rows.sort_by_key(|r| std::cmp::Reverse(r.kills));
        t_rows.sort_by_key(|r| std::cmp::Reverse(r.kills));
        let ping = match session {
            SessionKind::Offline => "Offline (0 ms)".into(),
            SessionKind::Online => online_status
                .and_then(|(_, rtt)| rtt)
                .map(|d| format!("Ping: {} ms", d.as_millis()))
                .unwrap_or_else(|| "Ping: -".into()),
            SessionKind::None => String::new(),
        };
        let (ct_score, t_score, header) = match &match_m {
            Some(m) => (
                m.ct_score,
                m.t_score,
                format!(
                    "ADANA 1.6 — {} ({})",
                    if m.map_id == MAP_ASSAULT { "cs_assault" } else { "de_dust2" },
                    if m.mode == MODE_DEFUSE { "Defuse" } else { "Deathmatch" }
                ),
            ),
            None => (0, 0, "ADANA 1.6".into()),
        };
        publish(cx, ScoreVm { header, ping, ct_score, t_score, ct_rows, t_rows });
    }
}
