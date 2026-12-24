//! The `<Pwa>` section: what the web build writes into the web app manifest and the page.

use crate::path_problem;

/// Values `<Display>` takes (web app manifest `display`).
pub const PWA_DISPLAYS: &[&str] = &["fullscreen", "standalone", "minimal-ui", "browser"];
/// Values `<Orientation>` takes (web app manifest `orientation`).
pub const PWA_ORIENTATIONS: &[&str] =
    &["any", "natural", "landscape", "landscape-primary", "landscape-secondary", "portrait", "portrait-primary", "portrait-secondary"];

/// Every property is optional; the web build has a default for each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pwa {
    pub short_name: Option<String>,
    pub display: Option<String>,
    pub orientation: Option<String>,
    /// `#rgb` or `#rrggbb`.
    pub theme_color: Option<String>,
    /// `#rgb` or `#rrggbb`.
    pub background_color: Option<String>,
    /// A PNG in the project folder, resized to the icons the platforms ask for.
    pub icon: Option<String>,
}

/// The element names of the section, in the order they are written.
pub(crate) const PROPERTIES: [&str; 6] = ["ShortName", "Display", "Orientation", "ThemeColor", "BackgroundColor", "Icon"];

impl Pwa {
    fn slot(&mut self, name: &str) -> Option<&mut Option<String>> {
        Some(match name {
            "ShortName" => &mut self.short_name,
            "Display" => &mut self.display,
            "Orientation" => &mut self.orientation,
            "ThemeColor" => &mut self.theme_color,
            "BackgroundColor" => &mut self.background_color,
            "Icon" => &mut self.icon,
            _ => return None,
        })
    }

    /// Set the property of element `name` from its text; the error says what is wrong.
    pub(crate) fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        let Some(slot) = self.slot(name) else { return Err(format!("unknown element <{name}> here")) };
        if slot.is_some() {
            return Err(format!("<{name}> appears twice"));
        }
        if value.is_empty() {
            return Err(format!("<{name}> must not be empty"));
        }
        let one_of = |set: &[&str]| {
            if set.contains(&value) { Ok(()) } else { Err(format!("<{name}> `{value}` is not one of {}", set.join(", "))) }
        };
        match name {
            "Display" => one_of(PWA_DISPLAYS)?,
            "Orientation" => one_of(PWA_ORIENTATIONS)?,
            "ThemeColor" | "BackgroundColor" => {
                let hex = value.strip_prefix('#').filter(|h| matches!(h.len(), 3 | 6) && h.bytes().all(|b| b.is_ascii_hexdigit()));
                if hex.is_none() {
                    return Err(format!("<{name}> `{value}` is not a color like #1a1a2e"));
                }
            }
            "Icon" => {
                if let Some(p) = path_problem(value) {
                    return Err(format!("<Icon>: {p}"));
                }
            }
            _ => {}
        }
        *slot = Some(value.to_string());
        Ok(())
    }

    /// The set properties as `(element name, value)`, in writing order.
    pub(crate) fn properties(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let values = [&self.short_name, &self.display, &self.orientation, &self.theme_color, &self.background_color, &self.icon];
        PROPERTIES.into_iter().zip(values).filter_map(|(n, v)| Some((n, v.as_deref()?)))
    }
}
