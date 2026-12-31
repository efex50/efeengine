//! Formatting and read-only lookup helpers on [`SemanticIndex`].

use super::*;
use crate::ast::AbiTy;
use crate::check::{Builtin, Method, Type, TypeTestTarget};
use crate::structs;
use efevm::{ApiIndex, ApiType, HostFn};

/// Static specification of a built-in value method (or safe `Any` operation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemberSpec {
    pub name: &'static str,
    pub params: &'static [&'static str],
    pub ret: &'static str,
    pub doc: &'static str,
}

const STR_MEMBERS: &[MemberSpec] = &[
    MemberSpec { name: "is_empty", params: &[], ret: "bool", doc: "True when the string has length 0." },
    MemberSpec { name: "len", params: &[], ret: "int", doc: "Length in UTF-8 characters." },
];

const BYTES_MEMBERS: &[MemberSpec] = &[
    MemberSpec { name: "is_empty", params: &[], ret: "bool", doc: "True when the byte buffer is empty." },
    MemberSpec { name: "len", params: &[], ret: "int", doc: "Length in bytes." },
];

const LIST_MEMBERS: &[MemberSpec] = &[
    MemberSpec { name: "copy", params: &[], ret: "List", doc: "Shallow copy of the list." },
    MemberSpec { name: "is_empty", params: &[], ret: "bool", doc: "True when the list has no elements." },
    MemberSpec { name: "len", params: &[], ret: "int", doc: "Number of elements." },
    MemberSpec { name: "pop", params: &["index = -1"], ret: "Any", doc: "Removes and returns an element." },
    MemberSpec { name: "push", params: &["value"], ret: "", doc: "Appends an element to the end." },
    MemberSpec { name: "remove", params: &["value"], ret: "", doc: "Removes the first matching element." },
    MemberSpec { name: "sort", params: &["key = null"], ret: "", doc: "Stable in-place merge sort." },
];

const DICT_MEMBERS: &[MemberSpec] = &[
    MemberSpec { name: "get", params: &["key", "default = null"], ret: "Any", doc: "Value for `key`, or `default`." },
    MemberSpec { name: "has", params: &["key"], ret: "bool", doc: "True when `key` is present." },
    MemberSpec { name: "is_empty", params: &[], ret: "bool", doc: "True when the dict has no entries." },
    MemberSpec { name: "keys", params: &[], ret: "List", doc: "Keys in insertion order." },
    MemberSpec { name: "len", params: &[], ret: "int", doc: "Number of entries." },
    MemberSpec { name: "remove", params: &["key"], ret: "bool", doc: "Removes `key` if present." },
];

const VEC2_MEMBERS: &[MemberSpec] = &[
    MemberSpec { name: "dot", params: &["other: Vec2"], ret: "float", doc: "Dot product." },
    MemberSpec { name: "length", params: &[], ret: "float", doc: "Euclidean length." },
    MemberSpec { name: "normalized", params: &[], ret: "Vec2", doc: "Unit vector (zero-safe)." },
];

/// Only the dynamic operations accepted by `check::call::call_method` on `Any`.
const ANY_MEMBERS: &[MemberSpec] = &[
    MemberSpec { name: "copy", params: &[], ret: "Any", doc: "Copies a list (runtime-checked)." },
    MemberSpec { name: "get", params: &["key", "default = null"], ret: "Any", doc: "Dict lookup (runtime-checked)." },
    MemberSpec { name: "has", params: &["key"], ret: "bool", doc: "Dict membership test (runtime-checked)." },
    MemberSpec { name: "is_empty", params: &[], ret: "bool", doc: "Empty check on list, dict, str or bytes (runtime-checked)." },
    MemberSpec { name: "keys", params: &[], ret: "List", doc: "Dict keys (runtime-checked)." },
    MemberSpec { name: "len", params: &[], ret: "int", doc: "Length of list, dict, str or bytes (runtime-checked)." },
    MemberSpec { name: "pop", params: &["index = -1"], ret: "Any", doc: "Pops from a list (runtime-checked)." },
    MemberSpec { name: "push", params: &["value"], ret: "", doc: "Appends to a list (runtime-checked)." },
    MemberSpec { name: "sort", params: &["key = null"], ret: "", doc: "Sorts a list in place (runtime-checked)." },
];

