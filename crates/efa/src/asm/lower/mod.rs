//! Lowering: the AST of one `.efa` file as a [`link::Unit`](crate::link::Unit), linked into a
//! verified `efevm::Module` by [`crate::link::link`].
//!
//! The rules (name resolution, immediates, hidden temporaries, call windows, nregs, builder
//! call order, data layout, names and lines) are those of `docs/efa-syntax.md` sections 4 to 9
//! and 16. The work is split along the linker's phases:
//! - [`Unit::declare`](crate::link::Unit::declare): constants, structs, imports, functions,
//!   data sizes, globals, table, memory, scratch, `use` aliases and provides; everything that
//!   decides indices and layout;
//! - `resolve`: patches the indices and addresses the linker assigned, makes the public items
//!   of the used files visible as `alias.item`, and evaluates global initial values, data bytes
//!   and table entries;
//! - `define`: function bodies (`func.rs`).
//!
//! `value.rs` types immediates. It never panics; it collects as many diagnostics as it can,
//! and reports each problem in exactly one phase.

use std::collections::{HashMap, HashSet};

use efevm::api::ApiIndex;

use efevm::{FuncType, Op, ValType};

use super::ast::{self, DataDecl, DataKind, FuncDecl, GlobalDecl, Ident, Operand, Span, TableDecl, TableEntry, Ty};
use super::diag::{Diagnostic, Suggester};
use crate::link::{self, DefineCx, ResolveCx, Resolved, Space, Symbol};
use consts::Fold;
use data::{data_bytes, global_init, konst_bits, prim_of};
use value::{raw_reg, Konst, Val};

mod consts;
mod data;
mod declare;
mod func;
mod value;

/// Reserved words: they cannot be declared as names of anything.
pub(crate) const RESERVED: &[&str] = &[
    "import", "memory", "const", "global", "table", "fn", "export", "mut", "reg", "nregs", "null", "db", "dw", "dd", "dq", "resb", "i32",
    "i64", "f32", "f64", "inf", "nan", "use", "as", "pub", "provide", "struct", "scratch",
];

type Res<T> = Result<T, Diagnostic>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum VKind {
    Const,
    /// A const that depends on a data address or an event id: its value is computed in
    /// `resolve` (a placeholder until then).
    LateConst,
    Data,
    DataLen,
    /// `ns.name.id` of an `import event`: known only after the linker numbered the events.
    Event,
}

/// A `const`, a data symbol or a `NAME.len`.
struct ValueInfo {
    pub val: Val,
    pub span: Span,
    pub kind: VKind,
}

/// Where a callable's final index comes from.
#[derive(Clone, Copy)]
enum Slot {
    Import(usize),
    Func(usize),
    /// Another file's function; `index` is already final.
    Ext,
}

/// A callable: an import or a function.
struct Sig {
    pub index: u32,
    pub params: Vec<Ty>,
    pub results: Vec<Ty>,
    pub span: Span,
    slot: Slot,
}

struct GlobalInfo {
    pub index: u32,
    pub ty: Ty,
    pub span: Span,
    /// Position among the file's globals (`None` for another file's global).
    local: Option<usize>,
}

/// Module-level name tables shared by every function body.
struct Env<'a> {
    file: &'a str,
    lines: Vec<&'a str>,
    pub funcs: HashMap<String, Sig>,
    pub func_names: Vec<String>,
    pub globals: HashMap<String, GlobalInfo>,
    pub global_names: Vec<String>,
    pub values: HashMap<String, ValueInfo>,
    pub value_names: Vec<String>,
    pub ops: HashMap<&'static str, Op>,
    /// Names of the constants that come from the API index (`Transform.size`, ...).
    pub api_consts: HashSet<String>,
    /// Struct names of this file (they share the value name space with consts and data).
    pub structs: HashMap<String, Span>,
    /// `alias.item` of private items of used files: (file, declaration).
    pub private: HashMap<(Space, String), (String, Span)>,
    /// "Did you mean" for unknown names, shared by all of them.
    pub suggester: Suggester,
}

