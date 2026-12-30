//! Screen UI built with `efeengine-ui`: top bar, selected province panel, status toast, and a
//! cursor-following retained tooltip.

use efeengine_core::prelude::*;
use efeengine_ui::view::*;
use efeengine_ui::{Align, Anchor, Border, Color, Edges, Justify, Layer, Size, Style, Theme, UiTree, UiView, WidgetId, column, row};

use crate::text::{Lang, format_area};

const TOP_BAR_VIEW: &str = "top_bar";
const PANEL_VIEW: &str = "province_panel";
const TOAST_VIEW: &str = "toast";
const TOOLTIP_LAYER: &str = "tooltip";

pub const TOP_BAR: &str = TOP_BAR_VIEW;
pub const PANEL: &str = PANEL_VIEW;
pub const TOAST: &str = TOAST_VIEW;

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
    if let Some(tree) = engine.resources_mut().get_mut::<UiTree>() {
        tree.set_theme(map_theme());
        let layer = tree.layer(TOOLTIP_LAYER, Layer::top_left(20).offset(0.0, 0.0));
        let box_id = tree.column(layer).class("panel").gap(2.0).padding(Edges::symmetric(10.0, 6.0)).id();
        let province = tree.text(box_id, "").bold(true).font_size(13.0).id();
        let country = tree.text(box_id, "").class("muted").font_size(12.0).id();
        let occupier = tree.text(box_id, "").font_size(11.0).text_color(Color::hex(0xf5b942)).visible(false).id();
        tree.set_visible(layer, false);
        engine.insert_resource(TooltipWidgets { layer, province, country, occupier, last_text: None, last_pos: None, visible: false });
    }

    engine.insert_resource(HudState::default());
    engine
        .add_plugin(
            UiView::new(TOP_BAR_VIEW, top_bar_view).layer(Layer::anchored(10, Anchor::Top).offset(0.0, 10.0)).when(changed::<HudState>()),
        )
        .expect("top_bar view");
    engine
        .add_plugin(
            UiView::new(PANEL_VIEW, province_panel_view)
                .layer(Layer::top_left(10).offset(14.0, 68.0))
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
        if widgets.visible {
            tree.set_visible(widgets.layer, false);
            widgets.visible = false;
        }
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

    let est_w = 220.0;
    let est_h = 64.0;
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
    if let Some(panel) = theme.class("panel").cloned() {
        let mut updated = panel;
        updated.normal = updated
            .normal
            .background(Color::rgba(0.08, 0.12, 0.17, 0.92))
            .border(Border::new(1.0, Color::rgba(0.55, 0.65, 0.78, 0.35), 8.0))
            .padding(Edges::all(10.0));
        theme.set_class("panel", updated);
    }
    theme
}

fn swatch(rgb: [u8; 3], size: f32) -> El<UiMsg> {
    container()
        .width(Size::Px(size))
        .height(Size::Px(size))
        .background(Color::rgb(f32::from(rgb[0]) / 255.0, f32::from(rgb[1]) / 255.0, f32::from(rgb[2]) / 255.0))
        .border(Border::new(1.0, Color::rgba(1.0, 1.0, 1.0, 0.45), 3.0))
}

fn top_bar_view(hud: &HudState) -> El<UiMsg> {
    let lang = hud.lang;
    let stats = format!(
        "{}: {}   ·   {}: {}   ·   {}: {}",
        lang.provinces(),
        hud.province_count,
        lang.area(),
        format_area(hud.total_area_km2),
        lang.occupied(),
        hud.occupied_count,
    );
    row![
        row![swatch(hud.player_color, 14.0), text(format!("{} ({})", hud.player_name, hud.player_code)).key("country").bold(true),]
            .gap(6.0)
            .align(Align::Center),
        text(stats).key("stats").class("muted").font_size(13.0),
        row![
            button(lang.quick_save()).key("save").on_click(UiMsg::QuickSave),
            button(lang.quick_load()).key("load").on_click(UiMsg::QuickLoad),
            button(lang.code()).key("lang").on_click(UiMsg::ToggleLang),
        ]
        .gap(6.0)
        .align(Align::Center),
    ]
    .class("panel")
    .gap(16.0)
    .align(Align::Center)
    .justify(Justify::Center)
}

fn province_panel_view(hud: &HudState) -> El<UiMsg> {
    let lang = hud.lang;
    let Some(sel) = &hud.selected else {
        return container();
    };

    let occ_text = match &sel.occupier {
        Some((name, code)) => format!("{name} ({code})"),
        None => lang.none().to_string(),
    };
    let attack_label = if sel.will_liberate { lang.liberate() } else { lang.attack_occupy() };

    let mut body = column![
        row![
            column![
                text(sel.name.clone()).key("name").bold(true).font_size(18.0),
                text(sel.id.clone()).key("id").class("muted").font_size(12.0),
            ]
            .gap(2.0),
            button("×").key("close").on_click(UiMsg::ClosePanel),
        ]
        .width(Size::Fill)
        .justify(Justify::SpaceBetween)
        .align(Align::Start),
        row![
            swatch(sel.owner_color, 12.0),
            text(format!("{}: {} ({})", lang.owner(), sel.owner_name, sel.owner_code)).key("owner").font_size(13.0),
        ]
        .gap(6.0)
        .align(Align::Center),
        text(format!("{}: {occ_text}", lang.occupier())).key("occupier").font_size(13.0),
        text(format!("{}: {}   ·   {}: {}", lang.neighbours(), sel.neighbours, lang.area(), format_area(sel.area_km2)))
            .key("meta")
            .class("muted")
            .font_size(12.0),
        button(attack_label).key("attack").width(Size::Fill).enabled(sel.can_attack).on_click(UiMsg::Attack),
    ]
    .gap(8.0)
    .style(Style::new().width(Size::Px(296.0)));

    if let Some(hint) = &sel.attack_hint {
        body = body.child(text(hint.clone()).key("attack_hint").font_size(11.0).text_color(Color::hex(0xf5b942)));
    }

    body = body
        .child(
            row![
                button(lang.liberate()).key("liberate").width(Size::Portion(1)).enabled(sel.can_liberate).on_click(UiMsg::Liberate),
                button(lang.annex()).key("annex").width(Size::Portion(1)).enabled(sel.can_annex).on_click(UiMsg::Annex),
            ]
            .gap(6.0)
            .width(Size::Fill),
        )
        .child(button(lang.make_peace(sel.peace_count)).key("peace").width(Size::Fill).enabled(sel.peace_count > 0).on_click(UiMsg::Peace))
        .child(button(lang.play_as_country()).key("play_as").width(Size::Fill).enabled(!sel.is_player_country).on_click(UiMsg::PlayAs));

    if let Some(err) = &hud.action_error {
        body = body.child(text(err.clone()).key("error").font_size(11.0).text_color(Color::hex(0xf87171)));
    }

    body = body.child(text(lang.controls_hint()).class("muted").font_size(10.0));
    body.class("panel")
}

fn toast_view(hud: &HudState) -> El<UiMsg> {
    match &hud.toast {
        Some(msg) => container().class("panel").child(text(msg.clone()).key("text").font_size(13.0)),
        None => container(),
    }
}
