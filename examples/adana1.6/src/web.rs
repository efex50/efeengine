//! Browser (wasm32) entry point for Adana 1.6.
//! Supports URL query parameters: `?server=ws://host:27015&name=Adana&map=dust2|assault&mode=defuse|dm&offline=1`

use efeengine_core::prelude::*;

use crate::client::{ClientOptions, DEFAULT_WINDOW, setup_client};
use crate::protocol::{MAP_ASSAULT, MAP_DUST2, MODE_DEATHMATCH, MODE_DEFUSE};

fn parse_web_options() -> ClientOptions {
    let mut opts = ClientOptions::default();
    let Some(window) = web_sys::window() else { return opts };
    let location = window.location();
    let query = location
        .search()
        .ok()
        .and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok());
    let param = |k: &str| query.as_ref().and_then(|q| q.get(k)).filter(|v| !v.is_empty());

    if let Some(name) = param("name") {
        opts.name = name;
    }
    if let Some(server) = param("server") {
        opts.connect = Some(server);
    } else if let (Ok(proto), Ok(host), Ok(path)) = (location.protocol(), location.host(), location.pathname()) {
        // Pre-fill WebSocket URL cleanly for demo.flaconnetwork.com (wss://<host>/<dir>/ws) or local dev
        if proto == "https:" && !host.is_empty() {
            let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            opts.default_server = format!("wss://{host}{dir}/ws");
        } else if let Ok(hostname) = location.hostname()
            && !hostname.is_empty()
        {
            opts.default_server = format!("ws://{hostname}:27015");
        }
    }
    if let Some(map) = param("map") {
        opts.map_id = if map.to_ascii_lowercase().contains("assault") { MAP_ASSAULT } else { MAP_DUST2 };
    }
    if let Some(mode) = param("mode") {
        opts.mode = if mode.to_ascii_lowercase().contains("dm") || mode.to_ascii_lowercase().contains("death") {
            MODE_DEATHMATCH
        } else {
            MODE_DEFUSE
        };
    }
    if param("offline").is_some_and(|v| v == "1" || v == "true") {
        opts.auto_offline = true;
    }
    opts
}

/// Ensure HUD overlays let pointer clicks pass through to the WebGL/WebGPU canvas for pointer lock!
fn install_hud_passthrough_css(_cx: &mut Ctx<'_>) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return };
    if doc.get_element_by_id("adana16-hud-css").is_some() {
        return;
    }
    if let (Some(head), Ok(style)) = (doc.head(), doc.create_element("style")) {
        style.set_id("adana16-hud-css");
        style.set_text_content(Some(
            "[data-efui-layer] .efui-c-hud-pass, [data-efui-layer] .efui-c-hud-pass .efui:not(button):not(input) \
             { pointer-events: none !important; user-select: none; -webkit-user-select: none; }",
        ));
        let _ = head.append_child(&style);
    }
}

#[main]
fn main() {
    let opts = parse_web_options();
    let cfg = EngineConfig {
        size: DEFAULT_WINDOW,
        fixed_dt: crate::protocol::FIXED_DT,
        ..EngineConfig::new("Adana 1.6")
    };
    let mut engine = Engine::with_config(cfg).expect("engine");
    if let Err(e) = setup_client(&mut engine, &opts) {
        panic!("adana1.6 init failed: {e}");
    }
    engine.add_system(Stage::Startup, install_hud_passthrough_css);
    engine.game_loop();
}
