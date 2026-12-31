//! [`WorldTextCache`]: shaping, glyph-atlas management, overflow recovery, culling, and `Quads2D`
//! emission for [`WorldText`] components.

use std::collections::HashMap;
use std::sync::Arc;

use efeengine_core::glam::Affine2;
use efeengine_core::hecs::{Entity, World};
use efeengine_core::prelude::{GlobalTransform, TextureHandle, Transform, Vec2, Visibility};
use efeengine_core::render::{Blend, Filter, Quad2D, QuadStyle, Quads2D, RenderFrame, Textures};
use efeengine_ui::text_kit::text::{GlyphQuad, TextCell, TextSpec, TextSystem};

use crate::component::{
    MIN_RASTER_PX, TEXT_QUAD_RANK, TextAlign, WorldText, sanitize_anchor, sanitize_color, sanitize_into, sanitize_size, sanitize_wrap_width,
};
use crate::layout::{CullBounds, RasterSize, compute_world_quads, max_axis_scale, text_bounds, wanted_raster_px};

/// Factor applied to [`WorldTextCache::overflow_scale`] each time all visible texts still overflow
/// the glyph atlas even after clearing unused entries.
pub const OVERFLOW_SHRINK_FACTOR: f32 = 0.75;
/// Lower bound for [`WorldTextCache::overflow_scale`] to prevent degenerate shrinking loops.
pub const MIN_OVERFLOW_SCALE: f32 = 0.05;
/// `overflow_scale` returns to `1.0` once the visible texts want at most this part of the glyph
/// area they wanted when the atlas last overflowed (labels removed or out of view, zoomed out).
const RECOVER_DEMAND: f32 = 0.75;

/// Diagnostic counters updated in place by [`WorldTextCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldTextStats {
    /// Cumulative number of text shaping misses reported by cosmic-text.
    pub shaped: u64,
    /// Cumulative number of times an entry's glyphs were placed from the atlas.
    pub rasterized: u64,
    /// Cumulative number of atlas texture uploads queued into `Textures`.
    pub uploads: u64,
    /// Cumulative number of atlas clears (from `begin_frame` or mid-frame overflow).
    pub atlas_clears: u64,
    /// Cumulative number of times overflow recovery lowered `overflow_scale`.
    pub overflow_reductions: u64,
    /// Current glyph entries stored in the atlas.
    pub cached_glyphs: usize,
    /// Visible labels pushed into `Quads2D` on the most recent extraction.
    pub visible_labels: usize,
    /// Visible glyph quads pushed into `Quads2D` on the most recent extraction.
    pub visible_quads: usize,
}

struct Entry {
    raw_text: String,
    clean_text: String,
    size: f32,
    bold: bool,
    align: TextAlign,
    wrap_width: Option<f32>,
    anchor: Vec2,
    color: [f32; 4],
    layer: i32,
    raster: RasterSize,
    cell: TextCell,
    /// Width/height of the shaped box in raster pixels (before dividing by `raster_scale`).
    box_size_px: (f32, f32),
    /// Whether `cell` currently holds a shaped buffer matching the spec and `raster.current_px`.
    shaped_valid: bool,
    /// Whether `glyphs` hold valid UVs in the current atlas generation.
    glyphs_valid: bool,
    /// Cached placed glyphs in raster pixels (origin top-left, y down).
    glyphs: Vec<GlyphQuad>,
    /// Whether `quads` match `glyphs`, `box_size_px`, `last_affine`, `anchor`, and `color`.
    quads_valid: bool,
    last_affine: Affine2,
    last_color: [f32; 4],
    last_anchor: Vec2,
    quads: Vec<Quad2D>,
    last_seen: u64,
}

impl Entry {
    fn new(
        raw: &str,
        size: f32,
        bold: bool,
        align: TextAlign,
        wrap_width: Option<f32>,
        anchor: Vec2,
        color: [f32; 4],
        layer: i32,
        initial_px: f32,
        stamp: u64,
    ) -> Self {
        let mut raw_text = String::new();
        raw_text.push_str(raw);
        let mut clean_text = String::new();
        sanitize_into(raw, &mut clean_text);
        Self {
            raw_text,
            clean_text,
            size,
            bold,
            align,
            wrap_width,
            anchor,
            color,
            layer,
            raster: RasterSize::new(initial_px),
            cell: TextCell::new(),
            box_size_px: (0.0, 0.0),
            shaped_valid: false,
            glyphs_valid: false,
            glyphs: Vec::new(),
            quads_valid: false,
            last_affine: Affine2::IDENTITY,
            last_color: color,
            last_anchor: anchor,
            quads: Vec::new(),
            last_seen: stamp,
        }
    }

