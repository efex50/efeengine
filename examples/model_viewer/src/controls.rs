//! Switches for tests and captures, not for players: query parameters of the page in a browser
//! (`?freeze=1.5`), environment variables natively (`MODEL_VIEWER_FREEZE=1.5`).

use crate::character::CLIPS;

/// Where the fetched model comes from unless `fetch` says otherwise.
pub const FETCHED: &str = "assets/gem.glb";

#[derive(Clone, Debug, PartialEq)]
pub struct Controls {
    /// Seconds of scene time to stand still at: the turntable and the lamp do not move.
    pub freeze: Option<f64>,
    /// Clip time the figure stands still at (`anim`); without it, `freeze` says that too.
    pub anim: Option<f64>,
    /// The figure's clip (`clip=wave`), an index into [`CLIPS`](crate::character::CLIPS).
    pub clip: u32,
    /// The asset to load, empty for none.
    pub fetch: String,
    /// The engine-drawn UI instead of iced or HTML (`ui=fallback`).
    pub fallback_ui: bool,
    /// No panel (`ui=none`): the frame is then the same natively and in a browser, whose fonts differ.
    pub panel: bool,
    /// The sun casts shadows (`shadows=off`).
    pub shadows: bool,
    /// The cube map sky is drawn (`sky=off`).
    pub sky: bool,
    /// Radians the camera starts turned about the table.
    pub yaw: f32,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            freeze: None,
            anim: None,
            clip: 0,
            fetch: FETCHED.to_owned(),
            fallback_ui: false,
            panel: true,
            shadows: true,
            sky: true,
            yaw: 0.0,
        }
    }
}

impl Controls {
    /// From `name -> value`; what is missing or unreadable keeps its default.
    pub fn parse(get: impl Fn(&str) -> Option<String>) -> Self {
        let default = Self::default();
        let seconds = |name| get(name).and_then(|v| v.parse().ok()).filter(|v: &f64| v.is_finite());
        Self {
            freeze: seconds("freeze"),
            anim: seconds("anim"),
            clip: get("clip").and_then(|v| CLIPS.iter().position(|c| *c == v)).map_or(default.clip, |i| i as u32),
            fetch: get("fetch").unwrap_or(default.fetch),
            fallback_ui: get("ui").is_some_and(|v| v == "fallback" || v == "none"),
            panel: get("ui").is_none_or(|v| v != "none"),
            shadows: get("shadows").is_none_or(|v| v != "off"),
            sky: get("sky").is_none_or(|v| v != "off"),
            yaw: get("yaw").and_then(|v| v.parse().ok()).filter(|v: &f32| v.is_finite()).unwrap_or(default.yaw),
        }
    }

    pub fn from_host() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            let search = web_sys::window().and_then(|w| w.location().search().ok());
            let query = search.and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok());
            Self::parse(|name| query.as_ref().and_then(|q| q.get(name)))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self::parse(|name| std::env::var(format!("MODEL_VIEWER_{}", name.to_uppercase())).ok())
        }
    }
}
