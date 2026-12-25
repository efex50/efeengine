//! Hover, completion, signature help, definition and symbols. Names are resolved from the
//! current text against the kept [`Index`](super::index::Index), so they keep working while
//! the file does not parse.

use super::index::{self, Decl, Kind};
use super::{range, State};
use crate::lsp::text;
use buke::check::Type;
use buke::lexer::{self, Tok, Token};
use buke::structs::{self, FieldKind};
use efevm::api::{ApiIndex, HostFn, StructDesc};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;

// LSP CompletionItemKind.
const C_METHOD: u32 = 2;
const C_FUNCTION: u32 = 3;
const C_FIELD: u32 = 5;
const C_VARIABLE: u32 = 6;
const C_CLASS: u32 = 7;
const C_MODULE: u32 = 9;
const C_KEYWORD: u32 = 14;
const C_CONSTANT: u32 = 21;
const C_STRUCT: u32 = 22;

const KEYWORDS: &[&str] = &[
    "and", "as", "break", "class", "const", "continue", "elif", "else", "false", "for", "from", "func", "if", "import", "in", "is",
    "match", "not", "null", "or", "pass", "return", "true", "var", "while",
];
const TYPES: &[&str] = &["Any", "Dict", "Entity", "List", "Vec2", "Vec3", "Vec4", "bool", "float", "int", "str"];
const DECORATORS: &[(&str, &str)] = &[
    ("component", "A struct stored on entities (mods only)."),
    ("event", "An event this mod sends (mods only)."),
    ("provide", "A function other modules can import (mods only)."),
    ("script", "A class attached to entities with `script.attach`."),
];
/// Name, parameters, documentation of the built-in functions.
const BUILTINS: &[(&str, &[&str], &str)] = &[
    ("Vec2", &["x: float", "y: float"], "A 2D vector."),
    ("Vec3", &["x: float", "y: float", "z: float"], "A 3D vector."),
    ("Vec4", &["x: float", "y: float", "z: float", "w: float"], "A 4D vector."),
    ("abs", &["x"], "Absolute value."),
    ("float", &["value"], "Converts to `float`."),
    ("gc_collect", &[], "Asks for a garbage collection."),
    ("int", &["value"], "Converts to `int`."),
    ("len", &["value"], "Length of a string, list or dict."),
    ("max", &["a", "b"], "The largest argument."),
    ("min", &["a", "b"], "The smallest argument."),
    ("print", &["value"], "Writes a line to the module's output."),
    ("repr", &["value"], "The value as source-like text."),
    ("str", &["value"], "The value as text."),
    ("type_of", &["value"], "The type name of a value."),
];

type Members = &'static [(&'static str, &'static [&'static str])];
const STR_METHODS: Members = &[("is_empty", &[]), ("len", &[])];
const LIST_METHODS: Members =
    &[("copy", &[]), ("is_empty", &[]), ("len", &[]), ("pop", &["index = -1"]), ("push", &["value"]), ("remove", &["value"])];
const DICT_METHODS: Members =
    &[("get", &["key", "default = null"]), ("has", &["key"]), ("is_empty", &[]), ("keys", &[]), ("len", &[]), ("remove", &["key"])];
const VEC2_METHODS: Members = &[("dot", &["other: Vec2"]), ("length", &[]), ("normalized", &[])];

#[expect(clippy::wildcard_enum_match_arm, reason = "the other types have no methods")]
fn methods_of(t: &Type) -> Members {
    match t {
        Type::Str => STR_METHODS,
        Type::List(_) => LIST_METHODS,
        Type::Dict(..) => DICT_METHODS,
        Type::Vec2 => VEC2_METHODS,
        _ => &[],
    }
}

#[expect(clippy::wildcard_enum_match_arm, reason = "the other types are not vectors")]
fn components(t: &Type) -> &'static [&'static str] {
    match t {
        Type::Vec2 => &["x", "y"],
        Type::VecN(3) => &["x", "y", "z"],
        Type::VecN(_) => &["x", "y", "z", "w"],
        _ => &[],
    }
}