    fn content_matches(&self, wt: &WorldText, size: f32, wrap_width: Option<f32>) -> bool {
        self.raw_text == wt.text && self.size == size && self.bold == wt.bold && self.align == wt.align && self.wrap_width == wrap_width
    }

    fn update_content(&mut self, wt: &WorldText, size: f32, wrap_width: Option<f32>, wanted_px: f32) {
        if self.raw_text != wt.text {
            self.raw_text.clear();
            self.raw_text.push_str(&wt.text);
            sanitize_into(&wt.text, &mut self.clean_text);
        }
        self.size = size;
        self.bold = wt.bold;
        self.align = wt.align;
        self.wrap_width = wrap_width;
        self.raster.reset(wanted_px);
        self.shaped_valid = false;
        self.glyphs_valid = false;
        self.quads_valid = false;
    }

    fn raster_scale(&self) -> f32 {
        self.raster.current_px / self.size
    }

    fn world_box_size(&self) -> Vec2 {
        let rs = self.raster_scale();
        if rs.is_finite() && rs > 0.0 { Vec2::new(self.box_size_px.0 / rs, self.box_size_px.1 / rs) } else { Vec2::ZERO }
    }
}

#[derive(Clone, Copy)]
struct VisibleItem {
    entity: Entity,
    affine: Affine2,
    base_wanted_px: f32,
}

fn world_affine(g: Option<&GlobalTransform>, t: Option<&Transform>) -> Affine2 {
    match (g, t) {
        (Some(g), _) => g.affine(),
        (None, Some(t)) => t.affine(),
        (None, None) => Affine2::IDENTITY,
    }
}

fn is_visible(bounds: (Vec2, f32), cameras: &[CullBounds]) -> bool {
    cameras.iter().any(|c| c.contains_circle(bounds.0, bounds.1))
}

/// Resource owning the shared glyph atlas, shaped text cache, and extraction scratch buffers.
pub struct WorldTextCache {
    text: TextSystem,
    atlas_tex: Option<TextureHandle>,
    entries: HashMap<Entity, Entry>,
    cameras_scratch: Vec<CullBounds>,
    visible_scratch: Vec<VisibleItem>,
    overflow_scale: f32,
    /// Glyph area wanted by the visible texts this frame, and when the atlas last overflowed.
    demand: f32,
    overflow_demand: f32,
    seen_stamp: u64,
    stats: WorldTextStats,
}

impl Default for WorldTextCache {
    fn default() -> Self {
        Self::new()
    }
}

impl WorldTextCache {
    /// Creates an empty cache backed by the bundled Inter faces (`system_fonts = false`).
    pub fn new() -> Self {
        Self {
            text: TextSystem::new(false),
            atlas_tex: None,
            entries: HashMap::new(),
            cameras_scratch: Vec::new(),
            visible_scratch: Vec::new(),
            overflow_scale: 1.0,
            demand: 0.0,
            overflow_demand: 0.0,
            seen_stamp: 0,
            stats: WorldTextStats::default(),
        }
    }

    /// Texture handle of the glyph atlas once at least one glyph has been rasterised.
    pub fn atlas_texture(&self) -> Option<TextureHandle> {
        self.atlas_tex
    }

    /// Current global raster scale multiplier applied to relieve atlas overflow (`0.05..=1.0`).
    pub fn overflow_scale(&self) -> f32 {
        self.overflow_scale
    }

    /// Latest diagnostic counters (zero-cost copy).
    pub fn stats(&self) -> WorldTextStats {
        self.stats
    }

    /// Current atlas pixel fill ratio in `0.0..=1.0`.
    pub fn atlas_usage(&self) -> f32 {
        self.text.atlas.usage()
    }

    /// Number of tracked entities (including currently culled entities).
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Forces an atlas clear before the next extraction (for tests and manual recovery).
    pub fn force_atlas_clear(&mut self) {
        self.text.clear_atlas();
        self.stats.atlas_clears += 1;
        invalidate_all_glyphs(&mut self.entries);
    }

