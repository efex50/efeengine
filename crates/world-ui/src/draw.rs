//! The overlay: projects each root through the 2D or 3D camera of its window, measures and paints
//! the elements with the fallback backend's text and shape code, through `Draw2D`. Works in the wgpu
//! and the SDL rendering modes, and on web, since it only uses `Draw2D` and a texture.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use efeengine_core::prelude::*;
use efeengine_core::render::{Draw2D, Draw2DOverlay, OVERLAY_TEXTURE_BASE, Overlay2D, Rect};
use efeengine_ui::style::TextAlign;
use efeengine_ui::text_kit::shapes::Mesh;
use efeengine_ui::text_kit::text::{TextCell, TextSpec, TextSystem};

use crate::components::Color;
use crate::extract::{Item, RootAnchorSnapshot, Snapshot};
use crate::project::{CamView, project_3d, to_screen};

/// Texture ids for the glyph atlas: one per window, above the ids the fallback UI uses
/// (`OVERLAY_TEXTURE_BASE + window`).
const ATLAS_BASE: u32 = OVERLAY_TEXTURE_BASE + 0x100;
/// Elements whose effective opacity or scale is at or below this are skipped.
const MIN_VISIBLE: f32 = 0.001;
/// Quantisation step for scaled glyph rasterisation so smooth distance changes do not thrash the
/// glyph atlas.
const GLYPH_SCALE_STEPS: f32 = 32.0;

/// The overlay's state: the text system and its glyph atlas, the shaped text per element, and
/// the snapshot the engine's system filled in this frame.
pub struct WorldUiOverlay {
    pub(crate) shared: Rc<RefCell<Snapshot>>,
    pub(crate) text: TextSystem,
    pub(crate) cells: HashMap<Entity, TextCell>,
    pub(crate) mesh: Mesh,
    atlas_tex: Option<TextureHandle>,
}

impl WorldUiOverlay {
    pub(crate) fn new(shared: Rc<RefCell<Snapshot>>) -> Self {
        Self { shared, text: TextSystem::new(false), cells: HashMap::new(), mesh: Mesh::new(), atlas_tex: None }
    }
}

impl Draw2DOverlay for WorldUiOverlay {
    fn render(&mut self, cx: &mut Overlay2D) {
        let atlas = *self.atlas_tex.get_or_insert(TextureHandle { id: ATLAS_BASE + cx.window });
        let scale = cx.scale_factor.max(0.01);
        self.mesh.feather = !cx.integer_vertices;
        self.text.begin_frame();

        let shared = self.shared.clone();
        let snap = shared.borrow();
        let cam2 = snap.cameras.iter().find(|(w, _)| *w == cx.window).map(|(_, c)| CamView { zoom: c.zoom / scale, ..*c });
        let cam3 = snap.cameras_3d.iter().find(|(w, _)| *w == cx.window).map(|(_, c)| *c);
        if cam2.is_some() || cam3.is_some() {
            let viewport = Vec2::new(cx.size.0 as f32 / scale, cx.size.1 as f32 / scale);
            let mut used = HashSet::new();
            for root in &snap.roots {
                let (projected, ui_scale) = match root.anchor {
                    RootAnchorSnapshot::Flat { world } => {
                        let Some(cam) = cam2 else { continue };
                        (to_screen(cam, world, viewport), 1.0)
                    }
                    RootAnchorSnapshot::Spatial { world, distance_scale } => {
                        let Some(cam) = cam3.as_ref() else { continue };
                        let Some(proj) = project_3d(cam, world, viewport) else { continue };
                        let s = distance_scale.map_or(1.0, |ds| ds.scale_for(proj.distance));
                        (proj.screen, s)
                    }
                };
                let alpha = root.alpha * root.visibility_for(cx.window);
                if alpha <= MIN_VISIBLE || ui_scale <= MIN_VISIBLE {
                    continue;
                }
                let anchor = projected + root.offset * ui_scale;
                let size = self.measure(&root.item, &mut used) * ui_scale;
                let origin = anchor - size * 0.5;
                if origin.x > viewport.x || origin.y > viewport.y || origin.x + size.x < 0.0 || origin.y + size.y < 0.0 {
                    continue;
                }
                self.paint(&root.item, origin, alpha, scale, ui_scale, atlas, cx.draw);
            }
            self.cells.retain(|k, _| used.contains(k));
        }
        drop(snap);

        if let Some(img) = self.text.atlas.take_image() {
            cx.textures.upload(atlas, &img);
        }
    }
}

impl WorldUiOverlay {
    /// Unscaled logical size of an element (shaping text as needed). Records the text keys it used.
    fn measure(&mut self, item: &Item, used: &mut HashSet<Entity>) -> Vec2 {
        match item {
            Item::Text { key, text, size, bold, .. } => {
                used.insert(*key);
                let spec = text_spec(text, *size, *bold);
                let cell = self.cells.entry(*key).or_default();
                let (w, h) = self.text.layout(cell, &spec, None);
                Vec2::new(w, h)
            }
            Item::Rect { size, .. } | Item::Bar { size, .. } | Item::Sprite { size, .. } => *size,
            Item::Container { vertical, gap, padding, children, .. } => {
                let mut main = 0.0f32;
                let mut cross = 0.0f32;
                for (i, child) in children.iter().enumerate() {
                    let s = self.measure(child, used);
                    let (m, c) = if *vertical { (s.y, s.x) } else { (s.x, s.y) };
                    main += m + if i > 0 { *gap } else { 0.0 };
                    cross = cross.max(c);
                }
                let inner = if *vertical { Vec2::new(cross, main) } else { Vec2::new(main, cross) };
                inner + Vec2::splat(*padding * 2.0)
            }
        }
    }

