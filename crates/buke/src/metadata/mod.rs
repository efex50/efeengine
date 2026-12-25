//! Compiler metadata shared across the compiler, runtime, packaging and debugger.
//!
//! This module sits below the checker and code generator in the crate DAG (it depends only on
//! `abi`, `num` and `efevm`). IDs are module- or REPL-session-local `u32` newtypes.
//!
//! Binary encoding uses the versioned `BKRM` envelope (see [`codec`]): v1 carries only
//! [`RootMaps`], while v2 adds the symbol, value-layout, call-target and class descriptor tables
//! plus an optional 32-byte module digest computed by packaging/loading adapters.

pub mod codec;
mod validate;

#[cfg(test)]
mod tests;

pub use codec::{DecodedMeta, META_MAGIC, META_VERSION_V1, META_VERSION_V2, decode, encode_v2};
pub use validate::{missing_required_meta_import, validate_decoded_for_module, validate_for_module, validate_roots_for_module};

use crate::abi::RootMaps;
use efevm::{Prim, StructDesc};

/// Interned symbol index (local to one module or REPL session).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymbolId(pub u32);

/// Value layout index (local to one module or REPL session).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LayoutId(pub u32);

/// Class descriptor index (local to one module or REPL session).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClassId(pub u32);

/// Dynamic call table target index (local to one module or REPL session).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TargetId(pub u32);

/// Complete runtime metadata carried alongside a compiled module or REPL unit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeMeta {
    pub roots: RootMaps,
    pub symbols: Vec<String>,
    pub layouts: Vec<ValueLayout>,
    pub classes: Vec<ClassDesc>,
    pub targets: Vec<CallTarget>,
}

impl RuntimeMeta {
    /// Encodes this metadata as a `BKRM` v2 envelope with an optional 32-byte module digest.
    pub fn encode_v2(&self, module_digest: Option<[u8; 32]>) -> Vec<u8> {
        codec::encode_v2(self, module_digest)
    }

    /// Validates all internal bounds, invariants, IDs and class ancestry.
    pub fn validate(&self) -> Result<(), String> {
        validate::validate_meta(self)
    }

    /// Validates all internal invariants and binds roots and dynamic call targets to `module`.
    pub fn validate_for_module(&self, module: &efevm::Module) -> Result<(), String> {
        validate::validate_for_module(self, module)
    }
}

/// Kind of a [`ValueLayout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Struct,
    Vec2,
    Vec3,
    Vec4,
}

/// Kind of one field inside a [`ValueLayout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueFieldKind {
    Scalar,
    /// An `f32` array with 2 (`Vec2`), 3 or 4 elements.
    Vec(u8),
    /// Any other array: lanes are preserved across copy/writeback, with no direct Buke access.
    Opaque,
}

/// One field of a [`ValueLayout`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueFieldDesc {
    pub name: String,
    pub prim: Prim,
    pub count: u32,
    pub offset: u32,
    /// Index of the field's first scalar element lane.
    pub first: u32,
    pub kind: ValueFieldKind,
}

/// One scalar element lane of a [`ValueLayout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValueElemDesc {
    pub prim: Prim,
    pub offset: u32,
}

/// Byte and lane layout of a boxed struct or vector value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueLayout {
    pub name: String,
    pub kind: ValueKind,
    pub fields: Vec<ValueFieldDesc>,
    pub elems: Vec<ValueElemDesc>,
    pub size: u32,
    pub align: u32,
    pub component: Option<u32>,
    /// True when element spans do not cover every byte of `size`.
    pub padded: bool,
}

impl ValueLayout {
    /// Synthetic layout for `Vec2` (`f32 x, y`).
    pub fn vec2() -> ValueLayout {
        synthetic_vec("Vec2", ValueKind::Vec2, &["x", "y"])
    }

    /// Synthetic layout for `Vec3` (`f32 x, y, z`).
    pub fn vec3() -> ValueLayout {
        synthetic_vec("Vec3", ValueKind::Vec3, &["x", "y", "z"])
    }

    /// Synthetic layout for `Vec4` (`f32 x, y, z, w`).
    pub fn vec4() -> ValueLayout {
        synthetic_vec("Vec4", ValueKind::Vec4, &["x", "y", "z", "w"])
    }

    /// Synthetic layouts for `Vec2`, `Vec3` and `Vec4`, in that order.
    pub fn synthetic_vecs() -> [ValueLayout; 3] {
        [ValueLayout::vec2(), ValueLayout::vec3(), ValueLayout::vec4()]
    }