    /// Extracts all visible [`WorldText`] components for the cameras in `frame`, rebuilding the
    /// glyph atlas when needed (including full overflow recovery) and pushing quads into `quads`.
    pub fn extract(&mut self, world: &World, frame: &mut RenderFrame, textures: Option<&mut Textures>, quads: &mut Quads2D) {
        self.extract_frame(world, frame, textures, quads);
    }

    pub(crate) fn extract_frame(&mut self, world: &World, frame: &mut RenderFrame, textures: Option<&mut Textures>, quads: &mut Quads2D) {
        fill_cameras(frame, &mut self.cameras_scratch);
        self.run_extract(world, textures, quads, Some(frame));
    }

    fn run_extract(&mut self, world: &World, textures: Option<&mut Textures>, quads: &mut Quads2D, frame: Option<&mut RenderFrame>) {
        self.seen_stamp = self.seen_stamp.wrapping_add(1);
        let stamp = self.seen_stamp;
        self.stats.visible_labels = 0;
        self.stats.visible_quads = 0;

        if self.cameras_scratch.is_empty() {
            // Keep entries cleaned up even without a camera when entities are despawned.
            for (entity, _, _) in &mut world.query::<(Entity, &WorldText, Option<&Visibility>)>() {
                if let Some(e) = self.entries.get_mut(&entity) {
                    e.last_seen = stamp;
                }
            }
            self.entries.retain(|_, e| e.last_seen == stamp);
            self.stats.shaped = self.text.shaped_count();
            self.stats.cached_glyphs = self.text.cached_glyphs();
            return;
        }

        let max_zoom = self.cameras_scratch.iter().fold(0.0f32, |acc, c| acc.max(c.zoom));
        self.visible_scratch.clear();
        self.demand = 0.0;
        let mut any_needs_raster = false;

        for (entity, wt, g, t, vis) in
            &mut world.query::<(Entity, &WorldText, Option<&GlobalTransform>, Option<&Transform>, Option<&Visibility>)>()
        {
            if vis.is_some_and(|v| v.visible == 0) {
                continue;
            }
            let Some(size) = sanitize_size(wt.size) else { continue };
            let Some(color) = sanitize_color(wt.color) else { continue };
            let wrap_width = sanitize_wrap_width(wt.wrap_width);
            let anchor = sanitize_anchor(wt.anchor);
            let affine = world_affine(g, t);
            if !affine.is_finite() {
                continue;
            }
            let entity_scale = max_axis_scale(affine);
            let base_wanted_px = size * max_zoom * entity_scale;
            let wanted_px = wanted_raster_px(size, max_zoom, entity_scale, self.overflow_scale);

            let entry = match self.entries.get_mut(&entity) {
                Some(entry) => {
                    entry.last_seen = stamp;
                    if !entry.content_matches(wt, size, wrap_width) {
                        entry.update_content(wt, size, wrap_width, wanted_px);
                    } else if let Some(_new_px) = entry.raster.update(wanted_px) {
                        entry.shaped_valid = false;
                        entry.glyphs_valid = false;
                        entry.quads_valid = false;
                    }
                    entry.anchor = anchor;
                    entry.color = color;
                    entry.layer = wt.layer;
                    entry
                }
                None => {
                    let entry = Entry::new(&wt.text, size, wt.bold, wt.align, wrap_width, anchor, color, wt.layer, wanted_px, stamp);
                    self.entries.entry(entity).or_insert(entry)
                }
            };

            if entry.clean_text.is_empty() {
                entry.glyphs.clear();
                entry.quads.clear();
                entry.box_size_px = (0.0, 0.0);
                entry.shaped_valid = true;
                entry.glyphs_valid = true;
                entry.quads_valid = true;
                continue;
            }

            // Cull already-shaped texts tightly; unshaped texts estimate a conservative bound
            // from character count and em size so off-screen labels are not rasterised.
            let bounds = if entry.shaped_valid {
                text_bounds(entry.world_box_size(), anchor, affine)
            } else {
                let est_w = (entry.clean_text.chars().count() as f32 * size).max(size);
                let est_h = size * 2.0;
                let max_w = wrap_width.map_or(est_w, |w| w.max(size));
                text_bounds(Vec2::new(max_w.min(est_w.max(wrap_width.unwrap_or(0.0))), est_h), anchor, affine)
            };
            if !is_visible(bounds, &self.cameras_scratch) {
                continue;
            }

            if !entry.shaped_valid || !entry.glyphs_valid {
                any_needs_raster = true;
            }
            self.demand += entry.clean_text.len() as f32 * wanted_raster_px(size, max_zoom, entity_scale, 1.0).powi(2);
            self.visible_scratch.push(VisibleItem { entity, affine, base_wanted_px });
        }

        self.entries.retain(|_, e| e.last_seen == stamp);

        // The visible texts want clearly less room than at the last overflow: try full sharpness.
        // If that overflows again, `overflow_demand` is lower too, so steady frames do not retry.
        if self.overflow_scale < 1.0 && self.demand <= self.overflow_demand * RECOVER_DEMAND {
            self.overflow_scale = 1.0;
            self.text.clear_atlas();
            self.stats.atlas_clears += 1;
            invalidate_all_glyphs(&mut self.entries);
            for vis in &self.visible_scratch {
                if let Some(entry) = self.entries.get_mut(&vis.entity) {
                    let wanted = wanted_raster_px(entry.size, max_zoom, max_axis_scale(vis.affine), 1.0);
                    entry.raster.reset(wanted);
                    entry.shaped_valid = false;
                }
            }
            any_needs_raster = !self.visible_scratch.is_empty();
        }

        // Only trigger `begin_frame` when full or when new glyphs must be rasterised, so a steady
        // scene sitting at 92% atlas usage does not clear and thrash every frame.
        let mut cleared_this_frame = false;
        if (self.text.atlas_full() || (any_needs_raster && self.text.atlas.usage() > 0.9)) && self.text.begin_frame() {
            cleared_this_frame = true;
            self.stats.atlas_clears += 1;
            invalidate_all_glyphs(&mut self.entries);
        }

        if any_needs_raster || cleared_this_frame {
            self.populate_atlas(cleared_this_frame);
        }

        // Upload atlas texture once at the end of extraction if anything actually changed.
        if let Some(img_arc) = self.text.atlas.take_image()
            && let Some(tex_store) = textures
        {
            let image = Arc::try_unwrap(img_arc).unwrap_or_else(|a| (*a).clone());
            match self.atlas_tex {
                Some(handle) if tex_store.size(handle).is_some() => {
                    let _ = tex_store.replace(handle, image);
                }
                _ => {
                    self.atlas_tex = Some(tex_store.add(image));
                }
            }
            self.stats.uploads += 1;
            // `render_extract` already drained `Textures` at `order::USER`, so deliver our
            // atlas upload into this frame immediately (zero 1-frame lag).
            if let Some(rf) = frame {
                rf.textures.merge(tex_store.drain_changes());
            }
        }

        // Emit quads for visible labels into `Quads2D`.
        let Some(atlas_tex) = self.atlas_tex else {
            self.stats.shaped = self.text.shaped_count();
            self.stats.cached_glyphs = self.text.cached_glyphs();
            return;
        };

        for vis in &self.visible_scratch {
            let Some(entry) = self.entries.get_mut(&vis.entity) else { continue };
            if entry.glyphs.is_empty() {
                continue;
            }
            // Re-check culling using the exact shaped bounds when newly shaped.
            if !is_visible(text_bounds(entry.world_box_size(), entry.anchor, vis.affine), &self.cameras_scratch) {
                continue;
            }
            if !entry.quads_valid || entry.last_affine != vis.affine || entry.last_color != entry.color || entry.last_anchor != entry.anchor
            {
                compute_world_quads(
                    &entry.glyphs,
                    entry.box_size_px,
                    entry.raster_scale(),
                    entry.anchor,
                    vis.affine,
                    entry.color,
                    &mut entry.quads,
                );
                entry.last_affine = vis.affine;
                entry.last_color = entry.color;
                entry.last_anchor = entry.anchor;
                entry.quads_valid = true;
            }
            if !entry.quads.is_empty() {
                let style = QuadStyle {
                    layer: entry.layer,
                    rank: TEXT_QUAD_RANK,
                    texture: atlas_tex,
                    blend: Blend::Alpha,
                    filter: Some(Filter::Linear),
                };
                self.stats.visible_labels += 1;
                self.stats.visible_quads += entry.quads.len();
                quads.push(vis.entity, style, entry.quads.iter().copied());
            }
        }

        self.stats.shaped = self.text.shaped_count();
        self.stats.cached_glyphs = self.text.cached_glyphs();
    }

