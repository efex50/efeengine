//! Lowering of a [`Checked`] program to efevm bytecode.
//!
//! # Overview
//!
//! * Every Buke function has the uniform VM signature `(i64 x nparams) -> (i64)`: `Any` in,
//!   `Any` out. Typed parameters are unboxed at entry (with a checked unbox), return values
//!   are boxed.
//! * Inside a function the registers form three regions, in this order: the *Any pool*
//!   (registers that only ever hold an `Any` NaN-box or 0; the parameters are its first
//!   registers), the *raw pool* (static `int`/`float`/`bool`/`Entity` values and scratch) and
//!   the *call window* (arguments and results of every call). Because the size of each region
//!   is only known after the body is generated, each function is generated twice: a probe
//!   run measures the three sizes, the real run uses the exact layout. Generation is
//!   deterministic, so both runs allocate the same relative registers.
//! * GC root maps: every `call` and `call_indirect` gets an entry `(function, pc after the
//!   call)` listing ALL Any-pool registers of the function plus the window registers that hold
//!   an `Any` result of that call.
//! * Int overflow, division by zero and similar failures are detected inline; the failure path
//!   is an out-of-line block (end of the function) that calls `buke.binop`/`buke.unop` with
//!   the same operands, which makes the host trap with its own message, followed by
//!   `unreachable` as a backstop. Failures that have no host function with a fitting message
//!   (not callable, string too long for the 8 KiB bridge, arity mismatch, wrong value kind
//!   behind a typed `bool`, undefined session name) call `buke.trap(code)` (`abi::TRAP_*`),
//!   which traps with a fixed message; the trap location maps to the source line.
//! * NaN canonicalization happens at every boxing of an `f64` (`f64.ne t, x, x` +
//!   `select`), which covers every f64 operation whose result is boxed.

mod binder;
mod expr;
mod ops;
mod stmt;

use crate::abi;
use crate::ast::*;
use crate::check::{Checked, ConstValue, LocalInfo, Type};
use crate::diag::{Diagnostic, Span};
use crate::repl::ReplHost;
use crate::structs::{self, StructLayout};
use efevm::{ApiIndex, EventRef, FuncType, Function, FunctionBuilder, HostFn, Label, LineEntry, Op, ValType};
use std::collections::{BTreeSet, HashMap};

/// Start of the 8 KiB string bridge buffer for `engine.*` string arguments.
pub const BRIDGE_PTR: i64 = 0x2500;
/// Size of the bridge buffer.
pub const BRIDGE_CAP: i64 = 8192;
/// Start of the constant data segment (string literals of file modules).
pub const DATA_BASE: u64 = 0x5500;
/// Marks an import key in the operand of a `call` until the final indices are known.
pub(crate) const IMPORT_FLAG: u32 = 0x8000_0000;
/// Registers per function the JIT accepts.
pub const MAX_REGS: u32 = 4096;

pub use binder::QUERY_CAP;

const PROBE_RAW: u16 = 20_000;
const PROBE_WIN: u16 = 40_000;
const MAX_POOL: u16 = 3_900;

pub(crate) type CResult<T> = Result<T, Diagnostic>;

pub(crate) fn err<T>(span: Span, msg: impl Into<String>) -> CResult<T> {
    Err(Diagnostic::error(span, msg))
}

fn internal<T>(span: Span, msg: impl Into<String>) -> CResult<T> {
    Err(Diagnostic::error(span, format!("internal compiler error: {}", msg.into())))
}

// =========================================================================================
// Module level shared state
// =========================================================================================

/// Deduplicated, append-only function types.
#[derive(Clone, Debug, Default)]
pub(crate) struct TypeTable {
    pub types: Vec<FuncType>,
    ids: HashMap<FuncType, u32>,
}

impl TypeTable {
    pub fn add(&mut self, t: FuncType) -> u32 {
        if let Some(&i) = self.ids.get(&t) {
            return i;
        }
        let i = crate::num::u32_of(self.types.len());
        self.ids.insert(t.clone(), i);
        self.types.push(t);
        i
    }

    /// `(i64 x n) -> (i64)`: the type of every Buke function.
    pub fn uniform(&mut self, n: usize) -> u32 {
        self.add(FuncType::new(vec![ValType::I64; n], [ValType::I64]))
    }
}

/// Every import candidate in canonical order (the `buke.*` functions, then the API index
/// functions sorted by namespace and name) and which ones are used.
#[derive(Clone, Debug)]
pub(crate) struct ImportSet {
    pub entries: Vec<(String, String, FuncType)>,
    buke: HashMap<&'static str, u32>,
    api: HashMap<(String, String), u32>,
    used: BTreeSet<u32>,
    fixed: bool,
}

