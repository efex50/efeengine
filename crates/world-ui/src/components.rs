//! Components of world-space UI. Display only: nothing here takes input.
//!
//! A root element is any entity with an [`Anchor2D`] (projected through the 2D camera) or an
//! [`Anchor3D`] (projected through the 3D camera). It is drawn centred on its anchor point (after
//! `offset`). Sizes and offsets are logical pixels, so labels keep their size when a 2D camera
//! zooms or a 3D target moves away unless [`Depth3D`] enables [`DistanceScale`].
//! A [`Container2D`] stacks the entities it lists in `children`; those children are drawn by
//! their container and must not carry an `Anchor2D` or `Anchor3D` of their own.

use efeengine_core::prelude::{Entity, TextureHandle, Vec2, Vec3};
use efeengine_core::render::NineSlice;

/// RGBA, 0..1, not premultiplied.
pub type Color = [f32; 4];

/// Background or bar fill: a solid colour or a 9-slice image from the engine's `Textures` store.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fill {
    /// A solid RGBA colour (0..1, not premultiplied).
    Color(Color),
    /// A 9-slice image from `Textures`, tinted by `tint`. Insets in `slice` are image pixels;
    /// `slice.scale` turns them into logical pixels before the window's scale factor and any 3D
    /// distance scale apply.
    Nine { texture: TextureHandle, slice: NineSlice, tint: Color },
}

impl From<Color> for Fill {
    fn from(color: Color) -> Self {
        Self::Color(color)
    }
}

/// Where a root element is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    /// Follows the world position of this entity (its `GlobalTransform`, else its `Transform`).
    /// Skipped while the entity has no transform.
    Entity(Entity),
    /// A fixed world point.
    Point(Vec2),
}

/// Places a root element. `offset` is in logical pixels from the anchor point, +y down
/// (so `Vec2::new(0.0, -40.0)` sits 40 px above the anchor).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor2D {
    pub target: Anchor,
    pub offset: Vec2,
}

impl Anchor2D {
    pub fn entity(e: Entity) -> Self {
        Self { target: Anchor::Entity(e), offset: Vec2::ZERO }
    }

    pub fn point(p: Vec2) -> Self {
        Self { target: Anchor::Point(p), offset: Vec2::ZERO }
    }

    pub fn with_offset(mut self, offset: Vec2) -> Self {
        self.offset = offset;
        self
    }
}

/// Drawing order of a root element: higher values are drawn on top. Elements without it count as
/// `Order2D(0)`. Among equal values the order is unspecified (it follows entity storage, which
/// changes when ids are reused), so give elements that overlap on purpose different values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Order2D(pub i32);

/// A line of text, shaped with the bundled Inter faces. Size in logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Text2D {
    pub text: String,
    pub size: f32,
    pub color: Color,
    pub bold: bool,
}

impl Default for Text2D {
    fn default() -> Self {
        Self { text: String::new(), size: 16.0, color: [1.0, 1.0, 1.0, 1.0], bold: false }
    }
}

/// A solid or rounded rectangle, optionally with a border drawn inside its edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Rect2D {
    pub size: Vec2,
    pub color: Color,
    /// Corner radius in logical pixels; `size.min_element() / 2` gives a circle or a pill.
    pub radius: f32,
    /// Border width in logical pixels; 0 = no border.
    pub border: f32,
    pub border_color: Color,
}

impl Default for Rect2D {
    fn default() -> Self {
        Self { size: Vec2::splat(16.0), color: [1.0, 1.0, 1.0, 1.0], radius: 0.0, border: 0.0, border_color: [0.0, 0.0, 0.0, 1.0] }
    }
}

/// A bar showing `fraction` (0..1) of its length. The displayed fill (`shown`) moves toward
/// `fraction` at `speed` fractions per second. A lost part, from the displayed fill up to the
/// old value (`ghost`), is drawn in `ghost_color` and shrinks more slowly, so a hit reads
/// as a flash. `shown` and `ghost` are owned by the engine's system; set only `fraction`.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar2D {
    pub size: Vec2,
    pub fraction: f32,
    pub speed: f32,
    pub back: Fill,
    pub fill: Fill,
    pub ghost_color: Color,
    /// Grows upward from the bottom instead of rightward.
    pub vertical: bool,
    /// Displayed fill, set by the system. Starts at `fraction`.
    pub shown: f32,
    /// Displayed ghost edge, set by the system. Starts at `fraction`.
    pub ghost: f32,
}