/// The parameters and result of the engine functions that Büke calls with types, not with their
/// raw signature.
fn binder(f: &HostFn) -> Option<(&'static [&'static str], &'static str)> {
    if !structs::is_binder(&f.namespace, &f.name) {
        return None;
    }
    Some(match f.name.as_str() {
        "get" => (&["entity: Entity", "T"], "T?"),
        "set" | "insert" => (&["entity: Entity", "value: T"], ""),
        "remove" => (&["entity: Entity", "T"], ""),
        "has" => (&["entity: Entity", "T"], "bool"),
        "query" => (&["T", "..."], "List[Entity]"),
        "send" => (&["event"], ""),
        "count" => (&["T"], "int"),
        "read" => (&["T"], "List[T]"),
        _ => return None,
    })
}

#[expect(clippy::wildcard_enum_match_arm, reason = "the other API types are written as in the index")]
fn api_type_name(t: &efevm::ApiType) -> String {
    use efevm::ApiType as A;
    match t {
        A::I32 | A::I64 => "int".into(),
        A::F32 | A::F64 => "float".into(),
        A::Bool => "bool".into(),
        A::Entity => "Entity".into(),
        A::Str => "str".into(),
        A::Struct(n) => n.clone(),
        other => other.to_string(),
    }
}

fn host_signature(f: &HostFn) -> (Vec<String>, String) {
    if let Some((p, r)) = binder(f) {
        return (p.iter().map(std::string::ToString::to_string).collect(), r.to_string());
    }
    let params = f.params.iter().map(|p| format!("{}: {}", p.name, api_type_name(&p.ty))).collect();
    let results: Vec<String> = f.results.iter().map(|p| api_type_name(&p.ty)).collect();
    (params, results.join(", "))
}

fn call_label(name: &str, params: &[String], ret: &str) -> String {
    let r = if ret.is_empty() { String::new() } else { format!(" -> {ret}") };
    format!("{name}({}){r}", params.join(", "))
}

fn field_type(kind: &FieldKind) -> Option<Type> {
    match kind {
        FieldKind::Scalar(t) => Some(t.clone()),
        FieldKind::Vec(2) => Some(Type::Vec2),
        FieldKind::Vec(n) => Some(Type::VecN(*n)),
        FieldKind::Opaque => None,
    }
}

fn written_type(api: Option<&ApiIndex>, s: &str) -> Option<Type> {
    Some(match s {
        "int" => Type::Int,
        "float" => Type::Float,
        "bool" => Type::Bool,
        "str" => Type::Str,
        "Entity" => Type::Entity,
        "Vec2" => Type::Vec2,
        "Vec3" => Type::VecN(3),
        "Vec4" => Type::VecN(4),
        _ if s.starts_with("List") => Type::List(Box::new(Type::Any)),
        _ if s.starts_with("Dict") => Type::Dict(Box::new(Type::Any), Box::new(Type::Any)),
        _ => Type::Struct(api?.struct_type(s)?.name.clone()),
    })
}

/// What a dotted name stands for.
enum Item<'a> {
    Decl(&'a Decl),
    Namespace(String),
    Host(&'a HostFn),
    Struct(&'a StructDesc),
    /// A field of an engine struct, or a component of a vector.
    Field {
        owner: String,
        name: String,
        ty: Option<Type>,
        doc: String,
    },
    Method {
        owner: String,
        name: &'static str,
        params: &'static [&'static str],
    },
    Builtin(&'static [&'static str], &'static str),
}

struct Query<'a> {
    state: &'a State,
    api: Option<&'a ApiIndex>,
    lines: Vec<&'a str>,
    /// 0-based cursor line.
    line: usize,
    class: Option<String>,
    func: Option<String>,
}

