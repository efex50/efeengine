//! Completion items for Büke documents, backed by [`SemanticIndex`].
//!
//! `Any` receivers offer only the safe dynamic operations returned by
//! [`buke::analysis::member_specs`] unless a `is T` type guard narrows the receiver in scope.

use super::resolve::{
    call_label, field_type, fstr_cursor_state, ident_char, in_comment_or_string, CursorCtx, Item, Query, AWAIT_INTRINSICS, BUILTINS,
};
use super::State;
use crate::lsp::text;
use buke::analysis::{self, Decl, DeclKind, ImportTarget, MemberInfo, MemberKind};
use buke::check::Type;
use buke::lexer;
use buke::structs;
use efevm::api::ApiIndex;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};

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
    "and", "as", "await", "break", "class", "const", "continue", "elif", "else", "false", "fn", "for", "from", "func", "if", "import",
    "in", "is", "match", "not", "null", "or", "pass", "return", "super", "true", "var", "while",
];
const TYPES: &[&str] = &["Any", "Callable", "Dict", "Entity", "List", "Vec2", "Vec3", "Vec4", "bool", "bytes", "float", "int", "str"];
const DECORATORS: &[(&str, &str)] = &[
    ("client_system", "Runs a free `func` or `@script` class on clients (and engines with no role)."),
    ("component", "A struct stored on entities (mods only)."),
    ("event", "An event this mod sends (mods only)."),
    ("hybrid_system", "Runs a free `func` or `@script` class on every engine regardless of role."),
    ("provide", "A function other modules can import (mods only)."),
    ("script", "A class attached to entities with `script.attach`."),
    ("server_system", "Runs a free `func` or `@script` class on servers (and engines with no role)."),
];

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

impl Query<'_> {
    fn decl_item(&self, d: &Decl, items: &mut Items) {
        let kind = match d.kind {
            DeclKind::Func | DeclKind::LocalFunc | DeclKind::Lambda | DeclKind::Provide | DeclKind::PreludeFunc => C_FUNCTION,
            DeclKind::Method => C_METHOD,
            DeclKind::Class | DeclKind::ScriptClass => C_CLASS,
            DeclKind::Component | DeclKind::Event => C_STRUCT,
            DeclKind::Const => C_CONSTANT,
            DeclKind::Field | DeclKind::RecordField => C_FIELD,
            DeclKind::Import => match &d.import_target {
                Some(ImportTarget::EngineFn { .. }) => C_FUNCTION,
                Some(ImportTarget::StructType(_)) => C_STRUCT,
                Some(ImportTarget::Namespace(_)) => C_MODULE,
                None => match d.import_path.as_deref().and_then(|p| self.path_item(p)) {
                    Some(Item::Host(_) | Item::AwaitIntrinsic { .. }) => C_FUNCTION,
                    Some(Item::Struct(_)) => C_STRUCT,
                    _ => C_MODULE,
                },
            },
            DeclKind::Var | DeclKind::Param | DeclKind::SelfParam => C_VARIABLE,
        };
        let detail = if let Some(cls) = d.class.filter(|_| d.kind == DeclKind::Class).and_then(|cid| self.sem.class(cid)) {
            call_label(&cls.name, &cls.ctor_sig.param_labels_no_default(), &cls.name)
        } else if let Some(ps) = &d.provide_sig {
            let (params, ret) = analysis::format_provide_sig(ps);
            call_label(&d.name, &params, &ret)
        } else if let Some(sig) = &d.signature {
            call_label(&d.name, &sig.param_labels_no_default(), &sig.ret_text)
        } else if matches!(d.kind, DeclKind::Var | DeclKind::Param | DeclKind::Const | DeclKind::SelfParam) {
            let ty = self.effective_type(d);
            analysis::format_type_in(self.sem, &ty)
        } else {
            self.sem.format_decl_header(d)
        };
        items.add(&d.name, kind, &detail, &d.doc);
    }

    fn member_info_item(&self, m: &MemberInfo, items: &mut Items) {
        let kind = match m.kind {
            MemberKind::Field => C_FIELD,
            MemberKind::Method | MemberKind::Init => C_METHOD,
        };
        let mut detail = match &m.sig {
            Some(sig) => call_label(&m.name, &sig.param_labels_no_default(), &sig.ret_text),
            None => analysis::format_type_in(self.sem, &m.ty),
        };
        if let Some(from) = &m.inherited_from {
            detail.push_str(" (from ");
            detail.push_str(from);
            detail.push(')');
        }
        items.add(&m.name, kind, &detail, &m.doc);
    }

    fn namespace_members(&self, path: &str, items: &mut Items) {
        let Some(api) = self.api else { return };
        let prefix = if path.is_empty() { String::new() } else { format!("{path}.") };
        let children: BTreeSet<&str> = api.namespaces.iter().filter_map(|n| n.name.strip_prefix(&prefix)?.split('.').next()).collect();
        for c in children.into_iter().filter(|c| !(path.is_empty() && *c == "buke")) {
            items.add(c, C_MODULE, "namespace", "");
        }
        for f in api.functions.iter().filter(|f| f.namespace == path) {
            let (params, ret, _) = analysis::format_host_logical_sig(api, f);
            items.add(&f.name, C_FUNCTION, &call_label(&f.name, &params, &ret), &f.doc);
        }
        if matches!(path, "engine.time" | "std.time") {
            for &(name, params, doc) in AWAIT_INTRINSICS {
                let p: Vec<String> = params.iter().map(std::string::ToString::to_string).collect();
                items.add(name, C_FUNCTION, &call_label(name, &p, ""), doc);
            }
        }
    }

    fn member_items(&self, of: &Item<'_>, items: &mut Items) {
        match of {
            Item::Namespace(p) => self.namespace_members(p, items),
            Item::SuperClass(parent) => {
                if let Some(cid) = self.class_id {
                    for m in self.sem.super_members(cid, self.in_init()) {
                        self.member_info_item(m, items);
                    }
                } else {
                    for m in &parent.methods {
                        self.member_info_item(m, items);
                    }
                }
            }
            Item::Decl(d) => {
                if matches!(d.kind, DeclKind::Class | DeclKind::ScriptClass) {
                    if let Some(cid) = d.class {
                        for m in self.sem.class_members(cid) {
                            self.member_info_item(m, items);
                        }
                    }
                    return;
                }
                let t = self.effective_type(d);
                self.value_type_members(&t, items);
            }
            Item::ClassMember { member, .. } => self.value_type_members(&member.ty, items),
            Item::Field { ty: Some(t), .. } => self.value_type_members(t, items),
            Item::Field { ty: None, .. }
            | Item::Host(_)
            | Item::Struct(_)
            | Item::Method { .. }
            | Item::Builtin(..)
            | Item::AwaitIntrinsic { .. } => {}
        }
    }

    fn value_type_members(&self, t: &Type, items: &mut Items) {
        if let Type::Class(cid) = t {
            for m in self.sem.class_members(*cid) {
                self.member_info_item(m, items);
            }
            return;
        }
        if let (Type::Struct(s) | Type::OptStruct(s), Some(api)) = (t, self.api) {
            let Some(desc) = api.struct_type(s) else { return };
            for (f, l) in desc.fields.iter().zip(structs::StructLayout::of(desc).fields) {
                if let Some(ty) = field_type(&l.kind) {
                    items.add(&f.name, C_FIELD, &ty.to_string(), &f.doc);
                }
            }
            return;
        }
        for c in analysis::vec_components(t) {
            items.add(c, C_FIELD, "float", "");
        }
        // For `Any`, `member_specs` exposes only known safe dynamic operations.
        for spec in analysis::member_specs(t) {
            items.add(spec.name, C_METHOD, &format!("{}({})", spec.name, spec.params.join(", ")), spec.doc);
        }
    }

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

    fn await_items(&self, items: &mut Items) {
        items.add("next_frame", C_FUNCTION, "next_frame()", "Suspends the current task until the next frame/tick.");
        items.add("time.next_frame", C_FUNCTION, "time.next_frame()", "Suspends the current task until the next frame/tick.");
        items.add("time.sleep", C_FUNCTION, "time.sleep(seconds: float)", "Suspends the current task for `seconds` seconds.");
        if self.sem.resolve_name("time", self.scope).is_some() {
            items.add("time", C_MODULE, "namespace", "");
        }
    }
}

