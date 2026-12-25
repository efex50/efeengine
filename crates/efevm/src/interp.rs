//! The interpreter loop (SPEC.md sections 5-7).

use crate::backend::{FiberStack, Frame, RunCx, invoke_host};
use crate::imports::HostOk;
use crate::module::Inst;
use crate::num::{
    f32_to_i32, f32_to_i64, f32_to_u32, f32_to_u64, f64_to_f32, f64_to_i32, f64_to_i64, f64_to_u32, f64_to_u64, i32_to_f32, i64_to_f32,
    i64_to_f64, index, lo8, lo16, lo32, narrow, u32_to_f32, u64_to_f32, u64_to_f64, wide,
};
use crate::op::Op;
use crate::trap::{Exit, Trap};
use crate::types::PAGE_SIZE;

/// Bytes per extra budget unit for `memory.copy`, `memory.fill` and `memory.grow`.
pub(crate) const BULK_UNIT_BYTES: u64 = 256;

/// Register read. The verifier's `Register` rule makes the index valid.
#[inline(always)]
#[expect(
    clippy::indexing_slicing,
    reason = "verify::verify_inst (VerifyError::Register): every register operand is < nregs, and a frame owns max(nregs, nparams) slots"
)]
fn reg(f: &[u64], r: u32) -> u64 {
    f[index(r)]
}
/// Register write; same rule as [`reg`].
#[inline(always)]
#[expect(
    clippy::indexing_slicing,
    reason = "verify::verify_inst (VerifyError::Register): every register operand is < nregs, and a frame owns max(nregs, nparams) slots"
)]
fn set_reg(f: &mut [u64], r: u32, v: u64) {
    f[index(r)] = v;
}
#[inline(always)]
fn f32v(x: u64) -> f32 {
    f32::from_bits(lo32(x))
}
#[inline(always)]
fn f64v(x: u64) -> f64 {
    f64::from_bits(x)
}
#[inline(always)]
fn pf32(x: f32) -> u64 {
    u64::from(x.to_bits())
}
#[inline(always)]
fn pf64(x: f64) -> u64 {
    x.to_bits()
}

fn fmin32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == b {
        if a.is_sign_negative() { a } else { b }
    } else if a < b {
        a
    } else {
        b
    }
}
fn fmax32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == b {
        if a.is_sign_negative() { b } else { a }
    } else if a > b {
        a
    } else {
        b
    }
}
fn fmin64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() { a } else { b }
    } else if a < b {
        a
    } else {
        b
    }
}
fn fmax64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() { b } else { a }
    } else if a > b {
        a
    } else {
        b
    }
}

// Trapping truncations. Each returns the raw register value.
fn t_i32_f32_s(x: f32) -> Result<u64, Trap> {
    if x.is_nan() {
        Err(Trap::InvalidConversion)
    } else if x > -2147483904.0 && x < 2147483648.0 {
        Ok(u64::from(f32_to_i32(x).cast_unsigned()))
    } else {
        Err(Trap::IntegerOverflow)
    }
}
fn t_i32_f32_u(x: f32) -> Result<u64, Trap> {
    if x.is_nan() {
        Err(Trap::InvalidConversion)
    } else if x > -1.0 && x < 4294967296.0 {
        Ok(u64::from(f32_to_u32(x)))
    } else {
        Err(Trap::IntegerOverflow)
    }
}
fn t_i32_f64_s(x: f64) -> Result<u64, Trap> {
    if x.is_nan() {
        Err(Trap::InvalidConversion)
    } else if x > -2147483649.0 && x < 2147483648.0 {
        Ok(u64::from(f64_to_i32(x).cast_unsigned()))
    } else {
        Err(Trap::IntegerOverflow)
    }
}
fn t_i32_f64_u(x: f64) -> Result<u64, Trap> {
    if x.is_nan() {
        Err(Trap::InvalidConversion)
    } else if x > -1.0 && x < 4294967296.0 {
        Ok(u64::from(f64_to_u32(x)))
    } else {
        Err(Trap::IntegerOverflow)
    }
}
fn t_i64_f32_s(x: f32) -> Result<u64, Trap> {
    if x.is_nan() {
        Err(Trap::InvalidConversion)
    } else if (-9223372036854775808.0..9223372036854775808.0).contains(&x) {
        Ok(f32_to_i64(x).cast_unsigned())
    } else {
        Err(Trap::IntegerOverflow)
    }
}
fn t_i64_f32_u(x: f32) -> Result<u64, Trap> {
    if x.is_nan() {
        Err(Trap::InvalidConversion)
    } else if x > -1.0 && x < 18446744073709551616.0 {
        Ok(f32_to_u64(x))
    } else {
        Err(Trap::IntegerOverflow)
    }
}
fn t_i64_f64_s(x: f64) -> Result<u64, Trap> {
    if x.is_nan() {
        Err(Trap::InvalidConversion)
    } else if (-9223372036854775808.0..9223372036854775808.0).contains(&x) {
        Ok(f64_to_i64(x).cast_unsigned())
    } else {
        Err(Trap::IntegerOverflow)
    }
}
fn t_i64_f64_u(x: f64) -> Result<u64, Trap> {
    if x.is_nan() {
        Err(Trap::InvalidConversion)
    } else if x > -1.0 && x < 18446744073709551616.0 {
        Ok(f64_to_u64(x))
    } else {
        Err(Trap::IntegerOverflow)
    }
}

