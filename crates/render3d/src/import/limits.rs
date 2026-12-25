//! The first two steps of the preflight (design section 9, "Validation order"): the GLB container
//! and the shape of the JSON text, before anything typed is allocated.

use std::ops::Range;

use serde_json::{Map, Value};

use crate::contract::{ImportError, ImportErrorKind, ImportLimits, Location};

pub(super) type Result<T> = std::result::Result<T, ImportError>;

pub(super) fn invalid(at: Location, message: impl Into<String>) -> ImportError {
    ImportError::new(at, ImportErrorKind::Invalid(message.into()))
}

pub(super) fn unsupported(at: Location, message: impl Into<String>) -> ImportError {
    ImportError::new(at, ImportErrorKind::Unsupported(message.into()))
}

pub(super) fn limit(at: Location, what: &'static str, value: u64, limit: u64) -> Result<()> {
    if value > limit { Err(ImportError::new(at, ImportErrorKind::Limit { what, value, limit })) } else { Ok(()) }
}

/// The JSON text and where the BIN chunk's data is.
pub(super) struct Container<'a> {
    pub json: &'a [u8],
    pub bin: Range<usize>,
    pub unknown_chunks: bool,
}

fn container_error(message: &'static str) -> ImportError {
    ImportError::new(Location::File, ImportErrorKind::Container(message))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<usize> {
    let word = at.checked_add(4).and_then(|end| bytes.get(at..end)).and_then(|w| <[u8; 4]>::try_from(w).ok());
    let word = word.ok_or_else(|| container_error("truncated"))?;
    usize::try_from(u32::from_le_bytes(word)).map_err(|_| container_error("length does not fit"))
}

/// The data range and type of the chunk whose header is at `at`.
fn chunk(bytes: &[u8], at: usize) -> Result<([u8; 4], Range<usize>)> {
    let len = u32_at(bytes, at)?;
    if !len.is_multiple_of(4) {
        return Err(container_error("chunk length is not a multiple of 4"));
    }
    let kind = at.checked_add(4).zip(at.checked_add(8));
    let kind = kind.and_then(|(from, to)| bytes.get(from..to)).and_then(|k| <[u8; 4]>::try_from(k).ok());
    let kind = kind.ok_or_else(|| container_error("truncated chunk header"))?;
    let start = at.checked_add(8).ok_or_else(|| container_error("truncated"))?;
    let end = start.checked_add(len).filter(|&end| end <= bytes.len());
    Ok((kind, start..end.ok_or_else(|| container_error("chunk is longer than the file"))?))
}

pub(super) fn container<'a>(bytes: &'a [u8], limits: &ImportLimits) -> Result<Container<'a>> {
    limit(Location::File, "GLB bytes", bytes.len() as u64, limits.glb_bytes as u64)?;
    if bytes.get(..4) != Some(b"glTF".as_slice()) {
        return Err(container_error("not a binary glTF file"));
    }
    if u32_at(bytes, 4)? != 2 {
        return Err(container_error("only version 2 is supported"));
    }
    if u32_at(bytes, 8)? != bytes.len() {
        return Err(container_error("the declared length is not the file's"));
    }
    let (kind, json) = chunk(bytes, 12)?;
    if &kind != b"JSON" {
        return Err(container_error("the first chunk is not JSON"));
    }
    limit(Location::File, "JSON bytes", json.len() as u64, limits.json_bytes as u64)?;
    let mut at = json.end;
    let mut bin = 0..0;
    let mut unknown_chunks = false;
    let mut index = 1u32;
    while at < bytes.len() {
        let (kind, data) = chunk(bytes, at)?;
        at = data.end;
        match &kind {
            b"BIN\0" if index == 1 => bin = data,
            b"BIN\0" | b"JSON" => return Err(container_error("duplicate or misplaced chunk")),
            _ => unknown_chunks = true,
        }
        index = index.saturating_add(1);
        if index > 8 {
            return Err(container_error("too many chunks"));
        }
    }
    let json = bytes.get(json).ok_or_else(|| container_error("truncated"))?;
    Ok(Container { json, bin, unknown_chunks })
}

/// Nesting of arrays and objects, on the raw text so that nothing recurses over it first.
pub(super) fn json_depth(json: &[u8], max: u32) -> Result<()> {
    let (mut depth, mut in_string, mut escaped) = (0u32, false, false);
    for &c in json {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_string = false;
            }
        } else {
            match c {
                b'"' => in_string = true,
                b'{' | b'[' => {
                    depth = depth.saturating_add(1);
                    limit(Location::File, "JSON nesting", u64::from(depth), u64::from(max))?;
                }
                b'}' | b']' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    Ok(())
}

// ---- reading fields of the untyped document ----

/// The array `key` of `object`; absent is empty.
pub(super) fn array<'a>(object: &'a Value, key: &str, at: Location) -> Result<&'a [Value]> {
    match object.get(key) {
        None => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        Some(_) => Err(invalid(at, format!("`{key}` is not an array"))),
    }
}

/// A non-negative integer field, if present.
pub(super) fn integer(object: &Value, key: &str, at: Location) -> Result<Option<u64>> {
    match object.get(key) {
        None => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| invalid(at, format!("`{key}` is not a non-negative integer"))),
    }
}

pub(super) fn required(object: &Value, key: &str, at: Location) -> Result<u64> {
    integer(object, key, at)?.ok_or_else(|| invalid(at, format!("`{key}` is missing")))
}

/// An index into a collection of `len` entries, from a JSON value.
pub(super) fn index(value: &Value, len: usize, what: &str, at: Location) -> Result<usize> {
    let i = value.as_u64().and_then(|i| usize::try_from(i).ok()).filter(|&i| i < len);
    i.ok_or_else(|| invalid(at, format!("{what} index is out of range")))
}

pub(super) fn optional_index(object: &Value, key: &str, len: usize, at: Location) -> Result<Option<usize>> {
    object.get(key).map(|v| index(v, len, key, at)).transpose()
}

/// Drop every `extras`: application data the typed document of `gltf` cannot hold in all shapes.
pub(super) fn strip_extras(value: &mut Value) {
    match value {
        Value::Object(map) => {
            Map::remove(map, "extras");
            map.values_mut().for_each(strip_extras);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_extras),
        _ => {}
    }
}
