//! The declarations of a `.buke` file, collected from the syntax tree of the parser (classes
//! still intact), with the types the checker found where it ran.

use buke::ast::{Block, ClassDecl, Expr, ExprId, ExprKind, FuncDecl, Ident, Program, Stmt, StmtKind, TypeExpr, TypeKind};
use buke::check::{Checked, Type};
use buke::diag::Span;

use crate::lsp::text::{to_u32, to_usize};

const MAX_DETAIL: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Func,
    Var,
    Const,
    Param,
    Class,
    Field,
    Method,
    /// A name bound by `import` or `from ... import`.
    Import,
}

#[derive(Clone, Debug)]
pub struct Decl {
    pub name: String,
    pub kind: Kind,
    pub span: Span,
    /// The class of a field or method, and of the locals of a method.
    pub class: Option<String>,
    /// The function or method a parameter or local belongs to (`None`: module level).
    pub func: Option<String>,
    /// First and last line (1-based) a local is visible on, in the text that was parsed.
    pub lines: (u32, u32),
    /// The type as the source writes it.
    pub written: Option<String>,
    pub ty: Option<Type>,
    /// The dotted path an import names.
    pub path: Option<String>,
    /// The declaration line(s) shown by hover.
    pub detail: String,
    pub doc: String,
    /// Parameters of a function or method, as written (`name: type = default`).
    pub params: Vec<String>,
}

#[derive(Default)]
pub struct Index {
    pub decls: Vec<Decl>,
}

struct Walker<'a> {
    lines: Vec<&'a str>,
    checked: Option<&'a Checked>,
    out: Vec<Decl>,
    class: Option<String>,
    func: Option<String>,
}

pub fn indent_of(line: &str) -> usize {
    line.len().saturating_sub(line.trim_start().len())
}

pub fn is_blank(line: &str) -> bool {
    let t = line.trim_start();
    t.is_empty() || t.starts_with('#')
}

/// The last line (1-based) of the block that starts after `line` (1-based) and is indented more
/// than `indent` (`inclusive`: at least `indent`).
pub fn block_end(lines: &[&str], line: u32, indent: usize, inclusive: bool) -> u32 {
    let mut end = line;
    for (i, l) in lines.iter().enumerate().skip(to_usize(line)) {
        if !is_blank(l) && (indent_of(l) < indent || (!inclusive && indent_of(l) == indent)) {
            break;
        }
        end = to_u32(i.saturating_add(1));
    }
    end
}

pub fn type_text(t: &TypeExpr) -> String {
    match &t.kind {
        TypeKind::Int => "int".into(),
        TypeKind::Float => "float".into(),
        TypeKind::Bool => "bool".into(),
        TypeKind::Str => "str".into(),
        TypeKind::Bytes => "bytes".into(),
        TypeKind::Entity => "Entity".into(),
        TypeKind::Vec2 => "Vec2".into(),
        TypeKind::Vec3 => "Vec3".into(),
        TypeKind::Vec4 => "Vec4".into(),
        TypeKind::Any => "Any".into(),
        TypeKind::Named(n) => n.clone(),
        TypeKind::List(None) => "List".into(),
        TypeKind::List(Some(e)) => format!("List[{}]", type_text(e)),
        TypeKind::Dict(None) => "Dict".into(),
        TypeKind::Dict(Some(kv)) => format!("Dict[{}, {}]", type_text(&kv.0), type_text(&kv.1)),
    }
}

/// The `"""docstring"""` that opens a body.
fn docstring(b: &Block) -> String {
    match b.stmts.first().map(|s| &s.kind) {
        Some(StmtKind::Expr(Expr { kind: ExprKind::Str(s), .. })) => s.trim().to_string(),
        _ => String::new(),
    }
}

