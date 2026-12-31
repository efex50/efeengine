//! Screen UI built with `efeengine-ui`: top bar, province & diplomacy panel, start screen,
//! notifications, victory/defeat overlay, toast, cursor-following tooltip (avoiding troop pills),
//! and async map loader.

mod panel;
mod screens;
mod top_bar;

use efeengine_core::prelude::*;
use efeengine_ui::view::*;
use efeengine_ui::{Anchor, Border, Color, Edges, Layer, Size, Theme, UiTree, WidgetId};

use crate::maps::MapEntry;
use crate::sim::Difficulty;
use crate::text::Lang;

pub const TOP_BAR: &str = "top_bar";
pub const PANEL: &str = "province_panel";
pub const TOAST: &str = "toast";
pub const LOADER: &str = "loader";
pub const START_SCREEN: &str = "start_screen";
pub const OUTCOME: &str = "outcome";
pub const NOTIFICATIONS: &str = "notifications";
pub const AUTOSAVE_SIGN: &str = "autosave_sign";
pub const HELP: &str = "help_window";
const TOOLTIP_LAYER: &str = "tooltip";

/// Logical width below which the top bar switches to compact labels.
pub const COMPACT_WIDTH_PX: f32 = 1040.0;
/// Logical width below which the top bar stacks into compact phone rows.
pub const PHONE_WIDTH_PX: f32 = 640.0;
/// Logical pixels reserved at the top for the desktop top bar.
pub const TOP_BAR_HEIGHT_PX: f32 = 76.0;
/// Logical pixels reserved at the top when the portrait phone top bar stacks into multiple rows.
pub const TOP_BAR_HEIGHT_PHONE_PX: f32 = 142.0;

/// Returns the vertical logical inset occupied by the top bar at `win_logical_w`.
pub fn top_bar_reserved_px(win_logical_w: f32) -> f32 {
    if win_logical_w < PHONE_WIDTH_PX { TOP_BAR_HEIGHT_PHONE_PX } else { TOP_BAR_HEIGHT_PX }
}

/// Computes a province panel width that fits comfortably on desktop and narrow phones.
pub fn panel_width_for_viewport(win_logical_w: f32) -> f32 {
    (win_logical_w - 28.0).clamp(260.0, 360.0)
}

/// Actions emitted by UI buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMsg {
    ToggleLang,
    TogglePause,
    SetSpeed(u8),
    ToggleAutoDefense,
    QuickSave,
    QuickLoad,
    OpenMenu,
    ToggleHelp,
    CloseHelp,
    OpenMapPicker,
    SelectMap(usize),
    RetryLoad,
    SelectDifficulty(Difficulty),
    StartGame,
    ContinueGame,
    ClosePanel,
    Recruit(u32),
    RecruitAlongBorder,
    AttackAlongFront,
    FocusNotification(usize),
    ToggleMoveMode,
    SetMoveRatio(u8),
    MoveToSelected,
    DeclareWar,
    WhitePeace,
    AnnexPeace,
    AcceptPeaceOffer,
    RejectPeaceOffer,
    ContinueForever,
    NewGame,
}

/// Foreign country diplomacy info displayed inside the province panel.
#[derive(Debug, Clone, PartialEq)]
pub struct ForeignDiplomacyView {
    pub country_name: String,
    pub country_code: String,
    pub relation: i16,
    pub aggressiveness: u16,
    pub at_war: bool,
    pub allied: bool,
    pub truce_date: Option<String>,
    pub player_army: u32,
    pub target_army_with_allies: u32,
    pub war_score: i32,
    pub occupied_by_player: usize,
    pub accepts_white_peace: bool,
    pub accepts_annex_peace: bool,
    pub can_declare_war: bool,
    pub incoming_offer_is_annex: Option<bool>,
    pub border_recruit_provinces: usize,
    pub max_recruit_for_player: u32,
    pub front_attack_ready: usize,
}

/// One notification entry displayed in the bottom-right stack.
#[derive(Debug, Clone, PartialEq)]
pub struct NotificationItem {
    pub text: String,
    /// World coordinates to glide the camera to when clicked.
    pub focus_pos: Option<[f32; 2]>,
}

