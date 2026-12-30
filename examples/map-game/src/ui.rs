//! Screen UI built with `efeengine-ui`: top bar, selected province panel, status toast,
//! cursor-following tooltip, and async map loader / picker / error overlay.

use efeengine_core::prelude::*;
use efeengine_ui::view::*;
use efeengine_ui::{Align, Anchor, Border, Color, Edges, Justify, Layer, Size, Theme, UiTree, UiView, WidgetId, column, row};

use crate::maps::MapEntry;
use crate::text::{Lang, format_area, format_progress};

const TOP_BAR_VIEW: &str = "top_bar";
const PANEL_VIEW: &str = "province_panel";
const TOAST_VIEW: &str = "toast";
const LOADER_VIEW: &str = "loader";
const TOOLTIP_LAYER: &str = "tooltip";

pub const TOP_BAR: &str = TOP_BAR_VIEW;
pub const PANEL: &str = PANEL_VIEW;
pub const TOAST: &str = TOAST_VIEW;
pub const LOADER: &str = LOADER_VIEW;

/// Logical width below which the top bar switches to compact labels.
pub const COMPACT_WIDTH_PX: f32 = 900.0;
/// Logical width below which the top bar stacks into two clean rows.
pub const PHONE_WIDTH_PX: f32 = 620.0;
/// Logical pixels reserved at the top for the single-row top bar and its margin.
pub const TOP_BAR_HEIGHT_PX: f32 = 74.0;
/// Logical pixels reserved at the top when the portrait phone top bar uses two rows.
pub const TOP_BAR_HEIGHT_PHONE_PX: f32 = 122.0;

/// Returns the vertical logical inset occupied by the top bar at `win_logical_w`.
pub fn top_bar_reserved_px(win_logical_w: f32) -> f32 {
    if win_logical_w < PHONE_WIDTH_PX { TOP_BAR_HEIGHT_PHONE_PX } else { TOP_BAR_HEIGHT_PX }
}

/// Computes a province panel width that fits comfortably on desktop and narrow phones.
pub fn panel_width_for_viewport(win_logical_w: f32) -> f32 {
    (win_logical_w - 28.0).clamp(260.0, 356.0)
}

/// Actions emitted by UI buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMsg {
    ToggleLang,
    QuickSave,
    QuickLoad,
    Attack,
    Liberate,
    Annex,
    Peace,
    PlayAs,
    ClosePanel,
    OpenMapPicker,
    SelectMap(usize),
    RetryLoad,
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
    pub can_attack: bool,
    pub will_liberate: bool,
    pub attack_hint: Option<String>,
    pub can_liberate: bool,
    pub can_annex: bool,
    pub peace_count: usize,
    pub is_player_country: bool,
}

/// UI state resource watched by `UiView::when(changed::<HudState>())`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HudState {
    pub lang: Lang,
    pub is_touch: bool,
    pub compact: bool,
    pub phone: bool,
    pub has_multiple_maps: bool,
    pub panel_width: f32,
    pub player_name: String,
    pub player_code: String,
    pub player_color: [u8; 3],
    pub province_count: usize,
    pub total_area_km2: f32,
    pub occupied_count: usize,
    pub selected: Option<SelectedProvinceView>,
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

    engine.insert_resource(HudState { panel_width: 356.0, ..HudState::default() });
    engine.insert_resource(LoaderState::default());

    // Top bar sits top-left so the browser's Install and Fullscreen buttons stay clear at top-right.
    engine
        .add_plugin(
            UiView::new(TOP_BAR_VIEW, top_bar_view)
                .layer(Layer::anchored(10, Anchor::TopLeft).offset(10.0, 10.0))
                .when(changed::<HudState>())
                .enabled(false),
        )
        .expect("top_bar view");
    engine
        .add_plugin(
            UiView::new(PANEL_VIEW, province_panel_view)
                .layer(Layer::top_left(10).offset(14.0, TOP_BAR_HEIGHT_PX))
                .when(changed::<HudState>())
                .enabled(false),
        )
        .expect("province_panel view");
    engine
        .add_plugin(
            UiView::new(TOAST_VIEW, toast_view)
                .layer(Layer::anchored(15, Anchor::Bottom).offset(0.0, 18.0))
                .when(changed::<HudState>())
                .enabled(false),
        )
        .expect("toast view");
    engine
        .add_plugin(
            UiView::new(LOADER_VIEW, loader_view).layer(Layer::anchored(30, Anchor::Center)).when(changed::<LoaderState>()).enabled(false),
        )
        .expect("loader view");
}

