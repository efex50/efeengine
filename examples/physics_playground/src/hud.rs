//! Minimal translucent HUD (top-left controls, FPS, body count, trigger & script counters) plus a
//! tiny center crosshair dot. Leaves top-right clear for the web fullscreen button.

use efeengine_core::prelude::*;
use efeengine_ui::view::*;
use efeengine_ui::{Anchor, Color, Edges, Layer, Style, column};

use crate::sim::Playground;

#[derive(Clone, Copy, Debug)]
struct Msg;

fn panel_view(cx: &ViewCx) -> El<Msg> {
    let Some(pg) = cx.res::<Playground>() else { return column![] };
    let trig_state = if pg.is_trigger_active() { "ON" } else { "off" };
    let wire_state = if pg.wireframe { "ON" } else { "off" };
    let mode = if pg.autoplay { "  ·  AUTOPILOT" } else { "" };
    let card = column![
        text(format!("Physics Playground{mode}")).key("title").font_size(16.0).bold(true),
        text(format!("FPS: {:.0} · Bodies: {} · Wires: {}", pg.fps, pg.body_count, wire_state)).key("stats").font_size(12.0),
        text(format!(
            "Trigger: {} ({}) · Balls: {} · Bot: {}",
            pg.trigger_entries,
            trig_state,
            pg.bridge.script_balls(),
            pg.bridge.script_reactions()
        ))
        .key("counters")
        .font_size(12.0),
        text("WASD move · Click/Esc mouse · Space jump").class("muted").key("controls_1").font_size(11.0),
        text("LMB shoot · RMB/F throw · F1 wires · R reset").class("muted").key("controls_2").font_size(11.0),
    ]
    .class("panel")
    .gap(2.0)
    .style(Style::new().padding(6.0).opacity(0.84));
    container().padding(Edges::new(10.0, 0.0, 0.0, 10.0)).child(card)
}

fn crosshair(_cx: &ViewCx) -> El<Msg> {
    text("+").key("crosshair").font_size(18.0).bold(true).text_color(Color::rgba(1.0, 1.0, 1.0, 0.85))
}

pub fn install(engine: &mut Engine) {
    if let Err(error) = engine.add_plugin(UiView::with("pp_hud", panel_view).layer(Layer::top_left(10))) {
        global_error(&format!("[physics_playground] hud: {error}"));
    }
    if let Err(error) = engine.add_plugin(UiView::with("pp_crosshair", crosshair).layer(Layer::anchored(9, Anchor::Center))) {
        global_error(&format!("[physics_playground] crosshair: {error}"));
    }
}
