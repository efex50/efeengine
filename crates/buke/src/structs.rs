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
//! * Engine calls marshal a struct through the 1 KiB scratch at [`SCRATCH`]. Provider copy-ABI
//!   calls use the separate 4 KiB scratch at [`PROVIDE_SCRATCH`]. Boxed values transfer raw 64-bit
//!   lanes through [`crate::abi::LANE_BUF_PTR`]`..` (up to [`crate::abi::MAX_VALUE_LANES`] lanes).

use crate::abi;
use crate::ast::AbiTy;
use crate::metadata::ValueLayout;
use crate::static_type::Type;
use efevm::{ApiIndex, ApiType, EventDesc, HostFn, Param, Prim, StructDesc};

/// Start of the marshal scratch (spec 5.4): `0x0100 .. 0x04FF`.
pub const SCRATCH: i64 = 0x0100;
/// Size of the marshal scratch in bytes; larger structs cannot be passed to the engine.
pub const SCRATCH_CAP: u32 = 1024;
/// Start of the provider copy-ABI scratch region (spec 5.4, design §6.2): `0x4500 ..= 0x54FF`.
pub const PROVIDE_SCRATCH: i64 = 0x4500;
/// Size of the provider copy-ABI scratch region in bytes (4 KiB, aligned to 8).
pub const PROVIDE_SCRATCH_CAP: u32 = 4096;
/// Maximum capacity a caller supplies for a hidden variable-size (`__buke_out_str` /
/// `__buke_out_bytes`) result parameter.
pub const PROVIDE_OUT_CAP: i64 = 2048;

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

/// Counts the scalar element lanes of `desc` without expanding elements, rejecting overflow or
/// layouts larger than [`abi::MAX_VALUE_LANES`].
pub fn checked_lane_count(desc: &StructDesc) -> Result<u32, String> {
    let mut total = 0u32;
    for f in &desc.fields {
        total =
            total.checked_add(f.count).ok_or_else(|| format!("struct `{}` exceeds {} scalar lanes", desc.name, abi::MAX_VALUE_LANES))?;
        if total > abi::MAX_VALUE_LANES {
            return Err(format!("struct `{}` has {total} scalar lanes, more than the {} lane limit", desc.name, abi::MAX_VALUE_LANES));
        }
    }
    Ok(total)
}

/// Synthetic [`ValueLayout`]s for `Vec2`, `Vec3` and `Vec4`, in that order.
pub fn synthetic_value_layouts() -> [ValueLayout; 3] {
    ValueLayout::synthetic_vecs()
}

/// Builds a validated [`ValueLayout`] from an API [`StructDesc`] using the same field and element
/// rules as [`StructLayout::of`]. Rejects layouts above [`abi::MAX_VALUE_LANES`] before expansion.
pub fn value_layout_of_desc(desc: &StructDesc) -> Result<ValueLayout, String> {
    checked_lane_count(desc)?;
    desc.validate()?;
    Ok(ValueLayout::from_struct_desc(desc))
}

/// Returns the [`ValueLayout`] for a synthetic vector (`Vec2`/`Vec3`/`Vec4`) or an API struct.
/// Rejects layouts above [`abi::MAX_VALUE_LANES`] before expansion.
pub fn value_layout_of(api: &ApiIndex, name: &str) -> Result<Option<ValueLayout>, String> {
    match name {
        "Vec2" => return Ok(Some(ValueLayout::vec2())),
        "Vec3" => return Ok(Some(ValueLayout::vec3())),
        "Vec4" => return Ok(Some(ValueLayout::vec4())),
        _ => {}
    }
    api.struct_type(name).map(value_layout_of_desc).transpose()
}

/// Builds the full value layout table for `api`: synthetic `Vec2`, `Vec3` and `Vec4` first, then
/// every struct in `api.types`. Rejects collisions with the synthetic vector names and layouts
/// exceeding [`abi::MAX_VALUE_LANES`] before expansion.
pub fn value_layouts_of(api: &ApiIndex) -> Result<Vec<ValueLayout>, String> {
    let mut out = Vec::with_capacity(api.types.len().saturating_add(3));
    out.extend(synthetic_value_layouts());
    for desc in &api.types {
        if matches!(desc.name.as_str(), "Vec2" | "Vec3" | "Vec4") {
            return Err(format!("struct `{}` conflicts with built-in vector layout `{}`", desc.name, desc.name));
        }
        out.push(value_layout_of_desc(desc)?);
    }
    Ok(out)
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

/// Canonical wire struct name for a vector of `n` (`2..=4`) `f64` coordinates.
pub fn wire_vec_name(n: u8) -> Option<&'static str> {
    match n {
        2 => Some("BukeVec2"),
        3 => Some("BukeVec3"),
        4 => Some("BukeVec4"),
        _ => None,
    }
}

