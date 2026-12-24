//! Engine structs as Buke value types.
//!
//! Every registered [`StructDesc`] (components and plain structs of the API index) is a value
//! type that is scalar-replaced into raw registers: one register per scalar element, in field
//! order (a field of `count` N has N consecutive registers). This module holds the layout
//! computation that the checker and the code generator share.
//!
//! * `F32`/`F64` elements read as `float`, `I8..I64`/`U8..U64` as `int` (stores truncate, loads
//!   sign- or zero-extend), `Bool` as `bool`, `Entity` as `Entity`.
//! * An `f32` field with 2 elements is a `Vec2`, with 3 or 4 elements a `Vec3`/`Vec4`
//!   ([`FieldKind::Vec`]); every other array field is opaque ([`FieldKind::Opaque`]): it keeps
//!   its registers (so a value read from the engine writes back unchanged) but has no Buke
//!   access.
//! * Engine calls marshal a struct through the 1 KiB scratch at [`SCRATCH`].

use crate::check::Type;
use efevm::{ApiIndex, EventDesc, Prim, StructDesc};

/// Start of the marshal scratch (spec 5.4): `0x0100 .. 0x04FF`.
pub const SCRATCH: i64 = 0x0100;
/// Size of the marshal scratch in bytes; larger structs cannot be passed to the engine.
pub const SCRATCH_CAP: u32 = 1024;

/// What the Buke type of a field is.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    /// One scalar of this static type.
    Scalar(Type),
    /// An `f32` array with 2 (`Vec2`), 3 or 4 elements.
    Vec(u8),
    /// Any other array: no Buke access.
    Opaque,
}

#[derive(Clone, Debug)]
pub struct FieldLayout {
    pub name: String,
    pub prim: Prim,
    pub count: u32,
    pub offset: u32,
    /// Index of the field's first element register.
    pub first: usize,
    pub kind: FieldKind,
}

#[derive(Clone, Copy, Debug)]
pub struct ElemLayout {
    pub prim: Prim,
    pub offset: u32,
}

/// The register layout of a struct.
#[derive(Clone, Debug)]
pub struct StructLayout {
    pub name: String,
    pub size: u32,
    pub component: Option<u32>,
    pub fields: Vec<FieldLayout>,
    pub elems: Vec<ElemLayout>,
    /// True if the elements do not cover every byte (the scratch is zeroed before a store).
    pub padded: bool,
}

/// The static type of one element of primitive `p`.
pub fn prim_type(p: Prim) -> Type {
    match p {
        Prim::F32 | Prim::F64 => Type::Float,
        Prim::Bool => Type::Bool,
        Prim::Entity => Type::Entity,
        Prim::U8 | Prim::I8 | Prim::U16 | Prim::I16 | Prim::U32 | Prim::I32 | Prim::U64 | Prim::I64 => Type::Int,
    }
}

impl StructLayout {
    pub fn of(desc: &StructDesc) -> StructLayout {
        let mut fields = Vec::new();
        let mut elems = Vec::new();
        let mut covered = 0u32;
        for f in &desc.fields {
            let kind = match (f.count, f.ty) {
                (1, p) => FieldKind::Scalar(prim_type(p)),
                (2..=4, Prim::F32) => FieldKind::Vec(crate::num::u8_of(f.count)),
                _ => FieldKind::Opaque,
            };
            fields.push(FieldLayout { name: f.name.clone(), prim: f.ty, count: f.count, offset: f.offset, first: elems.len(), kind });
            for k in 0..f.count {
                elems.push(ElemLayout { prim: f.ty, offset: f.offset.saturating_add(k.saturating_mul(f.ty.size())) });
            }
            covered = covered.saturating_add(f.size());
        }
        StructLayout { name: desc.name.clone(), size: desc.size, component: desc.component, fields, elems, padded: covered < desc.size }
    }

    pub fn field(&self, name: &str) -> Option<(usize, &FieldLayout)> {
        self.fields.iter().enumerate().find(|(_, f)| f.name == name)
    }

    /// Number of element registers.
    pub fn len(&self) -> usize {
        self.elems.len()
    }

    pub fn is_empty(&self) -> bool {
        self.elems.is_empty()
    }
}

/// The layout of the struct `name` of `api`.
pub fn layout_of(api: &ApiIndex, name: &str) -> Option<StructLayout> {
    api.struct_type(name).map(StructLayout::of)
}

/// The event whose payload is the struct `name`: exactly one must be registered.
pub fn event_for_struct<'a>(api: &'a ApiIndex, name: &str) -> Result<&'a EventDesc, String> {
    let mut found = api.events.iter().filter(|e| e.payload.as_deref() == Some(name));
    match (found.next(), found.next()) {
        (Some(e), None) => Ok(e),
        (None, _) => Err(format!("`{name}` is not the payload of a registered event")),
        (Some(a), Some(b)) => Err(format!("`{name}` is the payload of several events (`{}` and `{}`)", a.qualified(), b.qualified())),
    }
}

/// Names of the engine namespaces a REPL session may use without importing them.
pub const PRELUDE_NAMESPACES: &[&str] = &["world", "events", "script", "input", "time", "log", "random", "math"];

/// Whether `ns.name` is lowered by the engine binder instead of being called raw.
pub fn is_binder(ns: &str, name: &str) -> bool {
    matches!(
        (ns, name),
        ("engine.world", "get" | "set" | "insert" | "remove" | "has" | "query") | ("engine.events", "send" | "count" | "read")
    )
}
