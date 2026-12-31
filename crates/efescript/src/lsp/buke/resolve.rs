//! Shared token/cursor scanning and semantic item resolution backed by [`SemanticIndex`].
//!
//! Never reimplements inheritance or dispatch: classes, inherited members, `super` targets,
//! captures, narrowings and signatures are all read from the compiler-owned index.

use super::State;
use crate::lsp::text;
use buke::analysis::{self, CallableSig, ClassInfo, Decl, DeclKind, MemberInfo, MemberSpec, ScopeId, SemanticIndex};
use buke::check::{AwaitKind, Type};
use buke::lexer::{self, Tok, Token};
use buke::metadata::ClassId;
use buke::structs::{self, FieldKind};
use efevm::api::{ApiIndex, HostFn, StructDesc};

pub(super) const BUILTINS: &[(&str, &[&str], &str)] = &[
    ("Vec2", &["x: float", "y: float"], "A 2D vector."),
    ("Vec3", &["x: float", "y: float", "z: float"], "A 3D vector."),
    ("Vec4", &["x: float", "y: float", "z: float", "w: float"], "A 4D vector."),
    ("abs", &["x"], "Absolute value."),
    ("bytes", &["value"], "Creates a byte buffer from an integer length or UTF-8 string."),
    ("float", &["value"], "Converts to `float`."),
    ("gc_collect", &[], "Asks for a garbage collection."),
    ("int", &["value"], "Converts to `int`."),
    ("len", &["value"], "Length of a string, bytes, list or dict."),
    ("max", &["a", "b"], "The largest argument."),
    ("min", &["a", "b"], "The smallest argument."),
    ("print", &["value"], "Writes a line to the module's output."),
    ("repr", &["value"], "The value as source-like text."),
    ("spawn_task", &["callable", "...args"], "Schedules a cooperative task and returns `null`."),
    ("str", &["value"], "The value as text."),
    ("type_of", &["value"], "The type name of a value."),
];

pub(super) const AWAIT_INTRINSICS: &[(&str, &[&str], &str)] = &[
    ("next_frame", &[], "Suspends the current task until the next frame/tick."),
    ("sleep", &["seconds: float"], "Suspends the current task for `seconds` seconds."),
];

pub(super) fn call_label(name: &str, params: &[String], ret: &str) -> String {
    let r = if ret.is_empty() { String::new() } else { format!(" -> {ret}") };
    format!("{name}({}){r}", params.join(", "))
}

pub(super) fn field_type(kind: &FieldKind) -> Option<Type> {
    match kind {
        FieldKind::Scalar(t) => Some(t.clone()),
        FieldKind::Vec(2) => Some(Type::Vec2),
        FieldKind::Vec(n) => Some(Type::VecN(*n)),
        FieldKind::Opaque => None,
    }
}

pub(super) fn written_type(sem: &SemanticIndex, api: Option<&ApiIndex>, s: &str) -> Option<Type> {
    Some(match s {
        "int" | "i32" | "i64" | "u32" => Type::Int,
        "float" | "f32" | "f64" => Type::Float,
        "bool" => Type::Bool,
        "str" => Type::Str,
        "bytes" => Type::Bytes,
        "Entity" => Type::Entity,
        "Vec2" => Type::Vec2,
        "Vec3" => Type::VecN(3),
        "Vec4" => Type::VecN(4),
        "Any" => Type::Any,
        "Callable" => Type::Callable,
        _ if s.starts_with("List") => Type::List(Box::new(Type::Any)),
        _ if s.starts_with("Dict") => Type::Dict(Box::new(Type::Any), Box::new(Type::Any)),
        _ => {
            if let Some(c) = sem.class_by_name(s) {
                return Some(Type::Class(c.id));
            }
            Type::Struct(api?.struct_type(s)?.name.clone())
        }
    })
}

