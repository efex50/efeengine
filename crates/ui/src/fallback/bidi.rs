//! Caret, hit testing and selection on a single shaped line with any mix of directions.
//!
//! A shaped line's glyphs are in visual order, their byte ranges logical. Glyphs of one cluster
//! are merged; inside a cluster that spans several graphemes (a ligature) the width is divided
//! evenly. In a right-to-left cluster the logical start is the right edge.

use cosmic_text::Buffer;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone, Copy)]
struct Cluster {
    start: usize,
    end: usize,
    left: f32,
    right: f32,
    rtl: bool,
}

impl Cluster {
    /// X of the boundary `k` graphemes (of `n`) from the logical start.
    fn x(&self, k: usize, n: usize) -> f32 {
        let step = (self.right - self.left) * k as f32 / n.max(1) as f32;
        if self.rtl { self.right - step } else { self.left + step }
    }
}

/// The clusters of the first line, in visual order.
fn clusters(buf: &Buffer) -> (Vec<Cluster>, String) {
    let Some(run) = buf.layout_runs().next() else { return (Vec::new(), String::new()) };
    let mut out: Vec<Cluster> = Vec::with_capacity(run.glyphs.len());
    for g in run.glyphs {
        match out.last_mut() {
            Some(c) if c.start == g.start && c.end == g.end => {
                c.left = c.left.min(g.x);
                c.right = c.right.max(g.x + g.w);
            }
            _ => out.push(Cluster { start: g.start, end: g.end, left: g.x, right: g.x + g.w, rtl: g.level.is_rtl() }),
        }
    }
    (out, run.text.to_string())
}

/// Byte offsets of the grapheme boundaries inside `text[start..end]`, both ends included.
fn boundaries(text: &str, c: &Cluster) -> Vec<usize> {
    let mut b: Vec<usize> =
        text.get(c.start..c.end).map_or_else(Vec::new, |s| s.grapheme_indices(true).map(|(i, _)| c.start + i).collect());
    if b.is_empty() {
        b.push(c.start);
    }
    b.push(c.end);
    b
}

/// X (logical px, from the text origin) of the caret at byte offset `idx`: the leading edge of
/// the character that starts there, or after the logically last one at the end of the text. At a
/// direction change this is the position in front of the following character.
pub fn caret_x(buf: &Buffer, idx: usize) -> f32 {
    let (cl, text) = clusters(buf);
    if let Some(c) = cl.iter().find(|c| c.start <= idx && idx < c.end) {
        let b = boundaries(&text, c);
        let k = b.iter().filter(|&&i| i < idx).count();
        return c.x(k, b.len() - 1);
    }
    cl.iter().filter(|c| c.end <= idx).max_by_key(|c| c.end).map_or(0.0, |c| c.x(1, 1))
}

/// Byte offset of the caret position nearest to `x` (logical px from the text origin). Where two
/// directions meet, one edge belongs to two offsets: the one whose caret is drawn there wins.
pub fn offset_at(buf: &Buffer, x: f32) -> usize {
    let (cl, text) = clusters(buf);
    // The clusters under `x`, or the nearest one (left of the first, right of the last, a gap).
    let dist = |c: &Cluster| (c.left - x).max(x - c.right).max(0.0);
    let nearest = cl.iter().map(dist).fold(f32::MAX, f32::min);
    let candidates = cl.iter().filter(|c| dist(c) <= nearest + 0.01).map(|c| {
        let b = boundaries(&text, c);
        let n = b.len() - 1;
        let k = (0..=n).min_by(|&i, &j| (c.x(i, n) - x).abs().total_cmp(&(c.x(j, n) - x).abs())).unwrap_or(0);
        (b[k], (c.x(k, n) - x).abs())
    });
    candidates
        .map(|(i, edge)| (i, edge, (caret_x(buf, i) - x).abs()))
        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)))
        .map_or(0, |c| c.0)
}

/// The visual segments `(x, width)` that cover bytes `a..b`, left to right, touching ones merged.
/// A logical range in mixed text can be more than one.
pub fn range_rects(buf: &Buffer, a: usize, b: usize) -> Vec<(f32, f32)> {
    let (cl, text) = clusters(buf);
    let mut spans: Vec<(f32, f32)> = Vec::new();
    for c in &cl {
        if c.end <= a || c.start >= b {
            continue;
        }
        let bounds = boundaries(&text, c);
        let n = bounds.len() - 1;
        let k0 = bounds.iter().filter(|&&i| i < a).count().min(n);
        let k1 = bounds.iter().filter(|&&i| i < b).count().min(n);
        let (x0, x1) = (c.x(k0, n), c.x(k1, n));
        spans.push((x0.min(x1), x0.max(x1)));
    }
    spans.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut out: Vec<(f32, f32)> = Vec::new();
    for (l, r) in spans {
        match out.last_mut() {
            Some(last) if l <= last.0 + last.1 + 0.5 => last.1 = last.1.max(r - last.0),
            _ => out.push((l, r - l)),
        }
    }
    out
}

/// Whether the line's base direction is right to left.
pub fn is_rtl(buf: &Buffer) -> bool {
    buf.layout_runs().next().is_some_and(|r| r.rtl)
}

#[cfg(test)]
mod tests;