impl<'a> Walker<'a> {
    fn line(&self, n: u32) -> &'a str {
        self.lines.get(to_usize(n).saturating_sub(1)).copied().unwrap_or("")
    }

    fn checked_type(&self, id: ExprId) -> Option<Type> {
        let c = self.checked?;
        let t = c.types.get(id.idx())?;
        (!matches!(t, Type::Any | Type::Void)).then(|| t.clone())
    }

    fn add(&mut self, name: &Ident, kind: Kind) -> Option<&mut Decl> {
        // Copied into every declaration of the line, so long lines are cut.
        let header: String = self.line(name.span.line).trim().trim_end_matches(':').chars().take(MAX_DETAIL).collect();
        self.out.push(Decl {
            name: name.name.clone(),
            kind,
            span: name.span,
            class: self.class.clone(),
            func: self.func.clone(),
            lines: (name.span.line, u32::MAX),
            written: None,
            ty: self.checked_type(name.id),
            path: None,
            detail: header,
            doc: String::new(),
            params: Vec::new(),
        });
        self.out.last_mut()
    }

    /// A local of the statement at `stmt_line`: visible to the end of its block.
    fn local(&mut self, name: &Ident, kind: Kind, written: Option<&TypeExpr>) {
        let indent = indent_of(self.line(name.span.line));
        let end = block_end(&self.lines, name.span.line, indent, true);
        if let Some(d) = self.add(name, kind) {
            d.lines = (name.span.line, end);
            d.written = written.map(type_text);
        }
    }

    /// A variable of a `for` or a parameter: visible in the block its statement opens.
    fn header_local(&mut self, name: &Ident, header_line: u32, kind: Kind, written: Option<&TypeExpr>) {
        let end = block_end(&self.lines, header_line, indent_of(self.line(header_line)), false);
        if let Some(d) = self.add(name, kind) {
            d.lines = (header_line, end);
            d.written = written.map(type_text);
        }
    }

    fn func(&mut self, f: &FuncDecl, kind: Kind) {
        let header = f.name.span.line;
        let params: Vec<String> =
            f.params.iter().map(|p| p.ty.as_ref().map_or(p.name.name.clone(), |t| format!("{}: {}", p.name.name, type_text(t)))).collect();
        let ret = f.ret.as_ref().map(type_text);
        let ret_text = ret.as_ref().map_or(String::new(), |r| format!(" -> {r}"));
        let detail = format!("func {}({}){ret_text}", f.name.name, params.join(", "));
        let detail: String = detail.chars().take(MAX_DETAIL).collect();
        let doc = docstring(&f.body);
        let end = block_end(&self.lines, header, indent_of(self.line(header)), false);
        if let Some(d) = self.add(&f.name, kind) {
            d.detail = detail;
            d.doc = doc;
            d.params = params;
            d.written = ret;
            d.ty = None;
            d.lines = (header, end);
        }
        let outer = self.func.replace(f.name.name.clone());
        for p in &f.params {
            self.header_local(&p.name, header, Kind::Param, p.ty.as_ref());
        }
        self.block(&f.body);
        self.func = outer;
    }

    fn block(&mut self, b: &Block) {
        for s in &b.stmts {
            self.stmt(s);
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "only statements that declare a name are indexed")]
    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Var { name, ty, .. } => self.local(name, Kind::Var, ty.as_ref()),
            StmtKind::Const { name, ty, .. } => self.local(name, Kind::Const, ty.as_ref()),
            StmtKind::If { arms, else_body } => {
                for (_, b) in arms {
                    self.block(b);
                }
                if let Some(b) = else_body {
                    self.block(b);
                }
            }
            StmtKind::While { body, .. } => self.block(body),
            StmtKind::ForRange { var, body, .. } => {
                self.header_local(var, s.span.line, Kind::Var, None);
                self.block(body);
            }
            StmtKind::ForIn { var, var2, body, .. } => {
                self.header_local(var, s.span.line, Kind::Var, None);
                if let Some(v) = var2 {
                    self.header_local(v, s.span.line, Kind::Var, None);
                }
                self.block(body);
            }
            StmtKind::Match { arms, .. } => {
                for a in arms {
                    self.block(&a.body);
                }
            }
            StmtKind::Import { path, alias } => {
                if let Some(last) = alias.as_ref().or_else(|| path.last()) {
                    let full = join(path);
                    if let Some(d) = self.add(last, Kind::Import) {
                        d.path = Some(full);
                    }
                }
            }
            StmtKind::FromImport { path, items } => {
                for it in items {
                    let full = format!("{}.{}", join(path), it.name.name);
                    if let Some(d) = self.add(it.alias.as_ref().unwrap_or(&it.name), Kind::Import) {
                        d.path = Some(full);
                    }
                }
            }
            StmtKind::Func(f) => self.func(f, Kind::Func),
            StmtKind::Class(c) => self.class_decl(c),
            _ => {}
        }
    }

    fn class_decl(&mut self, c: &ClassDecl) {
        let header = c.name.span.line;
        let decorators = c.decorators.iter().fold(String::new(), |out, d| out + "@" + &d.name.name + " ");
        let detail = format!("{decorators}class {}", c.name.name);
        let end = block_end(&self.lines, header, indent_of(self.line(header)), false);
        if let Some(d) = self.add(&c.name, Kind::Class) {
            d.detail = detail;
            d.doc = c.doc.clone().unwrap_or_default();
            d.lines = (header, end);
        }
        self.class = Some(c.name.name.clone());
        for f in &c.fields {
            if let Some(d) = self.add(&f.name, Kind::Field) {
                d.written = f.ty.as_ref().map(type_text);
            }
        }
        for m in &c.methods {
            self.func(m, Kind::Method);
        }
        self.class = None;
    }
}