    fn populate_atlas(&mut self, mut cleared_this_frame: bool) {
        loop {
            let mut all_at_floor = true;
            for vis in &self.visible_scratch {
                let Some(entry) = self.entries.get_mut(&vis.entity) else { continue };
                if entry.raster.current_px > MIN_RASTER_PX + 1e-3 {
                    all_at_floor = false;
                }
                if entry.shaped_valid && entry.glyphs_valid {
                    continue;
                }
                if !entry.shaped_valid {
                    shape_entry(&mut self.text, entry);
                }
                entry.glyphs.clear();
                self.text.glyphs(&entry.cell.buffer, (0.0, 0.0), 1.0, None, &mut |q| entry.glyphs.push(q));
                entry.glyphs_valid = true;
                entry.quads_valid = false;
                self.stats.rasterized += 1;
            }

            if !self.text.atlas_full() {
                break;
            }
            if !cleared_this_frame {
                // First clear stale glyphs left by invisible texts or earlier zoom levels.
                cleared_this_frame = true;
                self.text.clear_atlas();
                self.stats.atlas_clears += 1;
                invalidate_all_glyphs(&mut self.entries);
                continue;
            }
            if all_at_floor || self.overflow_scale <= MIN_OVERFLOW_SCALE {
                // Even at minimum raster size (6 px) the visible texts overflow; stop retrying.
                break;
            }
            // All visible texts together do not fit even after a clear: reduce raster size once
            // per step by 0.75 until they fit (kept steady afterward so frames never flicker).
            self.overflow_scale = (self.overflow_scale * OVERFLOW_SHRINK_FACTOR).max(MIN_OVERFLOW_SCALE);
            self.overflow_demand = self.demand;
            self.stats.overflow_reductions += 1;
            self.text.clear_atlas();
            self.stats.atlas_clears += 1;
            invalidate_all_glyphs(&mut self.entries);
            for vis in &self.visible_scratch {
                if let Some(entry) = self.entries.get_mut(&vis.entity) {
                    let shrunk = (vis.base_wanted_px * self.overflow_scale).clamp(MIN_RASTER_PX, entry.raster.current_px);
                    entry.raster.reset(shrunk);
                    entry.shaped_valid = false;
                }
            }
        }
    }
}