fn idx(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn val_type(t: Ty) -> ValType {
    match t {
        Ty::I32 => ValType::I32,
        Ty::I64 => ValType::I64,
        Ty::F32 => ValType::F32,
        Ty::F64 => ValType::F64,
    }
}

fn func_type(params: &[ast::TypeRef], results: &[ast::TypeRef]) -> FuncType {
    FuncType::new(params.iter().map(|t| val_type(t.ty)), results.iter().map(|t| val_type(t.ty)))
}

fn ty_of_val(t: ValType) -> Ty {
    match t {
        ValType::I32 => Ty::I32,
        ValType::I64 => Ty::I64,
        ValType::F32 => Ty::F32,
        ValType::F64 => Ty::F64,
    }
}

fn func_type_of(params: &[Ty], results: &[Ty]) -> FuncType {
    FuncType::new(params.iter().map(|t| val_type(*t)), results.iter().map(|t| val_type(*t)))
}

fn split_lines(src: &str) -> Vec<&str> {
    src.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

impl<'a> Env<'a> {
    fn new(file: &'a str, src: &'a str) -> Env<'a> {
        Env {
            file,
            lines: split_lines(src),
            funcs: HashMap::new(),
            func_names: Vec::new(),
            globals: HashMap::new(),
            global_names: Vec::new(),
            values: HashMap::new(),
            value_names: Vec::new(),
            ops: Op::ALL.iter().map(|o| (o.name(), *o)).collect(),
            api_consts: HashSet::new(),
            structs: HashMap::new(),
            private: HashMap::new(),
            suggester: Suggester::default(),
        }
    }

    fn err(&self, span: Span, msg: impl Into<String>) -> Diagnostic {
        let text =
            if span.line == 0 { "" } else { self.lines.get(crate::num::usize_of(span.line).saturating_sub(1)).copied().unwrap_or("") };
        Diagnostic::with_line(self.file, text, span, msg)
    }

    fn first_defined(&self, d: Diagnostic, first: Span) -> Diagnostic {
        if first.line == 0 {
            d
        } else {
            d.with_note(format!("first defined at line {}", first.line))
        }
    }

    /// Checks a declared name: no dots, not reserved, not `r<digits>`.
    fn check_name(&self, id: &Ident, what: &str, diags: &mut Vec<Diagnostic>) -> bool {
        let bad = if id.name.contains('.') {
            Some(format!("`{}` is not a valid {what} name: declared names have no dots", id.name))
        } else if RESERVED.contains(&id.name.as_str()) {
            Some(format!("`{}` is a reserved word and cannot be a {what} name", id.name))
        } else if raw_reg(&id.name).is_some() {
            Some(format!("`{}` is a raw register name and cannot be a {what} name", id.name))
        } else {
            None
        };
        match bad {
            Some(m) => {
                diags.push(self.err(id.span, m));
                false
            }
            None => true,
        }
    }

    fn define_value(&mut self, name: &str, span: Span, val: Val, kind: VKind, diags: &mut Vec<Diagnostic>) -> bool {
        if let Some(prev) = self.values.get(name).map(|p| p.span).or_else(|| self.structs.get(name).copied()) {
            let d = self.err(span, format!("duplicate definition of `{name}`"));
            diags.push(self.first_defined(d, prev));
            return false;
        }
        self.value_names.push(name.to_string());
        self.values.insert(name.to_string(), ValueInfo { val, span, kind });
        true
    }

    fn define_func(&mut self, name: &str, sig: Sig, diags: &mut Vec<Diagnostic>) {
        if let Some(prev) = self.funcs.get(name) {
            let d = self.err(sig.span, format!("duplicate definition of function `{name}`"));
            diags.push(self.first_defined(d, prev.span));
            return;
        }
        self.func_names.push(name.to_string());
        self.funcs.insert(name.to_string(), sig);
    }

    /// The ``x is private to `file` `` error for `alias.x` in `space`, if `id` names one.
    fn private_err(&self, space: Space, id: &Ident) -> Option<Diagnostic> {
        let (file, decl) = self.private.get(&(space, id.name.clone()))?;
        let short = id.name.split_once('.').map_or(id.name.as_str(), |(_, n)| n);
        let (msg, note) = link::private_message(short, file, *decl);
        Some(self.err(id.span, msg).with_note(note))
    }

    fn unknown_value(&self, id: &Ident) -> Diagnostic {
        if let Some(d) = self.private_err(Space::Value, id) {
            return d;
        }
        let d = self.err(id.span, format!("unknown constant `{}`", id.name));
        match self.suggester.suggest(&id.name, self.value_names.iter()) {
            Some(s) => d.with_note(format!("did you mean `{s}`?")),
            None => d,
        }
    }

    fn unknown_function(&self, id: &Ident) -> Diagnostic {
        if let Some(d) = self.private_err(Space::Func, id) {
            return d;
        }
        let d = self.err(id.span, format!("unknown function `{}`", id.name));
        match self.suggester.suggest(&id.name, self.func_names.iter()) {
            Some(s) => d.with_note(format!("did you mean `{s}`?")),
            None => d,
        }
    }

    fn unknown_global(&self, id: &Ident) -> Diagnostic {
        if let Some(d) = self.private_err(Space::Global, id) {
            return d;
        }
        let d = self.err(id.span, format!("unknown global `{}`", id.name));
        match self.suggester.suggest(&id.name, self.global_names.iter()) {
            Some(s) => d.with_note(format!("did you mean `{s}`?")),
            None => d,
        }
    }

    /// An integer-like or float value of a data / global / table position.
    fn value_of(&self, op: &Operand) -> Res<Val> {
        match op {
            Operand::Int(v, _) => Ok(Val::Int(*v)),
            Operand::Char(c, _) => Ok(Val::Int(i128::from(u32::from(*c)))),
            Operand::Float(t, _) => Ok(Val::Float(t.clone())),
            Operand::Name(id) => match self.values.get(&id.name) {
                Some(v) => Ok(v.val.clone()),
                None => Err(self.unknown_value(id)),
            },
            Operand::Expr(ce) => self.eval_known(ce),
            other @ (Operand::Str(..) | Operand::Call(_) | Operand::Labels(..) | Operand::Tuple(..) | Operand::Signature(_)) => {
                Err(self.err(other.span(), format!("expected a literal or a constant, found {}", value::describe(other))))
            }
        }
    }
}

/// The state kept between the phases.
struct State<'a> {
    env: Env<'a>,
    funcs: Vec<&'a FuncDecl>,
    globals: Vec<&'a GlobalDecl>,
    datas: Vec<&'a DataDecl>,
    /// Data items whose symbol this file defines: (name, position among the data items).
    data_syms: Vec<(String, usize)>,
    table: Option<&'a TableDecl>,
    /// `alias -> unit index`.
    aliases: Vec<(String, usize)>,
    /// The consts that depend on the layout (computed in `resolve`).
    late: Vec<&'a ast::ConstDecl>,
}

