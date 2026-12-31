//! Switches for tests and captures: URL query parameters on the web (`?scene=xplat&time=1.25`),
//! environment variables natively (`COLOUR_CHECK_SCENE=xplat`, `COLOUR_CHECK_TIME=1.25`).
//!
//! Without any switch, `colour_check` runs its original grey-cell scene.

/// Which scene `colour_check` builds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scene {
    /// Original 4x3 grey-cell colour check (sprites, Draw2D, fallback UI).
    #[default]
    Colours,
    /// Deterministic 2D cross-platform scene (sprites, blends, nearest/linear textures, camera).
    Xplat,
}

/// Intentional defect used to verify that pixel comparison rejects wrong scenes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mutant {
    #[default]
    None,
    /// Moves one sprite right by exactly 2 screen pixels.
    Shift,
    /// Changes one sprite's tint green channel (`1.0` -> `0.78`).
    Colour,
}

/// Default fixed time (seconds) for [`Scene::Xplat`].
pub const DEFAULT_XPLAT_TIME: f64 = 1.25;

/// Parsed scene switches.
#[derive(Clone, Debug, PartialEq)]
pub struct Controls {
    pub scene: Scene,
    /// Fixed scene time in seconds; `None` follows `Time::elapsed()`.
    pub time: Option<f64>,
    pub mutant: Mutant,
    /// Log frame delta, fixed-step counts, and resize events as `[xplat] ...` lines.
    pub telemetry: bool,
}

impl Default for Controls {
    fn default() -> Self {
        Self { scene: Scene::Colours, time: Some(DEFAULT_XPLAT_TIME), mutant: Mutant::None, telemetry: false }
    }
}

impl Controls {
    /// Parses switches from `name -> value`; unknown or missing values keep defaults.
    pub fn parse(get: impl Fn(&str) -> Option<String>) -> Self {
        let scene = match get("scene").as_deref() {
            Some("xplat") => Scene::Xplat,
            _ => Scene::Colours,
        };
        let time = match get("time").as_deref() {
            Some("live") => None,
            Some(v) => v.parse::<f64>().ok().filter(|t| t.is_finite()).or(Some(DEFAULT_XPLAT_TIME)),
            None => Some(DEFAULT_XPLAT_TIME),
        };
        let mutant = match get("mutant").as_deref() {
            Some("shift") => Mutant::Shift,
            Some("colour" | "color") => Mutant::Colour,
            _ => Mutant::None,
        };
        let telemetry = get("telemetry").is_some_and(|v| v == "1" || v == "true" || v == "on");
        Self { scene, time, mutant, telemetry }
    }

    /// Reads switches from URL query parameters (web) or `COLOUR_CHECK_*` environment variables (native).
    pub fn from_host() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            let search = web_sys::window().and_then(|w| w.location().search().ok());
            let query = search.and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok());
            Self::parse(|name| query.as_ref().and_then(|q| q.get(name)))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self::parse(|name| std::env::var(format!("COLOUR_CHECK_{}", name.to_uppercase())).ok())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(pairs: &[(&str, &str)]) -> Controls {
        Controls::parse(|k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).to_string()))
    }

    #[test]
    fn defaults_and_overrides() {
        assert_eq!(parse(&[]), Controls::default());
        let c = parse(&[("scene", "xplat"), ("time", "0.5"), ("mutant", "shift"), ("telemetry", "1")]);
        assert_eq!(c, Controls { scene: Scene::Xplat, time: Some(0.5), mutant: Mutant::Shift, telemetry: true });
        assert_eq!(parse(&[("time", "live")]).time, None);
        assert_eq!(parse(&[("mutant", "color")]).mutant, Mutant::Colour);
        assert_eq!(parse(&[("time", "bad")]).time, Some(DEFAULT_XPLAT_TIME));
    }
}