impl Bar2D {
    /// A bar that starts full of `fraction` (no animation on spawn).
    pub fn new(size: Vec2, fraction: f32, fill: impl Into<Fill>, back: impl Into<Fill>) -> Self {
        let f = fraction.clamp(0.0, 1.0);
        Self {
            size,
            fraction: f,
            speed: 1.0,
            back: back.into(),
            fill: fill.into(),
            ghost_color: [1.0, 1.0, 1.0, 0.85],
            vertical: false,
            shown: f,
            ghost: f,
        }
    }
}

/// An image from the engine's `Textures` store, drawn with `tint` multiplied in.
#[derive(Clone, Debug, PartialEq)]
pub struct Sprite2D {
    pub texture: TextureHandle,
    pub size: Vec2,
    pub tint: Color,
}

/// Stacks its `children` in a row or column with `gap` between them, inside `padding`, over an
/// optional `background`. Its size is that of the stack, so it is centred on its anchor like any
/// other root.
#[derive(Clone, Debug, PartialEq)]
pub struct Container2D {
    pub children: Vec<Entity>,
    pub vertical: bool,
    pub gap: f32,
    pub padding: f32,
    pub background: Option<Fill>,
}

impl Default for Container2D {
    fn default() -> Self {
        Self { children: Vec::new(), vertical: false, gap: 0.0, padding: 0.0, background: None }
    }
}

/// Makes a root `Text2D` rise and fade, then despawns it: a damage number. The anchor's offset
/// moves up at `rise` px per second and the text fades out over `life` seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Floating2D {
    pub rise: f32,
    pub life: f32,
    /// Seconds since spawn, advanced by the system.
    pub age: f32,
}

impl Floating2D {
    pub fn new(rise: f32, life: f32) -> Self {
        Self { rise, life: life.max(f32::EPSILON), age: 0.0 }
    }
}

/// Where a 3D-anchored root element is placed in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target3D {
    /// Follows the world position of this entity (its `GlobalTransform3D`, else its
    /// `Transform3D`). Skipped while the entity has no 3D transform.
    Entity(Entity),
    /// A fixed 3D world point.
    Point(Vec3),
}

/// Places a root element in 3D world space, projected through each window's active 3D camera.
///
/// `world_offset` is added in world units before projection (for example `Vec3::new(0.0, 2.0, 0.0)`
/// sits 2 units above an entity's origin). `offset` is in logical pixels from the projected point,
/// +y down (so `Vec2::new(0.0, -40.0)` sits 40 px above the anchor).
/// Elements on or behind the camera (or closer than its near plane) are hidden.
///
/// Do not combine with [`Anchor2D`] on the same entity; if both are present, `Anchor2D` wins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor3D {
    pub target: Target3D,
    pub world_offset: Vec3,
    pub offset: Vec2,
}

impl Anchor3D {
    /// Anchor to a 3D entity's world position.
    pub fn entity(e: Entity) -> Self {
        Self { target: Target3D::Entity(e), world_offset: Vec3::ZERO, offset: Vec2::ZERO }
    }

    /// Anchor to a fixed 3D world point.
    pub fn point(p: Vec3) -> Self {
        Self { target: Target3D::Point(p), world_offset: Vec3::ZERO, offset: Vec2::ZERO }
    }

    /// Add a world-space offset before projection (for example, above an entity's head).
    pub fn with_world_offset(mut self, world_offset: Vec3) -> Self {
        self.world_offset = world_offset;
        self
    }

    /// Add a logical-pixel offset after projection (+y down).
    pub fn with_offset(mut self, offset: Vec2) -> Self {
        self.offset = offset;
        self
    }
}

/// Scales a 3D-anchored element with distance from the camera:
/// `reference_distance / distance`, clamped to `[min_scale, max_scale]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DistanceScale {
    /// Distance (world units) at which the element draws at scale `1.0`.
    pub reference_distance: f32,
    /// Smallest allowed scale factor (`>= 0.0`).
    pub min_scale: f32,
    /// Largest allowed scale factor (`>= min_scale`).
    pub max_scale: f32,
}

impl DistanceScale {
    /// Create a distance scaler that draws at `1.0` at `reference_distance`, clamped to
    /// `[min_scale, max_scale]`.
    pub fn new(reference_distance: f32, min_scale: f32, max_scale: f32) -> Self {
        let min = if min_scale.is_finite() { min_scale.max(0.0) } else { 0.0 };
        let max = if max_scale.is_finite() { max_scale.max(min) } else { min.max(1.0) };
        Self { reference_distance, min_scale: min, max_scale: max }
    }

