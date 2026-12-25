//! `@script` class lowering to plain functions and List-backed `self` operations.

use crate::ast::*;
use crate::diag::{Diagnostic, Span};
use std::collections::{HashMap, HashSet};

pub(super) struct Ids {
    pub(super) next: u32,
}

impl Ids {
    fn id(&mut self) -> ExprId {
        let id = ExprId(self.next);
        self.next = self.next.saturating_add(1);
        id
    }

    fn ident(&mut self, name: &str, span: Span) -> Ident {
        Ident { id: self.id(), name: name.to_string(), span }
    }

    fn expr(&mut self, span: Span, kind: ExprKind) -> Expr {
        Expr { id: self.id(), span, kind }
    }
}

fn mangle(class: &str, method: &str) -> String {
    format!("{class}${method}")
}

fn is_self(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Name(n) if n == "self")
}

#[expect(clippy::indexing_slicing, reason = "the parameter count was checked, or the position comes from the same list")]
pub(super) fn lower_class(c: ClassDecl, ids: &mut Ids, diags: &mut Vec<Diagnostic>) -> Option<(Vec<FuncDecl>, ScriptInfo)> {
    let errs_before = diags.len();
    // decorators
    let mut is_script = false;
    for d in &c.decorators {
        match d.name.name.as_str() {
            "script" => {
                if is_script {
                    diags.push(Diagnostic::error(d.span, "`@script` is given twice"));
                }
                if d.args.is_some() {
                    diags.push(Diagnostic::error(d.span, "`@script` takes no arguments"));
                }
                is_script = true;
            }
            "provide" => diags.push(Diagnostic::error(d.span, "`@provide` can only be used on a top-level `func`")),
            other => diags.push(Diagnostic::error(d.span, format!("unknown decorator `@{other}`"))),
        }
    }
    if let Some(base) = &c.base {
        diags.push(Diagnostic::error(base.span, "`@script` classes do not support inheritance"));
    }
    if diags.len() > errs_before {
        return None;
    }
    let class = c.name.name.clone();

    // fields
    let mut slots: HashMap<String, usize> = HashMap::new();
    for (i, f) in c.fields.iter().enumerate() {
        if slots.insert(f.name.name.clone(), i).is_some() {
            diags.push(Diagnostic::error(f.name.span, format!("field `{}` is declared twice", f.name.name)));
        }
        if let Some(t) = &f.ty
            && matches!(t.kind, TypeKind::Vec2 | TypeKind::Vec3 | TypeKind::Vec4 | TypeKind::Named(_))
        {
            diags.push(Diagnostic::error(
                t.span,
                format!("field `{}`: vector and struct fields are not supported yet in classes (use separate `float` fields)", f.name.name),
            ));
        }
        if let Some(e) = &f.init
            && let ExprKind::Call { callee, .. } = &e.kind
            && matches!(&callee.kind, ExprKind::Name(n) if n == "Vec2" || n == "Vec3" || n == "Vec4")
        {
            diags.push(Diagnostic::error(
                e.span,
                format!("field `{}`: vector and struct fields are not supported yet in classes (use separate `float` fields)", f.name.name),
            ));
        }
    }

    // methods
    let method_names: HashSet<String> = c.methods.iter().map(|m| m.name.name.clone()).collect();
    if method_names.len() != c.methods.len() {
        let mut seen = HashSet::new();
        for m in &c.methods {
            if !seen.insert(m.name.name.clone()) {
                diags.push(Diagnostic::error(m.name.span, format!("method `{}` is defined twice", m.name.name)));
            }
        }
    }
    for m in &c.methods {
        if let Some(p) = m.params.iter().find(|p| p.name.name == "self") {
            diags.push(Diagnostic::error(p.name.span, "`self` is implicit; do not declare it as a parameter"));
        }
        for d in &m.decorators {
            diags.push(Diagnostic::error(d.span, format!("`@{}` is not supported on methods", d.name.name)));
        }
        let want = match m.name.name.as_str() {
            "ready" => Some(1usize),
            "update" => Some(2usize),
            _ => None,
        };
        if let Some(n) = want {
            let sig = if n == 1 { "ready(e: Entity)" } else { "update(e: Entity, dt: float)" };
            if m.params.len() == n {
                let bad = |t: &Option<TypeExpr>, want: &TypeKind| t.as_ref().is_some_and(|t| &t.kind != want && t.kind != TypeKind::Any);
                if bad(&m.params[0].ty, &TypeKind::Entity) || (n == 2 && bad(&m.params[1].ty, &TypeKind::Float)) {
                    diags.push(Diagnostic::error(m.name.span, format!("a `@script` method must be declared as `{sig}`")));
                }
            } else {
                diags.push(Diagnostic::error(m.name.span, format!("a `@script` method must be declared as `{sig}`")));
            }
        }
    }
    if diags.len() > errs_before {
        return None;
    }

    let mut funcs = Vec::new();

    // Class$new
    let span = c.name.span;
    let mut body = Vec::new();
    let s_ident = ids.ident("s", span);
    let list_lit = ids.expr(span, ExprKind::List(Vec::new()));
    body.push(Stmt {
        span,
        kind: StmtKind::Var { name: s_ident, ty: Some(TypeExpr { kind: TypeKind::List(None), span }), init: Some(list_lit), infer: false },
    });
    for f in c.fields {
        let init = match (f.init, &f.ty) {
            (Some(e), Some(TypeExpr { kind: TypeKind::Float, .. })) => {
                let callee = ids.expr(e.span, ExprKind::Name("float".into()));
                let sp = e.span;
                ids.expr(sp, ExprKind::Call { callee: Box::new(callee), args: vec![Arg { name: None, value: e }] })
            }
            (Some(e), _) => e,
            (None, ty) => {
                let kind = match ty.as_ref().map(|t| &t.kind) {
                    Some(TypeKind::Int) => ExprKind::Int(0),
                    Some(TypeKind::Float) => ExprKind::Float(0.0),
                    Some(TypeKind::Bool) => ExprKind::Bool(false),
                    Some(TypeKind::Str) => ExprKind::Str(String::new()),
                    Some(TypeKind::Bytes) => ExprKind::Call {
                        callee: Box::new(ids.expr(f.name.span, ExprKind::Name("bytes".into()))),
                        args: vec![Arg { name: None, value: ids.expr(f.name.span, ExprKind::Int(0)) }],
                    },
                    Some(TypeKind::List(_)) => ExprKind::List(Vec::new()),
                    Some(TypeKind::Dict(_)) => ExprKind::Dict(Vec::new()),
                    _ => ExprKind::Null,
                };
                ids.expr(f.name.span, kind)
            }
        };
        let sp = init.span;
        let recv = ids.expr(sp, ExprKind::Name("s".into()));
        let push = ids.ident("push", sp);
        let callee = ids.expr(sp, ExprKind::Attr(Box::new(recv), push));
        let call = ids.expr(sp, ExprKind::Call { callee: Box::new(callee), args: vec![Arg { name: None, value: init }] });
        body.push(Stmt { span: sp, kind: StmtKind::Expr(call) });
    }
    let ret = ids.expr(span, ExprKind::Name("s".into()));
    body.push(Stmt { span, kind: StmtKind::Return(Some(ret)) });
    let new_fn = mangle(&class, "$new");
    funcs.push(FuncDecl {
        decorators: Vec::new(),
        name: ids.ident(&new_fn, span),
        params: Vec::new(),
        ret: None,
        body: Block { stmts: body, span },
    });

    // methods
    let mut info = ScriptInfo { class: class.clone(), new_fn, ready_fn: None, update_fn: None, span: c.span };
    let mut cx = Cx { class: &class, fields: &slots, methods: &method_names, ids, diags };
    for mut m in c.methods {
        rewrite_block(&mut m.body, &mut cx);
        let mangled = mangle(&class, &m.name.name);
        match m.name.name.as_str() {
            "ready" => info.ready_fn = Some(mangled.clone()),
            "update" => info.update_fn = Some(mangled.clone()),
            _ => {}
        }
        let self_param = Param {
            name: cx.ids.ident("self", m.name.span),
            ty: Some(TypeExpr { kind: TypeKind::List(None), span: m.name.span }),
            default: None,
        };
        let mut params = vec![self_param];
        params.append(&mut m.params);
        funcs.push(FuncDecl {
            decorators: Vec::new(),
            name: Ident { id: m.name.id, name: mangled, span: m.name.span },
            params,
            ret: m.ret,
            body: m.body,
        });
    }
    if cx.diags.len() > errs_before {
        return None;
    }
    Some((funcs, info))
}

