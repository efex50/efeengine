//! Launch switches for automated runs and captures: environment variables natively
//! (`NAV_DEMO_MODE=topdown2d`), URL query parameters on the web (`?mode=topdown2d`).

use crate::maps::DemoScene;

/// Startup configuration parsed from the host environment or URL query string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Controls {
    /// Initial scene to display.
    pub scene: DemoScene,
    /// Initial fixed-tick work budget for the navigation scheduler.
    pub work_per_tick: u64,
    /// Automatically cycle presets and fire request bursts.
    pub autoplay: bool,
    /// Start the top-down room with the map generated from its outline.
    pub baked: bool,
    /// Use the engine-drawn fallback UI (always available in this demo).
    pub fallback_ui: bool,
}

impl Default for Controls {
    fn default() -> Self {
        Self { scene: DemoScene::Ground3DRoom, work_per_tick: 16, autoplay: false, baked: false, fallback_ui: true }
    }
}

impl Controls {
    /// Parse launch switches from a `name -> value` lookup.
    pub fn parse(get: impl Fn(&str) -> Option<String>) -> Self {
        let mut c = Self::default();
        if let Some(m) = get("mode")
            && let Some(scene) = DemoScene::from_slug(&m)
        {
            c.scene = scene;
        }
        if let Some(b) = get("budget").and_then(|s| s.parse::<u64>().ok())
            && b >= 1
        {
            c.work_per_tick = b;
        }
        if let Some(v) = get("autoplay") {
            c.autoplay = !v.is_empty() && v != "0";
        }
        if let Some(v) = get("map") {
            c.baked = v == "generated";
        }
        if let Some(v) = get("ui") {
            c.fallback_ui = v != "iced";
        }
        c
    }

    /// Read switches from environment variables natively or URL query parameters on wasm32.
    pub fn from_host() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            let search = web_sys::window().and_then(|w| w.location().search().ok());
            let query = search.and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok());
            Self::parse(|name| query.as_ref().and_then(|q| q.get(name)))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self::parse(|name| std::env::var(format!("NAV_DEMO_{}", name.to_uppercase())).ok())
        }
    }
}