impl ImportSet {
    /// `fixed`: every candidate is imported (REPL); otherwise only the used ones (file).
    pub fn new(api: &ApiIndex, fixed: bool) -> ImportSet {
        let mut entries = Vec::new();
        let mut buke = HashMap::new();
        for (name, p, r) in abi::HOST_FUNCS {
            buke.insert(*name, crate::num::u32_of(entries.len()));
            entries.push(("buke".to_string(), (*name).to_string(), FuncType::new(p.iter().copied(), r.iter().copied())));
        }
        let mut fns: Vec<&HostFn> = api.functions.iter().filter(|f| f.namespace != "buke").collect();
        fns.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
        let mut map = HashMap::new();
        for f in fns {
            if map.contains_key(&(f.namespace.clone(), f.name.clone())) {
                continue;
            }
            map.insert((f.namespace.clone(), f.name.clone()), crate::num::u32_of(entries.len()));
            entries.push((f.namespace.clone(), f.name.clone(), f.func_type()));
        }
        ImportSet { entries, buke, api: map, used: BTreeSet::new(), fixed }
    }

    pub fn buke_key(&mut self, name: &str, span: Span) -> CResult<u32> {
        match self.buke.get(name) {
            Some(&k) => {
                self.used.insert(k);
                Ok(k)
            }
            None => internal(span, format!("unknown host function buke.{name}")),
        }
    }

    pub fn api_key(&mut self, ns: &str, name: &str, span: Span) -> CResult<u32> {
        match self.api.get(&(ns.to_string(), name.to_string())) {
            Some(&k) => {
                self.used.insert(k);
                Ok(k)
            }
            None => err(span, format!("unknown engine function `{ns}.{name}`")),
        }
    }

    /// `(keys in final import order)`; the final index of key `k` is its position.
    pub fn order(&self) -> Vec<u32> {
        if self.fixed { (0..crate::num::u32_of(self.entries.len())).collect() } else { self.used.iter().copied().collect() }
    }
}

/// String literal storage of a file module.
#[derive(Clone, Debug, Default)]
pub(crate) struct StrPool {
    pub bytes: Vec<u8>,
    map: HashMap<String, (u64, u32)>,
}

impl StrPool {
    /// Address and byte length of `s` in the data segment.
    pub fn intern(&mut self, s: &str) -> (u64, u32) {
        if let Some(&e) = self.map.get(s) {
            return e;
        }
        let e = (DATA_BASE.saturating_add(crate::num::u64_of(self.bytes.len())), crate::num::u32_of(s.len()));
        self.bytes.extend_from_slice(s.as_bytes());
        self.map.insert(s.to_string(), e);
        e
    }
}

/// REPL specific compile context.
pub(crate) struct ReplCx<'a> {
    pub host: &'a mut dyn ReplHost,
    /// Handle of the session dict.
    pub session: u64,
    /// Handles interned by `host.intern_str` during this compile.
    pub interned: HashMap<String, u64>,
    /// Table index of the first function of this input.
    pub table_base: u32,
    /// Default values of the session functions of earlier inputs, by name.
    pub defaults: &'a HashMap<String, Vec<Option<ConstValue>>>,
}

pub(crate) struct Shared<'a> {
    pub api: &'a ApiIndex,
    pub imports: ImportSet,
    pub types: TypeTable,
    pub pool: StrPool,
    pub repl: Option<ReplCx<'a>>,
    pub file_id: u32,
    /// Section 14 of the module: the events used so far (id = index; append-only).
    pub events: Vec<EventRef>,
    /// Struct names of the module's own events without payload.
    pub unit_events: BTreeSet<String>,
}

// =========================================================================================
// Per function state
// =========================================================================================

/// A generated value: which register(s) hold it. The static type travels separately (the
/// checker's `types`, or an explicit `Type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum V {
    Void,
    /// Raw i64: `int` or `Entity`.
    I(u16),
    /// Raw f64.
    F(u16),
    /// Raw i32 0/1.
    B(u16),
    /// An `Any` NaN-box: `Any`, `str`, `List`, `Dict`, null.
    A(u16),
    /// Two raw f64 registers.
    W(u16, u16),
    /// `n` (3 or 4) consecutive raw f64 registers: a `Vec3`/`Vec4`.
    M(u16, u8),
    /// A struct: its element registers are consecutive from the first; the second is the
    /// "present" flag register of an optional struct, or [`NOFLAG`].
    S(u16, u16),
}

/// "No present flag": the struct value is always present.
pub(crate) const NOFLAG: u16 = u16::MAX;

impl V {
    pub fn reg(self, span: Span) -> CResult<u16> {
        match self {
            V::I(r) | V::F(r) | V::B(r) | V::A(r) => Ok(r),
            V::Void | V::W(..) | V::M(..) | V::S(..) => internal(span, "expected a single register value"),
        }
    }
}

