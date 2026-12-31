//! CSS declarations for [`NineSliceStyle`] using `border-image`.
//!
//! Textures are referenced through CSS custom properties (`--efui-tex-<id>`,
//! `--efui-tex-bg-<id>`, `--efui-tex-ol-<id>`) set on the UI root by the web backend when a
//! texture is loaded, and removed when it is unloaded or revoked.

use super::{fmt_float, fmt_rgba};
use crate::style::{Border, NineSliceStyle};

/// Cleans a single inset: negative, `NaN` and infinite values become `0`.
fn clean_inset(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

/// Cleans `scale`: non-positive and non-finite values become `1.0`.
fn clean_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 { scale } else { 1.0 }
}

/// Appends CSS declarations for `ns`.
///
/// - When `border` is `None` and `overlay` is `false`, emits `border-style: solid` and
///   `border-width: 0px` so `border-image` paints without changing box size.
/// - When `overlay` is `true` (a theme state rule such as `:hover`), emits only
///   `border-style: solid` so an inline border width is kept; `.efui-k-button` uses
///   `border: 0px solid transparent` in the base stylesheet so buttons never grow.
/// - When `border` is `Some(b)` with `b.width > 0.0`, emits an inset `outline` gated by
///   `--efui-tex-ol-<id>` so the border remains visible above the `border-image` while the
///   texture is loaded (CSS `border-image` otherwise replaces border painting).
pub(super) fn push_nine_slice_decls(decls: &mut Vec<(&'static str, String)>, ns: NineSliceStyle, border: Option<Border>, overlay: bool) {
    let id = ns.image.0;
    let [left, top, right, bottom] = ns.insets.map(clean_inset);
    let scale = clean_scale(ns.scale);

    decls.push(("border-image-source", format!("var(--efui-tex-{id}, none)")));
    let fill = if ns.center { " fill" } else { "" };
    decls
        .push(("border-image-slice", format!("{} {} {} {}{}", fmt_float(top), fmt_float(right), fmt_float(bottom), fmt_float(left), fill)));
    decls.push((
        "border-image-width",
        format!(
            "{}px {}px {}px {}px",
            fmt_float(top * scale),
            fmt_float(right * scale),
            fmt_float(bottom * scale),
            fmt_float(left * scale)
        ),
    ));
    decls.push(("border-image-repeat", if ns.repeat { "repeat" } else { "stretch" }.to_string()));
    decls.push(("image-rendering", if ns.pixelated { "pixelated" } else { "auto" }.to_string()));

    match border {
        None => {
            decls.push(("border-style", "solid".to_string()));
            if !overlay {
                decls.push(("border-width", "0px".to_string()));
            }
        }
        Some(b) if b.width > 0.0 => {
            decls.push(("outline-style", format!("var(--efui-tex-ol-{id}, none)")));
            decls.push(("outline-width", format!("{}px", fmt_float(b.width))));
            decls.push(("outline-color", fmt_rgba(b.color)));
            decls.push(("outline-offset", format!("-{}px", fmt_float(b.width))));
        }
        Some(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::css::{base_stylesheet, declarations, theme_state_stylesheet};
    use crate::node::{ImageId, KindTag};
    use crate::style::{Border, Color, NineSliceStyle, Style};
    use crate::theme::{StateStyles, Theme};

    #[test]
    fn nine_slice_css_stretch_fill_and_zero_border() {
        let ns = NineSliceStyle::new(ImageId(7), [1.0, 2.0, 3.0, 4.0]).scale(2.0);
        let style = Style::new().background(Color::rgb(1.0, 0.0, 0.0)).nine_slice(ns);
        let map: HashMap<_, _> = declarations(&style, None).into_iter().collect();

        assert_eq!(map.get("border-image-source").map(String::as_str), Some("var(--efui-tex-7, none)"));
        assert_eq!(map.get("border-image-slice").map(String::as_str), Some("2 3 4 1 fill"));
        assert_eq!(map.get("border-image-width").map(String::as_str), Some("4px 6px 8px 2px"));
        assert_eq!(map.get("border-image-repeat").map(String::as_str), Some("stretch"));
        assert_eq!(map.get("image-rendering").map(String::as_str), Some("auto"));
        assert_eq!(map.get("border-style").map(String::as_str), Some("solid"));
        assert_eq!(map.get("border-width").map(String::as_str), Some("0px"));
        assert_eq!(map.get("--efui-bg").map(String::as_str), Some("rgba(255, 0, 0, 1)"));
        assert_eq!(map.get("background-color").map(String::as_str), Some("var(--efui-tex-bg-7, rgba(255, 0, 0, 1))"));
        assert!(!map.contains_key("outline-style"));
    }

    #[test]
    fn nine_slice_css_repeat_hollow_pixelated_and_sanitizes() {
        let ns =
            NineSliceStyle::new(ImageId(3), [-5.0, f32::NAN, f32::INFINITY, 2.5]).scale(-2.0).repeat(true).center(false).pixelated(true);
        let style = Style::new().nine_slice(ns);
        let map: HashMap<_, _> = declarations(&style, None).into_iter().collect();

        assert_eq!(map.get("border-image-slice").map(String::as_str), Some("0 0 2.5 0"));
        assert_eq!(map.get("border-image-width").map(String::as_str), Some("0px 0px 2.5px 0px"));
        assert_eq!(map.get("border-image-repeat").map(String::as_str), Some("repeat"));
        assert_eq!(map.get("image-rendering").map(String::as_str), Some("pixelated"));
        assert_eq!(map.get("background-color").map(String::as_str), Some("var(--efui-tex-bg-3, var(--efui-bg, transparent))"));
    }

    #[test]
    fn nine_slice_css_with_border_uses_inset_outline() {
        let ns = NineSliceStyle::new(ImageId(7), [2.0; 4]);
        let style = Style::new().nine_slice(ns).border(Border::new(3.0, Color::rgb(0.0, 1.0, 0.0), 4.0));
        let map: HashMap<_, _> = declarations(&style, None).into_iter().collect();

        assert_eq!(map.get("border").map(String::as_str), Some("3px solid rgba(0, 255, 0, 1)"));
        assert_eq!(map.get("border-radius").map(String::as_str), Some("4px"));
        assert_eq!(map.get("outline-style").map(String::as_str), Some("var(--efui-tex-ol-7, none)"));
        assert_eq!(map.get("outline-width").map(String::as_str), Some("3px"));
        assert_eq!(map.get("outline-color").map(String::as_str), Some("rgba(0, 255, 0, 1)"));
        assert_eq!(map.get("outline-offset").map(String::as_str), Some("-3px"));
        assert!(!map.contains_key("border-width"));
    }

    #[test]
    fn nine_slice_css_theme_hover_overlay_keeps_border_width_and_bg_fallback() {
        let mut theme = Theme::empty();
        theme.set_class(
            "fancy",
            StateStyles { hovered: Style::new().nine_slice(NineSliceStyle::new(ImageId(9), [2.0; 4])), ..Default::default() },
        );
        let sheet = theme_state_stylesheet(&theme);
        assert!(sheet.contains(".efui-c-fancy:hover:not([data-efui-disabled])"), "{sheet}");
        assert!(sheet.contains("border-image-source: var(--efui-tex-9, none) !important"), "{sheet}");
        assert!(sheet.contains("border-style: solid !important"), "{sheet}");
        assert!(!sheet.contains("border-width:"), "{sheet}");
        assert!(sheet.contains("background-color: var(--efui-tex-bg-9, var(--efui-bg, transparent)) !important"), "{sheet}");
        let _ = KindTag::Container;
    }

    #[test]
    fn base_stylesheet_resets_bg_and_button_border_width() {
        let base = base_stylesheet();
        assert!(base.contains("--efui-bg: transparent;"), "{base}");
        assert!(base.contains("border: 0px solid transparent;"), "{base}");
    }
}