impl<'a> Query<'a> {
    fn new(state: &'a State, api: Option<&'a ApiIndex>, text: &'a str, line: u32, utf16: u32) -> Query<'a> {
        let lines = text::lines(text);
        let line = text::to_usize(line);
        let here = lines.get(line).copied().unwrap_or("");
        let column = here.chars().take(text::char_col(here, utf16)).map(char::len_utf8).sum();
        let (class, func) = index::enclosing(&lines, line, column);
        Query { state, api: state.api(api), lines, line, class, func }
    }

    fn visible_local(&self, name: &str) -> Option<&'a Decl> {
        self.func.as_ref()?;
        let line = text::to_u32(self.line).saturating_add(1);
        let fresh = self.state.fresh;
        self.state
            .index
            .decls
            .iter()
            .filter(|d| d.func == self.func && d.class == self.class && d.name == name)
            .filter(|d| !fresh || (d.lines.0 <= line && line <= d.lines.1))
            .filter(|d| d.kind != Kind::Method)
            .max_by_key(|d| (d.span.line <= line, d.span.line))
    }

    fn namespace_exists(&self, path: &str) -> bool {
        let prefix = format!("{path}.");
        self.api.is_some_and(|a| a.namespaces.iter().any(|n| n.name == path || n.name.starts_with(&prefix)))
    }

