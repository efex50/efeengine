//! [`WorldText`] component, limits, and text sanitisation helpers.

use efeengine_core::prelude::Vec2;
pub use efeengine_ui::style::TextAlign;

/// Maximum UTF-8 characters kept per [`WorldText`] (extra characters are cut at a char boundary).
pub const MAX_TEXT_CHARS: usize = 1024;
/// Quad sort rank within a 2D layer (after sprites and particles at `10`, before shader hooks).
pub const TEXT_QUAD_RANK: u8 = 20;
/// Minimum rasterised font size in physical pixels.
pub const MIN_RASTER_PX: f32 = 6.0;
/// Maximum rasterised font size in physical pixels.
pub const MAX_RASTER_PX: f32 = 128.0;

/// World-space text drawn as a batch of textured quads in [`Quads2D`](efeengine_core::render::Quads2D).
///
/// Unlike `efeengine-world-ui`'s `Text2D` (constant screen size drawn in an overlay), `WorldText`
/// is part of the 2D scene: camera zoom scales it, `GlobalTransform` rotates and scales the whole
/// block, and sprites on higher layers cover it.
///
/// Because `WorldText` contains a `String`, it cannot be a `#[script_component]` or saved in the
/// core scene codec (which currently stores only numeric/bool/list fields). Scripts and mods use
/// the `engine.text2d` namespace instead.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldText {
    /// UTF-8 text to render (truncated to [`MAX_TEXT_CHARS`] characters; control characters except
    /// `\n` are stripped).
    pub text: String,
    /// Font size in world units per em. Non-finite or non-positive sizes draw nothing.
    pub size: f32,
    /// Linear RGBA tint with straight alpha, like `Sprite::color` and `Quad2D::color`.
    /// Colour glyphs (emoji) ignore the RGB channels and use only `color[3]`.
    pub color: [f32; 4],
    /// Draw with the bold font face.
    pub bold: bool,
    /// Horizontal text alignment inside the wrapped width (or across lines when unwrapped).
    pub align: TextAlign,
    /// Optional wrap width in world units (`None` disables wrapping). Non-finite or non-positive
    /// values are treated as `None`.
    pub wrap_width: Option<f32>,
    /// Point in `[0, 1]` of the text box placed at the entity's origin (`(0, 0)` is bottom-left,
    /// `(0.5, 0.5)` is centre, `(1, 1)` is top-right; world space is y up). Non-finite components
    /// fall back to `0.5`.
    pub anchor: Vec2,
    /// 2D draw layer (ascending; drawn after sprites of the same layer at rank [`TEXT_QUAD_RANK`]).
    pub layer: i32,
}

impl Default for WorldText {
    fn default() -> Self {
        Self {
            text: String::new(),
            size: 16.0,
            color: [1.0, 1.0, 1.0, 1.0],
            bold: false,
            align: TextAlign::Start,
            wrap_width: None,
            anchor: Vec2::splat(0.5),
            layer: 0,
        }
    }
}

impl WorldText {
    /// Creates a white, centred [`WorldText`] with `text` and `size` (world units per em).
    pub fn new(text: impl Into<String>, size: f32) -> Self {
        Self { text: text.into(), size, ..Self::default() }
    }

    /// Sets the linear RGBA tint with straight alpha.
    pub fn with_color(mut self, color: [f32; 4]) -> Self {
        self.color = color;
        self
    }

    /// Enables or disables the bold face.
    pub fn with_bold(mut self, bold: bool) -> Self {
        self.bold = bold;
        self
    }

    /// Sets horizontal alignment.
    pub fn with_align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    /// Sets the wrap width in world units.
    pub fn with_wrap_width(mut self, wrap_width: f32) -> Self {
        self.wrap_width = Some(wrap_width);
        self
    }

    /// Sets the anchor point (`(0, 0)` bottom-left, `(0.5, 0.5)` centre, `(1, 1)` top-right).
    pub fn with_anchor(mut self, anchor: Vec2) -> Self {
        self.anchor = anchor;
        self
    }

    /// Sets the 2D draw layer.
    pub fn with_layer(mut self, layer: i32) -> Self {
        self.layer = layer;
        self
    }
}

/// Copies `input` into `out`, stripping control characters (except `\n`) and truncating to
/// [`MAX_TEXT_CHARS`] characters at a UTF-8 boundary.
pub fn sanitize_into(input: &str, out: &mut String) {
    out.clear();
    let mut count = 0usize;
    for ch in input.chars() {
        if count >= MAX_TEXT_CHARS {
            break;
        }
        if ch.is_control() && ch != '\n' {
            continue;
        }
        out.push(ch);
        count += 1;
    }
}

/// Returns a sanitised copy of `input` (at most [`MAX_TEXT_CHARS`] characters, control characters
/// except `\n` stripped).
pub fn sanitize_text(input: &str) -> String {
    let mut out = String::new();
    sanitize_into(input, &mut out);
    out
}

/// Returns finite `anchor` components, substituting `0.5` for any non-finite value.
pub(crate) fn sanitize_anchor(anchor: Vec2) -> Vec2 {
    Vec2::new(if anchor.x.is_finite() { anchor.x } else { 0.5 }, if anchor.y.is_finite() { anchor.y } else { 0.5 })
}

/// Returns finite positive wrap width, or `None` for disabled/invalid values.
pub(crate) fn sanitize_wrap_width(wrap_width: Option<f32>) -> Option<f32> {
    wrap_width.filter(|w| w.is_finite() && *w > 0.0)
}

/// Returns valid font size in world units, or `None` for non-finite or non-positive values.
pub(crate) fn sanitize_size(size: f32) -> Option<f32> {
    (size.is_finite() && size > 0.0).then_some(size)
}

/// Returns valid straight-alpha linear RGBA colour, or `None` when non-finite or fully transparent.
pub(crate) fn sanitize_color(color: [f32; 4]) -> Option<[f32; 4]> {
    if !color.iter().all(|c| c.is_finite()) || color[3] <= 0.0 {
        return None;
    }
    Some(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_truncates_on_char_boundary_and_strips_controls() {
        let s = format!("A\0B\r\nC\x1b{}", "ş".repeat(MAX_TEXT_CHARS + 20));
        let clean = sanitize_text(&s);
        assert!(clean.starts_with("AB\nC"));
        assert_eq!(clean.chars().count(), MAX_TEXT_CHARS);
        assert!(!clean.contains('\0') && !clean.contains('\r') && !clean.contains('\x1b'));
    }

    #[test]
    fn sanitize_helpers_guard_hostile_floats() {
        assert_eq!(sanitize_size(f32::NAN), None);
        assert_eq!(sanitize_size(f32::INFINITY), None);
        assert_eq!(sanitize_size(-4.0), None);
        assert_eq!(sanitize_size(0.0), None);
        assert_eq!(sanitize_size(12.0), Some(12.0));
        assert_eq!(sanitize_wrap_width(Some(f32::NAN)), None);
        assert_eq!(sanitize_wrap_width(Some(-1.0)), None);
        assert_eq!(sanitize_wrap_width(Some(0.0)), None);
        assert_eq!(sanitize_wrap_width(Some(80.0)), Some(80.0));
        assert_eq!(sanitize_anchor(Vec2::new(f32::NAN, f32::INFINITY)), Vec2::splat(0.5));
        assert_eq!(sanitize_color([1.0, 1.0, 1.0, 0.0]), None);
        assert_eq!(sanitize_color([1.0, f32::NAN, 1.0, 1.0]), None);
    }
}