/// Vector arity (`2..=4`) when `name` is one of `BukeVec2`, `BukeVec3`, `BukeVec4`.
pub fn wire_vec_arity(name: &str) -> Option<u8> {
    match name {
        "BukeVec2" => Some(2),
        "BukeVec3" => Some(3),
        "BukeVec4" => Some(4),
        _ => None,
    }
}

/// Canonical `repr(C)` wire descriptor for `BukeVec2`, `BukeVec3` or `BukeVec4` (`f64` fields).
pub fn wire_vec_desc(n: u8, owner: &str) -> Result<StructDesc, String> {
    let name = wire_vec_name(n).ok_or_else(|| format!("invalid vector arity {n}"))?;
    let axes = ["x", "y", "z", "w"];
    let fields: Vec<(String, Prim, u32, String)> =
        axes.iter().take(usize::from(n)).map(|ax| ((*ax).to_string(), Prim::F64, 1, String::new())).collect();
    StructDesc::repr_c(name, owner, format!("Wire representation of `Vec{n}` (`f64` coordinates)."), &fields)
}

/// Whether `a` and `b` have identical binary layout (size, alignment, fields, types, counts, offsets).
pub fn same_struct_layout(a: &StructDesc, b: &StructDesc) -> bool {
    a.size == b.size
        && a.align == b.align
        && a.fields.len() == b.fields.len()
        && a.fields.iter().zip(&b.fields).all(|(x, y)| x.name == y.name && x.ty == y.ty && x.count == y.count && x.offset == y.offset)
}

/// Returns the vector arity (`2..=4`) when `desc` is a non-component canonical wire vector struct.
pub fn is_canonical_wire_vec(desc: &StructDesc) -> Option<u8> {
    let n = wire_vec_arity(&desc.name)?;
    if desc.component.is_some() {
        return None;
    }
    let want = wire_vec_desc(n, "").ok()?;
    same_struct_layout(desc, &want).then_some(n)
}

/// Result shape of a physical section 13 function using a trailing `__buke_out_*` parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutResultKind {
    /// Trailing `__buke_out_str: bytes -> i64`.
    Str,
    /// Trailing `__buke_out_bytes: bytes -> i64`.
    Bytes,
    /// Trailing `__buke_out_struct: &Name -> ()`.
    Struct(String),
    /// Trailing `__buke_out_struct: &BukeVecN -> ()` (canonical wire vector).
    Vec(u8),
}

/// Logical signature reconstructed from a physical section 13 function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogicalProvideSig {
    /// Visible parameters (excludes any recognized trailing `__buke_out_*` parameter).
    pub params: Vec<Param>,
    /// Recognized hidden output-buffer result, if the full parameter/result shape matches.
    pub hidden_out: Option<OutResultKind>,
}

