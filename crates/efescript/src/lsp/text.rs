//! Text helpers: LSP positions are 0-based lines and UTF-16 columns; the assembler's spans are
//! 1-based lines and char columns.

use crate::asm::ast::Span;
use serde_json::{json, Value};

pub use crate::num::{to_u32, to_usize};

/// The lines of `text` without their terminators.
pub fn lines(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// UTF-16 column of the char index `char_col` (past the end: one unit per missing char).
pub fn utf16_col(line: &str, char_col: usize) -> u32 {
    let (mut units, mut seen) = (0usize, 0usize);
    for ch in line.chars().take(char_col) {
        units = units.saturating_add(ch.len_utf16());
        seen = seen.saturating_add(1);
    }
    to_u32(units.saturating_add(char_col.saturating_sub(seen)))
}

/// Char index of a UTF-16 column (clamped to the line; a column inside a surrogate pair
/// maps to the char before it).
pub fn char_col(line: &str, utf16: u32) -> usize {
    let mut n = 0usize;
    line.chars()
        .take_while(|ch| {
            n = n.saturating_add(ch.len_utf16());
            n <= to_usize(utf16)
        })
        .count()
}

/// The byte offset of the char index `col` (the length of `line` past the end).
pub fn byte_of_char(line: &str, col: usize) -> usize {
    line.char_indices().nth(col).map_or(line.len(), |(b, _)| b)
}

/// The chars `start..end` of `line`, clamped to it.
pub fn slice_chars(line: &str, start: usize, end: usize) -> &str {
    line.get(byte_of_char(line, start)..byte_of_char(line, end)).unwrap_or_default()
}

pub fn range_json(sl: u32, sc: u32, el: u32, ec: u32) -> Value {
    json!({"start": {"line": sl, "character": sc}, "end": {"line": el, "character": ec}})
}

/// The LSP range of a span on one line (a span without a location is 0:0-0:0).
pub fn span_range(lines: &[&str], span: Span) -> Value {
    if span.line == 0 {
        return range_json(0, 0, 0, 0);
    }
    let li = span.line.saturating_sub(1);
    let line = lines.get(to_usize(li)).copied().unwrap_or("");
    let n = line.chars().count();
    let sc = to_usize(span.column.saturating_sub(1)).min(n);
    let ec = sc.saturating_add(to_usize(span.len.max(1))).min(n);
    range_json(li, utf16_col(line, sc), li, utf16_col(line, ec))
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

/// True when the char index `col` is after a `;` comment start.
fn in_comment(line: &str, col: usize) -> bool {
    line.chars().take(col).any(|c| c == ';')
}

/// The number of word chars that end at char index `col`.
fn word_before(line: &str, col: usize) -> usize {
    slice_chars(line, 0, col).chars().rev().take_while(|&c| is_word(c)).count()
}

/// The word (`[alnum_.]+`) at or just before char column `col`: (start, end, text).
pub fn word_at(line: &str, col: usize) -> Option<(usize, usize, String)> {
    let col = col.min(line.chars().count());
    let after = line.chars().skip(col).take_while(|&c| is_word(c)).count();
    let start = col.saturating_sub(word_before(line, col));
    let end = col.saturating_add(after);
    if start == end || in_comment(line, start) {
        return None;
    }
    Some((start, end, slice_chars(line, start, end).to_string()))
}

/// The word prefix ending at char column `col` (possibly empty): (start, prefix). `None` in a comment.
pub fn prefix_at(line: &str, col: usize) -> Option<(usize, String)> {
    let c = col.min(line.chars().count());
    if in_comment(line, c) {
        return None;
    }
    let s = c.saturating_sub(word_before(line, c));
    Some((s, slice_chars(line, s, c).to_string()))
}

pub fn byte_offset(text: &str, line: u32, utf16: u32) -> usize {
    let mut off = 0usize;
    for (i, l) in text.split_inclusive('\n').enumerate() {
        if i == to_usize(line) {
            let content = l.strip_suffix('\n').unwrap_or(l);
            return off.saturating_add(byte_of_char(content, char_col(content, utf16)));
        }
        off = off.saturating_add(l.len());
    }
    text.len()
}

/// Replaces the range `(sl, sc)..(el, ec)` (LSP positions) of `text` with `new`.
pub fn apply_edit(text: &mut String, start: (u32, u32), end: (u32, u32), new: &str) {
    let a = byte_offset(text, start.0, start.1);
    let b = byte_offset(text, end.0, end.1);
    let (a, b) = if a <= b { (a, b) } else { (b, a) };
    text.replace_range(a..b, new);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_columns() {
        assert_eq!(utf16_col("a\u{1F600}b", 2), 3);
        assert_eq!(char_col("a\u{1F600}b", 3), 2);
        assert_eq!(char_col("a\u{1F600}b", 2), 1);
        assert_eq!(char_col("ab", 99), 2);
    }

    #[test]
    fn edits() {
        let mut t = "ab\ncd\n".to_string();
        apply_edit(&mut t, (0, 1), (1, 1), "X");
        assert_eq!(t, "aXd\n");
        apply_edit(&mut t, (9, 9), (9, 9), "!");
        assert_eq!(t, "aXd\n!");
    }
}
