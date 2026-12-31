//! Type, struct layout, function signature, and deterministic hash definitions for ABI v1.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// A primitive type permitted inside a `#[repr(C)]` struct layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Prim {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
    F32,
    F64,
    /// One byte, `0` or `1`.
    Bool,
    /// Entity handle stored as `u64`.
    Entity,
}

impl Prim {
    /// All primitive types in canonical tag order.
    pub const ALL: [Prim; 12] = [
        Prim::U8,
        Prim::I8,
        Prim::U16,
        Prim::I16,
        Prim::U32,
        Prim::I32,
        Prim::U64,
        Prim::I64,
        Prim::F32,
        Prim::F64,
        Prim::Bool,
        Prim::Entity,
    ];

    /// Stable numeric tag used on the wire and inside layout hashes.
    pub const fn tag(self) -> u8 {
        match self {
            Prim::U8 => 0,
            Prim::I8 => 1,
            Prim::U16 => 2,
            Prim::I16 => 3,
            Prim::U32 => 4,
            Prim::I32 => 5,
            Prim::U64 => 6,
            Prim::I64 => 7,
            Prim::F32 => 8,
            Prim::F64 => 9,
            Prim::Bool => 10,
            Prim::Entity => 11,
        }
    }

    /// Inverse of [`Prim::tag`].
    pub const fn from_tag(tag: u8) -> Option<Prim> {
        match tag {
            0 => Some(Prim::U8),
            1 => Some(Prim::I8),
            2 => Some(Prim::U16),
            3 => Some(Prim::I16),
            4 => Some(Prim::U32),
            5 => Some(Prim::I32),
            6 => Some(Prim::U64),
            7 => Some(Prim::I64),
            8 => Some(Prim::F32),
            9 => Some(Prim::F64),
            10 => Some(Prim::Bool),
            11 => Some(Prim::Entity),
            _ => None,
        }
    }

    /// Size in bytes (also the natural alignment).
    pub const fn size(self) -> u32 {
        match self {
            Prim::U8 | Prim::I8 | Prim::Bool => 1,
            Prim::U16 | Prim::I16 => 2,
            Prim::U32 | Prim::I32 | Prim::F32 => 4,
            Prim::U64 | Prim::I64 | Prim::F64 | Prim::Entity => 8,
        }
    }

    /// Spelling used in JSON descriptors and API indices.
    pub const fn name(self) -> &'static str {
        match self {
            Prim::U8 => "u8",
            Prim::I8 => "i8",
            Prim::U16 => "u16",
            Prim::I16 => "i16",
            Prim::U32 => "u32",
            Prim::I32 => "i32",
            Prim::U64 => "u64",
            Prim::I64 => "i64",
            Prim::F32 => "f32",
            Prim::F64 => "f64",
            Prim::Bool => "bool",
            Prim::Entity => "entity",
        }
    }

    /// Inverse of [`Prim::name`].
    pub fn parse(s: &str) -> Option<Prim> {
        match s {
            "u8" => Some(Prim::U8),
            "i8" => Some(Prim::I8),
            "u16" => Some(Prim::U16),
            "i16" => Some(Prim::I16),
            "u32" => Some(Prim::U32),
            "i32" => Some(Prim::I32),
            "u64" => Some(Prim::U64),
            "i64" => Some(Prim::I64),
            "f32" => Some(Prim::F32),
            "f64" => Some(Prim::F64),
            "bool" => Some(Prim::Bool),
            "entity" => Some(Prim::Entity),
            _ => None,
        }
    }
}

impl fmt::Display for Prim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// An ABI v1 parameter or result type.
///
/// Raw `ptr` is intentionally absent: pointers cannot cross the native mod boundary.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ApiType {
    I32,
    I64,
    F32,
    F64,
    Bool,
    Entity,
    /// Validated UTF-8 string (parameter only, input-only).
    Str,
    /// Byte slice (parameter only; may be written back on return).
    Bytes,
    /// Fixed-layout `repr(C)` struct referenced by name (parameter only; may be written back on return).
    Struct(String),
}

impl ApiType {
    /// Stable numeric tag matching `efe-guest` and `efe-wasm` (`0..=8`).
    pub const fn tag(&self) -> u8 {
        match self {
            ApiType::I32 => 0,
            ApiType::I64 => 1,
            ApiType::F32 => 2,
            ApiType::F64 => 3,
            ApiType::Bool => 4,
            ApiType::Entity => 5,
            ApiType::Str => 6,
            ApiType::Bytes => 7,
            ApiType::Struct(_) => 8,
        }
    }

    /// `true` if this type is a scalar value permitted as a function result.
    pub const fn is_scalar(&self) -> bool {
        matches!(self, ApiType::I32 | ApiType::I64 | ApiType::F32 | ApiType::F64 | ApiType::Bool | ApiType::Entity)
    }