struct Cx<'a> {
    class: &'a str,
    fields: &'a HashMap<String, usize>,
    methods: &'a HashSet<String>,
    ids: &'a mut Ids,
    diags: &'a mut Vec<Diagnostic>,
}

fn rewrite_block(b: &mut Block, cx: &mut Cx) {
    for s in &mut b.stmts {
        rewrite_stmt(s, cx);
    }
}

fn rewrite_stmt(s: &mut Stmt, cx: &mut Cx) {
    match &mut s.kind {
        StmtKind::Var { init: Some(e), .. } => rewrite_expr(e, cx),
        StmtKind::Const { init, .. } => rewrite_expr(init, cx),
        StmtKind::Assign { target, value, .. } => {
            rewrite_expr(target, cx);
            rewrite_expr(value, cx);
        }
        StmtKind::Return(Some(e)) | StmtKind::Expr(e) => rewrite_expr(e, cx),
        StmtKind::Func(f) => rewrite_block(&mut f.body, cx),
        StmtKind::If { arms, else_body } => {
            for (c, b) in arms {
                rewrite_expr(c, cx);
                rewrite_block(b, cx);
            }
            if let Some(b) = else_body {
                rewrite_block(b, cx);
            }
        }
        StmtKind::While { cond, body } => {
            rewrite_expr(cond, cx);
            rewrite_block(body, cx);
        }
        StmtKind::ForRange { start, end, body, .. } => {
            rewrite_expr(start, cx);
            rewrite_expr(end, cx);
            rewrite_block(body, cx);
        }
        StmtKind::ForIn { iter, body, .. } => {
            rewrite_expr(iter, cx);
            rewrite_block(body, cx);
        }
        StmtKind::Match { scrutinee, arms } => {
            rewrite_expr(scrutinee, cx);
            for a in arms {
                rewrite_block(&mut a.body, cx);
            }
        }
        StmtKind::Var { .. }
        | StmtKind::Return(_)
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Pass
        | StmtKind::Import { .. }
        | StmtKind::FromImport { .. }
        | StmtKind::Class(_) => {}
    }
}