/// Reconstructs the logical signature of `f`, recognizing trailing `__buke_out_str`,
/// `__buke_out_bytes` and `__buke_out_struct` only when the full parameter/result shape matches
/// and no earlier parameter uses the reserved `__buke_out_` prefix.
pub fn logical_provide_sig(api: &ApiIndex, f: &HostFn) -> LogicalProvideSig {
    let fallback = || LogicalProvideSig { params: f.params.clone(), hidden_out: None };
    if f.namespace.starts_with("engine.") || f.namespace == "buke" {
        return fallback();
    }
    let Some((last, prefix)) = f.params.split_last() else {
        return fallback();
    };
    if prefix.iter().any(|p| p.name.starts_with(AbiTy::OUT_PREFIX)) {
        return fallback();
    }
    let kind = match (last.name.as_str(), &last.ty, f.results.as_slice()) {
        (AbiTy::OUT_STR, ApiType::Bytes, [r]) if r.ty == ApiType::I64 => OutResultKind::Str,
        (AbiTy::OUT_BYTES, ApiType::Bytes, [r]) if r.ty == ApiType::I64 => OutResultKind::Bytes,
        (AbiTy::OUT_STRUCT, ApiType::Struct(name), []) => {
            let Some(desc) = api.struct_type(name) else {
                return fallback();
            };
            match is_canonical_wire_vec(desc) {
                Some(n) => OutResultKind::Vec(n),
                None => OutResultKind::Struct(name.clone()),
            }
        }
        _ => return fallback(),
    };
    LogicalProvideSig { params: prefix.to_vec(), hidden_out: Some(kind) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::{ValueFieldKind, ValueKind};
    use efevm::FieldDesc;
    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    #[test]
    fn value_layout_matches_struct_layout_and_includes_vecs() {
        let mut t = StructDesc::new("Transform", 20, 4)
            .field(FieldDesc::new("position", 0, Prim::F32, 2))
            .field(FieldDesc::new("rotation", 8, Prim::F32, 1))
            .field(FieldDesc::new("scale", 12, Prim::F32, 2));
        t.component = Some(7);
        let mut mixed = StructDesc::new("Padded", 24, 8)
            .field(FieldDesc::new("tag", 0, Prim::U8, 1))
            .field(FieldDesc::new("arr", 4, Prim::I32, 2))
            .field(FieldDesc::new("id", 16, Prim::Entity, 1));
        mixed.component = Some(9);
        let mut api = ApiIndex::default();
        api.types.push(t.clone());
        api.types.push(mixed.clone());

        let layouts = value_layouts_of(&api).unwrap();
        assert_eq!(layouts.len(), 5);
        assert_eq!(layouts[0].kind, ValueKind::Vec2);
        assert_eq!(layouts[1].kind, ValueKind::Vec3);
        assert_eq!(layouts[2].kind, ValueKind::Vec4);
        assert_eq!(layouts[3].name, "Transform");
        assert_eq!(layouts[3].component, Some(7));
        assert_eq!(layouts[3].fields[0].kind, ValueFieldKind::Vec(2));
        assert_eq!(layouts[3].fields[1].kind, ValueFieldKind::Scalar);
        assert_eq!(layouts[3].elems.len(), 5);
        assert!(!layouts[3].padded);

        assert_eq!(layouts[4].name, "Padded");
        assert!(layouts[4].padded);
        assert_eq!(layouts[4].fields[1].kind, ValueFieldKind::Opaque);
        assert_eq!(layouts[4].fields[1].first, 1);
        assert_eq!(layouts[4].fields[1].count, 2);
        assert_eq!(layouts[4].elems[2].offset, 8);
        assert_eq!(layouts[4].elems[3].prim, Prim::Entity);

        assert_eq!(value_layout_of(&api, "Vec2").unwrap().unwrap(), ValueLayout::vec2());
        assert_eq!(value_layout_of(&api, "Transform").unwrap().unwrap(), layouts[3]);
        assert_eq!(value_layout_of(&api, "Missing").unwrap(), None);

        let sl = StructLayout::of(&mixed);
        assert_eq!(sl.elems.len(), layouts[4].elems.len());
        assert_eq!(sl.padded, layouts[4].padded);
        for (se, ve) in sl.elems.iter().zip(layouts[4].elems.iter()) {
            assert_eq!((se.prim, se.offset), (ve.prim, ve.offset));
        }
    }

    #[test]
    fn value_layout_rejects_over_1024_lanes_before_expansion() {
        let ok = StructDesc::new("MaxLanes", 1024, 1).field(FieldDesc::new("b", 0, Prim::U8, abi::MAX_VALUE_LANES));
        assert_eq!(value_layout_of_desc(&ok).unwrap().elems.len(), abi::MAX_VALUE_LANES as usize);

        let over = StructDesc::new("TooMany", 1025, 1).field(FieldDesc::new("b", 0, Prim::U8, abi::MAX_VALUE_LANES + 1));
        assert!(value_layout_of_desc(&over).unwrap_err().contains("1024"));

        // Huge `count` must fail immediately via checked addition without allocating.
        let overflow =
            StructDesc::new("Huge", 0, 1).field(FieldDesc::new("a", 0, Prim::U8, u32::MAX)).field(FieldDesc::new("b", 0, Prim::U8, 2));
        assert!(value_layout_of_desc(&overflow).unwrap_err().contains("1024"));

        let mut api = ApiIndex::default();
        api.types.push(over);
        assert!(value_layouts_of(&api).unwrap_err().contains("1024"));
    }

    #[test]
    fn value_layout_rejects_invalid_desc_and_vec_collision() {
        let bad = StructDesc::new("Bad", 4, 4).field(FieldDesc::new("x", 0, Prim::F32, 0));
        assert!(value_layout_of_desc(&bad).unwrap_err().contains("count 0"));

        let mut api = ApiIndex::default();
        api.types.push(StructDesc::new("Vec2", 8, 4).field(FieldDesc::new("x", 0, Prim::F32, 2)));
        assert!(value_layouts_of(&api).unwrap_err().contains("conflicts with built-in vector layout"));
    }
}