/// Returns the known built-in member operations for `ty` (mirrors `check::call`).
pub fn member_specs(ty: &Type) -> &'static [MemberSpec] {
    match ty {
        Type::Str => STR_MEMBERS,
        Type::Bytes => BYTES_MEMBERS,
        Type::List(_) => LIST_MEMBERS,
        Type::Dict(..) => DICT_MEMBERS,
        Type::Vec2 => VEC2_MEMBERS,
        Type::Any => ANY_MEMBERS,
        Type::Null
        | Type::Void
        | Type::Int
        | Type::Float
        | Type::Bool
        | Type::Entity
        | Type::VecN(_)
        | Type::Struct(_)
        | Type::OptStruct(_)
        | Type::Class(_)
        | Type::Callable => &[],
    }
}

/// Returns the coordinate field names of a vector type.
pub fn vec_components(ty: &Type) -> &'static [&'static str] {
    match ty {
        Type::Vec2 => &["x", "y"],
        Type::VecN(3) => &["x", "y", "z"],
        Type::VecN(4) => &["x", "y", "z", "w"],
        Type::Any
        | Type::Null
        | Type::Void
        | Type::Int
        | Type::Float
        | Type::Bool
        | Type::Str
        | Type::Bytes
        | Type::Entity
        | Type::VecN(_)
        | Type::Struct(_)
        | Type::OptStruct(_)
        | Type::List(_)
        | Type::Dict(..)
        | Type::Class(_)
        | Type::Callable => &[],
    }
}

/// Formats a cross-module ABI type using Büke's logical spelling.
pub fn format_abi_ty(ty: &AbiTy) -> String {
    match ty {
        AbiTy::I64 => "i64".into(),
        AbiTy::I32 => "i32".into(),
        AbiTy::U32 => "u32".into(),
        AbiTy::F64 => "f64".into(),
        AbiTy::F32 => "f32".into(),
        AbiTy::Bool => "bool".into(),
        AbiTy::Entity => "Entity".into(),
        AbiTy::Str => "str".into(),
        AbiTy::Bytes => "bytes".into(),
        AbiTy::Struct(s) => s.clone(),
        AbiTy::Vec(n) => format!("Vec{n}"),
    }
}

/// Formats the logical parameter list and return type of a declared `@provide` function.
pub fn format_provide_sig(sig: &ProvideSig) -> (Vec<String>, String) {
    let params = sig.params.iter().map(|(n, t)| format!("{n}: {}", format_abi_ty(t))).collect();
    let ret = sig.ret.as_ref().map_or_else(String::new, format_abi_ty);
    (params, ret)
}

/// Formats an `efevm::ApiType` as a logical Büke type name (mapping canonical `BukeVecN` wire
/// structs back to `VecN`).
pub fn api_type_name(api: &ApiIndex, t: &ApiType) -> String {
    match t {
        ApiType::I32 | ApiType::I64 => "int".into(),
        ApiType::F32 | ApiType::F64 => "float".into(),
        ApiType::Bool => "bool".into(),
        ApiType::Entity => "Entity".into(),
        ApiType::Str => "str".into(),
        ApiType::Bytes => "bytes".into(),
        ApiType::Ptr => "ptr".into(),
        ApiType::Struct(n) => {
            if let Some(desc) = api.struct_type(n)
                && let Some(arity) = structs::is_canonical_wire_vec(desc)
            {
                return format!("Vec{arity}");
            }
            n.clone()
        }
    }
}

/// Returns `(params, ret, is_logical)` for a host function, hiding `__buke_out_*` provider
/// buffers and presenting logical binder signatures (`world.get`, `events.read`, ...).
pub fn format_host_logical_sig(api: &ApiIndex, f: &HostFn) -> (Vec<String>, String, bool) {
    if structs::is_binder(&f.namespace, &f.name) {
        let binder: Option<(&[&str], &str)> = match f.name.as_str() {
            "get" => Some((&["entity: Entity", "T"], "T?")),
            "set" | "insert" => Some((&["entity: Entity", "value: T"], "")),
            "remove" => Some((&["entity: Entity", "T"], "")),
            "has" => Some((&["entity: Entity", "T"], "bool")),
            "query" => Some((&["T", "..."], "List[Entity]")),
            "send" => Some((&["event"], "")),
            "count" => Some((&["T"], "int")),
            "read" => Some((&["T"], "List[T]")),
            _ => None,
        };
        if let Some((p, r)) = binder {
            return (p.iter().map(std::string::ToString::to_string).collect(), r.to_string(), true);
        }
    }
    let lsig = structs::logical_provide_sig(api, f);
    let params = lsig.params.iter().map(|p| format!("{}: {}", p.name, api_type_name(api, &p.ty))).collect();
    if let Some(out) = lsig.hidden_out {
        let ret = match out {
            structs::OutResultKind::Str => "str".to_string(),
            structs::OutResultKind::Bytes => "bytes".to_string(),
            structs::OutResultKind::Struct(s) => s,
            structs::OutResultKind::Vec(n) => format!("Vec{n}"),
        };
        return (params, ret, true);
    }
    let results: Vec<String> = f.results.iter().map(|p| api_type_name(api, &p.ty)).collect();
    let uses_wire_vec = lsig.params.iter().any(|p| match &p.ty {
        ApiType::Struct(s) => api.struct_type(s).and_then(structs::is_canonical_wire_vec).is_some(),
        ApiType::I32
        | ApiType::I64
        | ApiType::F32
        | ApiType::F64
        | ApiType::Bool
        | ApiType::Entity
        | ApiType::Str
        | ApiType::Bytes
        | ApiType::Ptr => false,
    });
    (params, results.join(", "), uses_wire_vec)
}

