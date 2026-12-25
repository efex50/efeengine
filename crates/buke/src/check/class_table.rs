//! Resolved class table and descriptor types produced by `check::classes` and consumed by codegen.

use super::{ParamInfo, Type};
use crate::diag::Span;
use crate::metadata::{ClassId, ClassKind, SymbolId, TargetId};
use std::collections::HashMap;

/// Resolved table of all plain and `@script` classes in a program or REPL session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClassTable {
    pub symbols: Vec<String>,
    pub classes: Vec<ResolvedClass>,
    /// Plain classes visible as types, bases, constructors and `is T` targets.
    pub by_name: HashMap<String, ClassId>,
    /// `@script` classes (sealed, never visible as types, bases, constructors or `is T` targets).
    pub script_by_name: HashMap<String, ClassId>,
    /// Valid classes ordered with every parent strictly before its children.
    pub topo_order: Vec<ClassId>,
    /// Reserved `TargetId`s in allocation order (constructors, own `init`, declared/overriding methods).
    pub targets: Vec<ClassTarget>,
    symbol_map: HashMap<String, SymbolId>,
}

impl ClassTable {
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    pub fn get(&self, id: ClassId) -> Option<&ResolvedClass> {
        self.classes.get(crate::num::usize_of(id.0))
    }

    pub fn id_of(&self, name: &str) -> Option<ClassId> {
        self.by_name.get(name).copied()
    }

    pub fn script_id(&self, name: &str) -> Option<ClassId> {
        self.script_by_name.get(name).copied()
    }

    pub fn is_script(&self, id: ClassId) -> bool {
        self.get(id).is_some_and(|c| c.kind == ClassKind::Script)
    }

    /// True if any class in this table directly inherits from `id`.
    pub fn has_subclass(&self, id: ClassId) -> bool {
        self.classes.iter().any(|c| c.parent == Some(id))
    }

    pub fn symbol_id(&self, name: &str) -> Option<SymbolId> {
        self.symbol_map.get(name).copied()
    }

    pub fn symbol_name(&self, id: SymbolId) -> Option<&str> {
        self.symbols.get(crate::num::usize_of(id.0)).map(String::as_str)
    }

    /// Interns `name` in the table's deterministic symbol pool.
    pub fn intern(&mut self, name: &str) -> SymbolId {
        if let Some(&id) = self.symbol_map.get(name) {
            return id;
        }
        let id = SymbolId(crate::num::u32_of(self.symbols.len()));
        self.symbols.push(name.to_string());
        self.symbol_map.insert(name.to_string(), id);
        id
    }

    pub fn field(&self, cid: ClassId, name: &str) -> Option<&ResolvedField> {
        self.get(cid)?.fields.iter().find(|f| f.name == name)
    }

    pub fn method(&self, cid: ClassId, name: &str) -> Option<&ResolvedMethod> {
        self.get(cid)?.methods.iter().find(|m| m.name == name)
    }

    /// True iff `sub == sup` or `sup` is an ancestor of `sub`. Bounded iteratively so a malformed
    /// table can never loop forever.
    pub fn is_subclass(&self, sub: ClassId, sup: ClassId) -> bool {
        let mut cur = Some(sub);
        let mut steps = 0usize;
        while let Some(cid) = cur {
            if cid == sup {
                return true;
            }
            steps = steps.saturating_add(1);
            if steps > crate::class::plain::MAX_INHERITANCE_DEPTH.saturating_add(1) {
                return false;
            }
            cur = self.get(cid).and_then(|c| c.parent);
        }
        false
    }

    pub(super) fn alloc_target(&mut self, target: ClassTarget) -> TargetId {
        let id = TargetId(crate::num::u32_of(self.targets.len()));
        self.targets.push(target);
        id
    }
}

/// One reserved callable target belonging to a plain or `@script` class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClassTarget {
    Ctor { class: ClassId, mangled: String },
    Init { class: ClassId, mangled: String },
    Method { class: ClassId, method: String, mangled: String, slot: u32 },
}

/// Flattened descriptor of one plain or `@script` class.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedClass {
    pub id: ClassId,
    pub kind: ClassKind,
    pub name: String,
    pub name_id: SymbolId,
    pub parent: Option<ClassId>,
    pub depth: usize,
    /// Index into `Checked::program.stmts` (`usize::MAX` for classes carried from an earlier REPL input).
    pub stmt: usize,
    pub span: Span,
    pub name_span: Span,
    pub constructor: TargetId,
    pub constructor_name: String,
    /// Effective initializer (own or inherited), if any class in the hierarchy defines `init`.
    pub init: Option<ResolvedInit>,
    /// Flattened fields in slot order (`fields[i].slot == i as u32`).
    pub fields: Vec<ResolvedField>,
    /// Flattened virtual methods in slot order (`methods[i].slot == i as u32`).
    pub methods: Vec<ResolvedMethod>,
}

/// Effective `init` entry for a plain class.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedInit {
    pub declaring_class: ClassId,
    pub has_own_init: bool,
    /// Index into `declaring_class`'s `ClassDecl::methods`.
    pub method_index: usize,
    pub target: TargetId,
    pub mangled: String,
    pub params: Vec<ParamInfo>,
    pub locals: Vec<super::LocalInfo>,
    pub span: Span,
    pub calls_super_init: bool,
}

/// One flattened field entry of a [`ResolvedClass`].
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedField {
    pub name: String,
    pub name_id: SymbolId,
    pub slot: u32,
    pub declaring_class: ClassId,
    /// Index into `declaring_class`'s `ClassDecl::fields`.
    pub decl_index: usize,
    pub ty: Type,
    pub has_init: bool,
    pub infer: bool,
    pub span: Span,
}

/// One flattened virtual method entry of a [`ResolvedClass`].
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedMethod {
    pub name: String,
    pub name_id: SymbolId,
    pub slot: u32,
    pub declaring_class: ClassId,
    /// Index into `declaring_class`'s `ClassDecl::methods`.
    pub method_index: usize,
    pub target: TargetId,
    pub mangled: String,
    pub params: Vec<ParamInfo>,
    pub locals: Vec<super::LocalInfo>,
    pub ret: Type,
    pub ret_declared: bool,
    pub span: Span,
}

/// Resolved lexical target of a `super.method(...)` or `super.init(...)` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuperTarget {
    pub caller_class: ClassId,
    pub parent_class: ClassId,
    pub declaring_class: ClassId,
    /// `None` for `super.init(...)`; `Some(slot)` for virtual methods.
    pub slot: Option<u32>,
    pub target: TargetId,
    pub mangled: String,
}

/// Resolved operand type of an `x is T` / `x is not T` type test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeTestTarget {
    Any,
    Int,
    Float,
    Bool,
    Str,
    Bytes,
    Entity,
    Vec2,
    VecN(u8),
    List,
    Dict,
    Callable,
    Struct(String),
    Class(ClassId),
}