/// An argument of an emitted call.
#[derive(Clone, Copy, Debug)]
pub(crate) enum HArg {
    R(u16),
    I32(i32),
    I64(i64),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Home {
    Any(u16),
    Raw(u16),
    Vec2(u16, u16),
    /// `Vec3`/`Vec4`: consecutive registers.
    Multi(u16, u8),
    /// Struct elements (first register, count) and the present flag (or [`NOFLAG`]).
    Struct(u16, u16, u16),
}

#[derive(Clone, Copy, Debug)]
#[expect(clippy::struct_field_names, reason = "register bases of the pools")]
pub(crate) struct Layout {
    pub any_base: u16,
    pub raw_base: u16,
    pub win_base: u16,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Mark(u16, u16);

/// What an out-of-line failure block does.
#[derive(Clone, Copy, Debug)]
pub(crate) enum TrapKind {
    /// `buke.binop(op, box(a), box(b))` on two ints.
    IntBin(i32),
    /// `buke.unop(op, box(a))` on an int.
    IntUn(i32),
    /// `buke.binop(op, box(a), box(b))` on two floats.
    FloatBin(i32),
    /// The value `a` is not of kind `code` (`T_STR`, `T_LIST`, `T_DICT`): call the matching
    /// `buke.*_len`, which traps with its own message.
    Kind(i32),
    /// `buke.trap(code)`: failures that have no host function with a fitting message
    /// (`abi::TRAP_*`).
    Code(i32),
}

pub(crate) struct Deferred {
    label: Label,
    kind: TrapKind,
    a: u16,
    b: u16,
    span: Span,
}

/// What is being generated.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Body {
    /// User function `i` of `Checked::funcs`.
    User(usize),
    /// File module `init` export: global init, top-level statements, user `init`.
    Init { user_init: Option<usize> },
    /// File module `frame` export: boxes dt and calls user function `user`.
    Frame { user: usize },
    /// REPL `$repl_eval_k`.
    Eval,
    /// Entry export of `@script` class `Checked::program.scripts[k]`:
    /// `(entity: i64, dt: f32, state: i64) -> i64`.
    Script(usize),
    /// The section 13 wrapper of `Checked::program.provides[k]`, with the typed signature.
    Provide(usize),
}

pub(crate) struct Measure {
    any: u16,
    raw: u16,
    win: u16,
}

pub(crate) struct FuncOut {
    pub name: String,
    pub func: Function,
    pub lines: Vec<LineEntry>,
    /// `(pc after the call, Any window registers)`; the Any pool registers are added by the
    /// caller from `any_regs`.
    pub sites: Vec<(u32, Vec<u16>)>,
    /// Registers of the Any pool.
    pub any_regs: Vec<u16>,
    pub regs: Vec<(u16, String)>,
}

pub(crate) struct FnGen<'s, 'a, 'c> {
    pub sh: &'s mut Shared<'a>,
    pub ck: &'c Checked,
    pub b: FunctionBuilder,
    pub body: Body,
    pub lay: Layout,
    pub any_top: u16,
    pub any_max: u16,
    pub raw_top: u16,
    pub raw_max: u16,
    pub win_max: u16,
    pub homes: Vec<Home>,
    pub sites: Vec<(u32, Vec<u16>)>,
    pub loops: Vec<(Label, Label)>,
    pub deferred: Vec<Deferred>,
    pub ret_ty: Type,
    pub span: Span,
    pub reg_names: Vec<(u16, String)>,
}

/// Generates one function (probe run, then the real run).
pub(crate) fn gen_function(sh: &mut Shared<'_>, ck: &Checked, body: Body) -> CResult<FuncOut> {
    let probe = Layout { any_base: 0, raw_base: PROBE_RAW, win_base: PROBE_WIN };
    let (_, m) = FnGen::new(&mut *sh, ck, body, probe).run()?;
    let lay = Layout { any_base: 0, raw_base: m.any, win_base: m.any.saturating_add(m.raw) };
    let (out, m2) = FnGen::new(&mut *sh, ck, body, lay).run()?;
    debug_assert!(m2.any == m.any && m2.raw == m.raw && m2.win == m.win);
    Ok(out)
}

impl<'s, 'a, 'c> FnGen<'s, 'a, 'c> {
    pub fn new(sh: &'s mut Shared<'a>, ck: &'c Checked, body: Body, lay: Layout) -> Self {
        FnGen {
            sh,
            ck,
            b: FunctionBuilder::new(0),
            body,
            lay,
            any_top: 0,
            any_max: 0,
            raw_top: 0,
            raw_max: 0,
            win_max: 0,
            homes: Vec::new(),
            sites: Vec::new(),
            loops: Vec::new(),
            deferred: Vec::new(),
            ret_ty: Type::Any,
            span: Span::default(),
            reg_names: Vec::new(),
        }
    }

    // ---- registers -----------------------------------------------------------------------

    pub fn any(&mut self) -> CResult<u16> {
        if self.any_top >= MAX_POOL {
            return err(self.span, "this function is too large (too many registers)");
        }
        let r = self.lay.any_base.saturating_add(self.any_top);
        self.any_top = self.any_top.saturating_add(1);
        self.any_max = self.any_max.max(self.any_top);
        Ok(r)
    }

    /// `n` consecutive raw registers; the first one.
    pub fn raw_n(&mut self, n: usize) -> CResult<u16> {
        let first = self.lay.raw_base.saturating_add(self.raw_top);
        for _ in 0..n {
            self.raw()?;
        }
        Ok(first)
    }

    /// The layout of struct `name`.
    pub fn layout(&self, name: &str, span: Span) -> CResult<StructLayout> {
        match structs::layout_of(self.sh.api, name) {
            Some(l) => Ok(l),
            None => err(span, format!("unknown struct `{name}`")),
        }
    }