/// Formats a [`Type`] without a class lookup table.
pub fn format_type(ty: &Type) -> String {
    match ty {
        Type::List(t) if **t == Type::Any => "List".into(),
        Type::List(t) => format!("List[{}]", format_type(t)),
        Type::Dict(k, v) if **k == Type::Any && **v == Type::Any => "Dict".into(),
        Type::Dict(k, v) => format!("Dict[{}, {}]", format_type(k), format_type(v)),
        Type::Any
        | Type::Null
        | Type::Void
        | Type::Int
        | Type::Float
        | Type::Bool
        | Type::Str
        | Type::Bytes
        | Type::Entity
        | Type::Vec2
        | Type::VecN(_)
        | Type::Struct(_)
        | Type::OptStruct(_)
        | Type::Class(_)
        | Type::Callable => ty.to_string(),
    }
}

/// Formats a [`Type`] resolving `Type::Class(id)` to its source name.
pub fn format_type_in(idx: &SemanticIndex, ty: &Type) -> String {
    match ty {
        Type::Class(cid) => idx.class(*cid).map_or_else(|| ty.to_string(), |c| c.name.clone()),
        Type::List(t) if **t == Type::Any => "List".into(),
        Type::List(t) => format!("List[{}]", format_type_in(idx, t)),
        Type::Dict(k, v) if **k == Type::Any && **v == Type::Any => "Dict".into(),
        Type::Dict(k, v) => format!("Dict[{}, {}]", format_type_in(idx, k), format_type_in(idx, v)),
        Type::Any
        | Type::Null
        | Type::Void
        | Type::Int
        | Type::Float
        | Type::Bool
        | Type::Str
        | Type::Bytes
        | Type::Entity
        | Type::Vec2
        | Type::VecN(_)
        | Type::Struct(_)
        | Type::OptStruct(_)
        | Type::Callable => ty.to_string(),
    }
}

/// Formats a [`TypeTestTarget`] resolving class targets to their source names.
pub fn format_type_test_in(idx: &SemanticIndex, tt: &TypeTestTarget) -> String {
    match tt {
        TypeTestTarget::Any => "Any".into(),
        TypeTestTarget::Int => "int".into(),
        TypeTestTarget::Float => "float".into(),
        TypeTestTarget::Bool => "bool".into(),
        TypeTestTarget::Str => "str".into(),
        TypeTestTarget::Bytes => "bytes".into(),
        TypeTestTarget::Entity => "Entity".into(),
        TypeTestTarget::Vec2 => "Vec2".into(),
        TypeTestTarget::VecN(n) => format!("Vec{n}"),
        TypeTestTarget::List => "List".into(),
        TypeTestTarget::Dict => "Dict".into(),
        TypeTestTarget::Callable => "Callable".into(),
        TypeTestTarget::Struct(s) => s.clone(),
        TypeTestTarget::Class(cid) => idx.class(*cid).map_or_else(|| format!("class#{}", cid.0), |c| c.name.clone()),
    }
}

impl SemanticIndex {
    pub fn decl(&self, id: DeclId) -> Option<&Decl> {
        self.decls.get(id.idx())
    }

    pub fn class(&self, id: ClassId) -> Option<&ClassInfo> {
        self.classes.get(crate::num::usize_of(id.0))
    }

    pub fn class_by_name(&self, name: &str) -> Option<&ClassInfo> {
        self.class_by_name.get(name).copied().and_then(|id| self.class(id))
    }

    pub fn script_by_name(&self, name: &str) -> Option<&ClassInfo> {
        self.script_by_name.get(name).copied().and_then(|id| self.class(id))
    }

