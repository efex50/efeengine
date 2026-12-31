//! Fonts, shaping (cosmic-text) and glyph drawing.
//!
//! One [`FontSystem`] with only the bundled Inter faces and the fonts the game loads (system
//! fonts are opt-in), one [`SwashCache`] rasterising glyphs on the CPU into the [`Atlas`] that the
//! host uploads as a texture, and an LRU of shaped texts shared by all cells. Glyphs are drawn as
//! textured quads at integer pixel positions with nearest sampling, tinted by the vertex colour.

use std::collections::HashMap;
use std::sync::Arc;

#[path = "atlas.rs"]
mod atlas;
#[path = "cache.rs"]
mod cache;

use atlas::Entry;
pub use atlas::{Atlas, AtlasUpdate};
use cache::{Key, ShapeCache, Shaped};
use cosmic_text::{Align, Attrs, Buffer, CacheKey, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap, fontdb};
use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::{Draw2D, Vertex2D};

use crate::style::{FontId, TextAlign};

/// The family name of the bundled default font (Inter, SIL OFL 1.1).
pub const DEFAULT_FAMILY: &str = "Inter";
/// iced's default relative line height, so both native backends break lines alike.
pub const LINE_HEIGHT: f32 = 1.3;

static INTER_REGULAR: &[u8] = include_bytes!("../../assets/Inter-Regular.ttf");
static INTER_BOLD: &[u8] = include_bytes!("../../assets/Inter-Bold.ttf");

/// What a text cell shows; a change re-shapes it.
#[derive(Clone, PartialEq, Debug)]
pub struct TextSpec {
    pub text: String,
    /// Logical px.
    pub size: f32,
    pub font: Option<FontId>,
    pub bold: bool,
    pub align: TextAlign,
    /// Wrap at the layout width (false: one line, never wraps).
    pub wrap: bool,
}

/// One placed glyph rectangle emitted by [`TextSystem::glyphs`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphQuad {
    /// Top-left corner in physical pixels (y down).
    pub min: [f32; 2],
    /// Bottom-right corner in physical pixels (y down).
    pub max: [f32; 2],
    /// Top-left atlas UV coordinate (`0..=1`).
    pub uv_min: [f32; 2],
    /// Bottom-right atlas UV coordinate (`0..=1`).
    pub uv_max: [f32; 2],
    /// True for colour glyphs (emoji), which should be drawn untinted (alpha only).
    pub color: bool,
}

/// A widget's view of a shaped text: the buffer is shared through the cache.
pub struct TextCell {
    pub buffer: Arc<Buffer>,
    key: Option<Key>,
    size: (f32, f32),
}

impl TextCell {
    pub fn new() -> Self {
        let buffer = Arc::new(Buffer::new_empty(Metrics::new(16.0, 16.0 * LINE_HEIGHT)));
        Self { buffer, key: None, size: (0.0, 0.0) }
    }
}

impl Default for TextCell {
    fn default() -> Self {
        Self::new()
    }
}

/// Fonts, shaping and glyph drawing.
pub struct TextSystem {
    pub fs: FontSystem,
    swash: SwashCache,
    /// Family name per loaded font id.
    families: HashMap<FontId, Arc<str>>,
    pub atlas: Atlas,
    cache: ShapeCache,
}

impl TextSystem {
    /// The bundled Inter faces only; `system_fonts` also scans the installed fonts (slow start,
    /// but covers scripts Inter lacks).
    pub fn new(system_fonts: bool) -> Self {
        let sources = [INTER_REGULAR, INTER_BOLD].map(|b| fontdb::Source::Binary(Arc::new(b)));
        let mut fs = FontSystem::new_with_fonts(sources);
        if system_fonts {
            fs.db_mut().load_system_fonts();
        }
        Self { fs, swash: SwashCache::new(), families: HashMap::new(), atlas: Atlas::new(), cache: ShapeCache::default() }
    }

    /// Registers font bytes under `id`; returns the family name, `None` when the bytes hold no face.
    pub fn load_font(&mut self, id: FontId, bytes: &Arc<[u8]>) -> Option<Arc<str>> {
        let before: Vec<_> = self.fs.db().faces().map(|f| f.id).collect();
        self.fs.db_mut().load_font_source(fontdb::Source::Binary(Arc::new(bytes.to_vec())));
        let family: Arc<str> =
            self.fs.db().faces().find(|f| !before.contains(&f.id)).and_then(|f| f.families.first().map(|(n, _)| n.as_str().into()))?;
        self.families.insert(id, family.clone());
        self.cache.clear();
        Some(family)
    }

