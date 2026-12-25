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
mod bridge;
mod call;
mod classes;
mod closure;
pub(crate) mod debug;
mod dispatch;
mod entry;
mod expr;
mod fstr;
mod link;
mod ops;
mod place;
mod provide;
mod shared;
mod stmt;
mod task;

use crate::abi;
use crate::ast::*;
use crate::check::{Checked, ConstValue, LocalInfo, Type};
use crate::diag::{Diagnostic, Span};
use crate::structs::{self, StructLayout};
use efevm::{ApiIndex, EventRef, FuncType, Function, FunctionBuilder, HostFn, Label, LineEntry, Op, ValType};
use std::collections::{BTreeSet, HashMap};

/// What the compiler needs from the engine side of a session. Both handles are pinned heap
/// objects (GC roots for the lifetime of the session) and are baked into the code as
/// constants.
pub trait ReplHost {
    /// The session dict (a `Dict` handle as NaN-box bits).
    fn session_dict(&mut self) -> u64;
    /// A pinned `str` object with this text (NaN-box bits). Used for dict keys and string
    /// literals.
    fn intern_str(&mut self, s: &str) -> u64;
}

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

pub(crate) use classes::{emit_class_meta, pre_intern_class_meta};
pub(crate) use link::{ABS_FUNC_FLAG, LinkPlan, PriorClassLinks};
pub(crate) use shared::{ImportSet, ReplCx, Shared, TypeTable};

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
    /// `buke.*_len` (`buke.resolve_method` for `T_INSTANCE`), which traps with its own message.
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
    /// Constructor `Class$$new` allocating via `new_obj`, initializing fields and calling `init`.
    ClassCtor(crate::metadata::ClassId),
    /// Per-class own field initializer `Class$$fields(self)` (used in REPL so subclasses in later
    /// inputs run base field initializers with the base input's lexical bindings).
    ClassFields(crate::metadata::ClassId),
    /// Own initializer `Class$init(self, ...)`.
    ClassInit(crate::metadata::ClassId),
    /// Own or overriding method `Class$method(self, ...)`.
    ClassMethod { class: crate::metadata::ClassId, slot: u32 },
    /// Nested named `func` or `fn` expression body `Checked::closures[id]`.
    Closure(crate::check::ClosureId),
    /// Uniform dynamic call trampoline `$dyn(context, argv) -> i64`.
    Trampoline(usize),
    /// Non-exported cooperative task dispatcher `$task(callable, argv) -> ()`.
    Task,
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
    pub debug: Option<debug::PendingDebugFunc>,
}

pub(crate) struct FnGen<'s, 'a, 'c, 'l> {
    pub sh: &'s mut Shared<'a>,
    pub ck: &'c Checked,
    pub link: &'l LinkPlan,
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
    pub debug: debug::DebugTracker,
}

/// Number of leading raw parameter arrival registers for `body` (never entered in GC root maps).
fn raw_arrival_count(ck: &Checked, body: Body) -> usize {
    match body {
        Body::Frame { .. } => 1,
        Body::Script(_) => 2,
        Body::Provide(k) => ck.program.provides.get(k).map_or(0, |p| {
            let out: usize = p.ret.as_ref().and_then(AbiTy::out_param).map_or(0, |o| o.ty.lower().len());
            p.params.iter().map(|(_, t)| t.api().lower().len()).sum::<usize>().saturating_add(out)
        }),
        Body::User(_)
        | Body::Init { .. }
        | Body::Eval
        | Body::ClassCtor(_)
        | Body::ClassFields(_)
        | Body::ClassInit(_)
        | Body::ClassMethod { .. }
        | Body::Closure(_)
        | Body::Trampoline(_)
        | Body::Task => 0,
    }
}

/// Generates one function (probe run, then the real run).
///
/// The pre-built [`LinkPlan`] fixes all function, trampoline and table IDs before either pass, and
/// both passes are asserted to produce identical symbol, layout, type and pool counts.
pub(crate) fn gen_function(sh: &mut Shared<'_>, ck: &Checked, link: &LinkPlan, body: Body) -> CResult<FuncOut> {
    gen_function_with(sh, ck, link, body, true)
}

#[cfg(test)]
pub(crate) fn gen_function_without_debug(sh: &mut Shared<'_>, ck: &Checked, link: &LinkPlan, body: Body) -> CResult<FuncOut> {
    gen_function_with(sh, ck, link, body, false)
}

fn gen_function_with(sh: &mut Shared<'_>, ck: &Checked, link: &LinkPlan, body: Body, track_debug: bool) -> CResult<FuncOut> {
    let raw_arrivals = raw_arrival_count(ck, body);
    let any_base = crate::num::u16_of(raw_arrivals);
    let probe = Layout { any_base, raw_base: PROBE_RAW, win_base: PROBE_WIN };
    let (probe_out, m) = FnGen::new(&mut *sh, ck, link, body, probe, false).run()?;
    let meta_mid = (sh.symbols.len(), sh.layouts.len(), sh.types.types.len(), sh.pool.bytes.len(), sh.events.len());
    let lay = Layout { any_base, raw_base: any_base.saturating_add(m.any), win_base: any_base.saturating_add(m.any).saturating_add(m.raw) };
    let (out, m2) = FnGen::new(&mut *sh, ck, link, body, lay, track_debug).run()?;
    let meta_after = (sh.symbols.len(), sh.layouts.len(), sh.types.types.len(), sh.pool.bytes.len(), sh.events.len());
    if m2.any != m.any || m2.raw != m.raw || m2.win != m.win || meta_mid != meta_after {
        return internal(Span::default(), "probe and emit passes diverged in layout or metadata IDs");
    }
    if probe_out.func.code.len() != out.func.code.len() {
        return internal(Span::default(), "probe and emit passes produced different instruction counts");
    }
    // Check call targets (direct, import, indirect signature) match identically across both passes.
    for (p_inst, e_inst) in probe_out.func.code.iter().zip(&out.func.code) {
        if p_inst.op != e_inst.op || (matches!(p_inst.op, Op::Call | Op::CallIndirect) && p_inst.a != e_inst.a) {
            return internal(Span::default(), "probe and emit passes produced different call or target IDs");
        }
    }
    Ok(out)
}

impl<'s, 'a, 'c, 'l> FnGen<'s, 'a, 'c, 'l> {
    pub fn new(sh: &'s mut Shared<'a>, ck: &'c Checked, link: &'l LinkPlan, body: Body, lay: Layout, track_debug: bool) -> Self {
        let file_id = sh.file_id;
        FnGen {
            sh,
            ck,
            link,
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
            debug: debug::DebugTracker::new(track_debug, file_id),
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
                TrapKind::Kind(abi::T_INSTANCE) => {
                    self.host("resolve_method", &[HArg::R(d.a), HArg::I32(0)])?;
                }
                TrapKind::Kind(code) => {
                    let name = match code {
                        abi::T_STR => "str_len",
                        abi::T_LIST => "list_len",
                        abi::T_BYTES => {
                            self.host("bytes_export", &[HArg::R(d.a), HArg::I64(0), HArg::I64(0)])?;
                            self.b.unreachable();
                            continue;
                        }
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
        let Some(desc) = abi::host_desc(name) else {
            return internal(self.span, format!("no signature for buke.{name}"));
        };
        if desc.params.len() != args.len() {
            return internal(self.span, format!("buke.{name} called with {} arguments", args.len()));
        }
        let any: Vec<usize> = (0..desc.results.len()).filter(|j| desc.result_is_any(*j)).collect();
        Ok(self.call_import(key, args, desc.results.len(), &any))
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
}
