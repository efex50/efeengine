//! Shaped texts shared by every widget and kept across model rebuilds: a least-recently-used map
//! keyed by everything that affects shaping and line breaking.

use std::collections::HashMap;
use std::sync::Arc;

use cosmic_text::Buffer;

use super::{TextAlign, TextSpec};
use crate::style::FontId;

/// Entries and bytes of text kept at most.
const MAX_ENTRIES: usize = 8192;
const MAX_TEXT_BYTES: usize = 4 << 20;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Key {
    text: String,
    size: u32,
    font: Option<FontId>,
    bold: bool,
    align: u8,
    wrap: bool,
    /// The layout width as bits; `None` when unbounded or when the width cannot matter.
    width: Option<u32>,
}

impl Key {
    pub fn new(spec: &TextSpec, width: Option<f32>) -> Self {
        let width = width.filter(|_| spec.wrap || spec.align != TextAlign::Start);
        Self {
            text: spec.text.clone(),
            size: spec.size.to_bits(),
            font: spec.font,
            bold: spec.bold,
            align: match spec.align {
                TextAlign::Start => 0,
                TextAlign::Center => 1,
                TextAlign::End => 2,
            },
            wrap: spec.wrap,
            width: width.map(f32::to_bits),
        }
    }

    pub fn width(&self) -> Option<f32> {
        self.width.map(f32::from_bits)
    }
}

#[derive(Clone)]
pub struct Shaped {
    pub buffer: Arc<Buffer>,
    /// Widest line and height (at least one line), logical px.
    pub size: (f32, f32),
}

pub struct ShapeCache {
    map: HashMap<Key, (Shaped, u64)>,
    tick: u64,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    misses: u64,
}

impl Default for ShapeCache {
    fn default() -> Self {
        Self::with_limits(MAX_ENTRIES, MAX_TEXT_BYTES)
    }
}

impl ShapeCache {
    pub fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self { map: HashMap::new(), tick: 0, bytes: 0, max_entries, max_bytes, misses: 0 }
    }

    pub fn get(&mut self, key: &Key) -> Option<Shaped> {
        self.tick += 1;
        let (shaped, used) = self.map.get_mut(key)?;
        *used = self.tick;
        Some(shaped.clone())
    }

    /// A newly shaped text.
    pub fn insert(&mut self, key: Key, shaped: Shaped) {
        self.misses += 1;
        self.alias(key, shaped);
    }

    /// Another key for a text that is already shaped.
    pub fn alias(&mut self, key: Key, shaped: Shaped) {
        self.tick += 1;
        self.bytes += key.text.len();
        if let Some((_, _)) = self.map.insert(key, (shaped, self.tick)) {
            // Only reachable if a caller inserts without looking up first.
            self.bytes = self.map.keys().map(|k| k.text.len()).sum();
        }
        if self.map.len() > self.max_entries || self.bytes > self.max_bytes {
            self.evict();
        }
    }

    /// Drops the least recently used entries down to 7/8 of both limits, so eviction is rare.
    fn evict(&mut self) {
        let mut by_age: Vec<(u64, usize)> = self.map.iter().map(|(k, (_, used))| (*used, k.text.len())).collect();
        by_age.sort_unstable();
        let (mut entries, mut bytes) = (self.map.len(), self.bytes);
        let mut cut = 0;
        for (used, len) in by_age {
            // The newest entry stays even if it alone is over the byte limit.
            if used == self.tick || (entries <= self.max_entries - self.max_entries / 8 && bytes <= self.max_bytes - self.max_bytes / 8) {
                break;
            }
            entries -= 1;
            bytes -= len;
            cut = used;
        }
        self.map.retain(|_, (_, used)| *used > cut);
        self.bytes = bytes;
    }

    /// The fonts changed: everything must be shaped again.
    pub fn clear(&mut self) {
        self.map.clear();
        self.bytes = 0;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Texts shaped so far (inserted entries), for tests and benchmarks.
    pub fn misses(&self) -> u64 {
        self.misses
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic_text::Metrics;

    fn spec(t: &str) -> TextSpec {
        TextSpec { text: t.into(), size: 16.0, font: None, bold: false, align: TextAlign::Start, wrap: false }
    }

    fn shaped() -> Shaped {
        Shaped { buffer: Arc::new(Buffer::new_empty(Metrics::new(16.0, 20.0))), size: (1.0, 20.0) }
    }

    #[test]
    fn key_covers_what_shaping_depends_on() {
        let base = Key::new(&spec("a"), Some(100.0));
        // Unwrapped, start-aligned text ignores the width.
        assert_eq!(base, Key::new(&spec("a"), None));
        let changed = [
            TextSpec { text: "b".into(), ..spec("a") },
            TextSpec { size: 17.0, ..spec("a") },
            TextSpec { font: Some(FontId(1)), ..spec("a") },
            TextSpec { bold: true, ..spec("a") },
            TextSpec { align: TextAlign::End, ..spec("a") },
            TextSpec { wrap: true, ..spec("a") },
        ];
        for s in &changed {
            assert_ne!(Key::new(s, Some(100.0)), base, "{s:?}");
        }
        let wrapped = TextSpec { wrap: true, ..spec("a") };
        assert_ne!(Key::new(&wrapped, Some(100.0)), Key::new(&wrapped, Some(101.0)));
    }

    #[test]
    fn evicts_the_least_recently_used() {
        let mut c = ShapeCache::with_limits(16, 1 << 20);
        let key = |i: usize| Key::new(&spec(&format!("{i:02}")), None);
        for i in 0..16 {
            c.insert(key(i), shaped());
        }
        assert!(c.get(&key(0)).is_some());
        c.insert(key(16), shaped());
        assert_eq!(c.len(), 14);
        assert!(c.get(&key(0)).is_some(), "recently used survives");
        assert!(c.get(&key(16)).is_some(), "newest survives");
        assert!(c.get(&key(1)).is_none(), "oldest goes");
    }

    #[test]
    fn byte_budget() {
        let mut c = ShapeCache::with_limits(100, 80);
        for i in 0..20 {
            c.insert(Key::new(&spec(&format!("{i:010}")), None), shaped());
        }
        assert!(c.len() <= 8 && !c.is_empty(), "{}", c.len());
        c.insert(Key::new(&spec(&"x".repeat(200)), None), shaped());
        assert_eq!(c.len(), 1, "an oversized text is kept alone");
    }
}
