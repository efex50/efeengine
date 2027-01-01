//! Minimal translucent HUD showing scene/mode, work per tick, waiting/running requests,
//! active layers, path summary, debug line counts and key hints.

use efeengine_core::prelude::*;
use efeengine_navigation::{Navigation, RequestStatus};
use efeengine_ui::view::*;
use efeengine_ui::{Anchor, Color, Edges, Layer, Style, column};

use crate::state::{DemoState, LAYER_GROUPS};

#[derive(Clone, Copy, Debug)]
struct Msg;

fn status_label(status: RequestStatus) -> &'static str {
    match status {
        RequestStatus::Queued => "Queued",
        RequestStatus::Running => "Running",
        RequestStatus::Complete => "Complete",
        RequestStatus::Partial(_) => "Partial",
        RequestStatus::NoPath => "NoPath",
        RequestStatus::Cancelled => "Cancelled",
        RequestStatus::Stale => "Stale",
        RequestStatus::Failed(_) => "Failed",
    }
}

fn panel_view(cx: &ViewCx) -> El<Msg> {
    let Some(state) = cx.res::<DemoState>() else { return column![] };
    let (queued, running, work_last, completed, partial, failed) = match cx.res::<Navigation>() {
        Some(nav) => {
            let s = nav.stats();
            (s.queued_requests, s.active_searches, s.last_tick_work, s.completed_total, s.partial_total, s.failed_total)
        }
        None => (0, 0, 0, 0, 0, 0),
    };
    let layer_line: String = LAYER_GROUPS
        .iter()
        .enumerate()
        .map(
            |(i, (name, bits))| {
                if state.layers.contains(*bits) { format!("[F{}] {name}", i + 1) } else { format!(" F{} ({name})", i + 1) }
            },
        )
        .collect::<Vec<_>>()
        .join(" ");

    let ds = state.debug_stats;
    let carve_line = if state.scene == crate::DemoScene::TopDown2DColliders {
        match &state.colliders_carve_status {
            efeengine_navigation::CarveStatus::Idle => " · Carve: idle".to_owned(),
            efeengine_navigation::CarveStatus::Settling => " · Carve: settling".to_owned(),
            efeengine_navigation::CarveStatus::Baking => " · Carve: baking".to_owned(),
            efeengine_navigation::CarveStatus::Failed(reason) => format!(" · Carve: failed ({reason})"),
        }
    } else {
        String::new()
    };
    let title = if state.scene == crate::DemoScene::TopDown2DRoom {
        if state.topdown_use_baked {
            if let Some(err) = &state.topdown_baked_error {
                format!("{} · .efnav error: {err}", state.scene.label())
            } else if state.topdown_baked_map.is_valid() {
                format!(
                    "{} · .efnav · {} regions · loss <= {:.2}",
                    state.scene.label(),
                    state.topdown_baked_regions,
                    state.topdown_baked_loss
                )
            } else {
                format!("{} · loading .efnav…", state.scene.label())
            }
        } else {
            format!("Navigation Demo — {}", state.scene.label())
        }
    } else {
        format!("Navigation Demo — {}", state.scene.label())
    };
    let card = column![
        text(title).key("title").font_size(15.0).bold(true),
        text(format!("Work/tick: {work_last}/{} · Waiting: {queued} · Running: {running} · FPS: {:.0}", state.work_per_tick, state.fps))
            .key("sched")
            .font_size(12.0),
        text(format!("Done: {completed} · Partial: {partial} · Failed: {failed}")).key("totals").font_size(12.0),
        text(format!(
            "Path: {} · pts={} cost={} len={:.2} act={}",
            status_label(state.last_status),
            state.last_points,
            state.last_cost,
            state.last_length,
            state.last_actions
        ))
        .key("path")
        .font_size(12.0),
        text(format!("Lines: {} emitted · {} omitted", ds.emitted, ds.omitted)).key("lines").font_size(12.0),
        text(layer_line).key("layers").font_size(11.0),
        text("1-9/Tab mode · LMB/Arrows goal · RMB or Shift+WASD start").class("muted").key("help1").font_size(11.0),
        text(format!(
            "Door(E): {} · Box(O): {}{carve_line}",
            if state.topdown_door_open { "open" } else { "closed" },
            if state.demo_obstacle.is_some() { "on" } else { "off" }
        ))
        .key("dyn")
        .font_size(11.0),
        text("Space burst(8) · G preset · B budget · M 2D src · O box · E door · F1-F9").class("muted").key("help2").font_size(11.0),
    ]
    .class("panel")
    .gap(2.0)
    .style(Style::new().padding(6.0).opacity(0.86));
    container().padding(Edges::new(10.0, 0.0, 0.0, 10.0)).child(card)
}

fn legend_view(_cx: &ViewCx) -> El<Msg> {
    let card = column![
        text("Green: walk  Cyan: portal/ladder  Red: blocked  Orange: corridor/drop  White: path")
            .text_color(Color::rgba(0.88, 0.92, 0.98, 0.9))
            .key("leg1")
            .font_size(11.0),
        text("Blue: frontier/closed  Magenta: jump  Violet: door/step  Amber: partial  Diamond: S(green)/G(red)")
            .text_color(Color::rgba(0.76, 0.82, 0.90, 0.88))
            .key("leg2")
            .font_size(11.0),
    ]
    .class("panel")
    .gap(1.0)
    .style(Style::new().padding(5.0).opacity(0.78));
    container().padding(Edges::new(0.0, 0.0, 10.0, 10.0)).child(card)
}

fn action_badge_view(cx: &ViewCx) -> El<Msg> {
    let Some(state) = cx.res::<DemoState>() else { return column![] };
    if state.scene != crate::DemoScene::Platform2DAgent {
        return column![];
    }
    let Some(demo) = cx.res::<crate::agent_demo::EcsPlatformerDemo>() else { return column![] };
    let Some(label) = demo.action_label else { return column![] };
    let pos = demo.screen_pos.unwrap_or(efeengine_core::math::vec2(640.0, 260.0));
    let badge = column![text(label).key("act").font_size(14.0).bold(true).text_color(Color::rgba(1.0, 0.86, 0.35, 1.0))]
        .class("panel")
        .style(Style::new().padding(4.0).opacity(0.92));
    container().padding(Edges::new((pos.y - 26.0).max(0.0), 0.0, 0.0, (pos.x - 32.0).max(0.0))).child(badge)
}

pub fn install(engine: &mut Engine) {
    if let Err(error) = engine.add_plugin(UiView::with("nav_demo_hud", panel_view).layer(Layer::top_left(10))) {
        global_error(&format!("[navigation_demo] hud: {error}"));
    }
    if let Err(error) = engine.add_plugin(UiView::with("nav_demo_action_badge", action_badge_view).layer(Layer::top_left(20))) {
        global_error(&format!("[navigation_demo] action badge: {error}"));
    }
    if let Err(error) = engine.add_plugin(UiView::with("nav_demo_legend", legend_view).layer(Layer::anchored(10, Anchor::BottomLeft))) {
        global_error(&format!("[navigation_demo] legend: {error}"));
    }
}