    pub(crate) fn attrs<'a>(&'a self, spec: &TextSpec) -> Attrs<'a> {
        let family = spec.font.and_then(|f| self.families.get(&f)).map_or(DEFAULT_FAMILY, |f| &**f);
        Attrs::new().family(Family::Name(family)).weight(if spec.bold { Weight::BOLD } else { Weight::NORMAL })
    }

    /// Makes `cell` show `spec` laid out for `width` (logical px; `None` = unbounded) and returns
    /// its size. Shapes only what neither the cell nor the cache holds.
    pub fn layout(&mut self, cell: &mut TextCell, spec: &TextSpec, width: Option<f32>) -> (f32, f32) {
        let key = Key::new(spec, width);
        if cell.key.as_ref() == Some(&key) {
            return cell.size;
        }
        let shaped = match self.cache.get(&key) {
            Some(s) => s,
            None => {
                if let Some(s) = self.fits_unbounded(spec, key.width()) {
                    self.cache.alias(key.clone(), s.clone());
                    s
                } else {
                    let s = self.shape(spec, key.width());
                    self.cache.insert(key.clone(), s.clone());
                    s
                }
            }
        };
        cell.buffer = shaped.buffer;
        cell.size = shaped.size;
        cell.key = Some(key);
        cell.size
    }

    /// Wrapping changes nothing when the unwrapped result already fits: a start-aligned,
    /// left-to-right text is laid out the same at any width from its own width up.
    fn fits_unbounded(&mut self, spec: &TextSpec, width: Option<f32>) -> Option<Shaped> {
        let width = width.filter(|_| spec.wrap && spec.align == TextAlign::Start)?;
        let s = self.cache.get(&Key::new(spec, None))?;
        (s.size.0 <= width && s.buffer.layout_runs().all(|r| !r.rtl)).then_some(s)
    }

    /// Drops what `cell` remembers, so the next `layout` asks again (fonts changed).
    pub fn forget(cell: &mut TextCell) {
        cell.key = None;
    }

    /// Texts shaped so far; a rebuild that reuses the cache does not add to it.
    pub fn shaped_count(&self) -> u64 {
        self.cache.misses()
    }

    fn shape(&mut self, spec: &TextSpec, width: Option<f32>) -> Shaped {
        let mut buffer = Buffer::new_empty(Metrics::new(spec.size, spec.size * LINE_HEIGHT));
        buffer.set_wrap(if spec.wrap { Wrap::Word } else { Wrap::None });
        let attrs = self.attrs(spec);
        let align = match spec.align {
            TextAlign::Start => None,
            TextAlign::Center => Some(Align::Center),
            TextAlign::End => Some(Align::End),
        };
        buffer.set_text(&spec.text, &attrs, Shaping::Advanced, align);
        buffer.set_size(width, None);
        buffer.shape_until_scroll(&mut self.fs, false);
        let (mut tw, mut bottom) = (0.0f32, 0.0f32);
        for run in buffer.layout_runs() {
            tw = tw.max(run.line_w);
            bottom = bottom.max(run.line_top + run.line_height);
        }
        Shaped { buffer: Arc::new(buffer), size: (tw, bottom.max(spec.size * LINE_HEIGHT)) }
    }

    /// Emits placed glyph rectangles in physical pixels (y down) for `buffer` with its top-left
    /// at `origin` (logical px), scaled by `scale`. Glyphs outside `clip` (physical px) are
    /// skipped.
    pub fn glyphs(&mut self, buffer: &Buffer, origin: (f32, f32), scale: f32, clip: Option<[f32; 4]>, emit: &mut impl FnMut(GlyphQuad)) {
        let (ox, oy) = ((origin.0 * scale).round(), (origin.1 * scale).round());
        let inv = 1.0 / self.atlas.side() as f32;
        for run in buffer.layout_runs() {
            let by = oy + (run.line_y * scale).round();
            if let Some(c) = clip
                && (by + 4.0 * scale < c[1] || by - run.line_height * scale > c[3])
            {
                continue;
            }
            for g in run.glyphs {
                let p = g.physical((ox, by), scale);
                let Some(e) = self.entry(p.cache_key) else { continue };
                if e.w == 0 || e.h == 0 {
                    continue;
                }
                let (x0, y0) = ((p.x + e.left) as f32, (p.y - e.top) as f32);
                let (x1, y1) = (x0 + e.w as f32, y0 + e.h as f32);
                if let Some(c) = clip
                    && (x1 <= c[0] || x0 >= c[2] || y1 <= c[1] || y0 >= c[3])
                {
                    continue;
                }
                let (u0, v0, u1, v1) = (e.x as f32 * inv, e.y as f32 * inv, (e.x + e.w) as f32 * inv, (e.y + e.h) as f32 * inv);
                emit(GlyphQuad { min: [x0, y0], max: [x1, y1], uv_min: [u0, v0], uv_max: [u1, v1], color: e.color });
            }
        }
    }

    /// Draws a shaped cell with its top-left at `origin` (logical px), scaled by `scale` to
    /// physical pixels, tinted `color` (sRGB 0..1). Glyphs outside `clip` (physical px) are
    /// skipped. Needs `atlas_tex`, the texture that holds the atlas.
    #[allow(clippy::too_many_arguments)] // one paint call: what, where, how and into what
    pub fn draw(
        &mut self,
        buffer: &Buffer,
        origin: (f32, f32),
        scale: f32,
        color: [f32; 4],
        clip: Option<[f32; 4]>,
        atlas_tex: TextureHandle,
        out: &mut dyn Draw2D,
    ) {
        if color[3] <= 0.0 {
            return;
        }
        let mut verts: Vec<Vertex2D> = Vec::new();
        let mut idx: Vec<u32> = Vec::new();
        let mut colored: Vec<(Vertex2D, Vertex2D, Vertex2D, Vertex2D)> = Vec::new();
        self.glyphs(buffer, origin, scale, clip, &mut |q| {
            let [x0, y0] = q.min;
            let [x1, y1] = q.max;
            let [u0, v0] = q.uv_min;
            let [u1, v1] = q.uv_max;
            if q.color {
                let tint = [1.0, 1.0, 1.0, color[3]];
                colored.push((
                    Vertex2D::new([x0, y0], [u0, v0], tint),
                    Vertex2D::new([x1, y0], [u1, v0], tint),
                    Vertex2D::new([x1, y1], [u1, v1], tint),
                    Vertex2D::new([x0, y1], [u0, v1], tint),
                ));
            } else {
                let base = verts.len() as u32;
                verts.extend([
                    Vertex2D::new([x0, y0], [u0, v0], color),
                    Vertex2D::new([x1, y0], [u1, v0], color),
                    Vertex2D::new([x1, y1], [u1, v1], color),
                    Vertex2D::new([x0, y1], [u0, v1], color),
                ]);
                idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
            }
        });
        for (a, b, c, d) in colored {
            let base = verts.len() as u32;
            verts.extend([a, b, c, d]);
            idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        if !idx.is_empty() {
            out.triangles(Some(atlas_tex), &verts, &idx);
        }
    }

    /// The atlas entry of a glyph, rasterising it on first use.
    fn entry(&mut self, key: CacheKey) -> Option<Entry> {
        if let Some(e) = self.atlas.get(&key) {
            return e;
        }
        let img = self.swash.get_image(&mut self.fs, key).as_ref();
        self.atlas.add(key, img)
    }

    /// Frame start: clears the atlas when a glyph did not fit last frame, or it is nearly full.
    /// Returns whether it cleared (every recorded frame is stale then).
    pub fn begin_frame(&mut self) -> bool {
        if self.atlas.is_full() || self.atlas.usage() > 0.9 {
            self.atlas.clear();
            return true;
        }
        false
    }

    /// Clears the glyph atlas immediately and resets its full flag.
    /// Every previously recorded glyph UV is stale after this call.
    pub fn clear_atlas(&mut self) {
        self.atlas.clear();
    }

    /// A glyph did not fit into the atlas since the last clear.
    pub fn atlas_full(&self) -> bool {
        self.atlas.is_full()
    }

    /// Whether the atlas holds this glyph, for tests.
    pub fn cached_glyphs(&self) -> usize {
        self.atlas.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic_text::{SwashContent, SwashImage};

    struct Recorder {
        verts: Vec<Vertex2D>,
        idx: Vec<u32>,
        tex: Option<TextureHandle>,
        calls: usize,
    }

    impl Recorder {
        fn new() -> Self {
            Self { verts: Vec::new(), idx: Vec::new(), tex: None, calls: 0 }
        }
    }

    impl Draw2D for Recorder {
        fn triangles(&mut self, texture: Option<TextureHandle>, vertices: &[Vertex2D], indices: &[u32]) {
            self.calls += 1;
            self.tex = texture;
            self.verts.extend_from_slice(vertices);
            self.idx.extend_from_slice(indices);
        }

        fn set_blend(&mut self, _blend: efeengine_core::render::Blend) {}
        fn set_filter(&mut self, _filter: efeengine_core::render::Filter) {}
        fn set_clip(&mut self, _clip: Option<efeengine_core::render::RectI>) {}
    }

    fn fnv1a_verts(verts: &[Vertex2D], idx: &[u32]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mix = |h: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *h ^= u64::from(b);
                *h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        for v in verts {
            for f in [v.pos[0], v.pos[1], v.uv[0], v.uv[1], v.color[0], v.color[1], v.color[2], v.color[3]] {
                mix(&mut h, &f.to_bits().to_le_bytes());
            }
        }
        for &i in idx {
            mix(&mut h, &i.to_le_bytes());
        }
        h
    }

    #[test]
    fn draw_mixed_wrapped_clipped_matches_baseline() {
        let mut ts = TextSystem::new(false);
        let mut cell = TextCell::new();
        let spec = TextSpec {
            text: "Hello ŞĞÜÖÇİ ıiğüşöç wrap line check!".into(),
            size: 16.0,
            font: None,
            bold: false,
            align: TextAlign::Start,
            wrap: true,
        };
        let (tw, th) = ts.layout(&mut cell, &spec, Some(120.0));
        assert!(tw > 0.0 && th > spec.size * LINE_HEIGHT * 1.5, "expected wrapped lines: {tw}x{th}");

        let atlas = TextureHandle { id: 7 };
        let color = [0.25, 0.75, 0.5, 0.8];
        // Pre-check whether bundled Inter contains any colour glyph (it is monochrome; verify).
        let has_color_glyph = cell.buffer.layout_runs().flat_map(|r| r.glyphs.iter()).any(|g| {
            let p = g.physical((0.0, 0.0), 1.5);
            ts.swash.get_image(&mut ts.fs, p.cache_key).as_ref().is_some_and(|im| matches!(im.content, SwashContent::Color))
        });
        assert!(!has_color_glyph, "if a colour glyph is added to bundled fonts, update this note");

        // Record full unclipped draw, then clipped draw covering only part of the text.
        let mut full = Recorder::new();
        ts.draw(&cell.buffer, (10.3, 20.7), 1.5, color, None, atlas, &mut full);
        assert_eq!(full.calls, 1);
        assert_eq!(full.tex, Some(atlas));
        assert!(!full.verts.is_empty());
        assert_eq!(full.idx.len() % 6, 0);
        assert_eq!(full.verts.len() / 4, full.idx.len() / 6);

        let mut clipped = Recorder::new();
        ts.draw(&cell.buffer, (10.3, 20.7), 1.5, color, Some([20.0, 25.0, 140.0, 90.0]), atlas, &mut clipped);
        assert_eq!(clipped.calls, 1);
        assert!(!clipped.verts.is_empty());
        assert!(clipped.verts.len() < full.verts.len(), "clip should skip some glyphs");

        // Also exercise the colour-glyph branch (tint = [1, 1, 1, alpha], emitted after mono glyphs).
        let mut color_ts = TextSystem::new(false);
        let mut color_cell = TextCell::new();
        let color_spec = TextSpec { text: "AB".into(), size: 16.0, font: None, bold: false, align: TextAlign::Start, wrap: false };
        color_ts.layout(&mut color_cell, &color_spec, None);
        let first_key = color_cell.buffer.layout_runs().flat_map(|r| r.glyphs.iter()).next().unwrap().physical((0.0, 0.0), 1.0).cache_key;
        let mut fake = SwashImage::new();
        fake.content = SwashContent::Color;
        fake.placement.left = 0;
        fake.placement.top = 10;
        fake.placement.width = 4;
        fake.placement.height = 4;
        fake.data = vec![255, 128, 0, 255].into_iter().cycle().take(4 * 4 * 4).collect();
        color_ts.atlas.add(first_key, Some(&fake));
        let mut col_rec = Recorder::new();
        color_ts.draw(&color_cell.buffer, (0.0, 0.0), 1.0, [0.2, 0.4, 0.6, 0.5], None, atlas, &mut col_rec);
        assert_eq!(col_rec.verts.len(), 8);
        // Mono glyph 'B' must come first with text colour, colour glyph 'A' must come last with alpha-only white tint.
        assert_eq!(col_rec.verts[0].color, [0.2, 0.4, 0.6, 0.5]);
        assert_eq!(col_rec.verts[4].color, [1.0, 1.0, 1.0, 0.5]);

        let digest = (
            full.verts.len(),
            fnv1a_verts(&full.verts, &full.idx),
            clipped.verts.len(),
            fnv1a_verts(&clipped.verts, &clipped.idx),
            fnv1a_verts(&col_rec.verts, &col_rec.idx),
        );
        // Exact baseline recorded before refactoring `draw` onto `glyphs`.
        assert_eq!(digest, (128, 5024402362276652973, 72, 10707489159274836405, 5096721959683036889));
    }
}