fn rewrite_expr(e: &mut Expr, cx: &mut Cx) {
    let kind = std::mem::replace(&mut e.kind, ExprKind::Error);
    e.kind = match kind {
        ExprKind::Attr(obj, field) => {
            if is_self(&obj) {
                match cx.fields.get(&field.name) {
                    Some(&i) => {
                        let idx = cx.ids.expr(field.span, ExprKind::Int(crate::num::i64_of(i)));
                        ExprKind::Index(obj, Box::new(idx))
                    }
                    None => {
                        let msg = if cx.methods.contains(&field.name) {
                            format!("method `{}` must be called: `self.{}(...)`", field.name, field.name)
                        } else {
                            format!("class `{}` has no field `{}`", cx.class, field.name)
                        };
                        cx.diags.push(Diagnostic::error(field.span, msg));
                        ExprKind::Error
                    }
                }
            } else {
                let mut obj = obj;
                rewrite_expr(&mut obj, cx);
                ExprKind::Attr(obj, field)
            }
        }
        ExprKind::Call { callee, mut args } => {
            for a in &mut args {
                rewrite_expr(&mut a.value, cx);
            }
            match *callee {
                Expr { id, span, kind: ExprKind::Attr(obj, m) } if is_self(&obj) => {
                    if cx.methods.contains(&m.name) {
                        let new_callee = Expr { id, span, kind: ExprKind::Name(mangle(cx.class, &m.name)) };
                        args.insert(0, Arg { name: None, value: *obj });
                        ExprKind::Call { callee: Box::new(new_callee), args }
                    } else {
                        cx.diags.push(Diagnostic::error(m.span, format!("class `{}` has no method `{}`", cx.class, m.name)));
                        ExprKind::Error
                    }
                }
                mut c => {
                    rewrite_expr(&mut c, cx);
                    ExprKind::Call { callee: Box::new(c), args }
                }
            }
        }
        ExprKind::Index(a, b) => {
            let (mut a, mut b) = (a, b);
            rewrite_expr(&mut a, cx);
            rewrite_expr(&mut b, cx);
            ExprKind::Index(a, b)
        }
        ExprKind::Unary(op, x) => {
            let mut x = x;
            rewrite_expr(&mut x, cx);
            ExprKind::Unary(op, x)
        }
        ExprKind::Binary(op, l, r) => {
            let (mut l, mut r) = (l, r);
            rewrite_expr(&mut l, cx);
            rewrite_expr(&mut r, cx);
            ExprKind::Binary(op, l, r)
        }
        ExprKind::List(mut items) => {
            for i in &mut items {
                rewrite_expr(i, cx);
            }
            ExprKind::List(items)
        }
        ExprKind::Dict(mut pairs) => {
            for (k, v) in &mut pairs {
                rewrite_expr(k, cx);
                rewrite_expr(v, cx);
            }
            ExprKind::Dict(pairs)
        }
        ExprKind::FStr(mut parts) => {
            for p in &mut parts {
                if let FStrPart::Expr { expr, .. } = p {
                    rewrite_expr(expr, cx);
                }
            }
            ExprKind::FStr(parts)
        }
        ExprKind::TypeTest { mut value, target, negated } => {
            rewrite_expr(&mut value, cx);
            ExprKind::TypeTest { value, target, negated }
        }
        other @ (ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::Name(_)
        | ExprKind::Super
        | ExprKind::Error) => other,
    };
}