    pub fn any_class_by_name(&self, name: &str) -> Option<&ClassInfo> {
        self.class_by_name(name).or_else(|| self.script_by_name(name))
    }

    pub fn class_member(&self, cid: ClassId, name: &str) -> Option<&MemberInfo> {
        let c = self.class(cid)?;
        c.fields.iter().chain(&c.methods).find(|m| m.name == name)
    }

    pub fn class_members(&self, cid: ClassId) -> Vec<&MemberInfo> {
        match self.class(cid) {
            Some(c) => c.fields.iter().chain(&c.methods).collect(),
            None => Vec::new(),
        }
    }

    /// Resolves `super.<name>` using the lexical parent recorded by the checker.
    pub fn super_member(&self, caller_class: ClassId, name: &str) -> Option<&MemberInfo> {
        let pid = self.class(caller_class)?.parent?;
        let parent = self.class(pid)?;
        if name == "init" {
            return parent.init.as_ref();
        }
        parent.methods.iter().find(|m| m.name == name)
    }

    /// Lists methods accessible via `super.` inside `caller_class` (including `init` inside `init`).
    pub fn super_members(&self, caller_class: ClassId, include_init: bool) -> Vec<&MemberInfo> {
        let Some(pid) = self.class(caller_class).and_then(|c| c.parent) else { return Vec::new() };
        let Some(parent) = self.class(pid) else { return Vec::new() };
        let mut out: Vec<&MemberInfo> = Vec::new();
        if include_init && let Some(init) = &parent.init {
            out.push(init);
        }
        out.extend(parent.methods.iter());
        out
    }

    pub fn module_decl(&self, name: &str) -> Option<&Decl> {
        self.module_decls.iter().filter_map(|&id| self.decl(id)).find(|d| d.name == name)
    }

    pub fn prelude_func(&self, name: &str) -> Option<&Decl> {
        self.prelude_decls.iter().filter_map(|&id| self.decl(id)).find(|d| d.name == name)
    }

    pub fn provide_sig(&self, name: &str) -> Option<&ProvideSig> {
        self.provides.get(name)
    }

    pub fn scope(&self, id: ScopeId) -> Option<&Scope> {
        self.scopes.get(id.idx())
    }

    /// Tightest lexical scope whose byte span contains `offset`.
    pub fn scope_at(&self, offset: usize) -> Option<ScopeId> {
        self.scopes
            .iter()
            .filter(|s| {
                let lo = crate::num::usize_of(s.span.lo);
                let hi = crate::num::usize_of(s.span.hi);
                lo <= offset && offset <= hi && s.span.line > 0
            })
            .min_by_key(|s| (s.span.hi.saturating_sub(s.span.lo), u32::MAX.saturating_sub(s.id.0)))
            .map(|s| s.id)
    }

    /// Fallback lexical scope containing 1-based `line1` (used for blank/incomplete lines).
    pub fn scope_at_line(&self, line1: u32) -> Option<ScopeId> {
        self.scopes
            .iter()
            .filter(|s| s.span.line > 0 && s.span.line <= line1 && line1 <= s.end_line)
            .min_by_key(|s| (s.end_line.saturating_sub(s.span.line), u32::MAX.saturating_sub(s.id.0)))
            .map(|s| s.id)
    }