    /// `path` (`engine.world`, `engine.world.spawn`, `engine.Transform`) in the API.
    fn path_item(&self, path: &str) -> Option<Item<'a>> {
        let api = self.api?;
        if self.namespace_exists(path) {
            return Some(Item::Namespace(path.to_string()));
        }
        let (ns, name) = path.rsplit_once('.')?;
        if let Some(f) = api.function(ns, name) {
            return Some(Item::Host(f));
        }
        api.struct_type(&format!("mod:{ns}/{name}")).or_else(|| api.struct_type(name)).map(Item::Struct)
    }

    fn head(&self, name: &str) -> Option<Item<'a>> {
        if name == "self" {
            return self.class.as_deref().and_then(|c| self.state.index.class(c)).map(Item::Decl);
        }
        let local = self.visible_local(name);
        if let Some(d) = local.or_else(|| self.state.index.module().find(|d| d.name == name)) {
            if d.kind == Kind::Import {
                return d.path.as_deref().and_then(|p| self.path_item(p)).or(Some(Item::Decl(d)));
            }
            return Some(Item::Decl(d));
        }
        if let Some(&(_, p, doc)) = BUILTINS.iter().find(|(n, ..)| *n == name) {
            return Some(Item::Builtin(p, doc));
        }
        if self.namespace_exists(name) {
            return Some(Item::Namespace(name.to_string()));
        }
        self.api.and_then(|a| a.struct_type(name)).map(Item::Struct)
    }

    /// The static type of a value item.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the other items are not values")]
    fn value_type(&self, item: &Item<'a>) -> Option<Type> {
        match item {
            Item::Decl(d) => d.ty.clone().or_else(|| written_type(self.api, d.written.as_deref()?)),
            Item::Field { ty, .. } => ty.clone(),
            _ => None,
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other items are values or have no members")]
    fn member(&self, of: &Item<'a>, name: &str) -> Option<Item<'a>> {
        match of {
            Item::Namespace(p) => self.path_item(&format!("{p}.{name}")),
            Item::Decl(d) if d.kind == Kind::Class => self.state.index.member(&d.name, name).map(Item::Decl),
            _ => {
                let t = self.value_type(of)?;
                if let Type::Struct(s) | Type::OptStruct(s) = &t {
                    let desc = self.api?.struct_type(s)?;
                    let layout = structs::StructLayout::of(desc);
                    let (i, f) = layout.field(name)?;
                    let doc = desc.fields.get(i).map(|f| f.doc.clone()).unwrap_or_default();
                    return Some(Item::Field { owner: s.clone(), name: name.to_string(), ty: field_type(&f.kind), doc });
                }
                if components(&t).contains(&name) {
                    return Some(Item::Field { owner: t.to_string(), name: name.to_string(), ty: Some(Type::Float), doc: String::new() });
                }
                let &(n, params) = methods_of(&t).iter().find(|(n, _)| *n == name)?;
                Some(Item::Method { owner: t.to_string(), name: n, params })
            }
        }
    }

    fn resolve(&self, chain: &[String]) -> Option<Item<'a>> {
        let (first, rest) = chain.split_first()?;
        rest.iter().try_fold(self.head(first)?, |item, name| self.member(&item, name))
    }
}

/// The byte offset of an LSP position.
fn offset(src: &str, line: u32, utf16: u32) -> usize {
    text::byte_offset(src, line, utf16)
}

/// The dotted name that ends with the identifier token `at`.
fn chain_to(toks: &[Token], at: usize) -> Vec<String> {
    let mut chain = Vec::new();
    let mut i = at;
    while let Some(Token { tok: Tok::Ident(n), .. }) = toks.get(i) {
        chain.push(n.clone());
        let dot = i.checked_sub(1).and_then(|p| toks.get(p)).is_some_and(|t| t.tok == Tok::Dot);
        match i.checked_sub(2) {
            Some(before) if dot => i = before,
            _ => break,
        }
    }
    chain.reverse();
    chain
}

/// The identifier under the cursor: its dotted name and its own span.
fn name_at(src: &str, line: u32, utf16: u32) -> Option<(Vec<String>, buke::Span)> {
    let off = offset(src, line, utf16);
    let toks = lexer::lex(src).tokens;
    let (i, t) = toks
        .iter()
        .enumerate()
        .find(|(_, t)| matches!(t.tok, Tok::Ident(_)) && text::to_usize(t.span.lo) <= off && off <= text::to_usize(t.span.hi))?;
    Some((chain_to(&toks, i), t.span))
}

fn code(s: &str) -> String {
    format!("```buke\n{s}\n```")
}

fn with_doc(mut md: String, doc: &str) -> String {
    if !doc.is_empty() {
        md.push_str("\n\n");
        md.push_str(doc);
    }
    md
}

fn struct_text(s: &StructDesc) -> String {
    let layout = structs::StructLayout::of(s);
    let mut out = format!("struct {}", s.name);
    for f in &layout.fields {
        let ty = field_type(&f.kind).map_or_else(|| format!("{}[{}]", f.prim, f.count), |t| t.to_string());
        let _ = write!(out, "\n    {}: {ty}", f.name);
    }
    out
}

impl Query<'_> {
    fn describe(&self, item: &Item<'_>, name: &str) -> String {
        match item {
            Item::Decl(d) => {
                let md = code(&d.detail);
                let ty = d.ty.as_ref().filter(|_| !matches!(d.kind, Kind::Func | Kind::Method | Kind::Class));
                with_doc(ty.map_or(md.clone(), |t| format!("{md}\n\n`{}`: {t}", d.name)), &d.doc)
            }
            Item::Namespace(p) => {
                let doc = self.api.and_then(|a| a.namespace(p)).map(|n| n.doc.clone()).unwrap_or_default();
                with_doc(code(&format!("namespace {p}")), &doc)
            }
            Item::Host(f) => {
                let (params, ret) = host_signature(f);
                with_doc(code(&call_label(&f.qualified(), &params, &ret)), &f.doc)
            }
            Item::Struct(s) => with_doc(code(&struct_text(s)), &s.doc),
            Item::Field { owner, name, ty, doc } => {
                let ty = ty.as_ref().map_or("array".to_string(), Type::to_string);
                with_doc(code(&format!("{owner}.{name}: {ty}")), doc)
            }
            Item::Method { owner, name, params } => {
                let params: Vec<String> = params.iter().map(std::string::ToString::to_string).collect();
                code(&call_label(&format!("{owner}.{name}"), &params, ""))
            }
            Item::Builtin(params, doc) => {
                let params: Vec<String> = params.iter().map(std::string::ToString::to_string).collect();
                with_doc(code(&call_label(name, &params, "")), doc)
            }
        }
    }
}

pub fn hover(state: &State, api: Option<&ApiIndex>, src: &str, line: u32, character: u32) -> Value {
    let Some((chain, span)) = name_at(src, line, character) else { return Value::Null };
    let q = Query::new(state, api, src, line, character);
    let name = chain.last().cloned().unwrap_or_default();
    let Some(item) = q.resolve(&chain) else { return Value::Null };
    json!({"contents": {"kind": "markdown", "value": q.describe(&item, &name)}, "range": range(&q.lines, span)})
}