/// Moves the province panel below the current top bar height (single-row desktop vs two-row phone).
pub fn sync_panel_layer(tree: &mut UiTree, win_logical_w: f32) {
    let top_y = top_bar_reserved_px(win_logical_w);
    tree.layer(PANEL_VIEW, Layer::top_left(10).offset(14.0, top_y));
}

/// Hides the tooltip layer immediately (used when switching back to the map selector).
pub fn hide_tooltip(tree: &mut UiTree, widgets: &mut TooltipWidgets) {
    if widgets.visible {
        tree.set_visible(widgets.layer, false);
        widgets.visible = false;
    }
}

/// Updates the cursor-following tooltip. Kept at least 18 logical px clear of the cursor so it
/// never steals hover or clicks meant for the map.
pub fn update_tooltip(
    tree: &mut UiTree,
    widgets: &mut TooltipWidgets,
    content: Option<(String, String, Option<String>)>,
    pointer_logical: Option<(f32, f32)>,
    window_logical: (f32, f32),
) {
    let (Some(data), Some((px, py))) = (content, pointer_logical) else {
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

    let est_w = 240.0;
    let est_h = 74.0;
    let gap = 18.0;
    let x = if px + gap + est_w > window_logical.0 { (px - gap - est_w).max(6.0) } else { px + gap };
    let y = if py + gap + est_h > window_logical.1 { (py - gap - est_h).max(6.0) } else { py + gap };
    let snapped = (x.round() as i32, y.round() as i32);
    if widgets.last_pos != Some(snapped) {
        tree.layer(TOOLTIP_LAYER, Layer::top_left(20).offset(snapped.0 as f32, snapped.1 as f32));
        widgets.last_pos = Some(snapped);
    }
    if !widgets.visible {
        tree.set_visible(widgets.layer, true);
        widgets.visible = true;
    }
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
            .padding(Edges::all(14.0));
        theme.set_class("panel", updated);
    }
    if let Some(btn) = theme.kinds.get(&efeengine_ui::KindTag::Button).cloned() {
        let mut updated = btn;
        updated.normal = updated.normal.padding(Edges::symmetric(12.0, 8.0)).font_size(14.0);
        theme.set_kind(efeengine_ui::KindTag::Button, updated);
    }
    theme
}

fn swatch(rgb: [u8; 3], size: f32) -> El<UiMsg> {
    container()
        .width(Size::Px(size))
        .height(Size::Px(size))
        .background(Color::rgb(f32::from(rgb[0]) / 255.0, f32::from(rgb[1]) / 255.0, f32::from(rgb[2]) / 255.0))
        .border(Border::new(1.0, Color::rgba(1.0, 1.0, 1.0, 0.48), 3.0))
}

fn top_button(label: impl Into<String>, key: &'static str, width: f32, msg: UiMsg) -> El<UiMsg> {
    button(label).key(key).width(Size::Px(width)).height(Size::Px(40.0)).padding(Edges::symmetric(8.0, 6.0)).on_click(msg)
}

fn top_bar_view(hud: &HudState) -> El<UiMsg> {
    let lang = hud.lang;
    let touch = hud.is_touch;
    let save_w = if touch { 82.0 } else { 126.0 };
    let load_w = if touch { 76.0 } else { 120.0 };

    let country = row![
        swatch(hud.player_color, 14.0),
        text(format!("{} ({})", hud.player_name, hud.player_code)).key("country").bold(true).font_size(14.0),
    ]
    .gap(7.0)
    .align(Align::Center);

    let mut actions = row![
        top_button(lang.quick_save(touch), "save", save_w, UiMsg::QuickSave),
        top_button(lang.quick_load(touch), "load", load_w, UiMsg::QuickLoad),
    ]
    .gap(6.0)
    .align(Align::Center);
    if hud.has_multiple_maps {
        actions = actions.child(top_button(lang.maps_button(), "maps", 84.0, UiMsg::OpenMapPicker));
    }
    actions = actions.child(top_button(lang.code(), "lang", 48.0, UiMsg::ToggleLang));

    if hud.phone {
        let stats = format!("{}: {} · {}: {}", lang.provinces(), hud.province_count, lang.occupied(), hud.occupied_count);
        return column![
            row![country, top_button(lang.code(), "lang", 46.0, UiMsg::ToggleLang)].gap(10.0).align(Align::Center),
            row![
                text(stats).key("stats").class("muted").font_size(13.0),
                top_button(lang.quick_save(true), "save", 68.0, UiMsg::QuickSave),
                top_button(lang.quick_load(true), "load", 64.0, UiMsg::QuickLoad),
            ]
            .gap(8.0)
            .align(Align::Center),
        ]
        .class("panel")
        .gap(8.0)
        .padding(Edges::symmetric(12.0, 8.0));
    }

    let stats = if hud.compact {
        format!("{}: {}  ·  {}: {}", lang.provinces(), hud.province_count, lang.occupied(), hud.occupied_count)
    } else {
        format!(
            "{}: {}  ·  {}: {}  ·  {}: {}",
            lang.provinces(),
            hud.province_count,
            lang.area(),
            format_area(hud.total_area_km2),
            lang.occupied(),
            hud.occupied_count,
        )
    };

    row![country, text(stats).key("stats").class("muted").font_size(13.0), actions]
        .class("panel")
        .gap(if hud.compact { 10.0 } else { 14.0 })
        .align(Align::Center)
        .justify(Justify::Start)
        .padding(Edges::symmetric(14.0, 8.0))
}