fn invalidate_all_glyphs(entries: &mut HashMap<Entity, Entry>) {
    for entry in entries.values_mut() {
        entry.glyphs_valid = false;
        entry.glyphs.clear();
        entry.quads_valid = false;
    }
}

fn shape_entry(text: &mut TextSystem, entry: &mut Entry) {
    let rs = entry.raster_scale();
    let wrap_px = entry.wrap_width.map(|w| w * rs).filter(|w| w.is_finite() && *w > 0.0);
    let spec = TextSpec {
        text: entry.clean_text.clone(),
        size: entry.raster.current_px,
        font: None,
        bold: entry.bold,
        align: entry.align,
        wrap: wrap_px.is_some(),
    };
    let (mut tw, mut th) = text.layout(&mut entry.cell, &spec, wrap_px);
    // For unwrapped multi-line text with Center/End alignment, re-shape against the widest line
    // so cosmic-text aligns shorter lines relative to the widest one.
    if wrap_px.is_none() && entry.align != TextAlign::Start && tw > 0.0 && entry.clean_text.contains('\n') {
        let (w2, h2) = text.layout(&mut entry.cell, &spec, Some(tw));
        tw = tw.max(w2);
        th = th.max(h2);
    }
    let box_w_px = wrap_px.map_or(tw, |wp| wp.max(tw));
    entry.box_size_px = (box_w_px, th);
    entry.shaped_valid = true;
}

fn fill_cameras(frame: &RenderFrame, out: &mut Vec<CullBounds>) {
    out.clear();
    if let Some(cam) = frame.d2.camera.as_ref().and_then(CullBounds::from_camera) {
        out.push(cam);
    }
    for w in &frame.windows {
        if let Some(cam) = w.d2.camera.as_ref().and_then(CullBounds::from_camera) {
            out.push(cam);
        }
    }
}