pub fn definition(state: &State, api: Option<&ApiIndex>, uri: &str, src: &str, line: u32, character: u32) -> Value {
    let Some((chain, _)) = name_at(src, line, character) else { return Value::Null };
    let q = Query::new(state, api, src, line, character);
    // An import that resolves to the engine has its definition at the import statement.
    let imported = |name: &str| q.state.index.module().find(|d| d.kind == Kind::Import && d.name == name);
    let decl = match q.resolve(&chain) {
        Some(Item::Decl(d)) => Some(d),
        Some(_) if chain.len() == 1 => chain.first().and_then(|n| imported(n)),
        _ => None,
    };
    decl.map_or(Value::Null, |d| json!({"uri": uri, "range": range(&q.lines, d.span)}))
}

// ---------------------------------------------------------------- completion

struct Items {
    range: Value,
    seen: HashSet<String>,
    out: Vec<Value>,
}

impl Items {
    fn add(&mut self, label: &str, kind: u32, detail: &str, doc: &str) {
        if !self.seen.insert(label.to_string()) {
            return;
        }
        let mut it = json!({"label": label, "kind": kind, "detail": detail, "textEdit": {"range": self.range, "newText": label}});
        if let Some(fields) = it.as_object_mut().filter(|_| !doc.is_empty()) {
            fields.insert("documentation".into(), json!({"kind": "markdown", "value": doc}));
        }
        self.out.push(it);
    }
}