/// Runs a fiber until it exits. Returns the exit and the final budget counter (negative when
/// the last block or a bulk operation overran it; the caller turns that into debt).
/// The budget is a signed counter charged per basic block (SPEC section 5): at a leader,
/// a counter `<= 0` exits `OutOfBudget` there, otherwise the block's cost is subtracted.
///
/// With `STEP` the run executes exactly one instruction, accumulating its cost (1 base unit plus
/// any host or bulk-operation extra, saturating `u64`) in `cx.charged` without touching `budget`,
/// and returns `OutOfBudget` if the fiber is still runnable.
///
/// On `Exit::Done` the results are in `st.results`. On `Yield`/`OutOfBudget` the position is
/// saved in `st` so the fiber can be resumed.
pub(crate) fn run<H, const STEP: bool>(cx: &mut RunCx<'_, H>, st: &mut FiberStack, mut budget: i64) -> (Exit, i64) {
    let FiberStack { regs, frames, scratch, func: st_func, pc: st_pc, fp: st_fp, results, trace, debt: _ } = st;
    let RunCx { module, infos, type_canon, limits, memory, globals, fiber, host, hosts, gmut, gmask, res_masks, charged: charged_units } =
        cx;
    let (memory, globals, host): (&mut crate::memory::Memory, &mut [u64], &mut H) = (&mut **memory, &mut **globals, &mut **host);
    let module: &crate::module::Module = module;
    let data = module.data();
    let (infos, type_canon, limits, fiber): (&[_], &[u32], _, _) = (infos, type_canon, *limits, *fiber);
    let (hosts, gmut, gmask, res_masks) = (*hosts, *gmut, *gmask, *res_masks);
    let nimports = data.imports.len();
    let mut func = *st_func;
    let mut pc = index(*st_pc);
    let mut fp = index(*st_fp);

    let empty: &[Inst] = &[];
    let mut code: &[Inst] = match index(func).checked_sub(nimports).and_then(|i| data.functions.get(i)) {
        Some(f) => &f.code,
        None => empty,
    };
    // Cost per pc of the current function: nonzero exactly at block leaders.
    let mut cost: &[u32] = module.cost_table(func);
    let mut f: &mut [u64] = match regs.get_mut(fp..) {
        Some(s) => s,
        None => return (Exit::Trap(Trap::Unreachable), budget),
    };

    macro_rules! save {
        () => {{
            *st_func = func;
            *st_pc = narrow(pc);
            *st_fp = narrow(fp);
        }};
    }
    macro_rules! trap {
        ($t:expr) => {{
            let t: Trap = $t;
            trace.clear();
            trace.push((func, narrow(pc).saturating_sub(1)));
            for fr in frames.iter().rev() {
                trace.push((fr.func, fr.pc.saturating_sub(1)));
            }
            return (Exit::Trap(t), budget);
        }};
    }
    // Subtracts the extra units of a bulk or host operation (beyond its block or base cost).
    // Normal runs have no immediate exit: a counter that goes negative stops at the next leader.
    macro_rules! charge {
        ($units:expr) => {{
            let units: u64 = $units;
            if STEP {
                *charged_units = charged_units.saturating_add(units);
            } else {
                budget = budget.saturating_sub(i64::try_from(units).unwrap_or(i64::MAX));
            }
        }};
    }
    macro_rules! tr {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(t) => trap!(t),
            }
        };
    }
    macro_rules! get {
        ($r:expr) => {
            reg(f, $r)
        };
    }
    macro_rules! set {
        ($r:expr, $v:expr) => {{
            let v = $v;
            set_reg(f, $r, v);
        }};
    }
    // d=a, x=b, y=c
    macro_rules! i32b {
        ($i:ident, |$x:ident, $y:ident| $e:expr) => {{
            let $x = lo32(get!($i.b));
            let $y = lo32(get!($i.c));
            set!($i.a, u64::from($e));
        }};
    }
    macro_rules! i64b {
        ($i:ident, |$x:ident, $y:ident| $e:expr) => {{
            let $x = get!($i.b);
            let $y = get!($i.c);
            set!($i.a, u64::from($e));
        }};
    }
    macro_rules! f32b {
        ($i:ident, |$x:ident, $y:ident| $e:expr) => {{
            let $x = f32v(get!($i.b));
            let $y = f32v(get!($i.c));
            set!($i.a, u64::from($e));
        }};
    }
    macro_rules! f64b {
        ($i:ident, |$x:ident, $y:ident| $e:expr) => {{
            let $x = f64v(get!($i.b));
            let $y = f64v(get!($i.c));
            set!($i.a, u64::from($e));
        }};
    }
    macro_rules! u32u {
        ($i:ident, |$x:ident| $e:expr) => {{
            let $x = lo32(get!($i.b));
            set!($i.a, u64::from($e));
        }};
    }
    macro_rules! u64u {
        ($i:ident, |$x:ident| $e:expr) => {{
            let $x = get!($i.b);
            set!($i.a, u64::from($e));
        }};
    }
    macro_rules! f32u {
        ($i:ident, |$x:ident| $e:expr) => {{
            let $x = f32v(get!($i.b));
            set!($i.a, u64::from($e));
        }};
    }
    macro_rules! f64u {
        ($i:ident, |$x:ident| $e:expr) => {{
            let $x = f64v(get!($i.b));
            set!($i.a, u64::from($e));
        }};
    }
    macro_rules! load {
        ($i:ident, $n:literal, |$x:ident| $e:expr) => {{
            let $x = tr!(memory.load::<$n>(get!($i.b), $i.c));
            set!($i.a, $e);
        }};
    }
    macro_rules! store {
        ($i:ident, $n:literal, |$x:ident| $e:expr) => {{
            let $x = get!($i.a);
            tr!(memory.store::<$n>(get!($i.b), $i.c, $e));
        }};
    }
    macro_rules! jump {
        ($l:expr) => {{
            pc = index($l);
        }};
    }

    loop {
        if !STEP {
            // A nonzero cost marks a leader; every instruction passes here once per execution,
            // so a block is charged exactly once per entry.
            let c = cost.get(pc).copied().unwrap_or(0);
            if c != 0 {
                if budget <= 0 {
                    save!();
                    return (Exit::OutOfBudget, budget);
                }
                // `budget > 0` and `c < 2^32`: cannot wrap.
                budget = budget.wrapping_sub(i64::from(c));
            }
        }
        let inst: Inst = match code.get(pc) {
            Some(i) => *i,
            None => {
                pc = pc.wrapping_add(1);
                trap!(Trap::Unreachable)
            }
        };
        if STEP {
            *charged_units = charged_units.saturating_add(1);
        }
        // `code.get(pc)` succeeded, so `pc < code.len()`.
        pc = pc.wrapping_add(1);
        match inst.op {
            Op::Nop => {}
            Op::Unreachable => trap!(Trap::Unreachable),
            Op::Yield => {
                save!();
                return (Exit::Yield, budget);
            }
            Op::Ret => {
                let base = index(inst.a);
                let nr = infos.get(index(func)).map_or(0, |i| index(i.nr));
                let Some(end) = base.checked_add(nr).filter(|&end| end <= f.len()) else { trap!(Trap::OutOfBounds) };
                match frames.pop() {
                    None => {
                        results.clear();
                        results.extend_from_slice(f.get(base..end).unwrap_or_default());
                        save!();
                        return (Exit::Done, budget);
                    }
                    Some(fr) => {
                        // The caller's call window holds the results (`VerifyError::CallWindow`),
                        // so source and destination lie inside `regs`; the sums are far below
                        // `usize::MAX` because `regs.len() <= max_registers`.
                        let dst = index(fr.fp).wrapping_add(index(fr.base));
                        regs.copy_within(fp.wrapping_add(base)..fp.wrapping_add(end), dst);
                        regs.truncate(fp);
                        func = fr.func;
                        pc = index(fr.pc);
                        fp = index(fr.fp);
                        code = match index(func).checked_sub(nimports).and_then(|i| data.functions.get(i)) {
                            Some(fun) => &fun.code,
                            None => trap!(Trap::Unreachable),
                        };
                        cost = module.cost_table(func);
                        f = match regs.get_mut(fp..) {
                            Some(s) => s,
                            None => trap!(Trap::Unreachable),
                        };
                    }
                }
            }
            Op::Jmp => jump!(inst.a),
            Op::BrIf => {
                if lo32(get!(inst.a)) != 0 {
                    jump!(inst.b);
                }
            }
            Op::BrIfz => {
                if lo32(get!(inst.a)) == 0 {
                    jump!(inst.b);
                }
            }
            Op::BrTable => {
                let idx = index(lo32(get!(inst.a)));
                let Some(tab) = data.functions.get(index(func).wrapping_sub(nimports)).and_then(|fun| fun.br_tables.get(index(inst.b)))
                else {
                    trap!(Trap::Unreachable)
                };
                let l = tab.targets.get(idx).copied().unwrap_or(tab.default);
                jump!(l);
            }
            Op::Call | Op::CallIndirect => {
                let (g, base) = if inst.op == Op::Call {
                    (inst.a, index(inst.b))
                } else {
                    let idx = index(lo32(get!(inst.b)));
                    let g = match data.table.get(idx) {
                        Some(Some(g)) => *g,
                        _ => trap!(Trap::UndefinedElement),
                    };
                    let want = type_canon.get(index(inst.a)).copied();
                    let have = infos.get(index(g)).map(|i| i.canon);
                    if want.is_none() || want != have {
                        trap!(Trap::IndirectCallTypeMismatch);
                    }
                    (g, index(inst.c))
                };
                let info = match infos.get(index(g)) {
                    Some(i) => *i,
                    None => trap!(Trap::Unreachable),
                };
                let (np, nr) = (index(info.np), index(info.nr));
                if base.checked_add(np.max(nr)).is_none_or(|end| end > f.len()) {
                    trap!(Trap::OutOfBounds);
                }
                // `base + max(np, nr) <= f.len()`, checked just above.
                let (args, rets) = (base..base.wrapping_add(np), base..base.wrapping_add(nr));
                if index(g) < nimports {
                    // Host call.
                    scratch.clear();
                    scratch.resize(nr, 0);
                    let r = invoke_host(
                        hosts,
                        res_masks,
                        &mut *host,
                        &mut *memory,
                        &mut *globals,
                        gmut,
                        gmask,
                        fiber,
                        g,
                        f.get(args).unwrap_or_default(),
                        scratch,
                        &mut *charged_units,
                    );
                    if !STEP {
                        charge!(std::mem::take(&mut *charged_units));
                    }
                    match r {
                        Ok(k) => {
                            if let Some(out) = f.get_mut(rets) {
                                out.copy_from_slice(scratch);
                            }
                            if k == HostOk::Yield {
                                save!();
                                return (Exit::Yield, budget);
                            }
                        }
                        Err(t) => trap!(t),
                    }
                } else {
                    if wide(frames.len()).saturating_add(2) > u64::from(limits.max_call_depth) {
                        trap!(Trap::StackOverflow);
                    }
                    let size = index(info.nregs).max(np);
                    let new_fp = fp.saturating_add(f.len());
                    let total = new_fp.saturating_add(size);
                    if wide(total) > u64::from(limits.max_registers) {
                        trap!(Trap::StackOverflow);
                    }
                    if total > regs.capacity() && regs.try_reserve(total.saturating_sub(regs.len())).is_err() {
                        trap!(Trap::StackOverflow);
                    }
                    frames.push(Frame { func, pc: narrow(pc), fp: narrow(fp), base: narrow(base) });
                    regs.resize(total, 0);
                    // The arguments lie inside the caller's frame (checked above) and the
                    // callee's frame starts after it, with at least `np` slots.
                    regs.copy_within(fp.wrapping_add(args.start)..fp.wrapping_add(args.end), new_fp);
                    func = g;
                    fp = new_fp;
                    pc = 0;
                    code = match data.functions.get(index(g).wrapping_sub(nimports)) {
                        Some(fun) => &fun.code,
                        None => trap!(Trap::Unreachable),
                    };
                    cost = module.cost_table(g);
                    f = match regs.get_mut(fp..) {
                        Some(s) => s,
                        None => trap!(Trap::Unreachable),
                    };
                }
            }
            Op::ConstI32 | Op::ConstF32 => set!(inst.a, u64::from(inst.b)),
            Op::ConstI64 | Op::ConstF64 => set!(inst.a, inst.const_i64_value()),
            Op::Mov => set!(inst.a, get!(inst.b)),
            Op::Select => {
                let (x, y) = inst.select_regs();
                set!(inst.a, if lo32(get!(inst.b)) != 0 { get!(x) } else { get!(y) });
            }
            Op::GlobalGet => match globals.get(index(inst.b)) {
                Some(v) => set!(inst.a, *v),
                None => trap!(Trap::OutOfBounds),
            },
            Op::GlobalSet => {
                let v = get!(inst.b);
                match globals.get_mut(index(inst.a)) {
                    Some(g) => *g = v,
                    None => trap!(Trap::OutOfBounds),
                }
            }
            Op::MemorySize => set!(inst.a, memory.size_pages()),
            Op::MemoryGrow => {
                let delta = get!(inst.b);
                set!(inst.a, memory.grow(delta).unwrap_or(u64::MAX));
                // Cost 1 + pages * 65536 / 256, charged even when the grow fails.
                charge!(delta.saturating_mul(PAGE_SIZE / BULK_UNIT_BYTES));
            }
            Op::MemoryCopy => {
                let len = get!(inst.c);
                tr!(memory.copy(get!(inst.a), get!(inst.b), len));
                charge!(len / BULK_UNIT_BYTES);
            }
            Op::MemoryFill => {
                let len = get!(inst.c);
                tr!(memory.fill(get!(inst.a), lo8(get!(inst.b)), len));
                charge!(len / BULK_UNIT_BYTES);
            }

            // ---- i32 ----
            Op::I32Add => i32b!(inst, |x, y| x.wrapping_add(y)),
            Op::I32Sub => i32b!(inst, |x, y| x.wrapping_sub(y)),
            Op::I32Mul => i32b!(inst, |x, y| x.wrapping_mul(y)),
            Op::I32DivS => {
                let (x, y) = (lo32(get!(inst.b)).cast_signed(), lo32(get!(inst.c)).cast_signed());
                // `checked_div` is `None` for a zero divisor and for `MIN / -1`.
                let Some(q) = x.checked_div(y) else { trap!(if y == 0 { Trap::DivideByZero } else { Trap::IntegerOverflow }) };
                set!(inst.a, u64::from(q.cast_unsigned()));
            }
            Op::I32DivU => {
                let Some(q) = lo32(get!(inst.b)).checked_div(lo32(get!(inst.c))) else { trap!(Trap::DivideByZero) };
                set!(inst.a, u64::from(q));
            }
            Op::I32RemS => {
                let (x, y) = (lo32(get!(inst.b)).cast_signed(), lo32(get!(inst.c)).cast_signed());
                if y == 0 {
                    trap!(Trap::DivideByZero);
                }
                // `None` only for `MIN % -1`, whose remainder is 0.
                let q = x.checked_rem(y).unwrap_or(0);
                set!(inst.a, u64::from(q.cast_unsigned()));
            }
            Op::I32RemU => {
                let Some(q) = lo32(get!(inst.b)).checked_rem(lo32(get!(inst.c))) else { trap!(Trap::DivideByZero) };
                set!(inst.a, u64::from(q));
            }
            Op::I32And => i32b!(inst, |x, y| x & y),
            Op::I32Or => i32b!(inst, |x, y| x | y),
            Op::I32Xor => i32b!(inst, |x, y| x ^ y),
            Op::I32Shl => i32b!(inst, |x, y| x.wrapping_shl(y)),
            Op::I32ShrS => i32b!(inst, |x, y| x.cast_signed().wrapping_shr(y).cast_unsigned()),
            Op::I32ShrU => i32b!(inst, |x, y| x.wrapping_shr(y)),
            Op::I32Rotl => i32b!(inst, |x, y| x.rotate_left(y & 31)),
            Op::I32Rotr => i32b!(inst, |x, y| x.rotate_right(y & 31)),
            Op::I32Clz => u32u!(inst, |x| x.leading_zeros()),
            Op::I32Ctz => u32u!(inst, |x| x.trailing_zeros()),
            Op::I32Popcnt => u32u!(inst, |x| x.count_ones()),
            Op::I32Eqz => u32u!(inst, |x| x == 0),
            Op::I32Eq => i32b!(inst, |x, y| x == y),
            Op::I32Ne => i32b!(inst, |x, y| x != y),
            Op::I32LtS => i32b!(inst, |x, y| x.cast_signed() < y.cast_signed()),
            Op::I32LtU => i32b!(inst, |x, y| x < y),
            Op::I32GtS => i32b!(inst, |x, y| x.cast_signed() > y.cast_signed()),
            Op::I32GtU => i32b!(inst, |x, y| x > y),
            Op::I32LeS => i32b!(inst, |x, y| x.cast_signed() <= y.cast_signed()),
            Op::I32LeU => i32b!(inst, |x, y| x <= y),
            Op::I32GeS => i32b!(inst, |x, y| x.cast_signed() >= y.cast_signed()),
            Op::I32GeU => i32b!(inst, |x, y| x >= y),

            // ---- i64 ----
            Op::I64Add => i64b!(inst, |x, y| x.wrapping_add(y)),
            Op::I64Sub => i64b!(inst, |x, y| x.wrapping_sub(y)),
            Op::I64Mul => i64b!(inst, |x, y| x.wrapping_mul(y)),
            Op::I64DivS => {
                let (x, y) = (get!(inst.b).cast_signed(), get!(inst.c).cast_signed());
                // `checked_div` is `None` for a zero divisor and for `MIN / -1`.
                let Some(q) = x.checked_div(y) else { trap!(if y == 0 { Trap::DivideByZero } else { Trap::IntegerOverflow }) };
                set!(inst.a, q.cast_unsigned());
            }
            Op::I64DivU => {
                let Some(q) = get!(inst.b).checked_div(get!(inst.c)) else { trap!(Trap::DivideByZero) };
                set!(inst.a, q);
            }
            Op::I64RemS => {
                let (x, y) = (get!(inst.b).cast_signed(), get!(inst.c).cast_signed());
                if y == 0 {
                    trap!(Trap::DivideByZero);
                }
                // `None` only for `MIN % -1`, whose remainder is 0.
                let q = x.checked_rem(y).unwrap_or(0);
                set!(inst.a, q.cast_unsigned());
            }
            Op::I64RemU => {
                let Some(q) = get!(inst.b).checked_rem(get!(inst.c)) else { trap!(Trap::DivideByZero) };
                set!(inst.a, q);
            }
            Op::I64And => i64b!(inst, |x, y| x & y),
            Op::I64Or => i64b!(inst, |x, y| x | y),
            Op::I64Xor => i64b!(inst, |x, y| x ^ y),
            Op::I64Shl => i64b!(inst, |x, y| x.wrapping_shl(lo32(y))),
            Op::I64ShrS => i64b!(inst, |x, y| x.cast_signed().wrapping_shr(lo32(y)).cast_unsigned()),
            Op::I64ShrU => i64b!(inst, |x, y| x.wrapping_shr(lo32(y))),
            Op::I64Rotl => i64b!(inst, |x, y| x.rotate_left(lo32(y & 63))),
            Op::I64Rotr => i64b!(inst, |x, y| x.rotate_right(lo32(y & 63))),
            Op::I64Clz => u64u!(inst, |x| x.leading_zeros()),
            Op::I64Ctz => u64u!(inst, |x| x.trailing_zeros()),
            Op::I64Popcnt => u64u!(inst, |x| x.count_ones()),
            Op::I64Eqz => u64u!(inst, |x| x == 0),
            Op::I64Eq => i64b!(inst, |x, y| x == y),
            Op::I64Ne => i64b!(inst, |x, y| x != y),
            Op::I64LtS => i64b!(inst, |x, y| x.cast_signed() < y.cast_signed()),
            Op::I64LtU => i64b!(inst, |x, y| x < y),
            Op::I64GtS => i64b!(inst, |x, y| x.cast_signed() > y.cast_signed()),
            Op::I64GtU => i64b!(inst, |x, y| x > y),
            Op::I64LeS => i64b!(inst, |x, y| x.cast_signed() <= y.cast_signed()),
            Op::I64LeU => i64b!(inst, |x, y| x <= y),
            Op::I64GeS => i64b!(inst, |x, y| x.cast_signed() >= y.cast_signed()),
            Op::I64GeU => i64b!(inst, |x, y| x >= y),

            // ---- loads / stores ----
            Op::I32Load | Op::F32Load => load!(inst, 4, |b| u64::from(u32::from_le_bytes(b))),
            Op::I64Load | Op::F64Load => load!(inst, 8, |b| u64::from_le_bytes(b)),
            Op::I32Store | Op::F32Store | Op::I64Store32 => {
                store!(inst, 4, |v| lo32(v).to_le_bytes());
            }
            Op::I64Store | Op::F64Store => store!(inst, 8, |v| v.to_le_bytes()),
            Op::I32Load8S => load!(inst, 1, |b| u64::from(i32::from(i8::from_le_bytes(b)).cast_unsigned())),
            Op::I32Load8U | Op::I64Load8U => load!(inst, 1, |b| u64::from(u8::from_le_bytes(b))),
            Op::I32Load16S => load!(inst, 2, |b| u64::from(i32::from(i16::from_le_bytes(b)).cast_unsigned())),
            Op::I32Load16U | Op::I64Load16U => load!(inst, 2, |b| u64::from(u16::from_le_bytes(b))),
            Op::I64Load8S => load!(inst, 1, |b| i64::from(i8::from_le_bytes(b)).cast_unsigned()),
            Op::I64Load16S => load!(inst, 2, |b| i64::from(i16::from_le_bytes(b)).cast_unsigned()),
            Op::I64Load32S => load!(inst, 4, |b| i64::from(i32::from_le_bytes(b)).cast_unsigned()),
            Op::I64Load32U => load!(inst, 4, |b| u64::from(u32::from_le_bytes(b))),
            Op::I32Store8 | Op::I64Store8 => store!(inst, 1, |v| [lo8(v)]),
            Op::I32Store16 | Op::I64Store16 => store!(inst, 2, |v| lo16(v).to_le_bytes()),

            // ---- f32 ----
            Op::F32Add => f32b!(inst, |x, y| pf32(x + y)),
            Op::F32Sub => f32b!(inst, |x, y| pf32(x - y)),
            Op::F32Mul => f32b!(inst, |x, y| pf32(x * y)),
            Op::F32Div => f32b!(inst, |x, y| pf32(x / y)),
            Op::F32Min => f32b!(inst, |x, y| pf32(fmin32(x, y))),
            Op::F32Max => f32b!(inst, |x, y| pf32(fmax32(x, y))),
            Op::F32Copysign => f32b!(inst, |x, y| pf32(x.copysign(y))),
            Op::F32Abs => u64u!(inst, |x| x & 0x7FFF_FFFF),
            Op::F32Neg => u64u!(inst, |x| (x ^ 0x8000_0000) & 0xFFFF_FFFF),
            Op::F32Sqrt => f32u!(inst, |x| pf32(x.sqrt())),
            Op::F32Ceil => f32u!(inst, |x| pf32(x.ceil())),
            Op::F32Floor => f32u!(inst, |x| pf32(x.floor())),
            Op::F32Trunc => f32u!(inst, |x| pf32(x.trunc())),
            Op::F32Nearest => f32u!(inst, |x| pf32(x.round_ties_even())),
            Op::F32Eq => f32b!(inst, |x, y| x == y),
            Op::F32Ne => f32b!(inst, |x, y| x != y),
            Op::F32Lt => f32b!(inst, |x, y| x < y),
            Op::F32Gt => f32b!(inst, |x, y| x > y),
            Op::F32Le => f32b!(inst, |x, y| x <= y),
            Op::F32Ge => f32b!(inst, |x, y| x >= y),

            // ---- f64 ----
            Op::F64Add => f64b!(inst, |x, y| pf64(x + y)),
            Op::F64Sub => f64b!(inst, |x, y| pf64(x - y)),
            Op::F64Mul => f64b!(inst, |x, y| pf64(x * y)),
            Op::F64Div => f64b!(inst, |x, y| pf64(x / y)),
            Op::F64Min => f64b!(inst, |x, y| pf64(fmin64(x, y))),
            Op::F64Max => f64b!(inst, |x, y| pf64(fmax64(x, y))),
            Op::F64Copysign => f64b!(inst, |x, y| pf64(x.copysign(y))),
            Op::F64Abs => u64u!(inst, |x| x & 0x7FFF_FFFF_FFFF_FFFF),
            Op::F64Neg => u64u!(inst, |x| x ^ 0x8000_0000_0000_0000),
            Op::F64Sqrt => f64u!(inst, |x| pf64(x.sqrt())),
            Op::F64Ceil => f64u!(inst, |x| pf64(x.ceil())),
            Op::F64Floor => f64u!(inst, |x| pf64(x.floor())),
            Op::F64Trunc => f64u!(inst, |x| pf64(x.trunc())),
            Op::F64Nearest => f64u!(inst, |x| pf64(x.round_ties_even())),
            Op::F64Eq => f64b!(inst, |x, y| x == y),
            Op::F64Ne => f64b!(inst, |x, y| x != y),
            Op::F64Lt => f64b!(inst, |x, y| x < y),
            Op::F64Gt => f64b!(inst, |x, y| x > y),
            Op::F64Le => f64b!(inst, |x, y| x <= y),
            Op::F64Ge => f64b!(inst, |x, y| x >= y),

            // ---- width conversions ----
            Op::I32WrapI64 => u64u!(inst, |x| lo32(x)),
            Op::I64ExtendI32S => u32u!(inst, |x| i64::from(x.cast_signed()).cast_unsigned()),
            Op::I64ExtendI32U => u32u!(inst, |x| x),
            Op::I32Extend8S => u32u!(inst, |x| i32::from(lo8(u64::from(x)).cast_signed()).cast_unsigned()),
            Op::I32Extend16S => u32u!(inst, |x| i32::from(lo16(u64::from(x)).cast_signed()).cast_unsigned()),
            Op::I64Extend8S => u64u!(inst, |x| i64::from(lo8(x).cast_signed()).cast_unsigned()),
            Op::I64Extend16S => u64u!(inst, |x| i64::from(lo16(x).cast_signed()).cast_unsigned()),
            Op::I64Extend32S => u64u!(inst, |x| i64::from(lo32(x).cast_signed()).cast_unsigned()),

            // ---- trunc ----
            Op::I32TruncF32S => set!(inst.a, tr!(t_i32_f32_s(f32v(get!(inst.b))))),
            Op::I32TruncF32U => set!(inst.a, tr!(t_i32_f32_u(f32v(get!(inst.b))))),
            Op::I32TruncF64S => set!(inst.a, tr!(t_i32_f64_s(f64v(get!(inst.b))))),
            Op::I32TruncF64U => set!(inst.a, tr!(t_i32_f64_u(f64v(get!(inst.b))))),
            Op::I64TruncF32S => set!(inst.a, tr!(t_i64_f32_s(f32v(get!(inst.b))))),
            Op::I64TruncF32U => set!(inst.a, tr!(t_i64_f32_u(f32v(get!(inst.b))))),
            Op::I64TruncF64S => set!(inst.a, tr!(t_i64_f64_s(f64v(get!(inst.b))))),
            Op::I64TruncF64U => set!(inst.a, tr!(t_i64_f64_u(f64v(get!(inst.b))))),
            Op::I32TruncSatF32S => f32u!(inst, |x| f32_to_i32(x).cast_unsigned()),
            Op::I32TruncSatF32U => f32u!(inst, |x| f32_to_u32(x)),
            Op::I32TruncSatF64S => f64u!(inst, |x| f64_to_i32(x).cast_unsigned()),
            Op::I32TruncSatF64U => f64u!(inst, |x| f64_to_u32(x)),
            Op::I64TruncSatF32S => f32u!(inst, |x| f32_to_i64(x).cast_unsigned()),
            Op::I64TruncSatF32U => f32u!(inst, |x| f32_to_u64(x)),
            Op::I64TruncSatF64S => f64u!(inst, |x| f64_to_i64(x).cast_unsigned()),
            Op::I64TruncSatF64U => f64u!(inst, |x| f64_to_u64(x)),

            // ---- convert / demote / promote / reinterpret ----
            Op::F32ConvertI32S => u32u!(inst, |x| pf32(i32_to_f32(x.cast_signed()))),
            Op::F32ConvertI32U => u32u!(inst, |x| pf32(u32_to_f32(x))),
            Op::F32ConvertI64S => u64u!(inst, |x| pf32(i64_to_f32(x.cast_signed()))),
            Op::F32ConvertI64U => u64u!(inst, |x| pf32(u64_to_f32(x))),
            Op::F64ConvertI32S => u32u!(inst, |x| pf64(f64::from(x.cast_signed()))),
            Op::F64ConvertI32U => u32u!(inst, |x| pf64(f64::from(x))),
            Op::F64ConvertI64S => u64u!(inst, |x| pf64(i64_to_f64(x.cast_signed()))),
            Op::F64ConvertI64U => u64u!(inst, |x| pf64(u64_to_f64(x))),
            Op::F32DemoteF64 => f64u!(inst, |x| pf32(f64_to_f32(x))),
            Op::F64PromoteF32 => f32u!(inst, |x| pf64(f64::from(x))),
            Op::I32ReinterpretF32 | Op::F32ReinterpretI32 => u64u!(inst, |x| x & 0xFFFF_FFFF),
            Op::I64ReinterpretF64 | Op::F64ReinterpretI64 => u64u!(inst, |x| x),
        }
        if STEP {
            save!();
            return (Exit::OutOfBudget, budget);
        }
    }
}