    /// Draws an element whose top-left is `origin` (logical px) at `alpha` and `ui_scale`.
    #[allow(clippy::too_many_arguments)]
    fn paint(&mut self, item: &Item, origin: Vec2, alpha: f32, scale: f32, ui_scale: f32, atlas: TextureHandle, out: &mut dyn Draw2D) {
        let px_scale = scale * ui_scale;
        let phys = |p: Vec2, s: Vec2| Rect::new(p.x * scale, p.y * scale, s.x * scale, s.y * scale);
        match item {
            Item::Text { key, color, .. } => {
                // Shaped by `measure` earlier this frame.
                let Some(cell) = self.cells.get(key) else { return };
                self.mesh.flush(out);
                let glyph_scale = if (ui_scale - 1.0).abs() <= 1e-4 {
                    scale
                } else {
                    (px_scale * GLYPH_SCALE_STEPS).round().max(1.0) / GLYPH_SCALE_STEPS
                };
                // Compensate `TextSystem::draw` multiplying `origin` by `glyph_scale`.
                let draw_origin = if (glyph_scale - scale).abs() <= 1e-5 {
                    (origin.x, origin.y)
                } else {
                    (origin.x * scale / glyph_scale, origin.y * scale / glyph_scale)
                };
                self.text.draw(&cell.buffer, draw_origin, glyph_scale, faded(*color, alpha), None, atlas, out);
            }
            Item::Rect { size, color, radius, border, border_color } => {
                let r = phys(origin, *size * ui_scale);
                self.mesh.fill(r, *radius * px_scale, faded(*color, alpha));
                if *border > 0.0 {
                    self.mesh.stroke(r, *radius * px_scale, *border * px_scale, faded(*border_color, alpha));
                }
                self.mesh.flush(out);
            }
            Item::Bar { size, shown, ghost, back, fill, ghost_color, vertical } => {
                let bar_size = *size * ui_scale;
                self.mesh.rect(phys(origin, bar_size), faded(*back, alpha));
                let frac = |v: f32| v.clamp(0.0, 1.0);
                let (hi, g) = (frac(*shown), frac(*ghost));
                let seg = |a: f32, b: f32| -> Rect {
                    if *vertical {
                        // Fills from the bottom: fraction 0 is the bottom edge.
                        let top = origin.y + bar_size.y * (1.0 - b);
                        let h = bar_size.y * (b - a);
                        phys(Vec2::new(origin.x, top), Vec2::new(bar_size.x, h))
                    } else {
                        phys(Vec2::new(origin.x + bar_size.x * a, origin.y), Vec2::new(bar_size.x * (b - a), bar_size.y))
                    }
                };
                if g > hi {
                    self.mesh.rect(seg(hi, g), faded(*ghost_color, alpha));
                }
                if hi > 0.0 {
                    self.mesh.rect(seg(0.0, hi), faded(*fill, alpha));
                }
                self.mesh.flush(out);
            }
            Item::Sprite { texture, size, tint } => {
                out.quad(Some(*texture), phys(origin, *size * ui_scale), [0.0, 0.0, 1.0, 1.0], faded(*tint, alpha));
            }
            Item::Container { vertical, gap, padding, background, children } => {
                let total = self.measure(item, &mut HashSet::new()) * ui_scale;
                if let Some(bg) = background {
                    self.mesh.fill(phys(origin, total), 0.0, faded(*bg, alpha));
                    self.mesh.flush(out);
                }
                let mut cursor = origin + Vec2::splat(*padding * ui_scale);
                for child in children {
                    let s = self.measure(child, &mut HashSet::new()) * ui_scale;
                    self.paint(child, cursor, alpha, scale, ui_scale, atlas, out);
                    if *vertical {
                        cursor.y += s.y + *gap * ui_scale;
                    } else {
                        cursor.x += s.x + *gap * ui_scale;
                    }
                }
            }
        }
    }
}

fn text_spec(text: &str, size: f32, bold: bool) -> TextSpec {
    TextSpec { text: text.to_string(), size, font: None, bold, align: TextAlign::Start, wrap: false }
}

fn faded(c: Color, alpha: f32) -> Color {
    [c[0], c[1], c[2], c[3] * alpha]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::approach;

    #[test]
    fn approach_moves_by_at_most_the_step() {
        assert_eq!(approach(1.0, 0.0, 0.25), 0.75);
        assert_eq!(approach(1.0, 0.9, 0.25), 0.9);
        assert_eq!(approach(0.0, 0.5, 0.2), 0.2);
        assert_eq!(approach(0.4, 0.5, 1.0), 0.5);
    }

    #[test]
    fn text_measures_and_container_stacks() {
        let shared = Rc::new(RefCell::new(Snapshot::default()));
        let mut ov = WorldUiOverlay::new(shared);
        let mut used = HashSet::new();
        let mut w = efeengine_core::hecs::World::new();
        let a = w.spawn(());
        let text = |key| Item::Text { key, text: "Damage 42".into(), size: 16.0, color: [1.0; 4], bold: false };
        let one = ov.measure(&text(a), &mut used);
        assert!(one.x > 10.0 && one.y > 10.0, "text should have size, got {one:?}");
        let stack = Item::Container {
            vertical: true,
            gap: 4.0,
            padding: 2.0,
            background: None,
            children: vec![
                text(a),
                Item::Rect { size: Vec2::new(40.0, 6.0), color: [1.0; 4], radius: 0.0, border: 0.0, border_color: [0.0; 4] },
            ],
        };
        let s = ov.measure(&stack, &mut used);
        assert!((s.y - (one.y + 4.0 + 6.0 + 4.0)).abs() < 1e-3, "{s:?}");
        assert!((s.x - one.x.max(40.0) - 4.0).abs() < 1e-3, "{s:?}");
    }
}