    pub fn raw(&mut self) -> CResult<u16> {
        if self.raw_top >= MAX_POOL {
            return err(self.span, "this function is too large (too many registers)");
        }
        let r = self.lay.raw_base.saturating_add(self.raw_top);
        self.raw_top = self.raw_top.saturating_add(1);
        self.raw_max = self.raw_max.max(self.raw_top);
        Ok(r)
    }

    pub fn mark(&self) -> Mark {
        Mark(self.any_top, self.raw_top)
    }

    pub fn release(&mut self, m: Mark) {
        self.any_top = m.0;
        self.raw_top = m.1;
    }

    pub fn loc(&mut self, sp: Span) {
        if sp.line != 0 {
            self.span = sp;
            self.b.loc(self.sh.file_id, sp.line, sp.col);
        }
    }

    // ---- constants and plain instructions --------------------------------------------------

    pub fn c64(&mut self, v: i64) -> CResult<u16> {
        let r = self.raw()?;
        self.b.const_i64(r, v);
        Ok(r)
    }

    pub fn c32(&mut self, v: i32) -> CResult<u16> {
        let r = self.raw()?;
        self.b.const_i32(r, v);
        Ok(r)
    }

    pub fn cf64(&mut self, v: f64) -> CResult<u16> {
        let r = self.raw()?;
        self.b.const_f64(r, v);
        Ok(r)
    }

    /// `d = a op b` into a fresh raw register.
    pub fn bin(&mut self, op: Op, a: u16, b: u16) -> CResult<u16> {
        let d = self.raw()?;
        self.b.op3(op, d, a, b);
        Ok(d)
    }

    /// `d = op a` into a fresh raw register.
    pub fn un(&mut self, op: Op, a: u16) -> CResult<u16> {
        let d = self.raw()?;
        self.b.op2(op, d, a);
        Ok(d)
    }

    // ---- out-of-line failure blocks ----------------------------------------------------------

    pub fn defer(&mut self, kind: TrapKind, a: u16, b: u16) -> Label {
        let label = self.b.new_label();
        self.deferred.push(Deferred { label, kind, a, b, span: self.span });
        label
    }

    fn flush_deferred(&mut self) -> CResult<()> {
        let ds = std::mem::take(&mut self.deferred);
        // fresh registers above everything the body used: the operands of the failed
        // operation must stay intact
        self.any_top = self.any_max;
        self.raw_top = self.raw_max;
        for d in ds {
            self.b.bind(d.label);
            self.span = d.span;
            self.loc(d.span);
            let m = self.mark();
            match d.kind {
                TrapKind::IntBin(op) => {
                    let x = self.box_int(d.a)?;
                    let y = self.box_int(d.b)?;
                    self.binop_any(op, x, y)?;
                }
                TrapKind::IntUn(op) => {
                    let x = self.box_int(d.a)?;
                    self.host("unop", &[HArg::I32(op), HArg::R(x)])?;
                }
                TrapKind::FloatBin(op) => {
                    let x = self.box_float(d.a)?;
                    let y = self.box_float(d.b)?;
                    self.binop_any(op, x, y)?;
                }
                TrapKind::Kind(code) => {
                    let name = match code {
                        abi::T_STR => "str_len",
                        abi::T_LIST => "list_len",
                        _ => "dict_len",
                    };
                    self.host(name, &[HArg::R(d.a)])?;
                }
                TrapKind::Code(code) => {
                    self.host("trap", &[HArg::I32(code)])?;
                }
            }
            self.release(m);
            self.b.unreachable();
        }
        Ok(())
    }

    // ---- calls ---------------------------------------------------------------------------

    fn fill_window(&mut self, args: &[HArg], width: usize) -> u16 {
        let w = self.lay.win_base;
        for (i, a) in args.iter().enumerate() {
            let slot = w.saturating_add(crate::num::u16_of(i));
            match *a {
                HArg::R(r) => self.b.mov(slot, r),
                HArg::I32(v) => self.b.const_i32(slot, v),
                HArg::I64(v) => self.b.const_i64(slot, v),
            }
        }
        self.win_max = self.win_max.max(crate::num::u16_of(width.max(args.len())));
        w
    }

    /// Emits `call import[key]` with `args` in the window; `any_results` are the result
    /// slots (relative to the window) that hold an `Any`. Returns the window base.
    pub fn call_import(&mut self, key: u32, args: &[HArg], nresults: usize, any_results: &[usize]) -> u16 {
        let w = self.fill_window(args, nresults);
        let pc = self.b.len();
        self.b.call(IMPORT_FLAG | key, w);
        let regs = any_results.iter().map(|j| w.saturating_add(crate::num::u16_of(*j))).collect();
        self.sites.push((pc.saturating_add(1), regs));
        w
    }

    /// Calls `buke.<name>`; returns the window base (results are at `base..`).
    pub fn host(&mut self, name: &str, args: &[HArg]) -> CResult<u16> {
        let key = self.sh.imports.buke_key(name, self.span)?;
        let Some((p, r)) = abi::host_sig(name) else {
            return internal(self.span, format!("no signature for buke.{name}"));
        };
        if p.len() != args.len() {
            return internal(self.span, format!("buke.{name} called with {} arguments", args.len()));
        }
        let any: Vec<usize> = (0..r.len()).filter(|j| result_is_any(name, *j)).collect();
        Ok(self.call_import(key, args, r.len(), &any))
    }

