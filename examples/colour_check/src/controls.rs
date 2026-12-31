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
    /// Deterministic showcase of layered sprites, 9-slice, sprite shaders, particles, WorldText and world-UI 9-slice.
    Flat2d,
}

/// Intentional defect used to verify that pixel comparison rejects wrong scenes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mutant {
    #[default]
    None,
    /// Moves one sprite right by exactly 2 screen pixels (`xplat`).
    Shift,
    /// Changes one sprite's tint green channel (`1.0` -> `0.78`, `xplat`).
    Colour,
    /// Moves layer-2 occluders down to layer 0 (`flat2d`).
    Layers,
    /// Omits `NineSlice2D` on the 9-slice sprite panels (`flat2d`).
    NineSlice,
    /// Omits submitting the layer-1 interleave sprite shader quad (`flat2d`).
    Shader,
    /// Skips binding textures via `ShaderRegistry::set_texture` (`flat2d`).
    ShaderTex,
    /// Omits bursting and stepping the particle emitters (`flat2d`).
    Particles,
    /// Omits spawning the `WorldText` labels (`flat2d`).
    Text2d,
    /// Shifts the main `WorldText` label right by exactly 2 screen pixels (`flat2d`).
    TextShift,
    /// Replaces world-UI `Fill::Nine` panels and bars with solid colours (`flat2d`).
    WorldUi9,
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
    /// Log frame delta, fixed-step counts, readiness status, and resize events.
    pub telemetry: bool,
    /// Requested window scale factor for native offscreen capture references (default `1.0`).
    pub scale: f64,
}

impl Default for Controls {
    fn default() -> Self {
        Self { scene: Scene::Colours, time: Some(DEFAULT_XPLAT_TIME), mutant: Mutant::None, telemetry: false, scale: 1.0 }
    }
}

impl Controls {
    /// Parses switches from `name -> value`; unknown or missing values keep defaults.
    pub fn parse(get: impl Fn(&str) -> Option<String>) -> Self {
        let scene = match get("scene").as_deref() {
            Some("xplat") => Scene::Xplat,
            Some("flat2d") => Scene::Flat2d,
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
            Some("layers") => Mutant::Layers,
            Some("nineslice") => Mutant::NineSlice,
            Some("shader") => Mutant::Shader,
            Some("shadertex") => Mutant::ShaderTex,
            Some("particles") => Mutant::Particles,
            Some("text2d") => Mutant::Text2d,
            Some("textshift") => Mutant::TextShift,
            Some("worldui9") => Mutant::WorldUi9,
            _ => Mutant::None,
        };
        let telemetry = get("telemetry").is_some_and(|v| v == "1" || v == "true" || v == "on");
        let scale = get("scale").and_then(|v| v.parse::<f64>().ok()).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0);
        Self { scene, time, mutant, telemetry, scale }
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
        let c = parse(&[("scene", "xplat"), ("time", "0.5"), ("mutant", "shift"), ("telemetry", "1"), ("scale", "2")]);
        assert_eq!(c, Controls { scene: Scene::Xplat, time: Some(0.5), mutant: Mutant::Shift, telemetry: true, scale: 2.0 });
        assert_eq!(parse(&[("scene", "flat2d")]).scene, Scene::Flat2d);
        assert_eq!(parse(&[("time", "live")]).time, None);
        assert_eq!(parse(&[("mutant", "color")]).mutant, Mutant::Colour);
        assert_eq!(parse(&[("mutant", "layers")]).mutant, Mutant::Layers);
        assert_eq!(parse(&[("mutant", "nineslice")]).mutant, Mutant::NineSlice);
        assert_eq!(parse(&[("mutant", "shader")]).mutant, Mutant::Shader);
        assert_eq!(parse(&[("mutant", "shadertex")]).mutant, Mutant::ShaderTex);
        assert_eq!(parse(&[("mutant", "particles")]).mutant, Mutant::Particles);
        assert_eq!(parse(&[("mutant", "text2d")]).mutant, Mutant::Text2d);
        assert_eq!(parse(&[("mutant", "textshift")]).mutant, Mutant::TextShift);
        assert_eq!(parse(&[("mutant", "worldui9")]).mutant, Mutant::WorldUi9);
        assert_eq!(parse(&[("time", "bad")]).time, Some(DEFAULT_XPLAT_TIME));
        assert_eq!(parse(&[("scale", "-1")]).scale, 1.0);
        assert_eq!(parse(&[("scale", "nan")]).scale, 1.0);
    }
}
