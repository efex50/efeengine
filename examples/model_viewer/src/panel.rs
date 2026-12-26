//! The panel: the model's name and state, what was drawn, and the switches.

use efeengine_core::prelude::*;
use efeengine_render3d::{AssetState, Assets3D, Diagnostics, DirectionalLight, PointLight, Render3DSettings, Render3DStatus, ShadowLight};
use efeengine_ui::{Layer, UiCtxExt, UiSignalKind, UiTree, WidgetId};

use crate::{Viewer, character::CLIPS, content::MODEL_NAME, remote};

/// Resource: the labels that change.
#[derive(Debug)]
pub struct Panel {
    state: WidgetId,
    fetched: WidgetId,
    counts: WidgetId,
    pause: WidgetId,
    sun: WidgetId,
    lamp: WidgetId,
    shadows: WidgetId,
    sky: WidgetId,
    clip: WidgetId,
}

fn clip_label(clip: u32) -> String {
    format!("Clip: {}", CLIPS.get(clip as usize).copied().unwrap_or("-"))
}

fn on_off(name: &str, on: bool) -> String {
    format!("{name}: {}", if on { "on" } else { "off" })
}

/// Resource: the counts last written to the log.
struct Logged(String);

/// Build the panel. Needs the UI plugin.
pub fn build(ui: &mut UiTree) -> Panel {
    let layer = ui.layer("viewer", Layer::top_left(0).offset(8.0, 8.0));
    let panel = ui.column(layer).class("panel").gap(6.0).id();
    ui.text(panel, MODEL_NAME).class("title");
    let state = ui.text(panel, "").key("state").id();
    let fetched = ui.text(panel, "").key("fetched").id();
    let counts = ui.text(panel, "").key("counts").id();
    let pause = ui.button(panel, "Pause").key("pause").id();
    let sun = ui.button(panel, on_off("Sun", true)).key("sun").id();
    let lamp = ui.button(panel, on_off("Lamp", true)).key("lamp").id();
    let shadows = ui.button(panel, on_off("Shadows", true)).key("shadows").id();
    let sky = ui.button(panel, on_off("Sky", true)).key("sky").id();
    let clip = ui.button(panel, clip_label(0)).key("clip").id();
    Panel { state, fetched, counts, pause, sun, lamp, shadows, sky, clip }
}

/// Button clicks.
pub fn clicks(cx: &mut Ctx<'_>) {
    let clicked: Vec<_> = cx.ui_signals().filter(|s| s.kind == UiSignalKind::Click).filter_map(|s| s.key.clone()).collect();
    for key in clicked {
        let now = cx.time.elapsed();
        let Some(viewer) = cx.resources.get_mut::<Viewer>() else { return };
        match &*key {
            "pause" => viewer.toggle_pause(now),
            "sun" => {
                viewer.sun = !viewer.sun;
                let enabled = u32::from(viewer.sun);
                for light in &mut cx.world.query::<&mut DirectionalLight>() {
                    light.enabled = enabled;
                }
            }
            "lamp" => {
                viewer.lamp = !viewer.lamp;
                let enabled = u32::from(viewer.lamp);
                for light in &mut cx.world.query::<&mut PointLight>() {
                    light.enabled = enabled;
                }
                for (_, visibility) in &mut cx.world.query::<(&PointLight, &mut Visibility)>() {
                    visibility.visible = enabled;
                }
            }
            "shadows" => {
                viewer.shadows = !viewer.shadows;
                let enabled = u32::from(viewer.shadows);
                for light in &mut cx.world.query::<&mut ShadowLight>() {
                    light.enabled = enabled;
                }
            }
            "clip" => viewer.clip = (viewer.clip + 1) % CLIPS.len() as u32,
            "sky" => {
                viewer.sky = !viewer.sky;
                let sky = viewer.sky_setting();
                if let Some(settings) = cx.resources.get_mut::<Render3DSettings>() {
                    settings.frame.sky = sky;
                }
            }
            _ => {}
        }
    }
}

fn state_line(cx: &Ctx<'_>, model: Option<MeshHandle>) -> String {
    match cx.resources.get::<Render3DStatus>().as_deref() {
        Some(Render3DStatus::Unavailable(why)) => return format!("No 3D: {why}"),
        Some(Render3DStatus::Failed(why)) => return format!("3D failed: {why}"),
        _ => {}
    }
    let assets = cx.resources.get::<Assets3D>();
    match model.and_then(|m| assets.as_ref().and_then(|a| a.state(m))) {
        Some(AssetState::Ready { .. }) => "Ready".into(),
        Some(AssetState::Loading) => "Loading".into(),
        Some(AssetState::Failed(error)) => format!("Failed: {error}"),
        None => "Not loaded".into(),
    }
}

/// Keep the labels current; an unchanged text costs no UI work.
pub fn refresh(cx: &mut Ctx<'_>) {
    let Some((model, paused, sun, lamp, shadows, sky, clip)) =
        cx.resources.get::<Viewer>().map(|v| (v.model, v.paused(), v.sun, v.lamp, v.shadows, v.sky, v.clip))
    else {
        return;
    };
    let state = state_line(cx, model);
    let stats = cx.resources.get::<Diagnostics>().and_then(|d| d.stats(0));
    let counts = match stats {
        Some(s) => format!("Drawn {}, culled {}, draws {}", s.instances, s.culled_parts, s.draw_calls),
        None => "Drawn -, culled -".into(),
    };
    // for the console and the browser tests, when it changes, with or without a panel
    if cx.resources.get::<Logged>().is_none_or(|l| l.0 != counts) {
        global_info(&format!("[model_viewer] {counts}"));
        cx.resources.insert(Logged(counts.clone()));
    }
    let fetched = {
        let fetched = cx.resources.get::<remote::Fetched>();
        remote::state_line(cx.resources.get::<Assets3D>().as_deref(), fetched.as_deref())
    };
    let Some(&Panel {
        state: state_id,
        fetched: fetched_id,
        counts: counts_id,
        pause,
        sun: sun_id,
        lamp: lamp_id,
        shadows: shadows_id,
        sky: sky_id,
        clip: clip_id,
    }) = cx.resources.get::<Panel>().as_deref()
    else {
        return;
    };
    let Some(ui) = cx.resources.get_mut::<UiTree>() else { return };
    ui.set_text(state_id, state);
    ui.set_text(fetched_id, fetched);
    // for the console and the browser tests, when it changes
    ui.set_text(counts_id, counts);
    ui.set_text(pause, if paused { "Resume" } else { "Pause" });
    ui.set_text(sun_id, on_off("Sun", sun));
    ui.set_text(lamp_id, on_off("Lamp", lamp));
    ui.set_text(shadows_id, on_off("Shadows", shadows));
    ui.set_text(sky_id, on_off("Sky", sky));
    ui.set_text(clip_id, clip_label(clip));
}