    /// `buke.<name>` with one Any result copied into a fresh Any register.
    pub fn host_any(&mut self, name: &str, args: &[HArg]) -> CResult<u16> {
        let d = self.any()?;
        let w = self.host(name, args)?;
        self.b.mov(d, w);
        Ok(d)
    }

    /// `buke.<name>` with one raw result copied into a fresh raw register.
    pub fn host_raw(&mut self, name: &str, args: &[HArg]) -> CResult<u16> {
        let d = self.raw()?;
        let w = self.host(name, args)?;
        self.b.mov(d, w);
        Ok(d)
    }

    /// `buke.binop(op, a, b)` (both boxed); the Any result in a fresh register.
    pub fn binop_any(&mut self, op: i32, a: u16, b: u16) -> CResult<u16> {
        let d = self.any()?;
        let w = self.host("binop", &[HArg::I32(op), HArg::R(a), HArg::R(b)])?;
        self.b.mov(d, w.saturating_add(1));
        Ok(d)
    }

    /// Calls the Buke function at defined position `pos` with boxed `args`.
    pub fn call_func(&mut self, pos: u32, args: &[u16]) -> CResult<u16> {
        let d = self.any()?;
        let a: Vec<HArg> = args.iter().map(|r| HArg::R(*r)).collect();
        let w = self.fill_window(&a, 1);
        let pc = self.b.len();
        self.b.call(pos, w);
        self.sites.push((pc.saturating_add(1), vec![w]));
        self.b.mov(d, w);
        Ok(d)
    }

    /// `call_indirect` of the uniform type with `argc` boxed args; table index in `idx`.
    pub fn call_table(&mut self, idx: u16, args: &[u16]) -> CResult<u16> {
        let d = self.any()?;
        let ty = self.sh.types.uniform(args.len());
        let a: Vec<HArg> = args.iter().map(|r| HArg::R(*r)).collect();
        let w = self.fill_window(&a, 1);
        let pc = self.b.len();
        self.b.call_indirect(ty, idx, w);
        self.sites.push((pc.saturating_add(1), vec![w]));
        self.b.mov(d, w);
        Ok(d)
    }

    // ---- strings -----------------------------------------------------------------------------

    /// A string constant as a boxed `str` in a fresh Any register.
    pub fn str_const(&mut self, s: &str) -> CResult<u16> {
        if self.sh.repl.is_some() {
            let h = self.intern(s);
            let d = self.any()?;
            self.b.const_i64(d, h.cast_signed());
            Ok(d)
        } else {
            let (ptr, len) = self.sh.pool.intern(s);
            let d = self.any()?;
            let m = self.mark();
            let w = self.host("str_lit", &[HArg::I64(ptr.cast_signed()), HArg::I64(i64::from(len))])?;
            self.b.mov(d, w);
            self.release(m);
            Ok(d)
        }
    }

    /// The interned handle of `s` (REPL).
    pub fn intern(&mut self, s: &str) -> u64 {
        match self.sh.repl.as_mut() {
            Some(r) => {
                if let Some(h) = r.interned.get(s) {
                    return *h;
                }
                let h = r.host.intern_str(s);
                r.interned.insert(s.to_string(), h);
                h
            }
            None => 0,
        }
    }

    // ---- the function driver -------------------------------------------------------------------

    #[expect(clippy::indexing_slicing, reason = "function indices are handed out by the checker for this list")]
    fn run(mut self) -> CResult<(FuncOut, Measure)> {
        let ck = self.ck;
        let (locals, nparams, name, type_idx): (&[LocalInfo], usize, String, u32) = match self.body {
            Body::User(i) => {
                let f = &ck.funcs[i];
                self.ret_ty = f.ret.clone();
                self.span = f.span;
                (&f.locals, f.params.len(), f.name.clone(), self.sh.types.uniform(f.params.len()))
            }
            Body::Init { .. } => (&ck.top_locals, 0, "$init".into(), self.sh.types.add(FuncType::new([], []))),
            Body::Frame { .. } => (&[], 1, "$frame".into(), self.sh.types.add(FuncType::new([ValType::F32], []))),
            Body::Eval => (&ck.top_locals, 0, "$repl_eval".into(), self.sh.types.add(FuncType::new([], [ValType::I64]))),
            Body::Script(k) => {
                let name = ck.program.scripts.get(k).map(|s| format!("{}$entry", s.class)).unwrap_or_default();
                let ty = FuncType::new([ValType::I64, ValType::F32, ValType::I64], [ValType::I64]);
                (&[], 3, name, self.sh.types.add(ty))
            }
            Body::Provide(k) => {
                let Some(p) = ck.program.provides.get(k) else {
                    return internal(self.span, "unknown provide");
                };
                self.span = p.span;
                let params: Vec<ValType> = p.params.iter().flat_map(|(_, t)| t.api().lower().iter().copied()).collect();
                let results: Vec<ValType> = p.ret.iter().flat_map(|t| t.api().lower().iter().copied()).collect();
                let n = params.len();
                (&[], n, format!("{}$provide", p.name), self.sh.types.add(FuncType::new(params, results)))
            }
        };
        self.setup_locals(locals, nparams)?;
        match self.body {
            Body::User(i) => self.gen_user(i)?,
            Body::Init { user_init } => self.gen_init(user_init)?,
            Body::Frame { user } => self.gen_frame(user)?,
            Body::Eval => self.gen_eval()?,
            Body::Script(k) => self.gen_script(k)?,
            Body::Provide(k) => self.gen_provide(k)?,
        }
        self.flush_deferred()?;
        let nregs = u32::from(self.lay.win_base).saturating_add(u32::from(self.win_max));
        if self.lay.win_base < PROBE_RAW && nregs > MAX_REGS {
            return err(self.span, format!("this function needs {nregs} registers, the limit is {MAX_REGS}"));
        }
        self.b.set_nregs(crate::num::u16_of(nregs.min(u32::from(u16::MAX))));
        let measure = Measure { any: self.any_max, raw: self.raw_max, win: self.win_max };
        let any_regs: Vec<u16> = (0..self.any_max).map(|i| self.lay.any_base.saturating_add(i)).collect();
        let (func, lines) =
            self.b.finish(type_idx).map_err(|e| Diagnostic::error(Span::default(), format!("internal compiler error: {e}")))?;
        Ok((FuncOut { name, func, lines, sites: self.sites, any_regs, regs: self.reg_names }, measure))
    }