    /// Scale factor for an element `distance` world units from the camera eye.
    pub fn scale_for(self, distance: f32) -> f32 {
        let min = if self.min_scale.is_finite() { self.min_scale.max(0.0) } else { 0.0 };
        let max = if self.max_scale.is_finite() { self.max_scale.max(min) } else { min.max(1.0) };
        if !self.reference_distance.is_finite() || self.reference_distance <= 0.0 {
            return 1.0_f32.clamp(min, max);
        }
        if !distance.is_finite() || distance <= 0.0 {
            return max;
        }
        (self.reference_distance / distance).clamp(min, max)
    }
}

/// Opt-in depth behaviour for an [`Anchor3D`] element: wall occlusion (hide or fade) and
/// optional distance scaling. Entities without this component never trigger occlusion queries
/// and always draw at scale `1.0`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Depth3D {
    /// Query [`OcclusionQuery3D`](crate::OcclusionQuery3D) each frame to detect walls in front of
    /// this element. Ignored when no `OcclusionQuery3D` resource is installed.
    pub occlude: bool,
    /// Opacity multiplier when occluded (`0.0` hides the element; e.g. `0.25` fades it).
    pub occluded_alpha: f32,
    /// Speed at which occlusion opacity moves toward its target, in opacity units per second.
    /// `0.0` (or infinity) switches instantly.
    pub fade_speed: f32,
    /// Optional scaling with distance from the camera.
    pub distance_scale: Option<DistanceScale>,
}

impl Depth3D {
    /// Hide immediately when occluded.
    pub fn hide() -> Self {
        Self { occlude: true, occluded_alpha: 0.0, fade_speed: 0.0, distance_scale: None }
    }

    /// Fade smoothly to `occluded_alpha` (`0..=1`) at `fade_speed` opacity units per second when
    /// occluded.
    pub fn fade(occluded_alpha: f32, fade_speed: f32) -> Self {
        Self { occlude: true, occluded_alpha: occluded_alpha.clamp(0.0, 1.0), fade_speed: fade_speed.max(0.0), distance_scale: None }
    }

    /// Scale with distance from the camera without occlusion queries.
    pub fn scaled(reference_distance: f32, min_scale: f32, max_scale: f32) -> Self {
        Self { distance_scale: Some(DistanceScale::new(reference_distance, min_scale, max_scale)), ..Self::default() }
    }

    /// Enable occlusion with `occluded_alpha` and `fade_speed`.
    pub fn with_occlusion(mut self, occluded_alpha: f32, fade_speed: f32) -> Self {
        self.occlude = true;
        self.occluded_alpha = occluded_alpha.clamp(0.0, 1.0);
        self.fade_speed = fade_speed.max(0.0);
        self
    }

    /// Set distance scaling on this element.
    pub fn with_distance_scale(mut self, scale: DistanceScale) -> Self {
        self.distance_scale = Some(scale);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_scale_clamps_and_handles_edge_values() {
        let s = DistanceScale::new(10.0, 0.5, 1.5);
        assert!((s.scale_for(10.0) - 1.0).abs() < 1e-6);
        assert!((s.scale_for(20.0) - 0.5).abs() < 1e-6);
        assert!((s.scale_for(200.0) - 0.5).abs() < 1e-6);
        assert!((s.scale_for(5.0) - 1.5).abs() < 1e-6);
        assert!((s.scale_for(0.0) - 1.5).abs() < 1e-6);
        assert!((s.scale_for(-3.0) - 1.5).abs() < 1e-6);
        assert!((s.scale_for(f32::NAN) - 1.5).abs() < 1e-6);

        let inverted = DistanceScale::new(10.0, 0.8, 0.2);
        assert_eq!((inverted.min_scale, inverted.max_scale), (0.8, 0.8));
        assert!((inverted.scale_for(50.0) - 0.8).abs() < 1e-6);

        let bad_ref = DistanceScale::new(0.0, 0.5, 1.5);
        assert!((bad_ref.scale_for(10.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn fill_converts_from_color_and_bar_accepts_both() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let back_slice = NineSlice { insets: [2.0; 4], scale: 1.0, ..NineSlice::default() };
        let back_nine = Fill::Nine { texture: TextureHandle { id: 7 }, slice: back_slice, tint: [1.0; 4] };
        assert_eq!(Fill::from(red), Fill::Color(red));
        let bar = Bar2D::new(Vec2::new(40.0, 8.0), 0.5, red, back_nine);
        assert_eq!(bar.fill, Fill::Color(red));
        assert_eq!(bar.back, back_nine);
        assert_eq!(bar.ghost_color, [1.0, 1.0, 1.0, 0.85]);
    }
}