/// One `.efa` file of a program, as a [`link::Unit`]. The driver ([`crate::asm::assemble_program`])
/// parses every file of the use graph, builds one `Unit` per file and links them.
pub struct Unit<'a> {
    file: &'a str,
    namespace: String,
    index: usize,
    src: &'a str,
    lines: Vec<&'a str>,
    module: &'a ast::Module,
    uses: Vec<Option<usize>>,
    api: Option<&'a ApiIndex>,
    state: Option<State<'a>>,
}

impl<'a> Unit<'a> {
    /// The unit for `module` (parsed from `src`), named `file` in diagnostics and the lines
    /// section, with namespace `namespace` ("" for the root). `index` is its position in the
    /// program (0 is the root); `uses` holds the unit index of every `use` item of the file
    /// in source order (`None` when the driver could not resolve it and reported why).
    pub fn new(
        file: &'a str,
        namespace: &str,
        index: usize,
        src: &'a str,
        module: &'a ast::Module,
        uses: Vec<Option<usize>>,
        api: Option<&'a ApiIndex>,
    ) -> Unit<'a> {
        Unit { file, namespace: namespace.to_string(), index, src, lines: split_lines(src), module, uses, api, state: None }
    }
}

impl link::Unit for Unit<'_> {
    fn file(&self) -> &str {
        self.file
    }

    fn namespace(&self) -> &str {
        &self.namespace
    }

    fn deps(&self) -> Vec<usize> {
        self.uses.iter().flatten().copied().collect()
    }

    fn declare(&mut self, prior: &link::Declared<'_>, diags: &mut Vec<Diagnostic>) -> link::Decls {
        let (state, decls) = self.declare_all(prior, diags);
        self.state = Some(state);
        decls
    }

    fn resolve(&mut self, cx: &ResolveCx<'_>, diags: &mut Vec<Diagnostic>) -> Resolved {
        let Some(st) = self.state.as_mut() else { return Resolved::default() };
        let Some(us) = cx.syms.unit(cx.unit) else { return Resolved::default() };
        let env = &mut st.env;

        // The final indices and addresses.
        for sig in env.funcs.values_mut() {
            let real = match sig.slot {
                Slot::Import(k) => us.imports.get(k),
                Slot::Func(k) => us.funcs.get(k),
                Slot::Ext => None,
            };
            if let Some(i) = real {
                sig.index = *i;
            }
        }
        for g in env.globals.values_mut() {
            if let Some(i) = g.local.and_then(|k| us.globals.get(k)) {
                g.index = *i;
            }
        }
        for (name, k) in &st.data_syms {
            if let (Some(v), Some(addr)) = (env.values.get_mut(name), us.data.get(*k)) {
                v.val = Val::Int(i128::from(*addr));
            }
        }

        // The ids of the events (section 14 indices), `ns.name.id`.
        for (ev, id) in us.decls.event_imports.iter().zip(&us.events) {
            if *id != u32::MAX {
                let key = format!("{}.{}.id", ev.namespace, ev.name);
                if let Some(v) = env.values.get_mut(&key) {
                    v.val = Val::Int(i128::from(*id));
                }
            }
        }

        // `alias.item` for the items of the used files.
        for (alias, unit) in &st.aliases {
            let file = cx.syms.unit(*unit).map(|u| u.file.clone()).unwrap_or_default();
            for e in cx.syms.symbols(*unit) {
                let key = format!("{alias}.{}", e.name);
                if !e.public {
                    env.private.entry((e.space, key)).or_insert((file.clone(), e.span));
                    continue;
                }
                match e.symbol {
                    Symbol::Func { index, ty } => {
                        if !env.funcs.contains_key(&key) {
                            env.func_names.push(key.clone());
                            env.funcs.insert(
                                key,
                                Sig {
                                    index,
                                    params: ty.params.iter().map(|t| ty_of_val(*t)).collect(),
                                    results: ty.results.iter().map(|t| ty_of_val(*t)).collect(),
                                    span: e.span,
                                    slot: Slot::Ext,
                                },
                            );
                        }
                    }
                    Symbol::Global { index, ty, .. } => {
                        if !env.globals.contains_key(&key) {
                            env.global_names.push(key.clone());
                            env.globals.insert(key, GlobalInfo { index, ty: ty_of_val(ty), span: e.span, local: None });
                        }
                    }
                    Symbol::Value(v) => {
                        let val = match v {
                            link::ConstValue::Int(n) => Val::Int(n),
                            link::ConstValue::Float(t) => Val::Float(t),
                        };
                        match env.values.get_mut(&key) {
                            // A data address known since the declare phase as a placeholder.
                            Some(known) if known.kind == VKind::Data => known.val = val,
                            Some(_) => {}
                            None => {
                                env.value_names.push(key.clone());
                                env.values.insert(key, ValueInfo { val, span: e.span, kind: VKind::Const });
                            }
                        }
                    }
                    Symbol::Struct(_) => {}
                }
            }
        }

        // The consts that depend on the layout.
        if !st.late.is_empty() {
            let mut fold = Fold::after_layout(&st.late);
            let mut results = Vec::new();
            for (k, c) in st.late.iter().enumerate() {
                if let Ok(v) = fold.const_value(env, diags, k) {
                    results.push((c.name.name.clone(), v));
                }
            }
            for (name, v) in results {
                if let Some(slot) = env.values.get_mut(&name) {
                    if slot.kind == VKind::LateConst {
                        slot.val = v;
                    }
                }
            }
        }

        let env = &st.env;
        let mut r = Resolved::default();
        for g in &st.globals {
            let k = match global_init(env, g) {
                Ok(k) => k,
                Err(e) => {
                    diags.push(e);
                    Konst::zero(g.ty.ty)
                }
            };
            r.globals.push(konst_bits(k));
        }
        if let Some(t) = st.table {
            let mut entries = Vec::new();
            for e in &t.entries {
                match e {
                    TableEntry::Null(_) => entries.push(None),
                    TableEntry::Func(id) => match env.funcs.get(&id.name) {
                        Some(s) => entries.push(Some(s.index)),
                        None => {
                            diags.push(env.unknown_function(id));
                            entries.push(None);
                        }
                    },
                }
            }
            r.table = Some(entries);
        }
        for d in &st.datas {
            if d.kind == DataKind::Resb {
                r.data.push(Vec::new());
            } else {
                r.data.push(data_bytes(env, d, diags));
            }
        }
        r
    }

    fn define(&mut self, cx: &mut DefineCx<'_>, diags: &mut Vec<Diagnostic>) {
        let Some(st) = self.state.as_ref() else { return };
        let indices: Vec<u32> = cx.syms.unit(cx.unit).map(|u| u.funcs.clone()).unwrap_or_default();
        for (k, f) in st.funcs.iter().enumerate() {
            let out = func::lower_func(&st.env, cx.builder, cx.file_id, f, diags);
            let index = indices.get(k).copied().unwrap_or(u32::MAX);
            cx.define(index, out.body, out.spans, f.name.span);
            for (r, name) in &out.reg_names {
                cx.reg_name(index, *r, name);
            }
        }
    }

    fn diagnostic(&self, span: Span, message: String) -> Diagnostic {
        let text =
            if span.line == 0 { "" } else { self.lines.get(crate::num::usize_of(span.line).saturating_sub(1)).copied().unwrap_or("") };
        Diagnostic::with_line(self.file, text, span, message)
    }
}
