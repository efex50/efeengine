//! The CPU glyph atlas: a shelf-packed RGBA8 image (white with the glyph coverage as alpha;
//! colour glyphs keep their colours) and the rectangle that changed since the host last asked.

use std::collections::HashMap;
use std::sync::Arc;

use cosmic_text::{CacheKey, SwashContent, SwashImage};
use efeengine_core::render::Image;

/// Where a glyph sits in the atlas.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    /// Pixel offset of the bitmap's left edge from the pen position, and of its top edge above
    /// the baseline.
    pub left: i32,
    pub top: i32,
    /// Colour glyph (emoji): drawn untinted.
    pub color: bool,
}

struct Shelf {
    y: u32,
    h: u32,
    x: u32,
}

/// What the host must copy into the atlas texture.
pub enum AtlasUpdate {
    /// Replace the whole texture (the first upload, or the atlas was cleared).
    Full(Arc<Image>),
    /// Write `image` with its top-left corner at `(x, y)`.
    Patch { x: u32, y: u32, image: Arc<Image> },
}

enum Dirty {
    Clean,
    /// `(x0, y0, x1, y1)`, exclusive.
    Rect(u32, u32, u32, u32),
    All,
}

/// Shelf-packed glyph atlas.
pub struct Atlas {
    size: u32,
    pixels: Vec<u8>,
    shelves: Vec<Shelf>,
    map: HashMap<CacheKey, Option<Entry>>,
    dirty: Dirty,
    premultiplied: bool,
    /// A glyph did not fit: the atlas is cleared at the start of the next frame.
    full: bool,
    used: u64,
}

const ATLAS_SIZE: u32 = 1024;

impl Atlas {
    pub(super) fn new() -> Self {
        Self {
            size: ATLAS_SIZE,
            pixels: vec![0; (ATLAS_SIZE * ATLAS_SIZE * 4) as usize],
            shelves: Vec::new(),
            map: HashMap::new(),
            dirty: Dirty::All,
            premultiplied: false,
            full: false,
            used: 0,
        }
    }

    pub(super) fn clear(&mut self) {
        self.pixels.iter_mut().for_each(|p| *p = 0);
        self.shelves.clear();
        self.map.clear();
        self.dirty = Dirty::All;
        self.full = false;
        self.used = 0;
    }

    /// Store texels premultiplied (for `Blend::Premultiplied`); a change empties the atlas.
    pub fn set_premultiplied(&mut self, on: bool) {
        if self.premultiplied != on {
            self.premultiplied = on;
            self.clear();
        }
    }

    /// The next update is a whole image (the host's texture is new).
    pub fn invalidate(&mut self) {
        self.dirty = Dirty::All;
    }

    pub fn side(&self) -> u32 {
        self.size
    }

    pub(super) fn get(&self, key: &CacheKey) -> Option<Option<Entry>> {
        self.map.get(key).copied()
    }

    /// Finds room for a `w` x `h` bitmap (plus one pixel of padding).
    fn alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let (pw, ph) = (w + 1, h + 1);
        if pw > self.size || ph > self.size {
            return None;
        }
        for s in &mut self.shelves {
            if s.h >= ph && s.h <= ph + ph / 2 + 2 && s.x + pw <= self.size {
                let at = (s.x, s.y);
                s.x += pw;
                return Some(at);
            }
        }
        let y = self.shelves.last().map_or(0, |s| s.y + s.h);
        if y + ph > self.size {
            return None;
        }
        self.shelves.push(Shelf { y, h: ph, x: pw });
        Some((0, y))
    }

    /// Copies a rasterised glyph in; `None` (and the full flag) when there is no room.
    pub(super) fn add(&mut self, key: CacheKey, img: Option<&SwashImage>) -> Option<Entry> {
        let entry = match img {
            None => None,
            Some(img) if img.placement.width == 0 || img.placement.height == 0 => {
                Some(Entry { x: 0, y: 0, w: 0, h: 0, left: 0, top: 0, color: false })
            }
            Some(img) => {
                let (w, h) = (img.placement.width, img.placement.height);
                let Some((x, y)) = self.alloc(w, h) else {
                    // No room: skip the glyph (not cached) and clear the atlas next frame.
                    self.full = true;
                    return None;
                };
                self.blit(x, y, img);
                self.mark(x, y, w, h);
                self.used += (w as u64 + 1) * (h as u64 + 1);
                let color = matches!(img.content, SwashContent::Color);
                Some(Entry { x, y, w, h, left: img.placement.left, top: img.placement.top, color })
            }
        };
        self.map.insert(key, entry);
        entry
    }

    fn blit(&mut self, x: u32, y: u32, img: &SwashImage) {
        let size = self.size as usize;
        let (w, h) = (img.placement.width as usize, img.placement.height as usize);
        for row in 0..h {
            for col in 0..w {
                let i = row * w + col;
                let mut px: [u8; 4] = match img.content {
                    SwashContent::Mask => [255, 255, 255, img.data[i]],
                    SwashContent::SubpixelMask => {
                        let s = i * 4;
                        let a = ((img.data[s] as u32 + img.data[s + 1] as u32 + img.data[s + 2] as u32) / 3) as u8;
                        [255, 255, 255, a]
                    }
                    SwashContent::Color => [img.data[i * 4], img.data[i * 4 + 1], img.data[i * 4 + 2], img.data[i * 4 + 3]],
                };
                if self.premultiplied {
                    let a = px[3] as u32;
                    for c in &mut px[..3] {
                        *c = ((*c as u32 * a + 127) / 255) as u8;
                    }
                }
                let dst = ((y as usize + row) * size + x as usize + col) * 4;
                self.pixels[dst..dst + 4].copy_from_slice(&px);
            }
        }
    }

    fn mark(&mut self, x: u32, y: u32, w: u32, h: u32) {
        self.dirty = match self.dirty {
            Dirty::Clean => Dirty::Rect(x, y, x + w, y + h),
            Dirty::Rect(x0, y0, x1, y1) => Dirty::Rect(x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h)),
            Dirty::All => Dirty::All,
        };
    }

    /// Entries are used by about this share of the atlas pixels (for the clear-when-full policy).
    pub fn usage(&self) -> f32 {
        self.used as f32 / (self.size as f32 * self.size as f32)
    }

    pub fn is_full(&self) -> bool {
        self.full
    }

    /// The pixels as an image when something changed since the last call.
    pub fn take_image(&mut self) -> Option<Arc<Image>> {
        if matches!(self.dirty, Dirty::Clean) {
            return None;
        }
        self.dirty = Dirty::Clean;
        Some(self.image())
    }

    /// The changes since the last call, as small as possible.
    pub fn take_update(&mut self) -> Option<AtlasUpdate> {
        match std::mem::replace(&mut self.dirty, Dirty::Clean) {
            Dirty::Clean => None,
            Dirty::All => Some(AtlasUpdate::Full(self.image())),
            Dirty::Rect(x0, y0, x1, y1) => {
                let (w, h) = (x1 - x0, y1 - y0);
                let mut out = Vec::with_capacity((w * h * 4) as usize);
                for y in y0..y1 {
                    let at = ((y * self.size + x0) * 4) as usize;
                    out.extend_from_slice(&self.pixels[at..at + (w * 4) as usize]);
                }
                Some(AtlasUpdate::Patch { x: x0, y: y0, image: Arc::new(Image::new(w, h, out).expect("atlas patch")) })
            }
        }
    }

    fn image(&self) -> Arc<Image> {
        Arc::new(Image::new(self.size, self.size, self.pixels.clone()).expect("atlas image"))
    }

    /// Number of glyph bitmaps in the atlas.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}