fn join(path: &[Ident]) -> String {
    path.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(".")
}

impl Index {
    pub fn build(text: &str, program: &Program, checked: Option<&Checked>) -> Index {
        let lines = crate::lsp::text::lines(text);
        let mut w = Walker { lines, checked, out: Vec::new(), class: None, func: None };
        for s in &program.stmts {
            w.stmt(s);
        }
        Index { decls: w.out }
    }

    pub fn class(&self, name: &str) -> Option<&Decl> {
        self.decls.iter().find(|d| d.kind == Kind::Class && d.name == name)
    }

    pub fn member<'a>(&'a self, class: &'a str, name: &str) -> Option<&'a Decl> {
        self.members(class).find(|d| d.name == name)
    }

    pub fn members<'a>(&'a self, class: &'a str) -> impl Iterator<Item = &'a Decl> + 'a {
        self.decls.iter().filter(move |d| matches!(d.kind, Kind::Field | Kind::Method) && d.class.as_deref() == Some(class))
    }

    /// Names declared at module level.
    pub fn module(&self) -> impl Iterator<Item = &Decl> {
        self.decls.iter().filter(|d| d.func.is_none() && d.class.is_none())
    }
}

/// The class and function around `line` (0-based), read from the current text so that it holds
/// while the file does not parse.
pub fn enclosing(lines: &[&str], line: usize, column: usize) -> (Option<String>, Option<String>) {
    let here = lines.get(line).copied().unwrap_or("");
    let mut limit = if is_blank(here) { column.min(indent_of(here)).max(here.len().min(column)) } else { indent_of(here) };
    let (mut class, mut func) = (None, None);
    let name_after = |t: &str| t.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().map(str::to_string);
    for l in lines.iter().take(line.saturating_add(1)).rev() {
        if is_blank(l) || indent_of(l) >= limit {
            continue;
        }
        let t = l.trim_start();
        if let Some(rest) = t.strip_prefix("func ") {
            func = func.or_else(|| name_after(rest.trim_start()));
            limit = indent_of(l);
        } else if let Some(rest) = t.strip_prefix("class ") {
            class = name_after(rest.trim_start());
            break;
        } else {
            limit = limit.min(indent_of(l).saturating_add(1));
        }
    }
    (class, func)
}