    /// Builds a [`ValueLayout`] from an engine [`StructDesc`] using the same field and element
    /// rules as `structs::StructLayout::of`.
    pub fn from_struct_desc(desc: &StructDesc) -> ValueLayout {
        let mut fields = Vec::with_capacity(desc.fields.len());
        let mut elems = Vec::new();
        let mut covered = 0u32;
        for f in &desc.fields {
            let kind = match (f.count, f.ty) {
                (1, _) => ValueFieldKind::Scalar,
                (2..=4, Prim::F32) => ValueFieldKind::Vec(crate::num::u8_of(f.count)),
                _ => ValueFieldKind::Opaque,
            };
            let first = crate::num::u32_of(elems.len());
            fields.push(ValueFieldDesc { name: f.name.clone(), prim: f.ty, count: f.count, offset: f.offset, first, kind });
            for k in 0..f.count {
                elems.push(ValueElemDesc { prim: f.ty, offset: f.offset.saturating_add(k.saturating_mul(f.ty.size())) });
            }
            covered = covered.saturating_add(f.size());
        }
        ValueLayout {
            name: desc.name.clone(),
            kind: ValueKind::Struct,
            fields,
            elems,
            size: desc.size,
            align: desc.align,
            component: desc.component,
            padded: covered < desc.size,
        }
    }
}

fn synthetic_vec(name: &str, kind: ValueKind, names: &[&str]) -> ValueLayout {
    let mut fields = Vec::with_capacity(names.len());
    let mut elems = Vec::with_capacity(names.len());
    for (i, fname) in names.iter().enumerate() {
        let first = crate::num::u32_of(i);
        let offset = first.saturating_mul(Prim::F32.size());
        fields.push(ValueFieldDesc { name: (*fname).to_string(), prim: Prim::F32, count: 1, offset, first, kind: ValueFieldKind::Scalar });
        elems.push(ValueElemDesc { prim: Prim::F32, offset });
    }
    let size = crate::num::u32_of(names.len()).saturating_mul(Prim::F32.size());
    ValueLayout { name: name.to_string(), kind, fields, elems, size, align: Prim::F32.size(), component: None, padded: false }
}

/// Kind of a [`ClassDesc`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassKind {
    Plain,
    Script,
}

/// Runtime type tag carried by class field descriptors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeType {
    Any,
    Null,
    Bool,
    Int,
    Float,
    Str,
    Bytes,
    List,
    Dict,
    Entity,
    Callable,
    Value(LayoutId),
    OptValue(LayoutId),
    Class(ClassId),
}

/// Flattened descriptor of one plain or `@script` class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassDesc {
    pub name: SymbolId,
    pub parent: Option<ClassId>,
    pub kind: ClassKind,
    pub fields: Vec<FieldDesc>,
    pub methods: Vec<MethodDesc>,
    pub constructor: TargetId,
}

/// One flattened field entry of a [`ClassDesc`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDesc {
    pub name: SymbolId,
    pub ty: RuntimeType,
    pub slot: u32,
}

/// One flattened virtual method entry of a [`ClassDesc`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MethodDesc {
    pub name: SymbolId,
    pub slot: u32,
    pub target: TargetId,
    pub declaring_class: ClassId,
}

/// Kind of implicit context passed to a dynamic call trampoline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextKind {
    None,
    Closure,
    Receiver,
}

/// One entry in the dynamic call table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallTarget {
    /// Absolute function index of the generated `$dyn` trampoline.
    pub function: u32,
    pub min_args: u16,
    pub max_args: u16,
    pub context: ContextKind,
    pub captures: u16,
}

/// Source-local debugging metadata kept in memory for `run` and `debug`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DebugInfo {
    pub functions: Vec<DebugFunction>,
    pub globals: Vec<DebugGlobal>,
}

/// Debugging metadata for one compiled function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugFunction {
    pub func: u32,
    pub name: String,
    pub synthetic: bool,
    pub locals: Vec<DebugLocal>,
    pub stmt_pcs: Vec<u32>,
}

/// Debugging metadata for one module global.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugGlobal {
    pub index: u32,
    pub name: String,
    pub ty: DebugType,
}

/// Lexical live range and storage location of one local variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugLocal {
    pub name: String,
    pub ty: DebugType,
    pub start_pc: u32,
    pub end_pc: u32,
    pub location: DebugLocation,
}

/// Static type tag recorded for debugger formatting of raw and boxed values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugType {
    Any,
    Null,
    Bool,
    Int,
    Float,
    Str,
    Bytes,
    List,
    Dict,
    Entity,
    Callable,
    Vec(u8),
    Struct(LayoutId),
    OptStruct(LayoutId),
    Class(ClassId),
}

/// Register, capture or global location of a [`DebugLocal`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugLocation {
    Any(u16),
    Raw(u16),
    Vector { first: u16, count: u8 },
    Struct { first: u16, layout: LayoutId, flag: Option<u16> },
    Cell(u16),
    Capture { env: u16, index: u16, by_cell: bool },
    Global(u32),
}