/// Snapshot of the selected province shown in the side panel.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectedProvinceView {
    pub id: String,
    pub name: String,
    pub owner_name: String,
    pub owner_code: String,
    pub owner_color: [u8; 3],
    pub occupier: Option<(String, String)>,
    pub neighbours: usize,
    pub area_km2: f32,
    pub value: u32,
    pub is_coastal: bool,
    pub integration: u8,
    pub troops: u32,
    pub battle: Option<(u32, u32, bool)>,
    pub is_player_controlled: bool,
    pub can_recruit: bool,
    pub max_recruit: u32,
    pub multi_selected_count: usize,
    pub can_move_target: bool,
    pub diplomacy: Option<ForeignDiplomacyView>,
}

/// Save summary shown on the start screen's Continue button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinueSummary {
    pub country_name: String,
    pub date: String,
    pub slot: &'static str,
}

/// Snapshot shown on the Start screen.
#[derive(Debug, Clone, PartialEq)]
pub struct StartScreenView {
    pub map_name: String,
    pub country_name: String,
    pub country_code: String,
    pub country_color: [u8; 3],
    pub province_count: usize,
    pub total_value: u64,
    pub starting_troops: u32,
    pub difficulty: Difficulty,
    pub continue_info: Option<ContinueSummary>,
    pub has_multiple_maps: bool,
}

/// Snapshot shown on Victory / Defeat overlay.
#[derive(Debug, Clone, PartialEq)]
pub struct OutcomeView {
    pub is_victory: bool,
    pub date: String,
    pub share_pct: u32,
    pub province_count: usize,
    pub can_load_save: bool,
}

/// Complete UI state resource watched by `UiView::when(changed::<HudState>())`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HudState {
    pub lang: Lang,
    pub is_touch: bool,
    pub compact: bool,
    pub phone: bool,
    pub has_multiple_maps: bool,
    pub panel_width: f32,
    pub in_start_screen: bool,
    pub date: String,
    pub paused: bool,
    pub speed: u8,
    pub auto_defense: bool,
    pub occupied_lost_count: usize,
    pub show_paused_hint: bool,
    pub show_help: bool,
    pub show_autosave_sign: bool,
    pub player_name: String,
    pub player_code: String,
    pub player_color: [u8; 3],
    pub province_count: usize,
    pub world_share_pct: u32,
    pub money: u64,
    pub net_money_day: i64,
    pub manpower: u64,
    pub manpower_day: u64,
    pub army_total: u32,
    pub move_mode: bool,
    pub move_ratio_pct: u8,
    pub selected: Option<SelectedProvinceView>,
    pub start_screen: Option<StartScreenView>,
    pub outcome: Option<OutcomeView>,
    pub notifications: Vec<NotificationItem>,
    pub toast: Option<String>,
    pub action_error: Option<String>,
}

/// Phase shown by the centered map loader / picker / error overlay.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum LoaderPhase {
    #[default]
    Hidden,
    LoadingCatalog,
    SelectingMap(Vec<MapEntry>),
    LoadingMap {
        name: String,
        loaded: u64,
        total: Option<u64>,
    },
    Error {
        message: String,
        can_back: bool,
    },
}

/// UI state resource watched by the loader `UiView`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoaderState {
    pub lang: Lang,
    pub phase: LoaderPhase,
}

/// Retained widget ids for the cursor-following tooltip.
pub struct TooltipWidgets {
    layer: WidgetId,
    province: WidgetId,
    country: WidgetId,
    occupier: WidgetId,
    last_text: Option<(String, String, Option<String>)>,
    last_pos: Option<(i32, i32)>,
    visible: bool,
}

