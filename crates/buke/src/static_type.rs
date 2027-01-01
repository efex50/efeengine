//! The static types of Büke, below both the checker and the struct layouts.

use crate::metadata::ClassId;
use std::fmt;

/// A static type. `Void` only appears as the type of a call that returns nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Any,
    Null,
    Void,
    Int,
    Float,
    Bool,
    Str,
    Bytes,
    Entity,
    Vec2,
    /// `Vec3` (3) or `Vec4` (4): an `f32` array field of an engine struct.
    VecN(u8),
    /// An engine struct or component by name (a value type: SROA'd into raw registers).
    Struct(String),
    /// A struct that may be absent (the result of `world.get`): the registers plus a hidden
    /// "present" flag.
    OptStruct(String),
    List(Box<Type>),
    Dict(Box<Type>, Box<Type>),
    /// A plain class instance (heap handle, reference semantics).
    Class(ClassId),
    /// A dynamic callable value (function reference, closure or bound method).
    Callable,
}

impl Type {
    pub fn is_numeric(&self) -> bool {
        matches!(self, Type::Int | Type::Float)
    }

    /// Value types that live only in typed locals (raw registers): `Vec2`, `Vec3`/`Vec4`,
    /// structs and optional structs.
    pub fn is_value(&self) -> bool {
        matches!(self, Type::Vec2 | Type::VecN(_) | Type::Struct(_) | Type::OptStruct(_))
    }

    /// Strings, bytes, lists, dicts and class instances: an `Any`-class register holding a heap handle.
    pub fn is_handle(&self) -> bool {
        matches!(self, Type::Str | Type::Bytes | Type::List(_) | Type::Dict(..) | Type::Class(_) | Type::Callable)
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Any => f.write_str("Any"),
            Type::Null => f.write_str("null"),
            Type::Void => f.write_str("no value"),
            Type::Int => f.write_str("int"),
            Type::Float => f.write_str("float"),
            Type::Bool => f.write_str("bool"),
            Type::Str => f.write_str("str"),
            Type::Bytes => f.write_str("bytes"),
            Type::Entity => f.write_str("Entity"),
            Type::Vec2 => f.write_str("Vec2"),
            Type::VecN(n) => write!(f, "Vec{n}"),
            Type::Struct(n) => f.write_str(n),
            Type::OptStruct(n) => write!(f, "{n}?"),
            Type::List(t) if **t == Type::Any => f.write_str("List"),
            Type::List(t) => write!(f, "List[{t}]"),
            Type::Dict(k, v) if **k == Type::Any && **v == Type::Any => f.write_str("Dict"),
            Type::Dict(k, v) => write!(f, "Dict[{k}, {v}]"),
            Type::Class(id) => write!(f, "class#{}", id.0),
            Type::Callable => f.write_str("Callable"),
        }
    }
}