/// What a dotted expression or symbol resolves to.
pub(super) enum Item<'a> {
    Decl(&'a Decl),
    /// A flattened member of a resolved class (field, method or effective `init`).
    ClassMember {
        member: &'a MemberInfo,
    },
    /// Lexical parent class selected by `super` inside a method.
    SuperClass(&'a ClassInfo),
    Namespace(String),
    Host(&'a HostFn),
    Struct(&'a StructDesc),
    Field {
        owner: String,
        name: String,
        ty: Option<Type>,
        doc: String,
    },
    Method {
        owner: String,
        spec: MemberSpec,
    },
    Builtin(&'static str, &'static [&'static str], &'static str),
    AwaitIntrinsic {
        name: &'static str,
        params: &'static [&'static str],
        doc: &'static str,
    },
}

pub(super) struct Query<'a> {
    pub state: &'a State,
    pub sem: &'a SemanticIndex,
    pub api: Option<&'a ApiIndex>,
    pub lines: Vec<&'a str>,
    /// 0-based cursor line.
    pub line: usize,
    /// Byte offset of the cursor in the current text.
    pub off: usize,
    /// Enclosing lexical scope from the semantic index (byte-span or line fallback).
    pub scope: Option<ScopeId>,
    pub class_id: Option<ClassId>,
}

impl<'a> Query<'a> {
    pub fn new(state: &'a State, server_api: Option<&'a ApiIndex>, src: &'a str, line: u32, utf16: u32) -> Query<'a> {
        let lines = text::lines(src);
        let line_idx = text::to_usize(line);
        let off = text::byte_offset(src, line, utf16);
        let line1 = line.saturating_add(1);
        let here = lines.get(line_idx).copied().unwrap_or("");
        let col: usize = here.chars().take(text::char_col(here, utf16)).map(char::len_utf8).sum();
        let sem = &state.semantic;
        let scope = if state.fresh {
            sem.scope_at(off).or_else(|| sem.scope_at_line(line1))
        } else {
            sem.scope_at_line(line1).or_else(|| fallback_scope_by_indent(sem, &lines, line_idx, col)).or_else(|| sem.scope_at(off))
        };
        let class_id = sem
            .enclosing_class(scope)
            .or_else(|| enclosing_class_name(&lines, line_idx, col).and_then(|name| sem.any_class_by_name(&name)).map(|c| c.id));
        Query { state, sem, api: Some(state.api(server_api)), lines, line: line_idx, off, scope, class_id }
    }

    pub fn line1(&self) -> u32 {
        text::to_u32(self.line).saturating_add(1)
    }

    pub fn in_init(&self) -> bool {
        if self.sem.in_init_method(self.scope) {
            return true;
        }
        let here = self.lines.get(self.line).copied().unwrap_or("");
        enclosing_func_name(&self.lines, self.line, here.len()).as_deref() == Some("init")
    }

    pub fn effective_type(&self, d: &Decl) -> Type {
        if let Some(nt) = self.sem.narrowed_type(d.id, self.scope, self.off, self.line1()) {
            return nt.clone();
        }
        if d.ty != Type::Any {
            return d.ty.clone();
        }
        d.written_ty.as_deref().and_then(|w| written_type(self.sem, self.api, w)).unwrap_or(Type::Any)
    }

    pub fn namespace_exists(&self, path: &str) -> bool {
        if path == "buke" || path.starts_with("buke.") {
            return false;
        }
        let prefix = format!("{path}.");
        self.api.is_some_and(|a| a.namespaces.iter().any(|n| n.name == path || n.name.starts_with(&prefix)))
    }

    pub fn path_item(&self, path: &str) -> Option<Item<'a>> {
        let api = self.api?;
        if path == "buke" || path.starts_with("buke.") {
            return None;
        }
        if self.namespace_exists(path) {
            return Some(Item::Namespace(path.to_string()));
        }
        let (ns, name) = path.rsplit_once('.')?;
        if matches!(ns, "engine.time" | "std.time") {
            if let Some(&(n, params, doc)) = AWAIT_INTRINSICS.iter().find(|(n, ..)| *n == name) {
                return Some(Item::AwaitIntrinsic { name: n, params, doc });
            }
        }
        if let Some(f) = api.function(ns, name) {
            return Some(Item::Host(f));
        }
        api.struct_type(&format!("mod:{ns}/{name}")).or_else(|| api.struct_type(name)).map(Item::Struct)
    }

    pub fn head(&self, name: &str) -> Option<Item<'a>> {
        if name == "self" {
            let cid = self.class_id?;
            let cls = self.sem.class(cid)?;
            return Some(Item::Decl(self.sem.decl(cls.decl)?));
        }
        if name == "super" {
            let cid = self.class_id?;
            let pid = self.sem.class(cid)?.parent?;
            return Some(Item::SuperClass(self.sem.class(pid)?));
        }
        if let Some(d) = self.sem.resolve_name(name, self.scope) {
            if d.kind == DeclKind::Import {
                return d.import_path.as_deref().and_then(|p| self.path_item(p)).or(Some(Item::Decl(d)));
            }
            return Some(Item::Decl(d));
        }
        if let Some(&(n, params, doc)) = BUILTINS.iter().find(|(n, ..)| *n == name) {
            return Some(Item::Builtin(n, params, doc));
        }
        if name == "next_frame" {
            return Some(Item::AwaitIntrinsic {
                name: "next_frame",
                params: &[],
                doc: "Suspends the current task until the next frame/tick (call with `await`).",
            });
        }
        if self.namespace_exists(name) {
            return Some(Item::Namespace(name.to_string()));
        }
        self.api.and_then(|a| a.struct_type(name)).map(Item::Struct)
    }

    fn value_type(&self, item: &Item<'a>) -> Option<Type> {
        match item {
            Item::Decl(d) => {
                if matches!(d.kind, DeclKind::Class | DeclKind::ScriptClass) {
                    if let Some(cid) = d.class {
                        return Some(Type::Class(cid));
                    }
                }
                if matches!(d.kind, DeclKind::Func | DeclKind::LocalFunc | DeclKind::Method | DeclKind::PreludeFunc | DeclKind::Provide) {
                    return Some(Type::Callable);
                }
                Some(self.effective_type(d))
            }
            Item::ClassMember { member, .. } => Some(member.ty.clone()),
            Item::Field { ty, .. } => ty.clone(),
            Item::SuperClass(_)
            | Item::Namespace(_)
            | Item::Host(_)
            | Item::Struct(_)
            | Item::Method { .. }
            | Item::Builtin(..)
            | Item::AwaitIntrinsic { .. } => None,
        }
    }

    pub fn member(&self, of: &Item<'a>, name: &str) -> Option<Item<'a>> {
        match of {
            Item::Namespace(p) => self.path_item(&format!("{p}.{name}")),
            Item::SuperClass(parent) => {
                let m = if name == "init" { parent.init.as_ref()? } else { parent.methods.iter().find(|m| m.name == name)? };
                Some(Item::ClassMember { member: m })
            }
            Item::Decl(d) if matches!(d.kind, DeclKind::Class | DeclKind::ScriptClass) => {
                let cid = d.class?;
                let member = self.sem.class_member(cid, name)?;
                Some(Item::ClassMember { member })
            }
            Item::Decl(_) | Item::ClassMember { .. } | Item::Field { .. } => {
                let t = self.value_type(of)?;
                if let Type::Class(cid) = t {
                    let member = self.sem.class_member(cid, name)?;
                    return Some(Item::ClassMember { member });
                }
                if let Type::Struct(s) | Type::OptStruct(s) = &t {
                    let desc = self.api?.struct_type(s)?;
                    let layout = structs::StructLayout::of(desc);
                    let (i, f) = layout.field(name)?;
                    let doc = desc.fields.get(i).map(|x| x.doc.clone()).unwrap_or_default();
                    return Some(Item::Field { owner: s.clone(), name: name.to_string(), ty: field_type(&f.kind), doc });
                }
                if analysis::vec_components(&t).contains(&name) {
                    return Some(Item::Field {
                        owner: analysis::format_type_in(self.sem, &t),
                        name: name.to_string(),
                        ty: Some(Type::Float),
                        doc: String::new(),
                    });
                }
                let &spec = analysis::member_specs(&t).iter().find(|m| m.name == name)?;
                Some(Item::Method { owner: analysis::format_type_in(self.sem, &t), spec })
            }
            Item::Host(_) | Item::Struct(_) | Item::Method { .. } | Item::Builtin(..) | Item::AwaitIntrinsic { .. } => None,
        }
    }

    pub fn resolve(&self, chain: &[String]) -> Option<Item<'a>> {
        let (first, rest) = chain.split_first()?;
        rest.iter().try_fold(self.head(first)?, |item, name| self.member(&item, name))
    }

    pub fn callable_sig_of_item(&self, item: &Item<'a>, name: &str) -> Option<(Vec<String>, String, String)> {
        match item {
            Item::Decl(d) => {
                if let Some(ps) = &d.provide_sig {
                    let (params, ret) = analysis::format_provide_sig(ps);
                    return Some((params, ret, ps.doc.clone()));
                }
                if let Some(sig) = &d.signature {
                    return Some(sig_parts(sig, &d.doc));
                }
                if let Some(cls) = d.class.filter(|_| matches!(d.kind, DeclKind::Class)).and_then(|cid| self.sem.class(cid)) {
                    return Some(sig_parts(&cls.ctor_sig, &cls.doc));
                }
                None
            }
            Item::ClassMember { member, .. } => member.sig.as_ref().map(|sig| sig_parts(sig, &member.doc)),
            Item::Host(f) => {
                let (params, ret, _) = analysis::format_host_logical_sig(self.api?, f);
                Some((params, ret, f.doc.clone()))
            }
            Item::Struct(s) => {
                let fields = structs::StructLayout::of(s).fields;
                let params = fields.iter().filter_map(|f| Some(format!("{}: {}", f.name, field_type(&f.kind)?))).collect();
                Some((params, s.name.clone(), s.doc.clone()))
            }
            Item::Builtin(_, params, doc) => Some((strings(params), String::new(), (*doc).to_string())),
            Item::AwaitIntrinsic { params, doc, .. } => Some((strings(params), String::new(), (*doc).to_string())),
            Item::Method { spec, .. } => Some((strings(spec.params), spec.ret.to_string(), spec.doc.to_string())),
            Item::SuperClass(_) | Item::Namespace(_) | Item::Field { .. } => {
                let _ = name;
                None
            }
        }
    }
}

pub(super) fn sig_parts(sig: &CallableSig, doc: &str) -> (Vec<String>, String, String) {
    let params = sig.param_labels_no_default();
    let defaults: Vec<String> = sig.params.iter().filter_map(|p| p.default.as_ref().map(|d| format!("{} = {d}", p.name))).collect();
    let full_doc = if defaults.is_empty() {
        doc.to_string()
    } else if doc.is_empty() {
        format!("Defaults: {}", defaults.join(", "))
    } else {
        format!("{doc}\n\nDefaults: {}", defaults.join(", "))
    };
    (params, sig.ret_text.clone(), full_doc)
}

pub(super) fn strings(p: &[&str]) -> Vec<String> {
    p.iter().map(std::string::ToString::to_string).collect()
}

pub(super) fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub(super) fn indent_of(line: &str) -> usize {
    line.len().saturating_sub(line.trim_start().len())
}

pub(super) fn is_blank(line: &str) -> bool {
    let t = line.trim_start();
    t.is_empty() || t.starts_with('#')
}

/// Fallback when an incomplete edit adds lines right after a function/method's last valid line.
fn fallback_scope_by_indent(sem: &SemanticIndex, lines: &[&str], line: usize, col: usize) -> Option<ScopeId> {
    let fname = enclosing_func_name(lines, line, col)?;
    let cname = enclosing_class_name(lines, line, col);
    let cid = cname.as_deref().and_then(|n| sem.any_class_by_name(n)).map(|c| c.id);
    sem.scopes
        .iter()
        .filter(|s| s.owner.and_then(|id| sem.decl(id)).is_some_and(|d| d.name == fname && (cid.is_none() || d.class == cid)))
        .min_by_key(|s| (s.parent.is_some(), s.span.lo))
        .map(|s| s.id)
}

/// Line-based fallback for enclosing class name while the current text does not parse.
fn enclosing_class_name(lines: &[&str], line: usize, column: usize) -> Option<String> {
    let here = lines.get(line).copied().unwrap_or("");
    let mut limit = if is_blank(here) { column.min(here.len()) } else { indent_of(here) };
    let name_after = |t: &str| t.split(|c: char| !ident_char(c)).next().filter(|s| !s.is_empty()).map(str::to_string);
    for l in lines.iter().take(line.saturating_add(1)).rev() {
        let ind = indent_of(l);
        if is_blank(l) || ind >= limit {
            continue;
        }
        let t = l.trim_start();
        if let Some(rest) = t.strip_prefix("class ") {
            return name_after(rest.trim_start());
        }
        if ind == 0 {
            return None;
        }
        limit = limit.min(ind);
    }
    None
}

fn enclosing_func_name(lines: &[&str], line: usize, column: usize) -> Option<String> {
    let here = lines.get(line).copied().unwrap_or("");
    let mut limit = if is_blank(here) { column.min(here.len()) } else { indent_of(here) };
    let name_after = |t: &str| t.split(|c: char| !ident_char(c)).next().filter(|s| !s.is_empty()).map(str::to_string);
    for l in lines.iter().take(line.saturating_add(1)).rev() {
        let ind = indent_of(l);
        if is_blank(l) || ind >= limit {
            continue;
        }
        let t = l.trim_start();
        if let Some(rest) = t.strip_prefix("func ") {
            return name_after(rest.trim_start());
        }
        if t.starts_with("class ") || ind == 0 {
            return None;
        }
        limit = limit.min(ind);
    }
    None
}

/// Dotted identifier/keyword chain ending at token index `at` (supports `super.foo` and `self.foo`).
pub(super) fn chain_to(toks: &[Token], at: usize) -> Vec<String> {
    let mut chain = Vec::new();
    let mut i = at;
    while let Some(t) = toks.get(i) {
        match &t.tok {
            Tok::Ident(n) => chain.push(n.clone()),
            Tok::Super => {
                chain.push("super".into());
                break;
            }
            Tok::Int(_)
            | Tok::Float(_)
            | Tok::Str(_)
            | Tok::FStrStart
            | Tok::FStrText(_)
            | Tok::FStrExprStart
            | Tok::FStrConv(_)
            | Tok::FStrSpec(_)
            | Tok::FStrExprEnd
            | Tok::FStrEnd
            | Tok::Var
            | Tok::Const
            | Tok::Func
            | Tok::Fn
            | Tok::Class
            | Tok::Return
            | Tok::Await
            | Tok::If
            | Tok::Elif
            | Tok::Else
            | Tok::While
            | Tok::For
            | Tok::In
            | Tok::Match
            | Tok::Break
            | Tok::Continue
            | Tok::Pass
            | Tok::And
            | Tok::Or
            | Tok::Not
            | Tok::Is
            | Tok::True
            | Tok::False
            | Tok::Null
            | Tok::Import
            | Tok::From
            | Tok::As
            | Tok::Plus
            | Tok::Minus
            | Tok::Star
            | Tok::Slash
            | Tok::SlashSlash
            | Tok::Percent
            | Tok::StarStar
            | Tok::Amp
            | Tok::Pipe
            | Tok::Caret
            | Tok::Tilde
            | Tok::Shl
            | Tok::Shr
            | Tok::EqEq
            | Tok::NotEq
            | Tok::Lt
            | Tok::Le
            | Tok::Gt
            | Tok::Ge
            | Tok::Assign
            | Tok::PlusEq
            | Tok::MinusEq
            | Tok::StarEq
            | Tok::SlashEq
            | Tok::SlashSlashEq
            | Tok::PercentEq
            | Tok::AmpEq
            | Tok::PipeEq
            | Tok::CaretEq
            | Tok::ShlEq
            | Tok::ShrEq
            | Tok::ColonEq
            | Tok::Arrow
            | Tok::Dot
            | Tok::DotDot
            | Tok::Comma
            | Tok::Colon
            | Tok::LParen
            | Tok::RParen
            | Tok::LBracket
            | Tok::RBracket
            | Tok::LBrace
            | Tok::RBrace
            | Tok::At
            | Tok::Newline
            | Tok::Indent
            | Tok::Dedent
            | Tok::Eof
            | Tok::Error => break,
        }
        let dot = i.checked_sub(1).and_then(|p| toks.get(p)).is_some_and(|tk| tk.tok == Tok::Dot);
        match i.checked_sub(2) {
            Some(before) if dot => i = before,
            _ => break,
        }
    }
    chain.reverse();
    chain
}

/// Identifier or `super` token under the cursor: its dotted chain and token span.
pub(super) fn name_at(src: &str, line: u32, utf16: u32) -> Option<(Vec<String>, buke::Span)> {
    let off = text::byte_offset(src, line, utf16);
    let toks = lexer::lex(src).tokens;
    let (i, t) = toks.iter().enumerate().find(|(_, t)| {
        matches!(t.tok, Tok::Ident(_) | Tok::Super) && text::to_usize(t.span.lo) <= off && off <= text::to_usize(t.span.hi)
    })?;
    Some((chain_to(&toks, i), t.span))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CursorCtx {
    Normal,
    InFStrExpr,
    InFStrNonExpr,
}

#[expect(clippy::wildcard_enum_match_arm, reason = "only f-string delimiters change expression context")]
pub(super) fn fstr_cursor_state(toks: &[Token], off: usize) -> CursorCtx {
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

/// True when `before` (the current line up to the cursor) ends in a comment or ordinary string.
pub(super) fn in_comment_or_string(before: &str) -> bool {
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

/// Returns `(paren_token_idx, commas_before_cursor, keyword_arg)` for the innermost open call.
#[expect(clippy::wildcard_enum_match_arm, reason = "only brackets, commas, keywords and line ends matter")]
pub(super) fn open_call(toks: &[Token]) -> Option<(usize, usize, Option<String>)> {
    let (mut depth, mut commas, mut keyword) = (0usize, 0usize, None);
    for (i, tok) in toks.iter().enumerate().rev() {
        match &tok.tok {
            Tok::RParen | Tok::RBracket | Tok::RBrace | Tok::FStrExprEnd => depth = depth.saturating_add(1),
            Tok::LParen if depth == 0 => return Some((i, commas, keyword)),
            Tok::LBracket | Tok::LBrace | Tok::FStrExprStart if depth == 0 => (commas, keyword) = (0, None),
            Tok::LParen | Tok::LBracket | Tok::LBrace | Tok::FStrExprStart => depth = depth.saturating_sub(1),
            Tok::Comma if depth == 0 => commas = commas.saturating_add(1),
            Tok::Assign if depth == 0 && commas == 0 => {
                if let Some(Token { tok: Tok::Ident(n), .. }) = i.checked_sub(1).and_then(|p| toks.get(p)) {
                    keyword = Some(n.clone());
                }
            }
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

/// Formats an `AwaitKind` intrinsic label for hover/signature help.
pub(super) fn await_kind_label(kind: AwaitKind) -> (&'static str, &'static [&'static str], &'static str) {
    match kind {
        AwaitKind::Sleep => ("time.sleep", &["seconds: float"], "Suspends the current task for `seconds` seconds."),
        AwaitKind::NextFrame => ("next_frame", &[], "Suspends the current task until the next frame/tick."),
    }
}