/// True when `before` (the current line up to the cursor) ends in a comment or a string.
fn in_comment_or_string(before: &str) -> bool {
    let mut quote = None;
    let mut chars = before.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '#') => return true,
            (None, '"' | '\'') => quote = Some(c),
            (Some(_), '\\') => {
                chars.next();
            }
            (Some(q), c) if c == q => quote = None,
            _ => {}
        }
    }
    quote.is_some()
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Query<'_> {
    fn decl_item(&self, d: &Decl, items: &mut Items) {
        let kind = match d.kind {
            Kind::Func => C_FUNCTION,
            Kind::Method => C_METHOD,
            Kind::Class => C_CLASS,
            Kind::Const => C_CONSTANT,
            Kind::Field => C_FIELD,
            Kind::Import => match d.path.as_deref().and_then(|p| self.path_item(p)) {
                Some(Item::Host(_)) => C_FUNCTION,
                Some(Item::Struct(_)) => C_STRUCT,
                _ => C_MODULE,
            },
            Kind::Var | Kind::Param => C_VARIABLE,
        };
        let detail = d.ty.as_ref().map_or_else(|| d.detail.clone(), Type::to_string);
        items.add(&d.name, kind, &detail, &d.doc);
    }

    /// The namespaces, functions and structs directly below the namespace `path`.
    fn namespace_members(&self, path: &str, items: &mut Items) {
        let Some(api) = self.api else { return };
        let prefix = if path.is_empty() { String::new() } else { format!("{path}.") };
        let children: BTreeSet<&str> = api.namespaces.iter().filter_map(|n| n.name.strip_prefix(&prefix)?.split('.').next()).collect();
        for c in children.into_iter().filter(|c| !(path.is_empty() && *c == "buke")) {
            items.add(c, C_MODULE, "namespace", "");
        }
        for f in api.functions.iter().filter(|f| f.namespace == path) {
            let (params, ret) = host_signature(f);
            items.add(&f.name, C_FUNCTION, &call_label(&f.name, &params, &ret), &f.doc);
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other items have no members")]
    fn member_items(&self, of: &Item<'_>, items: &mut Items) {
        match of {
            Item::Namespace(p) => self.namespace_members(p, items),
            Item::Decl(d) if d.kind == Kind::Class => {
                for m in self.state.index.members(&d.name) {
                    self.decl_item(m, items);
                }
            }
            Item::Decl(_) | Item::Field { .. } => {
                let t = match of {
                    Item::Decl(d) => d.ty.clone().or_else(|| written_type(self.api, d.written.as_deref()?)),
                    Item::Field { ty, .. } => ty.clone(),
                    _ => None,
                };
                let Some(t) = t else { return };
                if let (Type::Struct(s) | Type::OptStruct(s), Some(api)) = (&t, self.api) {
                    let Some(desc) = api.struct_type(s) else { return };
                    for (f, l) in desc.fields.iter().zip(structs::StructLayout::of(desc).fields) {
                        if let Some(ty) = field_type(&l.kind) {
                            items.add(&f.name, C_FIELD, &ty.to_string(), &f.doc);
                        }
                    }
                }
                for c in components(&t) {
                    items.add(c, C_FIELD, "float", "");
                }
                for (name, params) in methods_of(&t) {
                    items.add(name, C_METHOD, &format!("{name}({})", params.join(", ")), "");
                }
            }
            _ => {}
        }
    }

    /// After `import a.` / `from a.b import x, `.
    fn import_items(&self, words: &str, typed: &str, items: &mut Items) {
        let Some(api) = self.api else { return };
        if let Some((path, _)) = words.strip_prefix("from ").and_then(|r| r.split_once(" import")) {
            let path = path.trim();
            self.namespace_members(path, items);
            let own = format!("mod:{path}/");
            let engine = path == "engine";
            for t in &api.types {
                if let Some(n) = t.name.strip_prefix(&own) {
                    items.add(n, C_STRUCT, "component", &t.doc);
                } else if !t.name.starts_with("mod:") && (engine || t.owner == path) {
                    items.add(&t.name, C_STRUCT, "struct", &t.doc);
                }
            }
            return;
        }
        let parent = typed.rsplit_once('.').map_or("", |(p, _)| p);
        self.namespace_members(parent, items);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CursorCtx {
    Normal,
    InFStrExpr,
    InFStrNonExpr,
}

#[expect(clippy::wildcard_enum_match_arm, reason = "only f-string delimiters change expression context")]
fn fstr_cursor_state(toks: &[Token], off: usize) -> CursorCtx {
    let mut stack: Vec<bool> = Vec::new();
    for t in toks {
        let lo = text::to_usize(t.span.lo);
        let hi = text::to_usize(t.span.hi);
        if matches!(t.tok, Tok::Str(_) | Tok::FStrText(_)) && lo < off && off < hi {
            return CursorCtx::InFStrNonExpr;
        }
        if matches!(t.tok, Tok::FStrSpec(_)) && lo <= off && off <= hi {
            return CursorCtx::InFStrNonExpr;
        }
        if hi > off {
            break;
        }
        match t.tok {
            Tok::FStrExprStart => stack.push(true),
            Tok::FStrConv(_) | Tok::FStrSpec(_) => {
                if let Some(top) = stack.last_mut() {
                    *top = false;
                }
            }
            Tok::FStrExprEnd => {
                stack.pop();
            }
            _ => {}
        }
    }
    match stack.last().copied() {
        Some(true) => CursorCtx::InFStrExpr,
        Some(false) => CursorCtx::InFStrNonExpr,
        None => CursorCtx::Normal,
    }
}

pub fn completion(state: &State, api: Option<&ApiIndex>, src: &str, line: u32, character: u32) -> Value {
    let q = Query::new(state, api, src, line, character);
    let here = q.lines.get(text::to_usize(line)).copied().unwrap_or("");
    let cursor = text::char_col(here, character);
    let before: String = here.chars().take(cursor).collect();
    let off = offset(src, line, character);
    let toks = lexer::lex(src).tokens;
    let blocked = match fstr_cursor_state(&toks, off) {
        CursorCtx::InFStrNonExpr => true,
        CursorCtx::InFStrExpr => false,
        CursorCtx::Normal => in_comment_or_string(&before),
    };
    if blocked {
        return json!([]);
    }
    let typed_len = before.chars().rev().take_while(|&c| ident_char(c)).count();
    let start = cursor.saturating_sub(typed_len);
    let head: String = before.chars().take(start).collect();
    let l = line;
    let range = text::range_json(l, text::utf16_col(here, start), l, text::utf16_col(here, cursor));
    let mut items = Items { range, seen: HashSet::new(), out: Vec::new() };

    let trimmed = before.trim_start();
    if trimmed.starts_with("import ") || trimmed.starts_with("from ") {
        let typed = before.rsplit([' ', ',']).next().unwrap_or("");
        q.import_items(trimmed, typed, &mut items);
        return Value::Array(items.out);
    }
    if let Some(receiver) = head.strip_suffix('.') {
        let mut chain: Vec<String> =
            receiver.rsplit(|c: char| !(ident_char(c) || c == '.')).next().unwrap_or("").split('.').map(str::to_string).collect();
        chain.retain(|s| !s.is_empty());
        if let Some(item) = q.resolve(&chain) {
            q.member_items(&item, &mut items);
        }
        return Value::Array(items.out);
    }
    let head = head.trim_end();
    if head.ends_with('@') {
        for (name, doc) in DECORATORS {
            items.add(name, C_KEYWORD, "decorator", doc);
        }
        return Value::Array(items.out);
    }
    if head.ends_with("->") || head.ends_with(':') && !head.ends_with("::") && head.len() < before.len() && !head.trim_start().is_empty() {
        for t in TYPES {
            items.add(t, C_CLASS, "type", "");
        }
        for d in q.state.index.module().filter(|d| d.kind == Kind::Import) {
            if matches!(d.path.as_deref().and_then(|p| q.path_item(p)), Some(Item::Struct(_))) {
                q.decl_item(d, &mut items);
            }
        }
        return Value::Array(items.out);
    }
    if q.func.is_some() {
        let line1 = line.saturating_add(1);
        let fresh = q.state.fresh;
        for d in q.state.index.decls.iter().filter(|d| d.func == q.func && d.class == q.class && d.kind != Kind::Method) {
            if !fresh || (d.lines.0 <= line1 && line1 <= d.lines.1) {
                q.decl_item(d, &mut items);
            }
        }
    }
    if q.class.is_some() && q.func.is_some() {
        items.add("self", C_VARIABLE, "the instance", "");
    }
    for d in q.state.index.module() {
        q.decl_item(d, &mut items);
    }
    for (name, params, doc) in BUILTINS {
        items.add(name, C_FUNCTION, &format!("{name}({})", params.join(", ")), doc);
    }
    for k in KEYWORDS {
        items.add(k, C_KEYWORD, "keyword", "");
    }
    Value::Array(items.out)
}

// ---------------------------------------------------------------- signature help

/// The call the cursor is inside: the index of its `(`, the number of commas before the cursor
/// and the keyword of the argument being written.
#[expect(clippy::wildcard_enum_match_arm, reason = "only brackets, commas, keywords and line ends matter")]
fn open_call(toks: &[Token]) -> Option<(usize, usize, Option<String>)> {
    let (mut depth, mut commas, mut keyword) = (0usize, 0usize, None);
    for (i, tok) in toks.iter().enumerate().rev() {
        match &tok.tok {
            Tok::RParen | Tok::RBracket | Tok::RBrace | Tok::FStrExprEnd => depth = depth.saturating_add(1),
            Tok::LParen if depth == 0 => return Some((i, commas, keyword)),
            // inside a list, dict literal or f-string expression: its commas do not count
            Tok::LBracket | Tok::LBrace | Tok::FStrExprStart if depth == 0 => (commas, keyword) = (0, None),
            Tok::LParen | Tok::LBracket | Tok::LBrace | Tok::FStrExprStart => depth = depth.saturating_sub(1),
            Tok::Comma if depth == 0 => commas = commas.saturating_add(1),
            Tok::Assign if depth == 0 && commas == 0 => {
                if let Some(Token { tok: Tok::Ident(n), .. }) = i.checked_sub(1).and_then(|p| toks.get(p)) {
                    keyword = Some(n.clone());
                }
            }
            // the lexer drops line breaks inside brackets, so one followed by code ends the statement
            Tok::Newline | Tok::Indent | Tok::Dedent
                if depth == 0 && toks.iter().skip(i.saturating_add(1)).any(|t| !matches!(t.tok, Tok::Newline | Tok::Dedent | Tok::Eof)) =>
            {
                return None;
            }
            _ => {}
        }
    }
    None
}

#[expect(clippy::wildcard_enum_match_arm, reason = "the other items cannot be called")]
pub fn signature_help(state: &State, api: Option<&ApiIndex>, src: &str, line: u32, character: u32) -> Value {
    let off = offset(src, line, character);
    let toks = lexer::lex(src.get(..off).unwrap_or(src)).tokens;
    let Some((paren, commas, keyword)) = open_call(&toks) else { return Value::Null };
    let Some(callee) = paren.checked_sub(1) else { return Value::Null };
    let chain = chain_to(&toks, callee);
    let q = Query::new(state, api, src, line, character);
    let (Some(item), Some(name)) = (q.resolve(&chain), chain.last()) else { return Value::Null };
    let strings = |p: &[&str]| p.iter().map(std::string::ToString::to_string).collect::<Vec<_>>();
    let (params, ret, doc) = match &item {
        Item::Host(f) => {
            let (p, r) = host_signature(f);
            (p, r, f.doc.clone())
        }
        Item::Decl(d) if matches!(d.kind, Kind::Func | Kind::Method) => {
            (d.params.clone(), d.written.clone().unwrap_or_default(), d.doc.clone())
        }
        Item::Builtin(p, doc) => (strings(p), String::new(), doc.to_string()),
        Item::Method { params, .. } => (strings(params), String::new(), String::new()),
        Item::Struct(s) => {
            let fields = structs::StructLayout::of(s).fields;
            let params = fields.iter().filter_map(|f| Some(format!("{}: {}", f.name, field_type(&f.kind)?))).collect();
            (params, s.name.clone(), s.doc.clone())
        }
        _ => return Value::Null,
    };
    let by_keyword = keyword.and_then(|k| params.iter().position(|p| p.split([':', ' ']).next() == Some(k.as_str())));
    let active = by_keyword.unwrap_or_else(|| commas.min(params.len().saturating_sub(1)));
    let parameters: Vec<Value> = params.iter().map(|p| json!({"label": p})).collect();
    json!({
        "signatures": [{
            "label": call_label(name, &params, &ret),
            "documentation": {"kind": "markdown", "value": doc},
            "parameters": parameters
        }],
        "activeSignature": 0,
        "activeParameter": active
    })
}

// ---------------------------------------------------------------- document symbols

#[expect(clippy::wildcard_enum_match_arm, reason = "the other kinds are variables to LSP, and only classes have children")]
pub fn document_symbols(state: &State, src: &str) -> Value {
    let lines = text::lines(src);
    let symbol = |d: &Decl, children: Vec<Value>| {
        let selection = range(&lines, d.span);
        // LSP SymbolKind
        let kind = match d.kind {
            Kind::Class => 5,
            Kind::Method => 6,
            Kind::Field => 8,
            Kind::Func => 12,
            Kind::Const => 14,
            _ => 13,
        };
        let first = d.span.line.saturating_sub(1);
        let mut last = if matches!(d.kind, Kind::Func | Kind::Method | Kind::Class) { d.lines.1.saturating_sub(1) } else { first };
        while last > first && lines.get(text::to_usize(last)).is_none_or(|l| l.trim().is_empty()) {
            last = last.saturating_sub(1);
        }
        let end = lines.get(text::to_usize(last)).map_or(0, |l| text::utf16_col(l, l.chars().count()));
        json!({
            "name": d.name,
            "detail": d.detail,
            "kind": kind,
            "range": text::range_json(first, 0, last, end),
            "selectionRange": selection,
            "children": children
        })
    };
    let out = state
        .index
        .module()
        .filter(|d| d.kind != Kind::Import)
        .map(|d| {
            let children = match d.kind {
                Kind::Class => state.index.members(&d.name).map(|m| symbol(m, Vec::new())).collect(),
                _ => Vec::new(),
            };
            symbol(d, children)
        })
        .collect();
    Value::Array(out)
}