/// Installs the UI theme, views, and retained tooltip layer. Requires `UiPlugin` to be added first.
pub fn install(engine: &mut Engine) {
    if engine.resources().contains::<HudState>() {
        return;
    }
    if let Some(tree) = engine.resources_mut().get_mut::<UiTree>() {
        tree.set_theme(map_theme());
        let layer = tree.layer(TOOLTIP_LAYER, Layer::top_left(20).offset(0.0, 0.0));
        let box_id = tree.column(layer).class("panel").gap(4.0).padding(Edges::symmetric(12.0, 8.0)).id();
        let province = tree.text(box_id, "").bold(true).font_size(14.0).id();
        let country = tree.text(box_id, "").class("muted").font_size(13.0).id();
        let occupier = tree.text(box_id, "").font_size(12.0).text_color(Color::hex(0xf5b942)).visible(false).id();
        tree.set_visible(layer, false);
        engine.insert_resource(TooltipWidgets { layer, province, country, occupier, last_text: None, last_pos: None, visible: false });
    }

    engine.insert_resource(HudState { panel_width: 360.0, speed: 1, auto_defense: true, move_ratio_pct: 100, ..HudState::default() });
    engine.insert_resource(LoaderState::default());

    engine
        .add_plugin(
            UiView::new(TOP_BAR, top_bar::top_bar_view)
                .layer(Layer::anchored(10, Anchor::TopLeft).offset(10.0, 10.0))
                .when(changed::<HudState>())
                .enabled(false),
        )
        .expect("top_bar view");
    engine
        .add_plugin(
            UiView::new(PANEL, panel::province_panel_view)
                .layer(Layer::top_left(10).offset(14.0, TOP_BAR_HEIGHT_PX))
                .when(changed::<HudState>())
                .enabled(false),
        )
        .expect("province_panel view");
    engine
        .add_plugin(
            UiView::new(START_SCREEN, screens::start_screen_view)
                .layer(Layer::anchored(25, Anchor::BottomLeft).offset(14.0, 14.0))
                .when(changed::<HudState>())
                .enabled(false),
        )
        .expect("start_screen view");
    engine
        .add_plugin(
            UiView::new(OUTCOME, screens::outcome_view)
                .layer(Layer::anchored(28, Anchor::Center))
                .when(changed::<HudState>())
                .enabled(false),
        )
        .expect("outcome view");
    engine
        .add_plugin(
            UiView::new(NOTIFICATIONS, screens::notifications_view)
                .layer(Layer::anchored(12, Anchor::BottomRight).offset(14.0, 14.0))
                .when(changed::<HudState>())
                .enabled(false),
        )
        .expect("notifications view");
    engine
        .add_plugin(
            UiView::new(AUTOSAVE_SIGN, screens::autosave_sign_view)
                .layer(Layer::anchored(11, Anchor::BottomLeft).offset(12.0, 10.0))
                .when(changed::<HudState>())
                .enabled(false),
        )
        .expect("autosave_sign view");
    engine
        .add_plugin(
            UiView::new(HELP, screens::help_view).layer(Layer::anchored(29, Anchor::Center)).when(changed::<HudState>()).enabled(false),
        )
        .expect("help view");
    engine
        .add_plugin(
            UiView::new(TOAST, screens::toast_view)
                .layer(Layer::anchored(15, Anchor::Bottom).offset(0.0, 18.0))
                .when(changed::<HudState>())
                .enabled(false),
        )
        .expect("toast view");
    engine
        .add_plugin(
            UiView::new(LOADER, screens::loader_view)
                .layer(Layer::anchored(30, Anchor::Center))
                .when(changed::<LoaderState>())
                .enabled(false),
        )
        .expect("loader view");
    // Re-apply responsive layer offsets after UiView reconciles so static UiView layers never
    // reset the phone top-bar inset or centered start card back to desktop values.
    engine.add_system(Stage::PostUpdate, responsive_layer_system).order(100).name("map_game_responsive_layers");
}

fn responsive_layer_system(cx: &mut Ctx<'_>) {
    let win_w = cx.window.logical_size().0;
    if let Some(tree) = cx.resources.get_mut::<UiTree>() {
        sync_responsive_layers(tree, win_w);
    }
}

/// Moves the province panel and start screen to fit the current viewport width.
pub fn sync_responsive_layers(tree: &mut UiTree, win_logical_w: f32) {
    let top_y = top_bar_reserved_px(win_logical_w);
    if let Some(id) = tree.find(PANEL) {
        tree.set_layer(id, Layer::top_left(10).offset(14.0, top_y));
    }
    if let Some(id) = tree.find(START_SCREEN) {
        if win_logical_w < PHONE_WIDTH_PX {
            tree.set_layer(id, Layer::anchored(25, Anchor::Bottom).offset(0.0, 10.0));
        } else {
            tree.set_layer(id, Layer::anchored(25, Anchor::BottomLeft).offset(14.0, 14.0));
        }
    }
}

/// Hides the tooltip layer immediately.
pub fn hide_tooltip(tree: &mut UiTree, widgets: &mut TooltipWidgets) {
    if widgets.visible {
        tree.set_visible(widgets.layer, false);
        widgets.visible = false;
    }
}

fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