    /// `true` if values of this type may appear in call writeback entries (`bytes`, `&Struct`).
    pub const fn supports_writeback(&self) -> bool {
        matches!(self, ApiType::Bytes | ApiType::Struct(_))
    }

    /// Index/JSON spelling: `i32`, `i64`, `f32`, `f64`, `bool`, `entity`, `str`, `bytes`, or `&Name`.
    pub fn spelling(&self) -> String {
        match self {
            ApiType::I32 => String::from("i32"),
            ApiType::I64 => String::from("i64"),
            ApiType::F32 => String::from("f32"),
            ApiType::F64 => String::from("f64"),
            ApiType::Bool => String::from("bool"),
            ApiType::Entity => String::from("entity"),
            ApiType::Str => String::from("str"),
            ApiType::Bytes => String::from("bytes"),
            ApiType::Struct(n) => format!("&{n}"),
        }
    }

    /// Inverse of [`ApiType::spelling`]. Rejects `ptr` and malformed struct names.
    pub fn parse(s: &str) -> Option<ApiType> {
        match s {
            "i32" => Some(ApiType::I32),
            "i64" => Some(ApiType::I64),
            "f32" => Some(ApiType::F32),
            "f64" => Some(ApiType::F64),
            "bool" => Some(ApiType::Bool),
            "entity" => Some(ApiType::Entity),
            "str" => Some(ApiType::Str),
            "bytes" => Some(ApiType::Bytes),
            other => {
                let name = other.strip_prefix('&')?;
                if !is_ident(name) {
                    return None;
                }
                Some(ApiType::Struct(name.to_string()))
            }
        }
    }
}

impl fmt::Display for ApiType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.spelling())
    }
}

/// One named parameter or result of an exported function.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ParamDesc {
    pub name: String,
    pub ty: ApiType,
}

impl ParamDesc {
    /// Creates a named parameter or result descriptor.
    pub fn new(name: impl Into<String>, ty: ApiType) -> Self {
        ParamDesc { name: name.into(), ty }
    }
}

/// One field inside a [`LayoutDesc`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FieldDesc {
    pub name: String,
    pub offset: u32,
    pub ty: Prim,
    /// `1` for a scalar field, `N` for `[ty; N]`.
    pub count: u32,
}

impl FieldDesc {
    /// Creates a field descriptor.
    pub fn new(name: impl Into<String>, offset: u32, ty: Prim, count: u32) -> Self {
        FieldDesc { name: name.into(), offset, ty, count }
    }

    /// Byte size covered by this field (`ty.size() * count`), checked for overflow.
    pub const fn byte_size(&self) -> Option<u32> {
        self.ty.size().checked_mul(self.count)
    }
}

/// Complete layout description of a `#[repr(C)]` struct crossing the ABI boundary.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LayoutDesc {
    pub name: String,
    pub size: u32,
    pub align: u32,
    pub fields: Vec<FieldDesc>,
    /// Deterministic FNV-1a 64-bit hash produced by [`compute_layout_hash`].
    pub layout_hash: u64,
}

impl LayoutDesc {
    /// Creates a layout descriptor with its fields sorted by offset and computes `layout_hash`.
    pub fn new(name: impl Into<String>, size: u32, align: u32, mut fields: Vec<FieldDesc>) -> Self {
        fields.sort_by_key(|f| f.offset);
        let mut layout = LayoutDesc { name: name.into(), size, align, fields, layout_hash: 0 };
        layout.layout_hash = compute_layout_hash(&layout);
        layout
    }
}

/// Description of one exported function in ABI v1.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FunctionDesc {
    /// Canonical id (`0..functions.len()`).
    pub id: u32,
    pub name: String,
    pub doc: String,
    pub params: Vec<ParamDesc>,
    pub results: Vec<ParamDesc>,
    /// Reserved; must be `0` in ABI v1.
    pub flags: u32,
    /// Deterministic FNV-1a 64-bit hash produced by [`compute_signature_hash`].
    pub signature_hash: u64,
}

/// Streaming 64-bit FNV-1a hasher (matching `efevm::api::fnv1a64`).
#[derive(Clone, Copy, Debug)]
pub struct Fnv1a64 {
    state: u64,
}

