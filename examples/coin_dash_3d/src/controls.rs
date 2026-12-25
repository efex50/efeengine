//! Switches for tests and captures, not for players: query parameters of the page in a browser
//! (`?autoplay=1`), environment variables natively (`COIN_DASH_3D_AUTOPLAY=1`).

use crate::text::Lang;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Controls {
    /// Skip the menu and let the bot play.
    pub autoplay: bool,
    /// The engine-drawn UI instead of iced or HTML (`ui=fallback`).
    pub fallback_ui: bool,
    pub mute: bool,
    /// Log where the player is, twice a second (`trace=1`).
    pub trace: bool,
    /// `lang=tr` or `lang=en` instead of the system's language.
    pub lang: Option<Lang>,
    /// Load the bundled shader mod (`mods=0` disables it).
    pub mods: bool,
    /// Grant the bundled mod `shader.fragment` (`shader_grant=0` denies it to show the error).
    pub shader_grant: bool,
}

impl Default for Controls {
    fn default() -> Self {
        Self { autoplay: false, fallback_ui: false, mute: false, trace: false, lang: None, mods: true, shader_grant: true }
    }
}

impl Controls {
    /// From `name -> value`; what is missing or unreadable keeps its default.
    pub fn parse(get: impl Fn(&str) -> Option<String>) -> Self {
        let on = |name| get(name).is_some_and(|v| !v.is_empty() && v != "0");
        let off = |name| get(name).is_some_and(|v| v == "0");
        Self {
            autoplay: on("autoplay"),
            fallback_ui: get("ui").is_some_and(|v| v == "fallback"),
            mute: on("mute"),
            trace: on("trace"),
            lang: get("lang").map(|v| Lang::from_tag(&v)),
            mods: !off("mods"),
            shader_grant: !off("shader_grant"),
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
            Self::parse(|name| std::env::var(format!("COIN_DASH_3D_{}", name.to_uppercase())).ok())
        }
    }
}
