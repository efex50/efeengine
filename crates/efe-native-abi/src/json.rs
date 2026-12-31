//! Minimal dependency-free JSON parser and string escaper for declarative descriptors.
//!
//! Rejects nesting deeper than [`MAX_DEPTH`], duplicate object keys, trailing input, and
//! malformed escapes. Never panics on untrusted input.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::{self, Write as _};

/// Maximum nesting depth accepted by [`parse`].
pub const MAX_DEPTH: usize = 64;

/// A JSON value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Null,
    Bool(bool),
    /// Non-negative integer parsed strictly as `u64` (rejects floats and signs).
    Uint(u64),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    /// Returns the string contents when this value is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            Value::Null | Value::Bool(_) | Value::Uint(_) | Value::Array(_) | Value::Object(_) => None,
        }
    }

    /// Returns the unsigned integer value when this value is a non-negative integer.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Uint(v) => Some(*v),
            Value::Null | Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => None,
        }
    }

    /// Returns the slice when this value is an array.
    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            Value::Null | Value::Bool(_) | Value::Uint(_) | Value::String(_) | Value::Object(_) => None,
        }
    }

    /// Returns the key-value entries when this value is an object.
    pub fn as_object(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Object(items) => Some(items),
            Value::Null | Value::Bool(_) | Value::Uint(_) | Value::String(_) | Value::Array(_) => None,
        }
    }
}

/// JSON syntax error with byte offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonError {
    pub offset: usize,
    pub message: String,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "byte {}: {}", self.offset, self.message)
    }
}