impl Fnv1a64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    /// Creates a new FNV-1a 64-bit hasher.
    pub const fn new() -> Self {
        Fnv1a64 { state: Self::OFFSET }
    }

    /// Feeds raw bytes into the hash.
    pub const fn write_bytes(mut self, bytes: &[u8]) -> Self {
        let mut i = 0;
        while i < bytes.len() {
            // Indexing is bounded by `i < bytes.len()`.
            #[allow(clippy::indexing_slicing, clippy::as_conversions)]
            let b = bytes[i];
            #[allow(clippy::as_conversions)]
            {
                self.state ^= b as u64;
            }
            self.state = self.state.wrapping_mul(Self::PRIME);
            i = i.saturating_add(1);
        }
        self
    }

    /// Feeds one byte into the hash.
    pub const fn write_u8(self, v: u8) -> Self {
        self.write_bytes(&[v])
    }

    /// Feeds a `u32` in little-endian order.
    pub const fn write_u32(self, v: u32) -> Self {
        self.write_bytes(&v.to_le_bytes())
    }

    /// Feeds a `u64` in little-endian order.
    pub const fn write_u64(self, v: u64) -> Self {
        self.write_bytes(&v.to_le_bytes())
    }

    /// Feeds a length-prefixed UTF-8 string (`u32` LE byte length followed by bytes).
    ///
    /// Callers must pass strings shorter than `u32::MAX` bytes.
    pub const fn write_str(self, s: &str) -> Self {
        let b = s.as_bytes();
        #[allow(clippy::as_conversions)]
        let ok = b.len() <= u32::MAX as usize;
        assert!(ok);
        #[allow(clippy::as_conversions)]
        let len = b.len() as u32;
        self.write_u32(len).write_bytes(b)
    }

    /// Finalizes and returns the 64-bit digest.
    pub const fn finish(self) -> u64 {
        self.state
    }
}

impl Default for Fnv1a64 {
    fn default() -> Self {
        Self::new()
    }
}

/// Computes the 64-bit FNV-1a hash of `bytes`.
pub const fn fnv1a64(bytes: &[u8]) -> u64 {
    Fnv1a64::new().write_bytes(bytes).finish()
}

/// Computes the canonical ABI v1 layout hash for a struct.
///
/// Fields are hashed in ascending `offset` order, covering struct name, size, alignment,
/// and each field's name, offset, primitive tag, and element count.
pub fn compute_layout_hash(layout: &LayoutDesc) -> u64 {
    let mut fields: Vec<&FieldDesc> = layout.fields.iter().collect();
    fields.sort_by_key(|f| (f.offset, f.name.as_str()));
    let mut h = Fnv1a64::new()
        .write_bytes(b"efe-native-layout-v1")
        .write_str(&layout.name)
        .write_u32(layout.size)
        .write_u32(layout.align)
        .write_u32(u32::try_from(fields.len()).unwrap_or(u32::MAX));
    for f in fields {
        h = h.write_str(&f.name).write_u32(f.offset).write_u8(f.ty.tag()).write_u32(f.count);
    }
    h.finish()
}

/// Const-friendly layout hash over `(name, offset, prim_tag, count)` slices already sorted by offset.
pub const fn compute_layout_hash_const(name: &str, size: u32, align: u32, fields: &[(&str, u32, u8, u32)]) -> u64 {
    #[allow(clippy::as_conversions)]
    let ok = fields.len() <= u32::MAX as usize;
    assert!(ok);
    #[allow(clippy::as_conversions)]
    let count = fields.len() as u32;
    let mut h = Fnv1a64::new().write_bytes(b"efe-native-layout-v1").write_str(name).write_u32(size).write_u32(align).write_u32(count);
    let mut i = 0;
    while i < fields.len() {
        #[allow(clippy::indexing_slicing)]
        let (fname, offset, tag, count) = fields[i];
        h = h.write_str(fname).write_u32(offset).write_u8(tag).write_u32(count);
        i = i.saturating_add(1);
    }
    h.finish()
}

/// Computes the canonical ABI v1 signature hash for a function given its resolved layouts.
///
/// Covers `id`, `name`, all parameter names/types (including referenced struct layout hashes),
/// and all result names/types. Documentation text is intentionally excluded.
/// Returns `None` if a struct parameter does not exist in `layouts`.
pub fn compute_signature_hash(func: &FunctionDesc, layouts: &[LayoutDesc]) -> Option<u64> {
    let mut h = Fnv1a64::new()
        .write_bytes(b"efe-native-sig-v1")
        .write_u32(func.id)
        .write_str(&func.name)
        .write_u32(u32::try_from(func.params.len()).ok()?);
    for p in &func.params {
        h = h.write_str(&p.name).write_u8(p.ty.tag());
        if let ApiType::Struct(sname) = &p.ty {
            let lay = layouts.iter().find(|l| l.name == *sname)?;
            h = h.write_str(sname).write_u64(compute_layout_hash(lay));
        }
    }
    h = h.write_u32(u32::try_from(func.results.len()).ok()?);
    for r in &func.results {
        h = h.write_str(&r.name).write_u8(r.ty.tag());
    }
    Some(h.finish())
}

/// `true` for ASCII identifiers matching `[A-Za-z_][A-Za-z0-9_]*`.
pub fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c == '_' || c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}