    /// All declarations visible from `scope` (walking outward across closures), then module and
    /// prelude declarations. Inner bindings shadow outer ones by name.
    pub fn visible_decls(&self, scope: Option<ScopeId>) -> Vec<&Decl> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut cur = scope;
        let limit = self.scopes.len().saturating_add(1);
        for _ in 0..limit {
            let Some(sid) = cur else { break };
            let Some(s) = self.scope(sid) else { break };
            for &did in s.decls.iter().rev() {
                if let Some(d) = self.decl(did)
                    && seen.insert(d.name.as_str())
                {
                    out.push(d);
                }
            }
            cur = s.parent;
        }
        for &did in &self.module_decls {
            if let Some(d) = self.decl(did)
                && seen.insert(d.name.as_str())
            {
                out.push(d);
            }
        }
        for &did in &self.prelude_decls {
            if let Some(d) = self.decl(did)
                && seen.insert(d.name.as_str())
            {
                out.push(d);
            }
        }
        out
    }

    /// Resolves `name` lexically starting at `scope`, then module scope, then prelude.
    pub fn resolve_name(&self, name: &str, scope: Option<ScopeId>) -> Option<&Decl> {
        let mut cur = scope;
        let limit = self.scopes.len().saturating_add(1);
        for _ in 0..limit {
            let Some(sid) = cur else { break };
            let Some(s) = self.scope(sid) else { break };
            if let Some(d) = s.decls.iter().rev().filter_map(|&id| self.decl(id)).find(|d| d.name == name) {
                return Some(d);
            }
            cur = s.parent;
        }
        self.module_decl(name).or_else(|| self.prelude_func(name))
    }

    /// Returns the enclosing class for `scope`, if inside a class method, `init` or nested closure.
    pub fn enclosing_class(&self, scope: Option<ScopeId>) -> Option<ClassId> {
        let mut cur = scope;
        let limit = self.scopes.len().saturating_add(1);
        for _ in 0..limit {
            let Some(sid) = cur else { break };
            let Some(s) = self.scope(sid) else { break };
            if s.class.is_some() {
                return s.class;
            }
            cur = s.parent;
        }
        None
    }

    /// True if `scope` belongs to a method named `init` (or closure directly inside it).
    pub fn in_init_method(&self, scope: Option<ScopeId>) -> bool {
        let mut cur = scope;
        let limit = self.scopes.len().saturating_add(1);
        for _ in 0..limit {
            let Some(sid) = cur else { break };
            let Some(s) = self.scope(sid) else { break };
            if !s.is_closure
                && let Some(oid) = s.owner
                && let Some(d) = self.decl(oid)
                && d.kind == DeclKind::Method
            {
                return d.name == "init";
            }
            cur = s.parent;
        }
        false
    }

    /// Returns the active narrowed type of `decl_id` inside `scope` (walking outward).
    pub fn narrowed_type(&self, decl_id: DeclId, scope: Option<ScopeId>, offset: usize, line1: u32) -> Option<&Type> {
        let mut cur = scope;
        let limit = self.scopes.len().saturating_add(1);
        for _ in 0..limit {
            let Some(sid) = cur else { break };
            let Some(s) = self.scope(sid) else { break };
            if let Some(n) = s.narrowings.iter().rev().find(|n| {
                if n.decl != decl_id {
                    return false;
                }
                let lo = crate::num::usize_of(n.span.lo);
                let hi = crate::num::usize_of(n.span.hi);
                (lo <= offset && offset <= hi) || (n.span.line > 0 && n.span.line <= line1 && line1 <= s.end_line)
            }) {
                return Some(&n.ty);
            }
            cur = s.parent;
        }
        None
    }

    /// Tightest resolved reference whose span covers `offset`.
    pub fn reference_at(&self, offset: usize) -> Option<&Reference> {
        self.references
            .iter()
            .filter(|r| r.span.line > 0 && crate::num::usize_of(r.span.lo) <= offset && offset <= crate::num::usize_of(r.span.hi))
            .min_by_key(|r| {
                let len = r.span.hi.saturating_sub(r.span.lo);
                let priority = match &r.target {
                    RefTarget::Unresolved => 2u8,
                    RefTarget::Await(_) | RefTarget::TypeTest(_) => 1u8,
                    RefTarget::Decl(_)
                    | RefTarget::Capture { .. }
                    | RefTarget::ClassField { .. }
                    | RefTarget::ClassMethod { .. }
                    | RefTarget::BoundMethod { .. }
                    | RefTarget::SuperMethod { .. }
                    | RefTarget::ClassCtor { .. }
                    | RefTarget::Closure(..)
                    | RefTarget::PreludeFunc { .. }
                    | RefTarget::EngineFn { .. }
                    | RefTarget::Namespace(_)
                    | RefTarget::StructType(_)
                    | RefTarget::Builtin(_)
                    | RefTarget::Method(_)
                    | RefTarget::DynMethod { .. } => 0u8,
                };
                (len, priority)
            })
    }

    /// Declaration whose identifier span covers `offset`.
    pub fn decl_at(&self, offset: usize) -> Option<&Decl> {
        self.decls
            .iter()
            .filter(|d| !d.is_prelude && !d.is_synthetic && d.span.line > 0)
            .filter(|d| crate::num::usize_of(d.span.lo) <= offset && offset <= crate::num::usize_of(d.span.hi))
            .min_by_key(|d| d.span.hi.saturating_sub(d.span.lo))
    }

    /// Class and optional parent when `offset` is on a `super` keyword.
    pub fn super_at(&self, offset: usize) -> Option<(ClassId, Option<ClassId>)> {
        self.super_refs
            .iter()
            .find(|(sp, _, _)| sp.line > 0 && crate::num::usize_of(sp.lo) <= offset && offset <= crate::num::usize_of(sp.hi))
            .map(|(_, cid, pid)| (*cid, *pid))
    }

    /// Static type of the tightest expression covering `offset`.
    pub fn expr_type_at(&self, offset: usize) -> Option<&Type> {
        let (idx, _) = self
            .expr_spans
            .iter()
            .enumerate()
            .filter(|(_, sp)| sp.line > 0 && crate::num::usize_of(sp.lo) <= offset && offset <= crate::num::usize_of(sp.hi))
            .min_by_key(|(_, sp)| sp.hi.saturating_sub(sp.lo))?;
        self.expr_types.get(idx)
    }

    /// Formats a human-readable header line for a declaration.
    pub fn format_decl_header(&self, d: &Decl) -> String {
        if let Some(ps) = &d.provide_sig {
            let (params, ret) = format_provide_sig(ps);
            let r = if ret.is_empty() { String::new() } else { format!(" -> {ret}") };
            return format!("@provide func {}({}){r}", d.name, params.join(", "));
        }
        match d.kind {
            DeclKind::Func | DeclKind::LocalFunc | DeclKind::Method | DeclKind::PreludeFunc => {
                let side = if d.kind == DeclKind::Func {
                    d.side.map_or_else(String::new, |s| format!("@{} ", s.decorator_name()))
                } else {
                    String::new()
                };
                if let Some(sig) = &d.signature {
                    let r = if sig.ret_text.is_empty() { String::new() } else { format!(" -> {}", sig.ret_text) };
                    return format!("{side}func {}({}){r}", d.name, sig.param_labels_no_default().join(", "));
                }
                format!("{side}func {}()", d.name)
            }
            DeclKind::Lambda => {
                if let Some(sig) = &d.signature {
                    let r = if sig.ret_text.is_empty() { String::new() } else { format!(" -> {}", sig.ret_text) };
                    return format!("fn({}){r}", sig.param_labels_no_default().join(", "));
                }
                "fn()".into()
            }
            DeclKind::Class | DeclKind::ScriptClass => {
                let prefix = if d.kind == DeclKind::ScriptClass {
                    match d.side {
                        Some(s) => format!("@{} @script class ", s.decorator_name()),
                        None => "@script class ".to_string(),
                    }
                } else {
                    "class ".to_string()
                };
                let base = d
                    .class
                    .and_then(|cid| self.class(cid))
                    .and_then(|c| c.parent)
                    .and_then(|pid| self.class(pid))
                    .map_or_else(String::new, |p| format!("({})", p.name));
                format!("{prefix}{}{base}", d.name)
            }
            DeclKind::Component => format!("@component class {}", d.name),
            DeclKind::Event => format!("@event class {}", d.name),
            DeclKind::Provide => format!("@provide func {}()", d.name),
            DeclKind::Field | DeclKind::RecordField => {
                let ty = d.written_ty.clone().unwrap_or_else(|| format_type_in(self, &d.ty));
                format!("{}: {ty}", d.name)
            }
            DeclKind::Var | DeclKind::Param | DeclKind::SelfParam => {
                let ty = format_type_in(self, &d.ty);
                let kw = if d.kind == DeclKind::Var { "var " } else { "" };
                format!("{kw}{}: {ty}", d.name)
            }
            DeclKind::Const => {
                let ty = format_type_in(self, &d.ty);
                format!("const {}: {ty}", d.name)
            }
            DeclKind::Import => match &d.import_path {
                Some(p) => format!("import {p} as {}", d.name),
                None => format!("import {}", d.name),
            },
        }
    }

    /// Formats a `Method` name for hover/signature fallback.
    pub fn method_name(m: Method) -> &'static str {
        match m {
            Method::ListPush => "push",
            Method::ListPop => "pop",
            Method::ListRemove => "remove",
            Method::ListLen | Method::DictLen | Method::StrLen | Method::Len => "len",
            Method::ListCopy => "copy",
            Method::ListSort => "sort",
            Method::IsEmpty => "is_empty",
            Method::DictKeys => "keys",
            Method::DictGet => "get",
            Method::DictHas => "has",
            Method::DictRemove => "remove",
            Method::Vec2Length => "length",
            Method::Vec2Normalized => "normalized",
            Method::Vec2Dot => "dot",
        }
    }

    /// Name of a builtin function.
    pub fn builtin_name(b: Builtin) -> &'static str {
        b.name()
    }
}