pub fn completion(state: &State, api: Option<&ApiIndex>, src: &str, line: u32, character: u32) -> Value {
    let q = Query::new(state, api, src, line, character);
    let here = q.lines.get(text::to_usize(line)).copied().unwrap_or("");
    let cursor = text::char_col(here, character);
    let before: String = here.chars().take(cursor).collect();
    let off = text::byte_offset(src, line, character);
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
    let range = text::range_json(line, text::utf16_col(here, start), line, text::utf16_col(here, cursor));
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
        } else if chain == ["time"] && receiver.trim_start().starts_with("await ") {
            for &(name, params, doc) in AWAIT_INTRINSICS {
                let p: Vec<String> = params.iter().map(std::string::ToString::to_string).collect();
                items.add(name, C_FUNCTION, &call_label(name, &p, ""), doc);
            }
        }
        return Value::Array(items.out);
    }
    let head_trim = head.trim_end();
    if head_trim.ends_with('@') {
        for (name, doc) in DECORATORS {
            items.add(name, C_KEYWORD, "decorator", doc);
        }
        return Value::Array(items.out);
    }
    if head_trim == "await" || head_trim.ends_with(" await") {
        q.await_items(&mut items);
        return Value::Array(items.out);
    }
    if head_trim.ends_with("->")
        || head_trim.ends_with(':') && !head_trim.ends_with("::") && head_trim.len() < before.len() && !head_trim.trim_start().is_empty()
    {
        for t in TYPES {
            items.add(t, C_CLASS, "type", "");
        }
        for d in q.sem.classes.iter().filter(|c| c.kind == buke::metadata::ClassKind::Plain) {
            items.add(&d.name, C_CLASS, "class", &d.doc);
        }
        for &did in &q.sem.module_decls {
            if let Some(d) = q.sem.decl(did) {
                if d.kind == DeclKind::Import && matches!(d.import_path.as_deref().and_then(|p| q.path_item(p)), Some(Item::Struct(_))) {
                    q.decl_item(d, &mut items);
                }
            }
        }
        return Value::Array(items.out);
    }
    for d in q.sem.visible_decls(q.scope) {
        if d.is_synthetic || d.kind == DeclKind::ScriptClass {
            continue;
        }
        q.decl_item(d, &mut items);
    }
    if let Some(cid) = q.class_id {
        items.add("self", C_VARIABLE, "the instance", "");
        if q.sem.class(cid).is_some_and(|c| c.parent.is_some()) {
            items.add("super", C_KEYWORD, "parent class", "");
        }
    }
    if api.is_none() && q.namespace_exists("std") {
        items.add("std", C_MODULE, "namespace", "Standard library (standalone mode).");
    }
    for &(name, params, doc) in BUILTINS {
        items.add(name, C_FUNCTION, &format!("{name}({})", params.join(", ")), doc);
    }
    for k in KEYWORDS {
        items.add(k, C_KEYWORD, "keyword", "");
    }
    Value::Array(items.out)
}
