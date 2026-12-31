//! Markdown hover descriptions and LSP document-symbol conversion from [`SemanticIndex`].

use super::resolve::{call_label, field_type, Item, Query};
use super::{range, State};
use crate::lsp::text;
use buke::analysis::{self, Decl, DeclKind, DocSymbol, DocSymbolKind, EffectInfo, MemberInfo, SemanticIndex};
use buke::structs;
use efevm::api::StructDesc;
use serde_json::{json, Value};
use std::fmt::Write as _;

pub(super) fn code(s: &str) -> String {
    format!("```buke\n{s}\n```")
}

pub(super) fn append_section(md: &mut String, line: &str) {
    if !line.is_empty() {
        md.push_str("\n\n");
        md.push_str(line);
    }
}

pub(super) fn effect_note(eff: Option<&EffectInfo>) -> String {
    let Some(e) = eff else { return String::new() };
    let mut parts = Vec::new();
    if e.may_suspend {
        if let Some(chain) = &e.suspend_chain {
            parts.push(format!("may suspend (`{chain}`)"));
        } else {
            parts.push("may suspend".to_string());
        }
    }
    if e.may_spawn {
        if let Some(chain) = &e.spawn_chain {
            parts.push(format!("may spawn task (`{chain}`)"));
        } else {
            parts.push("may spawn task".to_string());
        }
    }
    parts.join("; ")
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

pub(super) fn describe_member(sem: &SemanticIndex, member: &MemberInfo, is_bound: bool, is_super: bool) -> String {
    let prefix = if is_super { "super." } else { "" };
    let header = match &member.sig {
        Some(sig) => {
            let ret = if sig.ret_text.is_empty() { String::new() } else { format!(" -> {}", sig.ret_text) };
            format!("func {prefix}{}({}){ret}", member.name, sig.param_labels_no_default().join(", "))
        }
        None => format!("{}.{}: {}", member.declaring_class_name, member.name, analysis::format_type_in(sem, &member.ty)),
    };
    let mut md = code(&header);
    if is_bound {
        append_section(&mut md, "Bound method (`Callable`).");
    }
    if let Some(from) = &member.inherited_from {
        append_section(&mut md, &format!("Declared on `{from}` (inherited)."));
    } else if !member.declaring_class_name.is_empty() {
        append_section(&mut md, &format!("Declared on `{}`.", member.declaring_class_name));
    }
    if let Some(ov) = &member.overrides {
        append_section(&mut md, &format!("Overrides `{}.{}` (line {}).", ov.base_class_name, member.name, ov.base_span.line));
    }
    if let Some(sig) = &member.sig {
        let defaults: Vec<String> = sig.params.iter().filter_map(|p| p.default.as_ref().map(|d| format!("`{} = {d}`", p.name))).collect();
        if !defaults.is_empty() {
            append_section(&mut md, &format!("Defaults: {}", defaults.join(", ")));
        }
    }
    append_section(&mut md, &effect_note(member.effect.as_ref()));
    append_section(&mut md, &member.doc);
    md
}

pub(super) fn describe_decl(q: &Query<'_>, d: &Decl, captured: bool) -> String {
    let sem = q.sem;
    let eff_ty = q.effective_type(d);
    let header = sem.format_decl_header(d);
    let mut md = code(&header);

    if matches!(d.kind, DeclKind::Var | DeclKind::Const | DeclKind::Param | DeclKind::SelfParam) {
        let ty_str = analysis::format_type_in(sem, &eff_ty);
        append_section(&mut md, &format!("`{}`: {ty_str}", d.name));
        if d.kind == DeclKind::SelfParam {
            if let Some(cls) = d.class.and_then(|cid| sem.class(cid)) {
                append_section(&mut md, &format!("Implicit receiver of `{}`.", cls.name));
            }
        }
        if let Some(written) = &d.written_ty {
            if written != &ty_str {
                append_section(&mut md, &format!("Declared type: `{written}`."));
            }
        }
        if let Some(sig) = &d.signature {
            let r = if sig.ret_text.is_empty() { String::new() } else { format!(" -> {}", sig.ret_text) };
            append_section(&mut md, &format!("Callable signature: `({}){r}`.", sig.param_labels_no_default().join(", ")));
        }
        if captured {
            append_section(&mut md, "Captured from enclosing scope.");
        } else if let Some(cs) = &d.capture_state {
            if cs.in_cell {
                append_section(&mut md, "Captured in shared cell.");
            } else if cs.captured_by_closure {
                append_section(&mut md, "Captured by closure.");
            }
        }
    }
    if let Some(cls) = d.class.filter(|_| matches!(d.kind, DeclKind::Class)).and_then(|cid| sem.class(cid)) {
        if !cls.ancestors.is_empty() {
            let chain: Vec<String> = cls.ancestors.iter().filter_map(|&id| sem.class(id).map(|c| c.name.clone())).collect();
            append_section(&mut md, &format!("Inherits: `{}`.", chain.join(" -> ")));
        }
        let ctor_params = cls.ctor_sig.param_labels_no_default();
        append_section(&mut md, &format!("Constructor: `{}`.", call_label(&cls.name, &ctor_params, &cls.name)));
        append_section(&mut md, &effect_note(cls.ctor_effect.as_ref()));
    }
    if let Some(owner) = &d.declaring_class_name {
        if matches!(d.kind, DeclKind::Field | DeclKind::Method) {
            append_section(&mut md, &format!("Declared on `{owner}`."));
        }
    }
    if let Some(ov) = &d.overrides {
        append_section(&mut md, &format!("Overrides `{}.{}` (line {}).", ov.base_class_name, d.name, ov.base_span.line));
    }
    if let Some(ps) = &d.provide_sig {
        let _ = ps;
        append_section(&mut md, "Exported `@provide` function (logical signature).");
    }
    if let Some(side) = d.side {
        let target = if d.kind == DeclKind::ScriptClass { "`@script` class" } else { "frame system" };
        let where_runs = match side {
            buke::CompiledSide::Server => "server engines (and engines with no role)",
            buke::CompiledSide::Client => "client engines (and engines with no role)",
            buke::CompiledSide::Hybrid => "every engine regardless of role",
        };
        append_section(&mut md, &format!("Declared as `@{}` {target}: runs on {where_runs}.", side.decorator_name()));
    }
    if d.is_prelude {
        append_section(&mut md, "Standard prelude function (`<prelude>`).");
    }
    if let Some(sig) = &d.signature {
        if matches!(
            d.kind,
            DeclKind::Func | DeclKind::LocalFunc | DeclKind::Lambda | DeclKind::Method | DeclKind::PreludeFunc | DeclKind::Provide
        ) {
            let defaults: Vec<String> =
                sig.params.iter().filter_map(|p| p.default.as_ref().map(|v| format!("`{} = {v}`", p.name))).collect();
            if !defaults.is_empty() {
                append_section(&mut md, &format!("Defaults: {}", defaults.join(", ")));
            }
        }
    }
    append_section(&mut md, &effect_note(d.effect.as_ref()));
    append_section(&mut md, &d.doc);
    md
}

pub(super) fn describe_item(q: &Query<'_>, item: &Item<'_>, _name: &str) -> String {
    match item {
        Item::Decl(d) => describe_decl(q, d, false),
        Item::ClassMember { member, .. } => describe_member(q.sem, member, false, false),
        Item::SuperClass(parent) => {
            let mut md = code(&format!("super -> {}", parent.name));
            append_section(&mut md, &parent.doc);
            md
        }
        Item::Namespace(p) => {
            let doc = q.api.and_then(|a| a.namespace(p)).map(|n| n.doc.clone()).unwrap_or_default();
            let mut md = code(&format!("namespace {p}"));
            append_section(&mut md, &doc);
            md
        }
        Item::Host(f) => {
            let Some(api) = q.api else { return code(&f.qualified()) };
            let (params, ret, is_logical) = analysis::format_host_logical_sig(api, f);
            let mut md = code(&call_label(&f.qualified(), &params, &ret));
            if is_logical && !structs::is_binder(&f.namespace, &f.name) {
                append_section(&mut md, "Cross-module logical provider signature.");
            }
            append_section(&mut md, &f.doc);
            md
        }
        Item::Struct(s) => {
            let mut md = code(&struct_text(s));
            append_section(&mut md, &s.doc);
            md
        }
        Item::Field { owner, name, ty, doc } => {
            let ty_str = ty.as_ref().map_or_else(|| "array".to_string(), |t| analysis::format_type_in(q.sem, t));
            let mut md = code(&format!("{owner}.{name}: {ty_str}"));
            append_section(&mut md, doc);
            md
        }
        Item::Method { owner, spec } => {
            let params: Vec<String> = spec.params.iter().map(std::string::ToString::to_string).collect();
            let mut md = code(&call_label(&format!("{owner}.{}", spec.name), &params, spec.ret));
            append_section(&mut md, spec.doc);
            md
        }
        Item::Builtin(bname, params, doc) => {
            let params: Vec<String> = params.iter().map(std::string::ToString::to_string).collect();
            let mut md = code(&call_label(bname, &params, ""));
            append_section(&mut md, doc);
            md
        }
        Item::AwaitIntrinsic { name: iname, params, doc } => {
            let params: Vec<String> = params.iter().map(std::string::ToString::to_string).collect();
            let mut md = code(&call_label(iname, &params, ""));
            append_section(&mut md, "Suspends the current task (`await`).");
            append_section(&mut md, doc);
            md
        }
    }
}

fn convert_symbol(src: &str, lines: &[&str], s: &DocSymbol) -> Value {
    let kind = match s.kind {
        DocSymbolKind::Class | DocSymbolKind::ScriptClass => 5,
        DocSymbolKind::Method => 6,
        DocSymbolKind::Field => 8,
        DocSymbolKind::Func | DocSymbolKind::LocalFunc | DocSymbolKind::Provide => 12,
        DocSymbolKind::Const => 14,
        DocSymbolKind::Var => 13,
        DocSymbolKind::Component | DocSymbolKind::Event => 23,
    };
    let selection = range(lines, s.span);
    let first = s.span.line.saturating_sub(1);
    let mut last = if s.full_span.line > 0 { byte_line_in(src, text::to_usize(s.full_span.hi)).max(first) } else { first };
    // Avoid trailing blank lines inflating ranges.
    while last > first && lines.get(text::to_usize(last)).is_none_or(|l| l.trim().is_empty()) {
        last = last.saturating_sub(1);
    }
    let end = lines.get(text::to_usize(last)).map_or(0, |l| text::utf16_col(l, l.chars().count()));
    let children: Vec<Value> = s.children.iter().map(|c| convert_symbol(src, lines, c)).collect();
    json!({
        "name": s.name,
        "detail": s.detail,
        "kind": kind,
        "range": text::range_json(first, 0, last, end),
        "selectionRange": selection,
        "children": children
    })
}

/// Converts compiler-owned [`SemanticIndex::doc_symbols`] into LSP `DocumentSymbol` JSON.
pub fn document_symbols(state: &State, src: &str) -> Value {
    let lines = text::lines(src);
    let out: Vec<Value> = state.semantic.doc_symbols.iter().map(|s| convert_symbol(src, &lines, s)).collect();
    Value::Array(out)
}

fn byte_line_in(src: &str, byte_hi: usize) -> u32 {
    if byte_hi == 0 || src.is_empty() {
        return 0;
    }
    let end = byte_hi.saturating_sub(1).min(src.len());
    let mut line = 0u32;
    for b in src.bytes().take(end) {
        if b == b'\n' {
            line = line.saturating_add(1);
        }
    }
    line
}
