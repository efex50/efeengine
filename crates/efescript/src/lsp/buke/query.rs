//! Hover, go-to-definition and signature help backed by [`SemanticIndex`].

use super::format::{append_section, code, describe_decl, describe_item, describe_member, effect_note};
use super::resolve::{await_kind_label, call_label, chain_to, name_at, open_call, Item, Query};
use super::{range, State};
use crate::lsp::text;
use buke::analysis::{self, DeclId, DeclKind, RefTarget, PRELUDE_SOURCE, PRELUDE_URI};
use buke::check::TypeTestTarget;
use buke::lexer;
use efevm::api::ApiIndex;
use serde_json::{json, Value};

fn loc_json(uri: &str, lines: &[&str], span: buke::Span) -> Value {
    json!({"uri": uri, "range": range(lines, span)})
}

fn prelude_loc(span: buke::Span) -> Value {
    let lines = text::lines(PRELUDE_SOURCE);
    loc_json(PRELUDE_URI, &lines, span)
}

fn decl_target_span(q: &Query<'_>, id: DeclId) -> Option<(bool, buke::Span)> {
    let d = q.sem.decl(id)?;
    if d.is_prelude {
        return Some((true, d.span));
    }
    if d.kind == DeclKind::SelfParam {
        if let Some(cls) = d.class.and_then(|cid| q.sem.class(cid)) {
            return Some((false, cls.name_span));
        }
    }
    Some((false, d.span))
}

pub fn hover(state: &State, api: Option<&ApiIndex>, src: &str, line: u32, character: u32) -> Value {
    let q = Query::new(state, api, src, line, character);
    if q.state.fresh {
        if let Some(d) = q.sem.decl_at(q.off) {
            return json!({
                "contents": {"kind": "markdown", "value": describe_decl(&q, d, false)},
                "range": range(&q.lines, d.span)
            });
        }
        if let Some((_cid, pid)) = q.sem.super_at(q.off) {
            let text = match pid.and_then(|id| q.sem.class(id)) {
                Some(parent) => {
                    let mut md = code(&format!("super -> {}", parent.name));
                    append_section(&mut md, &parent.doc);
                    md
                }
                None => code("super"),
            };
            if let Some((_, span)) = name_at(src, line, character) {
                return json!({"contents": {"kind": "markdown", "value": text}, "range": range(&q.lines, span)});
            }
        }
        if let Some(r) = q.sem.reference_at(q.off) {
            let md = match &r.target {
                RefTarget::Decl(id) => q.sem.decl(*id).map(|d| describe_decl(&q, d, false)),
                RefTarget::Capture { decl: Some(id), .. } => q.sem.decl(*id).map(|d| describe_decl(&q, d, true)),
                RefTarget::ClassField { class, slot, .. } => {
                    q.sem.class(*class).and_then(|c| c.fields.get(text::to_usize(*slot))).map(|m| describe_member(q.sem, m, false, false))
                }
                RefTarget::ClassMethod { class, slot, .. } => {
                    q.sem.class(*class).and_then(|c| c.methods.get(text::to_usize(*slot))).map(|m| describe_member(q.sem, m, false, false))
                }
                RefTarget::BoundMethod { class, slot, .. } => {
                    q.sem.class(*class).and_then(|c| c.methods.get(text::to_usize(*slot))).map(|m| describe_member(q.sem, m, true, false))
                }
                RefTarget::SuperMethod { parent_class, slot, .. } => {
                    let parent = q.sem.class(*parent_class);
                    let member = match slot {
                        None => parent.and_then(|p| p.init.as_ref()),
                        Some(s) => parent.and_then(|p| p.methods.get(text::to_usize(*s))),
                    };
                    member.map(|m| describe_member(q.sem, m, false, true))
                }
                RefTarget::ClassCtor { class, .. } => q.sem.class(*class).map(|cls| {
                    let params = cls.ctor_sig.param_labels_no_default();
                    let mut md = code(&call_label(&cls.name, &params, &cls.name));
                    if let Some(init) = &cls.init {
                        append_section(&mut md, &format!("Initialized by `{}.init`.", init.declaring_class_name));
                    }
                    append_section(&mut md, &effect_note(cls.ctor_effect.as_ref()));
                    append_section(&mut md, &cls.doc);
                    md
                }),
                RefTarget::Closure(_, did) | RefTarget::PreludeFunc { decl: did, .. } => {
                    q.sem.decl(*did).map(|d| describe_decl(&q, d, false))
                }
                RefTarget::EngineFn { namespace, name } => {
                    q.api.and_then(|a| a.function(namespace, name)).map(|f| describe_item(&q, &Item::Host(f), name))
                }
                RefTarget::Namespace(ns) => Some(describe_item(&q, &Item::Namespace(ns.clone()), ns)),
                RefTarget::StructType(s) => q.api.and_then(|a| a.struct_type(s)).map(|st| describe_item(&q, &Item::Struct(st), s)),
                RefTarget::Await(ak) => {
                    let (label, params, doc) = await_kind_label(*ak);
                    Some(describe_item(&q, &Item::AwaitIntrinsic { name: label, params, doc }, label))
                }
                RefTarget::TypeTest(tt) => Some(code(&analysis::format_type_test_in(q.sem, tt))),
                RefTarget::Builtin(_)
                | RefTarget::Method(_)
                | RefTarget::DynMethod { .. }
                | RefTarget::Capture { decl: None, .. }
                | RefTarget::Unresolved => None,
            };
            if let Some(value) = md {
                return json!({"contents": {"kind": "markdown", "value": value}, "range": range(&q.lines, r.span)});
            }
        }
    }
    let Some((chain, span)) = name_at(src, line, character) else { return Value::Null };
    let name = chain.last().cloned().unwrap_or_default();
    let Some(item) = q.resolve(&chain) else { return Value::Null };
    json!({"contents": {"kind": "markdown", "value": describe_item(&q, &item, &name)}, "range": range(&q.lines, span)})
}

