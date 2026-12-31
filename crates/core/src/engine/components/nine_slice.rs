//! The [`NineSlice2D`] component: draws an entity's [`Sprite`](super::Sprite) as a 9-slice panel.

use efeengine_macros::script_component;

/// Draws an entity's [`Sprite`](super::Sprite) as a 9-slice panel: corners keep their size while
/// edges and the centre stretch (or repeat). Without a texture, the sprite draws normally.
///
/// An all-zero value is valid (for scripts that omit fields): `scale` of `0` counts as `1.0`,
/// `repeat` of `0` stretches, and `hollow` of `0` draws the centre.
#[script_component]
#[derive(Debug, PartialEq)]
pub struct NineSlice2D {
    /// `[left, top, right, bottom]` border insets in pixels of the sprite's image region.
    pub insets: [f32; 4],
    /// Multiplier from image pixels to world units (`0` or negative counts as `1.0`).
    pub scale: f32,
    /// Non-zero: repeat (tile) the edges and centre instead of stretching them.
    pub repeat: u32,
    /// Non-zero: skip the centre region (hollow panel).
    pub hollow: u32,
}

impl NineSlice2D {
    /// A stretched, filled 9-slice with `[left, top, right, bottom]` insets in image pixels and `scale = 1.0`.
    pub const fn new(insets: [f32; 4]) -> Self {
        Self { insets, scale: 1.0, repeat: 0, hollow: 0 }
    }
}

impl Default for NineSlice2D {
    fn default() -> Self {
        Self::new([0.0; 4])
    }
}