    #[expect(clippy::indexing_slicing, reason = "indices were produced from this list, or it was sized to match")]
    fn setup_locals(&mut self, locals: &[LocalInfo], nparams: usize) -> CResult<()> {
        // arrival registers of the parameters: the first Any registers
        for _ in 0..nparams {
            self.any()?;
        }
        for (slot, l) in locals.iter().enumerate() {
            let home = match &l.ty {
                Type::Int | Type::Entity | Type::Float | Type::Bool => Home::Raw(self.raw()?),
                Type::Vec2 => {
                    let x = self.raw()?;
                    let y = self.raw()?;
                    Home::Vec2(x, y)
                }
                Type::VecN(n) => Home::Multi(self.raw_n(crate::num::usize_of(*n))?, *n),
                Type::Struct(name) | Type::OptStruct(name) => {
                    let n = self.layout(name, l.span)?.len();
                    let base = self.raw_n(n)?;
                    let flag = if matches!(l.ty, Type::OptStruct(_)) { self.raw()? } else { NOFLAG };
                    Home::Struct(base, crate::num::u16_of(n), flag)
                }
                Type::Any | Type::Null | Type::Void | Type::Str | Type::List(_) | Type::Dict(..) => {
                    if l.is_param && slot < nparams {
                        Home::Any(self.lay.any_base.saturating_add(crate::num::u16_of(slot)))
                    } else {
                        Home::Any(self.any()?)
                    }
                }
            };
            match home {
                Home::Any(r) | Home::Raw(r) => self.reg_names.push((r, l.name.clone())),
                Home::Vec2(x, y) => {
                    self.reg_names.push((x, format!("{}.x", l.name)));
                    self.reg_names.push((y, format!("{}.y", l.name)));
                }
                Home::Multi(b, n) => {
                    for (i, c) in ["x", "y", "z", "w"].iter().enumerate().take(crate::num::usize_of(n)) {
                        self.reg_names.push((b.saturating_add(crate::num::u16_of(i)), format!("{}.{c}", l.name)));
                    }
                }
                Home::Struct(b, n, flag) => {
                    if let Type::Struct(sn) | Type::OptStruct(sn) = &l.ty
                        && let Some(lay) = structs::layout_of(self.sh.api, sn)
                    {
                        for f in &lay.fields {
                            for k in 0..crate::num::usize_of(f.count) {
                                let suffix = if f.count == 1 { String::new() } else { format!("[{k}]") };
                                self.reg_names.push((
                                    b.saturating_add(crate::num::u16_of(f.first.saturating_add(k))),
                                    format!("{}.{}{suffix}", l.name, f.name),
                                ));
                            }
                        }
                    }
                    let _ = n;
                    if flag != NOFLAG {
                        self.reg_names.push((flag, format!("{}?", l.name)));
                    }
                }
            }
            self.homes.push(home);
        }
        // typed parameters: unbox (checked) into their raw home / check the handle kind
        for (slot, l) in locals.iter().enumerate().take(nparams) {
            let arrival = self.lay.any_base.saturating_add(crate::num::u16_of(slot));
            let m = self.mark();
            match (&l.ty, self.homes[slot]) {
                (Type::Any | Type::Null, _) => {}
                (ty, Home::Raw(h)) => {
                    let ty = ty.clone();
                    let v = self.coerce(V::A(arrival), &Type::Any, &ty)?;
                    let r = v.reg(l.span)?;
                    self.b.mov(h, r);
                }
                (ty @ (Type::Str | Type::List(_) | Type::Dict(..)), _) => {
                    let ty = ty.clone();
                    self.coerce(V::A(arrival), &Type::Any, &ty)?;
                }
                _ => {}
            }
            self.release(m);
        }
        Ok(())
    }

