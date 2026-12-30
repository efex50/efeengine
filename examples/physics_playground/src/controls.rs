//! Launch switches for tests and captures: query parameters on the web (`?autoplay=1`),
//! environment variables natively (`PHYSICS_PLAYGROUND_AUTOPLAY=1`).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Controls {
    /// Drive the player with the deterministic 20 s autopilot.
    pub autoplay: bool,
    /// Start with collider wireframes enabled.
    pub wireframe: bool,
    /// Use the engine-drawn UI instead of iced/HTML (`ui=fallback`).
    pub fallback_ui: bool,
}

impl Controls {
    /// Parse switches from a `name -> value` lookup; unknown or unset keys keep defaults.
    pub fn parse(get: impl Fn(&str) -> Option<String>) -> Self {
        let on = |name| get(name).is_some_and(|v| !v.is_empty() && v != "0");
        Self { autoplay: on("autoplay"), wireframe: on("wireframe"), fallback_ui: get("ui").is_some_and(|v| v == "fallback") }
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
            Self::parse(|name| std::env::var(format!("PHYSICS_PLAYGROUND_{}", name.to_uppercase())).ok())
        }
    }
}
