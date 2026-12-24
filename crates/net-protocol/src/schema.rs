//! Explicit field codec of a component: which bytes of the in-memory value are which field.
//!
//! The wire form is the fields in declared order, each element little-endian. Padding is never
//! read; entity handles are translated by the caller; floats must be finite and bools 0 or 1.
//! The encoded size does not depend on the platform.

use crate::wire::{Reader, WireError, Writer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FieldKind {
    U8 = 1,
    I8,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
    F32,
    F64,
    Bool,
    /// An entity handle (`u64` in memory); on the wire a network id, 0 for none.
    Entity,
}

impl FieldKind {
    pub fn size(self) -> usize {
        match self {
            Self::U8 | Self::I8 | Self::Bool => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
            Self::U64 | Self::I64 | Self::F64 | Self::Entity => 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpec {
    pub name: String,
    pub kind: FieldKind,
    /// Array length (1 for a scalar).
    pub count: u32,
    /// Byte offset in the in-memory value.
    pub offset: u32,
}

/// The codec of one component type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    pub name: String,
    /// In-memory size of the value.
    pub size: usize,
    pub fields: Vec<FieldSpec>,
}

impl Schema {
    pub fn new(name: impl Into<String>, size: usize, fields: Vec<FieldSpec>) -> Result<Self, WireError> {
        let fits = fields.iter().all(|f| {
            f.kind.size().checked_mul(f.count as usize).and_then(|n| n.checked_add(f.offset as usize)).is_some_and(|end| end <= size)
        });
        if !fits {
            return Err(WireError::Invalid("schema field outside the value"));
        }
        Ok(Self { name: name.into(), size, fields })
    }

    pub fn wire_len(&self) -> usize {
        self.fields.iter().map(|f| f.kind.size() * f.count as usize).sum()
    }

    pub fn has_entities(&self) -> bool {
        self.fields.iter().any(|f| f.kind == FieldKind::Entity)
    }

    /// What must agree between two peers: names, kinds and counts (not memory offsets).
    pub fn describe(&self, out: &mut Writer) {
        out.blob(self.name.as_bytes());
        out.count(self.fields.len());
        for f in &self.fields {
            out.blob(f.name.as_bytes());
            out.u8(f.kind as u8);
            out.u32(f.count);
        }
    }

    /// Encode the in-memory `value`; `entity` maps handle bits to network ids.
    pub fn encode(&self, value: &[u8], mut entity: impl FnMut(u64) -> u64) -> Result<Vec<u8>, WireError> {
        if value.len() != self.size {
            return Err(WireError::Invalid("value size"));
        }
        let mut w = Writer { buf: Vec::with_capacity(self.wire_len()) };
        for f in &self.fields {
            let size = f.kind.size();
            for i in 0..f.count as usize {
                let at = f.offset as usize + i * size;
                let src = &value[at..at + size];
                match f.kind {
                    FieldKind::Entity => w.u64(entity(u64::from_ne_bytes(arr(src)))),
                    FieldKind::Bool => w.u8(u8::from(src[0] != 0)),
                    FieldKind::U8 | FieldKind::I8 => w.u8(src[0]),
                    FieldKind::U16 | FieldKind::I16 => w.u16(u16::from_ne_bytes(arr(src))),
                    FieldKind::U32 | FieldKind::I32 | FieldKind::F32 => w.u32(u32::from_ne_bytes(arr(src))),
                    FieldKind::U64 | FieldKind::I64 | FieldKind::F64 => w.u64(u64::from_ne_bytes(arr(src))),
                }
            }
        }
        Ok(w.buf)
    }

    /// Decode into a fresh in-memory value (padding zeroed); `entity` maps network ids back to
    /// handle bits.
    pub fn decode(&self, wire: &[u8], mut entity: impl FnMut(u64) -> u64) -> Result<Vec<u8>, WireError> {
        if wire.len() != self.wire_len() {
            return Err(WireError::Invalid("component length"));
        }
        let mut r = Reader::new(wire);
        let mut value = vec![0; self.size];
        for f in &self.fields {
            let size = f.kind.size();
            for i in 0..f.count as usize {
                let at = f.offset as usize + i * size;
                let dst = &mut value[at..at + size];
                match f.kind {
                    FieldKind::Entity => dst.copy_from_slice(&entity(r.u64()?).to_ne_bytes()),
                    FieldKind::Bool => dst[0] = u8::from(r.bool()?),
                    FieldKind::U8 | FieldKind::I8 => dst[0] = r.u8()?,
                    FieldKind::U16 | FieldKind::I16 => dst.copy_from_slice(&r.u16()?.to_ne_bytes()),
                    FieldKind::U32 | FieldKind::I32 => dst.copy_from_slice(&r.u32()?.to_ne_bytes()),
                    FieldKind::F32 => dst.copy_from_slice(&r.f32()?.to_ne_bytes()),
                    FieldKind::U64 | FieldKind::I64 => dst.copy_from_slice(&r.u64()?.to_ne_bytes()),
                    FieldKind::F64 => dst.copy_from_slice(&r.f64()?.to_ne_bytes()),
                }
            }
        }
        Ok(value)
    }

    /// Blend two wire values of this schema: `f32` / `f64` fields are interpolated, everything
    /// else is taken from `b` once `t` reaches 1.
    pub fn lerp(&self, a: &[u8], b: &[u8], t: f32) -> Vec<u8> {
        if a.len() != self.wire_len() || b.len() != self.wire_len() {
            return b.to_vec();
        }
        let mut out = if t >= 1.0 { b.to_vec() } else { a.to_vec() };
        let mut at = 0;
        for f in &self.fields {
            for _ in 0..f.count {
                let end = at + f.kind.size();
                match f.kind {
                    FieldKind::F32 => {
                        let (x, y) = (f32::from_le_bytes(arr(&a[at..end])), f32::from_le_bytes(arr(&b[at..end])));
                        out[at..end].copy_from_slice(&(x + (y - x) * t).to_le_bytes());
                    }
                    FieldKind::F64 => {
                        let (x, y) = (f64::from_le_bytes(arr(&a[at..end])), f64::from_le_bytes(arr(&b[at..end])));
                        out[at..end].copy_from_slice(&(x + (y - x) * f64::from(t)).to_le_bytes());
                    }
                    _ => {}
                }
                at = end;
            }
        }
        out
    }
}

fn arr<const N: usize>(s: &[u8]) -> [u8; N] {
    let mut a = [0; N];
    a.copy_from_slice(s);
    a
}