    fn gen_user(&mut self, i: usize) -> CResult<()> {
        let ck = self.ck;
        let Some(decl) = ck.func_decl(i) else {
            return internal(self.span, "missing function declaration");
        };
        self.gen_block(&decl.body)?;
        let n = self.any()?;
        self.b.const_i64(n, abi::NULL.cast_signed());
        self.b.ret(n);
        Ok(())
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    fn gen_init(&mut self, user_init: Option<usize>) -> CResult<()> {
        let ck = self.ck;
        // handle typed globals start as empty values, so reading one before its initializer
        // ran is harmless
        for (g, gi) in ck.globals.iter().enumerate() {
            let m = self.mark();
            let v = match &gi.ty {
                Type::Str => Some(self.str_const("")?),
                Type::List(_) => Some(self.host_any("list_new", &[HArg::I64(0)])?),
                Type::Dict(..) => Some(self.host_any("dict_new", &[HArg::I64(0)])?),
                _ => None,
            };
            if let Some(r) = v {
                self.b.global_set(crate::num::u32_of(g), r);
            }
            self.release(m);
        }
        for s in &ck.program.stmts {
            if matches!(s.kind, StmtKind::Func(_)) {
                continue;
            }
            self.gen_stmt(s)?;
        }
        if let Some(u) = user_init {
            let r = self.call_func(crate::num::u32_of(u), &[])?;
            let _ = r;
        }
        self.b.ret(0);
        Ok(())
    }

    fn gen_frame(&mut self, user: usize) -> CResult<()> {
        // register 0 holds the f32 dt
        let dt64 = self.un(Op::F64PromoteF32, self.lay.any_base)?;
        let boxed = self.box_float(dt64)?;
        self.call_func(crate::num::u32_of(user), &[boxed])?;
        self.b.ret(0);
        Ok(())
    }

    /// The `@script` entry `Class(entity, dt, state) -> state`.
    ///
    /// `state == 0`: creates the instance (`Class$$new`), calls `ready(self, entity)` if the
    /// class has one, and returns the instance handle; `update` is NOT called in that frame.
    /// `state != 0` is the instance handle: calls `update(self, entity, dt)` if defined and
    /// returns the handle unchanged. The handle lives in the arrival register 2 (an Any pool
    /// register, so every call site's root map covers it).
    fn gen_script(&mut self, k: usize) -> CResult<()> {
        let ck = self.ck;
        let Some(info) = ck.program.scripts.get(k) else {
            return internal(self.span, "unknown script class");
        };
        let find = |n: &str| ck.func_by_name(n).map(crate::num::u32_of);
        let Some(new_pos) = find(&info.new_fn) else {
            return internal(self.span, "missing generated class constructor");
        };
        let ready_pos = info.ready_fn.as_deref().and_then(find);
        let update_pos = info.update_fn.as_deref().and_then(find);
        let (a_ent, a_dt, state) = (self.lay.any_base, self.lay.any_base.saturating_add(1), self.lay.any_base.saturating_add(2));
        let ent = self.box_entity(a_ent)?;
        // the raw entity must not stay in an Any register
        self.b.const_i64(a_ent, abi::NULL.cast_signed());
        let dt64 = self.un(Op::F64PromoteF32, a_dt)?;
        let dt = self.box_float(dt64)?;
        let is_new = self.un(Op::I64Eqz, state)?;
        let later = self.b.new_label();
        self.b.br_ifz(is_new, later);
        let obj = self.call_func(new_pos, &[])?;
        self.b.mov(state, obj);
        if let Some(r) = ready_pos {
            self.call_func(r, &[state, ent])?;
        }
        self.b.ret(state);
        self.b.bind(later);
        if let Some(u) = update_pos {
            self.call_func(u, &[state, ent, dt])?;
        }
        self.b.ret(state);
        Ok(())
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "positions are bounded by the list `slots` was sized from; indices were produced from this list, or it was sized to match"
    )]
    /// The `@provide` wrapper: boxes the typed arguments, calls the Buke function and unboxes
    /// its result. `str` arguments arrive as `(ptr, len)` into the scratch region, which the
    /// function's own struct marshalling reuses, so they are copied into the heap first.
    fn gen_provide(&mut self, k: usize) -> CResult<()> {
        let ck = self.ck;
        let Some(info) = ck.program.provides.get(k) else {
            return internal(self.span, "unknown provide");
        };
        let Some(pos) = ck.func_by_name(&info.name) else {
            return internal(self.span, "missing provided function");
        };
        self.loc(info.span);
        // the raw arguments must not stay in Any registers
        let nslots: usize = info.params.iter().map(|(_, t)| t.api().lower().len()).sum();
        let mut slots = Vec::with_capacity(nslots);
        for i in 0..nslots {
            let arrival = self.lay.any_base.saturating_add(crate::num::u16_of(i));
            let r = self.raw()?;
            self.b.mov(r, arrival);
            self.b.const_i64(arrival, abi::NULL.cast_signed());
            slots.push(r);
        }
        let mut boxed = vec![0u16; info.params.len()];
        for strings in [true, false] {
            let mut s: usize = 0;
            for (i, (_, ty)) in info.params.iter().enumerate() {
                let at = s;
                s = s.saturating_add(ty.api().lower().len());
                if (*ty == AbiTy::Str) != strings {
                    continue;
                }
                let r = slots[at];
                boxed[i] = match ty {
                    AbiTy::Str => self.host_any("str_lit", &[HArg::R(r), HArg::R(slots[at.saturating_add(1)])])?,
                    AbiTy::I64 => self.box_int(r)?,
                    AbiTy::I32 => {
                        let x = self.un(Op::I64ExtendI32S, r)?;
                        self.box_int(x)?
                    }
                    AbiTy::U32 => {
                        let x = self.un(Op::I64ExtendI32U, r)?;
                        self.box_int(x)?
                    }
                    AbiTy::F64 => self.box_float(r)?,
                    AbiTy::F32 => {
                        let x = self.un(Op::F64PromoteF32, r)?;
                        self.box_float(x)?
                    }
                    AbiTy::Bool => {
                        let zero = self.c32(0)?;
                        let x = self.bin(Op::I32Ne, r, zero)?;
                        self.box_bool(x)?
                    }
                    AbiTy::Entity => self.box_entity(r)?,
                };
            }
        }
        let res = self.call_func(crate::num::u32_of(pos), &boxed)?;
        let out = match info.ret {
            None => 0,
            Some(AbiTy::I64) => self.unbox_int(res)?,
            Some(t @ (AbiTy::I32 | AbiTy::U32)) => {
                let v = self.unbox_int(res)?;
                let low = self.un(Op::I32WrapI64, v)?;
                let extend = if t == AbiTy::I32 { Op::I64ExtendI32S } else { Op::I64ExtendI32U };
                let back = self.un(extend, low)?;
                let differs = self.bin(Op::I64Ne, back, v)?;
                let l = self.defer(TrapKind::Code(abi::TRAP_PROVIDE_RANGE), 0, 0);
                self.b.br_if(differs, l);
                low
            }
            Some(AbiTy::F64) => self.unbox_float(res)?,
            Some(AbiTy::F32) => {
                let v = self.unbox_float(res)?;
                self.un(Op::F32DemoteF64, v)?
            }
            Some(AbiTy::Bool) => self.unbox_bool(res)?,
            Some(AbiTy::Entity) => self.unbox_entity(res)?,
            Some(AbiTy::Str) => return internal(self.span, "a provide cannot return a str"),
        };
        self.b.ret(out);
        Ok(())
    }