pub fn definition(state: &State, api: Option<&ApiIndex>, uri: &str, src: &str, line: u32, character: u32) -> Value {
    let q = Query::new(state, api, src, line, character);
    if q.state.fresh {
        if let Some(r) = q.sem.reference_at(q.off) {
            let hit = match &r.target {
                RefTarget::Decl(id) => decl_target_span(&q, *id),
                RefTarget::Capture { decl: Some(id), .. } => decl_target_span(&q, *id),
                RefTarget::ClassField { decl, .. } | RefTarget::ClassMethod { decl, .. } | RefTarget::BoundMethod { decl, .. } => {
                    decl_target_span(&q, *decl)
                }
                RefTarget::SuperMethod { decl: Some(did), .. } => decl_target_span(&q, *did),
                RefTarget::ClassCtor { decl, init_decl, .. } => decl_target_span(&q, init_decl.unwrap_or(*decl)),
                RefTarget::Closure(_, did) => decl_target_span(&q, *did),
                RefTarget::PreludeFunc { span, .. } => Some((true, *span)),
                RefTarget::TypeTest(TypeTestTarget::Class(cid)) => q.sem.class(*cid).map(|c| (false, c.name_span)),
                RefTarget::EngineFn { .. } | RefTarget::Namespace(_) | RefTarget::StructType(_) => {
                    q.sem.module_decl(&r.name).filter(|d| d.kind == DeclKind::Import).map(|d| (false, d.span))
                }
                RefTarget::Capture { decl: None, .. }
                | RefTarget::SuperMethod { decl: None, .. }
                | RefTarget::Builtin(_)
                | RefTarget::Method(_)
                | RefTarget::DynMethod { .. }
                | RefTarget::TypeTest(_)
                | RefTarget::Await(_)
                | RefTarget::Unresolved => None,
            };
            if let Some((is_prelude, span)) = hit {
                return if is_prelude { prelude_loc(span) } else { loc_json(uri, &q.lines, span) };
            }
        }
        if let Some(parent) = q.sem.super_at(q.off).and_then(|(_, pid)| pid).and_then(|pid| q.sem.class(pid)) {
            return loc_json(uri, &q.lines, parent.name_span);
        }
    }
    let Some((chain, _)) = name_at(src, line, character) else { return Value::Null };
    match q.resolve(&chain) {
        Some(Item::Decl(d)) => {
            if d.is_prelude {
                prelude_loc(d.span)
            } else if d.kind == DeclKind::SelfParam {
                let span = d.class.and_then(|cid| q.sem.class(cid)).map_or(d.span, |cls| cls.name_span);
                loc_json(uri, &q.lines, span)
            } else {
                loc_json(uri, &q.lines, d.span)
            }
        }
        Some(Item::ClassMember { member, .. }) => loc_json(uri, &q.lines, member.span),
        Some(Item::SuperClass(parent)) => loc_json(uri, &q.lines, parent.name_span),
        Some(_) if chain.len() == 1 => chain
            .first()
            .and_then(|n| q.sem.module_decl(n).filter(|d| d.kind == DeclKind::Import))
            .map_or(Value::Null, |d| loc_json(uri, &q.lines, d.span)),
        _ => Value::Null,
    }
}

pub fn signature_help(state: &State, api: Option<&ApiIndex>, src: &str, line: u32, character: u32) -> Value {
    let off = text::byte_offset(src, line, character);
    let toks = lexer::lex(src.get(..off).unwrap_or(src)).tokens;
    let Some((paren, commas, keyword)) = open_call(&toks) else { return Value::Null };
    let Some(callee) = paren.checked_sub(1) else { return Value::Null };
    let chain = chain_to(&toks, callee);
    let q = Query::new(state, api, src, line, character);
    let Some(name) = chain.last() else { return Value::Null };
    let sig = if let Some(item) = q.resolve(&chain) {
        q.callable_sig_of_item(&item, name)
    } else if chain == ["time", "sleep"] {
        Some((vec!["seconds: float".into()], String::new(), "Suspends the current task for `seconds` seconds.".into()))
    } else if chain == ["time", "next_frame"] {
        Some((Vec::new(), String::new(), "Suspends the current task until the next frame/tick.".into()))
    } else {
        None
    };
    let Some((params, ret, doc)) = sig else { return Value::Null };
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