fn province_panel_view(hud: &HudState) -> El<UiMsg> {
    let lang = hud.lang;
    let touch = hud.is_touch;
    let Some(sel) = &hud.selected else {
        return container();
    };

    let occ_text = match &sel.occupier {
        Some((name, code)) => format!("{name} ({code})"),
        None => lang.none().to_string(),
    };
    let attack_label = if sel.will_liberate { lang.liberate(touch) } else { lang.attack_occupy(touch) };
    let panel_w = if hud.panel_width >= 260.0 { hud.panel_width } else { 356.0 };

    let mut body = column![
        row![
            column![
                text(sel.name.clone()).key("name").bold(true).font_size(19.0),
                text(sel.id.clone()).key("id").class("muted").font_size(13.0),
            ]
            .gap(4.0),
            button("×").key("close").width(Size::Px(44.0)).height(Size::Px(44.0)).font_size(18.0).on_click(UiMsg::ClosePanel),
        ]
        .width(Size::Fill)
        .justify(Justify::SpaceBetween)
        .align(Align::Start),
        column![
            row![
                swatch(sel.owner_color, 13.0),
                text(format!("{}: {} ({})", lang.owner(), sel.owner_name, sel.owner_code)).key("owner").font_size(14.0),
            ]
            .gap(8.0)
            .align(Align::Center),
            text(format!("{}: {occ_text}", lang.occupier())).key("occupier").font_size(14.0),
            text(format!("{}: {}  ·  {}: {}", lang.neighbours(), sel.neighbours, lang.area(), format_area(sel.area_km2)))
                .key("meta")
                .class("muted")
                .font_size(13.0),
        ]
        .gap(6.0),
        button(attack_label).key("attack").width(Size::Fill).height(Size::Px(44.0)).enabled(sel.can_attack).on_click(UiMsg::Attack),
    ]
    .gap(10.0)
    .width(Size::Px(panel_w));

    if let Some(hint) = &sel.attack_hint {
        body = body.child(text(hint.clone()).key("attack_hint").font_size(13.0).text_color(Color::hex(0xf5b942)));
    }

    body = body
        .child(
            row![
                button(lang.liberate(touch))
                    .key("liberate")
                    .width(Size::Portion(1))
                    .height(Size::Px(44.0))
                    .enabled(sel.can_liberate)
                    .on_click(UiMsg::Liberate),
                button(lang.annex(touch))
                    .key("annex")
                    .width(Size::Portion(1))
                    .height(Size::Px(44.0))
                    .enabled(sel.can_annex)
                    .on_click(UiMsg::Annex),
            ]
            .gap(8.0)
            .width(Size::Fill),
        )
        .child(
            button(lang.make_peace(sel.peace_count, touch))
                .key("peace")
                .width(Size::Fill)
                .height(Size::Px(44.0))
                .enabled(sel.peace_count > 0)
                .on_click(UiMsg::Peace),
        )
        .child(
            button(lang.play_as_country())
                .key("play_as")
                .width(Size::Fill)
                .height(Size::Px(44.0))
                .enabled(!sel.is_player_country)
                .on_click(UiMsg::PlayAs),
        );

    if let Some(err) = &hud.action_error {
        body = body.child(text(err.clone()).key("error").font_size(13.0).text_color(Color::hex(0xf87171)));
    }

    if !touch {
        body = body.child(text(lang.controls_hint()).class("muted").font_size(12.0));
    }
    body.class("panel")
}

fn toast_view(hud: &HudState) -> El<UiMsg> {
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

fn loader_view(state: &LoaderState) -> El<UiMsg> {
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