    fn gen_eval(&mut self) -> CResult<()> {
        let ck = self.ck;
        // hoisted: every function of this input is bound in the session dict first
        let table_base = self.sh.repl.as_ref().map_or(0, |r| r.table_base);
        let session = self.sh.repl.as_ref().map_or(0, |r| r.session);
        for (i, f) in ck.funcs.iter().enumerate() {
            let m = self.mark();
            let key = self.intern(&f.name);
            let k = self.any()?;
            self.b.const_i64(k, key.cast_signed());
            let s = self.any()?;
            self.b.const_i64(s, session.cast_signed());
            let fr = self.any()?;
            self.b.const_i64(
                fr,
                abi::box_func(table_base.saturating_add(crate::num::u32_of(i)), crate::num::u16_of(f.params.len())).cast_signed(),
            );
            self.host("dict_set", &[HArg::R(s), HArg::R(k), HArg::R(fr)])?;
            self.release(m);
        }
        let stmts: Vec<&Stmt> = ck.program.stmts.iter().filter(|s| !matches!(s.kind, StmtKind::Func(_))).collect();
        let mut result: Option<u16> = None;
        let n = stmts.len();
        // the result register must outlive the release of the last statement's temporaries
        let res = self.any()?;
        for (i, s) in stmts.iter().enumerate() {
            if i.saturating_add(1) == n
                && let StmtKind::Expr(e) = &s.kind
            {
                self.loc(s.span);
                let m = self.mark();
                let t = ck.ty(e.id).clone();
                let v = self.lower(e)?;
                if v != V::Void {
                    // vectors and structs show as their text
                    let r = if matches!(v, V::W(..) | V::M(..) | V::S(..)) { self.stringify(v, &t)? } else { self.box_v(v, &t)? };
                    self.b.mov(res, r);
                    result = Some(res);
                }
                self.release(m);
                continue;
            }
            self.gen_stmt(s)?;
        }
        if result.is_none() {
            self.b.const_i64(res, abi::NULL.cast_signed());
        }
        self.b.ret(res);
        Ok(())
    }
}

/// Which results of `buke.<name>` hold an `Any` (so they are GC roots right after the call).
pub(crate) fn result_is_any(name: &str, j: usize) -> bool {
    matches!(
        (name, j),
        (
            "box_i64"
                | "box_entity"
                | "str_lit"
                | "str_concat"
                | "str_slice"
                | "str_format"
                | "to_str"
                | "repr"
                | "get_item"
                | "iter_at"
                | "list_new"
                | "list_get"
                | "list_pop"
                | "list_remove"
                | "dict_new"
                | "dict_get"
                | "int_of"
                | "float_of"
                | "list_copy"
                | "dict_keys",
            0
        ) | ("binop" | "unop", 1)
            | ("dict_iter_at", 1 | 2)
    )
}