/// Computes a tooltip top-left position that stays inside the window, clear of the cursor, and
/// clear of `avoid_rect` (the hovered province's troop pill, if visible).
pub fn place_tooltip(pointer: (f32, f32), window: (f32, f32), est_size: (f32, f32), avoid_rect: Option<[f32; 4]>) -> (i32, i32) {
    let (px, py) = pointer;
    let (ew, eh) = est_size;
    let gap = 18.0;
    let candidates = [(px + gap, py + gap), (px + gap, py - gap - eh), (px - gap - ew, py + gap), (px - gap - ew, py - gap - eh)];
    let in_bounds = |x: f32, y: f32| x >= 6.0 && y >= 6.0 && x + ew <= window.0 - 6.0 && y + eh <= window.1 - 6.0;
    for (x, y) in candidates {
        let r = [x, y, x + ew, y + eh];
        if in_bounds(x, y) && avoid_rect.is_none_or(|av| !rects_overlap(r, av)) {
            return (x.round() as i32, y.round() as i32);
        }
    }
    if let Some(av) = avoid_rect {
        // Place cleanly above or below the troop pill if all cursor corners overlapped it.
        let x = (px + gap).clamp(6.0, (window.0 - ew - 6.0).max(6.0));
        let below = av[3] + 8.0;
        let above = av[1] - eh - 8.0;
        let y = if below + eh <= window.1 - 6.0 { below } else { above.max(6.0) };
        return (x.round() as i32, y.round() as i32);
    }
    let x = if px + gap + ew > window.0 { (px - gap - ew).max(6.0) } else { px + gap };
    let y = if py + gap + eh > window.1 { (py - gap - eh).max(6.0) } else { py + gap };
    (x.round() as i32, y.round() as i32)
}

/// Updates the cursor-following tooltip while avoiding covering `avoid_rect` (the hovered troop pill).
pub fn update_tooltip(
    tree: &mut UiTree,
    widgets: &mut TooltipWidgets,
    content: Option<(String, String, Option<String>)>,
    pointer_logical: Option<(f32, f32)>,
    window_logical: (f32, f32),
    avoid_rect: Option<[f32; 4]>,
) {
    let (Some(data), Some(ptr)) = (content, pointer_logical) else {
        hide_tooltip(tree, widgets);
        return;
    };

    if widgets.last_text.as_ref() != Some(&data) {
        tree.set_text(widgets.province, data.0.clone());
        tree.set_text(widgets.country, data.1.clone());
        match &data.2 {
            Some(occ) => {
                tree.set_text(widgets.occupier, occ.clone());
                tree.set_visible(widgets.occupier, true);
            }
            None => {
                tree.set_visible(widgets.occupier, false);
            }
        }
        widgets.last_text = Some(data);
    }

    let snapped = place_tooltip(ptr, window_logical, (240.0, 74.0), avoid_rect);
    if widgets.last_pos != Some(snapped) {
        tree.layer(TOOLTIP_LAYER, Layer::top_left(20).offset(snapped.0 as f32, snapped.1 as f32));
        widgets.last_pos = Some(snapped);
    }
    if !widgets.visible {
        tree.set_visible(widgets.layer, true);
        widgets.visible = true;
    }
}

pub(super) fn swatch(rgb: [u8; 3], size: f32) -> El<UiMsg> {
    container()
        .width(Size::Px(size))
        .height(Size::Px(size))
        .background(Color::rgb(f32::from(rgb[0]) / 255.0, f32::from(rgb[1]) / 255.0, f32::from(rgb[2]) / 255.0))
        .border(Border::new(1.0, Color::rgba(1.0, 1.0, 1.0, 0.48), 3.0))
}

fn map_theme() -> Theme {
    let mut theme = Theme::dark();
    theme.base = theme.base.font_size(14.0);
    if let Some(panel) = theme.class("panel").cloned() {
        let mut updated = panel;
        updated.normal = updated
            .normal
            .background(Color::rgba(0.08, 0.12, 0.17, 0.94))
            .border(Border::new(1.0, Color::rgba(0.55, 0.65, 0.78, 0.38), 10.0))
            .padding(Edges::all(12.0));
        theme.set_class("panel", updated);
    }
    if let Some(btn) = theme.kinds.get(&efeengine_ui::KindTag::Button).cloned() {
        let mut updated = btn;
        updated.normal = updated.normal.padding(Edges::symmetric(10.0, 6.0)).font_size(13.0);
        theme.set_kind(efeengine_ui::KindTag::Button, updated);
    }
    theme
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_avoids_hovered_troop_pill() {
        let avoid = [520.0, 320.0, 590.0, 360.0];
        let pos = place_tooltip((500.0, 300.0), (1280.0, 720.0), (240.0, 74.0), Some(avoid));
        let tip = [pos.0 as f32, pos.1 as f32, pos.0 as f32 + 240.0, pos.1 as f32 + 74.0];
        assert!(!rects_overlap(tip, avoid), "tooltip {tip:?} must not cover troop pill {avoid:?}");
    }
}