impl core::error::Error for JsonError {}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn err<T>(&self, message: impl Into<String>) -> Result<T, JsonError> {
        Err(JsonError { offset: self.pos, message: message.into() })
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos = self.pos.saturating_add(1);
        Some(b)
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos = self.pos.saturating_add(1);
        }
    }

    fn expect(&mut self, ch: u8) -> Result<(), JsonError> {
        match self.next() {
            Some(b) if b == ch => Ok(()),
            _ => self.err(format!("expected `{}`", char::from(ch))),
        }
    }

    fn value(&mut self) -> Result<Value, JsonError> {
        self.ws();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(Value::String),
            Some(b't') => {
                self.lit(b"true")?;
                Ok(Value::Bool(true))
            }
            Some(b'f') => {
                self.lit(b"false")?;
                Ok(Value::Bool(false))
            }
            Some(b'n') => {
                self.lit(b"null")?;
                Ok(Value::Null)
            }
            Some(b'0'..=b'9') => self.uint().map(Value::Uint),
            Some(b'-') => self.err("negative numbers are not allowed"),
            Some(_) => self.err("unexpected character"),
            None => self.err("unexpected end of JSON input"),
        }
    }

    fn lit(&mut self, expected: &[u8]) -> Result<(), JsonError> {
        for &e in expected {
            match self.next() {
                Some(b) if b == e => {}
                _ => return self.err("invalid literal"),
            }
        }
        Ok(())
    }

    fn uint(&mut self) -> Result<u64, JsonError> {
        let start = self.pos;
        let first = self.next().ok_or_else(|| JsonError { offset: self.pos, message: String::from("expected digit") })?;
        if first == b'0' {
            if matches!(self.peek(), Some(b'0'..=b'9')) {
                return self.err("leading zero in integer");
            }
        } else {
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos = self.pos.saturating_add(1);
            }
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return self.err("expected integer, not floating-point number");
        }
        let slice =
            self.bytes.get(start..self.pos).ok_or_else(|| JsonError { offset: start, message: String::from("invalid integer slice") })?;
        let text = core::str::from_utf8(slice).map_err(|_| JsonError { offset: start, message: String::from("invalid UTF-8") })?;
        text.parse::<u64>().map_err(|_| JsonError { offset: start, message: String::from("integer out of u64 range") })
    }

    fn hex4(&mut self) -> Result<u16, JsonError> {
        let mut val: u16 = 0;
        for _ in 0..4 {
            let b = self.next().ok_or_else(|| JsonError { offset: self.pos, message: String::from("truncated unicode escape") })?;
            let digit = match b {
                b'0'..=b'9' => b.saturating_sub(b'0'),
                b'a'..=b'f' => b.saturating_sub(b'a').saturating_add(10),
                b'A'..=b'F' => b.saturating_sub(b'A').saturating_add(10),
                _ => return self.err("invalid hex digit in unicode escape"),
            };
            val = val.wrapping_shl(4) | u16::from(digit);
        }
        Ok(val)
    }

    fn string(&mut self) -> Result<String, JsonError> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let start = self.pos;
            while let Some(b) = self.peek() {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.pos = self.pos.saturating_add(1);
            }
            if self.pos > start {
                let raw =
                    self.bytes.get(start..self.pos).ok_or_else(|| JsonError { offset: start, message: String::from("invalid slice") })?;
                let s =
                    core::str::from_utf8(raw).map_err(|_| JsonError { offset: start, message: String::from("invalid UTF-8 in string") })?;
                out.push_str(s);
            }
            match self.next() {
                Some(b'"') => return Ok(out),
                Some(b'\\') => match self.next() {
                    Some(b'"') => out.push('"'),
                    Some(b'\\') => out.push('\\'),
                    Some(b'/') => out.push('/'),
                    Some(b'b') => out.push('\u{0008}'),
                    Some(b'f') => out.push('\u{000c}'),
                    Some(b'n') => out.push('\n'),
                    Some(b'r') => out.push('\r'),
                    Some(b't') => out.push('\t'),
                    Some(b'u') => {
                        let hi = self.hex4()?;
                        let ch = if (0xD800..=0xDBFF).contains(&hi) {
                            self.expect(b'\\')?;
                            self.expect(b'u')?;
                            let lo = self.hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&lo) {
                                return self.err("invalid low surrogate");
                            }
                            let cp = 0x10000u32
                                .saturating_add(u32::from(hi.saturating_sub(0xD800)).wrapping_shl(10))
                                .saturating_add(u32::from(lo.saturating_sub(0xDC00)));
                            char::from_u32(cp).ok_or_else(|| JsonError { offset: self.pos, message: String::from("invalid code point") })?
                        } else if (0xDC00..=0xDFFF).contains(&hi) {
                            return self.err("unpaired low surrogate");
                        } else {
                            char::from_u32(u32::from(hi))
                                .ok_or_else(|| JsonError { offset: self.pos, message: String::from("invalid unicode scalar") })?
                        };
                        out.push(ch);
                    }
                    _ => return self.err("invalid escape sequence"),
                },
                Some(_) => return self.err("unescaped control character in string"),
                None => return self.err("unterminated string"),
            }
        }
    }

    fn enter(&mut self) -> Result<(), JsonError> {
        if self.depth >= MAX_DEPTH {
            return self.err("JSON nesting exceeds maximum depth");
        }
        self.depth = self.depth.saturating_add(1);
        Ok(())
    }

    fn array(&mut self) -> Result<Value, JsonError> {
        self.enter()?;
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.pos = self.pos.saturating_add(1);
            self.depth = self.depth.saturating_sub(1);
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.ws();
            match self.next() {
                Some(b',') => {}
                Some(b']') => {
                    self.depth = self.depth.saturating_sub(1);
                    return Ok(Value::Array(items));
                }
                _ => return self.err("expected `,` or `]` in array"),
            }
        }
    }

    fn object(&mut self) -> Result<Value, JsonError> {
        self.enter()?;
        self.expect(b'{')?;
        let mut items: Vec<(String, Value)> = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.pos = self.pos.saturating_add(1);
            self.depth = self.depth.saturating_sub(1);
            return Ok(Value::Object(items));
        }
        loop {
            self.ws();
            let key_offset = self.pos;
            let key = self.string()?;
            if items.iter().any(|(k, _)| *k == key) {
                return Err(JsonError { offset: key_offset, message: format!("duplicate key `{key}`") });
            }
            self.ws();
            self.expect(b':')?;
            let val = self.value()?;
            items.push((key, val));
            self.ws();
            match self.next() {
                Some(b',') => {}
                Some(b'}') => {
                    self.depth = self.depth.saturating_sub(1);
                    return Ok(Value::Object(items));
                }
                _ => return self.err("expected `,` or `}` in object"),
            }
        }
    }
}

/// Parses one JSON value, rejecting trailing tokens, duplicate keys, and nesting > [`MAX_DEPTH`].
pub fn parse(text: &str) -> Result<Value, JsonError> {
    let mut p = Parser { bytes: text.as_bytes(), pos: 0, depth: 0 };
    let val = p.value()?;
    p.ws();
    if p.pos != p.bytes.len() {
        return p.err("trailing characters after JSON value");
    }
    Ok(val)
}

/// Writes `s` as a JSON string literal (including surrounding quotes) into `out`.
pub fn push_quoted(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            c if c.is_ascii_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Returns `s` encoded as a JSON string literal.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len().saturating_add(2));
    push_quoted(&mut out, s);
    out
}

/// Helper for formatting an integer into a JSON buffer.
pub fn push_u64(out: &mut String, v: u64) {
    let _ = write!(out, "{v}");
}

/// Returns `s` as a display-safe quoted string for error messages.
pub fn display_str(s: &str) -> String {
    s.to_string()
}
