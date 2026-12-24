//! Keeps strings from `.efapi` files, packages and modules inside the comment, literal or
//! listing entry they are written into. Ordinary text is returned unchanged.

use std::borrow::Cow;
use std::fmt::Write;

/// Controls (tab aside), the Unicode line separators and the bidirectional overrides, which
/// reorder how source is shown (`rustc` rejects them in comments).
fn unsafe_char(c: char) -> bool {
    c != '\t' && (c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

/// `s` on one line: line breaks and the other [`unsafe_char`]s become spaces.
pub fn inline(s: &str) -> Cow<'_, str> {
    if s.chars().any(unsafe_char) {
        Cow::Owned(s.chars().map(|c| if unsafe_char(c) { ' ' } else { c }).collect())
    } else {
        Cow::Borrowed(s)
    }
}

/// The lines of `s`, ended by `\n`, `\r\n`, `\r`, U+2028 or U+2029, each made [`inline`].
pub fn lines(s: &str) -> Vec<String> {
    s.replace("\r\n", "\n").replace(['\r', '\u{2028}', '\u{2029}'], "\n").lines().map(|l| inline(l).into_owned()).collect()
}

/// A doc inside a plain-text listing (`api`, `inspect`). Continuation lines stay as they are
/// unless they could pass for part of the listing (indented, or a heading): those are indented
/// further than any entry.
pub fn listed(s: &str) -> String {
    const HEADINGS: &[&str] = &[
        "API index of",
        "namespaces:",
        "types:",
        "functions:",
        "package ",
        "bare module",
        "dependencies:",
        "permissions (requested):",
        "provides:",
        "scratch:",
        "structs:",
        "provided events:",
        "event references:",
        "imports:",
        "api section:",
        "assets:",
        "warning:",
    ];
    let mut out = String::new();
    for (i, line) in lines(s).iter().enumerate() {
        if i > 0 {
            out.push('\n');
            if line.starts_with(char::is_whitespace) || HEADINGS.iter().any(|h| line.starts_with(h)) {
                out.push_str("        ");
            }
        }
        out.push_str(line);
    }
    out
}

/// `s` as a C string literal, quotes included.
pub fn c_string(s: &str) -> String {
    let mut out = String::from("\"");
    let mut previous = ' ';
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // `??x` is a trigraph in standard C.
            '?' if previous == '?' => out.push_str("\\?"),
            c if unsafe_char(c) => {
                // Three octal digits per byte, so a following digit is not read as part of it.
                for b in c.encode_utf8(&mut [0; 4]).bytes() {
                    let _ = write!(out, "\\{b:03o}");
                }
            }
            c => out.push(c),
        }
        previous = c;
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_text_is_unchanged() {
        let doc = "A `Transform` (or\nthe world's) é ?";
        assert_eq!(listed(doc), doc);
        assert_eq!(inline("a\tb"), "a\tb");
        assert_eq!(c_string("game \"x\""), format!("{:?}", "game \"x\""));
    }

    #[test]
    fn breaks_stay_inside() {
        assert_eq!(inline("a\r\n\u{2028}b\u{202e}\u{1b}"), "a   b  ");
        assert_eq!(listed("a\r  f()\nfunctions:"), "a\n          f()\n        functions:");
        assert_eq!(c_string("??/\u{2028}1\0"), r#""?\?/\342\200\2501\000""#);
    }
}
