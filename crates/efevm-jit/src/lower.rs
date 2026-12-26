//! Lowering of efevm functions to Cranelift IR, for any Cranelift module (JIT memory or an
//! AOT object).

use std::collections::HashMap;
use std::fmt;

use cranelift_codegen::Context;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::immediates::{Ieee32, Ieee64};
use cranelift_codegen::ir::{
    self, AbiParam, Block, Endianness, FuncRef, InstBuilder, MemFlagsData, Signature, StackSlot, StackSlotData, StackSlotKind, Type, Value,
    types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use cranelift_module::{FuncId, Linkage, Module as CrModule};
use efevm::{Inst, Module as VmModule, Op};

use crate::abi::{AbiType, HELPERS};
use crate::compile::{JitError, MAX_JIT_REGISTERS};
use crate::ctx::*;

mod inst;

#[derive(Clone, Copy)]
struct HelperIds {
    trap: FuncId,
    trap_frame: FuncId,
    save_inner: FuncId,
    save_frame: FuncId,
    stack_low: FuncId,
    resume_frame: FuncId,
    grow: FuncId,
    copy: FuncId,
    fill: FuncId,
}

#[derive(Clone, Copy)]
struct HelperRefs {
    trap: FuncRef,
    trap_frame: FuncRef,
    save_inner: FuncRef,
    save_frame: FuncRef,
    stack_low: FuncRef,
    resume_frame: FuncRef,
    grow: FuncRef,
    copy: FuncRef,
    fill: FuncRef,
}

#[derive(Clone, Copy)]
pub(crate) struct FnInfo {
    pub(crate) np: u32,
    pub(crate) nr: u32,
    /// Activation size, 0 for imports.
    pub(crate) size: u32,
    pub(crate) canon: u32,
}

const I32: Type = types::I32;
const I64: Type = types::I64;
const F32: Type = types::F32;
const F64: Type = types::F64;

fn clif_type(t: AbiType) -> Type {
    match t {
        AbiType::I32 => I32,
        AbiType::I64 => I64,
    }
}

fn cg_err(func: u32, e: impl fmt::Display) -> JitError {
    JitError::Codegen { func, message: e.to_string() }
}

/// Per function index (imports first), with the canonical type ids `Instance` computes.
pub(crate) fn func_infos(module: &VmModule) -> (Vec<FnInfo>, Vec<u32>) {
    let data = module.data();
    let nimports = data.imports.len();
    // Canonical type ids, exactly as `Instance` computes them.
    let mut type_canon = Vec::with_capacity(data.types.len());
    let mut first: HashMap<&efevm::FuncType, u32> = HashMap::new();
    for (i, t) in data.types.iter().enumerate() {
        type_canon.push(*first.entry(t).or_insert(i as u32));
    }
    let nfuncs = data.num_funcs() as usize;
    let mut infos = Vec::with_capacity(nfuncs);
    for g in 0..nfuncs {
        let (tidx, nregs) = if g < nimports {
            (data.imports[g].type_idx, 0u32)
        } else {
            let f = &data.functions[g - nimports];
            (f.type_idx, f.nregs as u32)
        };
        let t = data.types.get(tidx as usize);
        let (np, nr) = t.map_or((0, 0), |t| (t.params.len() as u32, t.results.len() as u32));
        infos.push(FnInfo {
            np,
            nr,
            size: if g < nimports { 0 } else { nregs.max(np) },
            canon: type_canon.get(tidx as usize).copied().unwrap_or(u32::MAX),
        });
    }

    (infos, type_canon)
}

fn compiled_size(ctx: &Context) -> usize {
    ctx.compiled_code().map_or(0, |c| c.code_info().total_size as usize)
}

/// What [`lower`] defined.
pub struct Lowered {
    /// One function per function index of the module (imports: their thunk).
    pub funcs: Vec<FuncId>,
    /// Total machine code size.
    pub code_bytes: usize,
    /// Functions whose entry hands the call to the interpreter, and why.
    pub interpreted: Vec<JitError>,
}

/// Declares and defines every function of `module` in `jm`, as `{prefix}_{index}` with
/// `linkage`. The only symbols the code imports are those of [`crate::HELPERS`]; `jm`'s ISA
/// decides the target.
///
/// A function over `max_registers` (at most [`MAX_JIT_REGISTERS`]), or one Cranelift fails on,
/// gets a stub that runs it in the interpreter ([`Lowered::interpreted`]). When that would be
/// every function of the module, the first error is returned instead.
pub fn lower<M: CrModule>(module: &VmModule, jm: &mut M, prefix: &str, linkage: Linkage, max_registers: u32) -> Result<Lowered, JitError> {
    let max_registers = max_registers.min(MAX_JIT_REGISTERS);
    let nimports = module.data().imports.len();
    let too_big = |i: usize, f: &efevm::Function| {
        (u32::from(f.nregs) > max_registers).then(|| JitError::TooManyRegisters { func: (nimports + i) as u32, nregs: u32::from(f.nregs) })
    };
    let refused: Vec<_> = module.data().functions.iter().enumerate().map(|(i, f)| too_big(i, f)).collect();
    if let (Some(Some(first)), true) = (refused.first(), refused.iter().all(Option::is_some)) {
        return Err(first.clone());
    }
    if jm.isa().pointer_bits() != 64 {
        return Err(JitError::UnsupportedHost("not a 64-bit target".into()));
    }
    let cc = jm.isa().default_call_conv();
    let fc = jm.isa().frontend_config();

    let sig = |params: &[Type], ret: Option<Type>| {
        let mut s = Signature::new(cc);
        s.params.extend(params.iter().map(|t| AbiParam::new(*t)));
        s.returns.extend(ret.map(AbiParam::new));
        s
    };
    let sig_fn = sig(&[I64, I64, I32], Some(I32));
    let mut hids = [FuncId::from_u32(0); HELPERS.len()];
    for (id, d) in hids.iter_mut().zip(&HELPERS) {
        let params: Vec<Type> = d.params.iter().map(|t| clif_type(*t)).collect();
        let s = sig(&params, d.result.map(clif_type));
        *id = jm.declare_function(d.name, Linkage::Import, &s).map_err(|e| JitError::Module(e.to_string()))?;
    }
    // In the order of `HELPERS`.
    let [trap, trap_frame, save_inner, save_frame, stack_low, resume_frame, grow, copy, fill] = hids;
    let hids = HelperIds { trap, trap_frame, save_inner, save_frame, stack_low, resume_frame, grow, copy, fill };

    let data = module.data();
    let nimports = data.imports.len();
    let (infos, type_canon) = func_infos(module);
    let nfuncs = infos.len();
    let mut code_bytes = 0;

    let mut ids = Vec::with_capacity(nfuncs);
    for g in 0..nfuncs {
        let name = format!("{prefix}_{g}");
        ids.push(jm.declare_function(&name, linkage, &sig_fn).map_err(|e| JitError::Module(e.to_string()))?);
    }

    let mut fbc = FunctionBuilderContext::new();
    let mut ctx = jm.make_context();
    // Import thunks.
    for (g, &id) in ids.iter().enumerate().take(nimports) {
        ctx.func.signature = sig_fn.clone();
        {
            let mut b = FunctionBuilder::new(&mut ctx.func, &mut fbc);
            let e = b.create_block();
            b.append_block_params_for_function_params(e);
            b.switch_to_block(e);
            b.seal_block(e);
            let (c, w) = (b.block_params(e)[0], b.block_params(e)[1]);
            let hc = b.ins().load(I64, MemFlagsData::trusted(), c, JitCtx::OFF_HOST_CALL);
            let s = b.import_signature(sig(&[I64, I32, I64], Some(I32)));
            let imp = b.ins().iconst(I32, g as i64);
            let call = b.ins().call_indirect(s, hc, &[c, imp, w]);
            let r = b.inst_results(call)[0];
            b.ins().return_(&[r]);
            b.finalize(fc);
        }
        jm.define_function(id, &mut ctx).map_err(|e| cg_err(g as u32, e))?;
        code_bytes += compiled_size(&ctx);
        jm.clear_context(&mut ctx);
    }

    let mut interpreted = Vec::new();
    for (g, refusal) in (nimports..nfuncs).zip(refused) {
        if let Some(e) = refusal {
            code_bytes += interp_stub(jm, &mut ctx, &mut fbc, ids[g], g as u32, &sig_fn)?;
            interpreted.push(e);
            continue;
        }
        ctx.func.signature = sig_fn.clone();
        let f = &data.functions[g - nimports];
        let href = |jm: &mut M, func: &mut ir::Function| HelperRefs {
            trap: jm.declare_func_in_func(hids.trap, func),
            trap_frame: jm.declare_func_in_func(hids.trap_frame, func),
            save_inner: jm.declare_func_in_func(hids.save_inner, func),
            save_frame: jm.declare_func_in_func(hids.save_frame, func),
            stack_low: jm.declare_func_in_func(hids.stack_low, func),
            resume_frame: jm.declare_func_in_func(hids.resume_frame, func),
            grow: jm.declare_func_in_func(hids.grow, func),
            copy: jm.declare_func_in_func(hids.copy, func),
            fill: jm.declare_func_in_func(hids.fill, func),
        };
        let h = href(jm, &mut ctx.func);
        let mut callees = HashMap::new();
        for i in &f.code {
            if i.op == Op::Call {
                callees.entry(i.a).or_insert_with(|| jm.declare_func_in_func(ids[i.a as usize], &mut ctx.func));
            }
        }
        let built = {
            let b = FunctionBuilder::new(&mut ctx.func, &mut fbc);
            let np = infos[g].np as usize;
            let nregs = f.nregs as usize;
            let mut c = Fc {
                b,
                vm: module,
                fidx: g as u32,
                nimports: nimports as u32,
                np,
                nr: infos[g].nr as usize,
                nregs,
                vars: Vec::new(),
                mem_base: Variable::from_u32(0),
                mem_len: Variable::from_u32(0),
                ctx: Value::from_u32(0),
                window: Value::from_u32(0),
                regslot: StackSlot::from_u32(0),
                callslot: StackSlot::from_u32(0),
                h,
                callees,
                infos: &infos,
                type_canon: &type_canon,
                sig_fn: sig_fn.clone(),
                blk: Vec::new(),
                sites: Vec::new(),
                idx: 0,
            };
            c.build(f).map(|()| c.b.finalize(fc))
        };
        match built.and_then(|()| jm.define_function(ids[g], &mut ctx).map_err(|e| cg_err(g as u32, e))) {
            Ok(()) => {
                code_bytes += compiled_size(&ctx);
                jm.clear_context(&mut ctx);
            }
            Err(e) => {
                // An abandoned builder leaves its context dirty.
                fbc = FunctionBuilderContext::new();
                jm.clear_context(&mut ctx);
                code_bytes += interp_stub(jm, &mut ctx, &mut fbc, ids[g], g as u32, &sig_fn)?;
                interpreted.push(e);
            }
        }
    }
    if interpreted.len() == nfuncs - nimports
        && let Some(first) = interpreted.first()
    {
        return Err(first.clone());
    }
    Ok(Lowered { funcs: ids, code_bytes, interpreted })
}

/// The body of a function that is not compiled: `(ctx, window, mode)` to the context's
/// `interp_call`. Returns its code size.
fn interp_stub<M: CrModule>(
    jm: &mut M,
    ctx: &mut Context,
    fbc: &mut FunctionBuilderContext,
    id: FuncId,
    g: u32,
    sig_fn: &Signature,
) -> Result<usize, JitError> {
    ctx.func.signature = sig_fn.clone();
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, fbc);
        let e = b.create_block();
        b.append_block_params_for_function_params(e);
        b.switch_to_block(e);
        b.seal_block(e);
        let (c, w, mode) = (b.block_params(e)[0], b.block_params(e)[1], b.block_params(e)[2]);
        let target = b.ins().load(I64, MemFlagsData::trusted(), c, JitCtx::OFF_INTERP_CALL);
        let mut s = sig_fn.clone();
        s.params = [I64, I32, I64, I32].map(AbiParam::new).to_vec();
        let s = b.import_signature(s);
        let func = b.ins().iconst(I32, g as i64);
        let call = b.ins().call_indirect(s, target, &[c, func, w, mode]);
        let r = b.inst_results(call)[0];
        b.ins().return_(&[r]);
        b.finalize(jm.isa().frontend_config());
    }
    jm.define_function(id, ctx).map_err(|e| cg_err(g, e))?;
    let size = compiled_size(ctx);
    jm.clear_context(ctx);
    Ok(size)
}

/// Per-function code generator.
struct Fc<'a, 'm> {
    b: FunctionBuilder<'a>,
    vm: &'m VmModule,
    fidx: u32,
    nimports: u32,
    np: usize,
    nr: usize,
    nregs: usize,
    vars: Vec<Variable>,
    mem_base: Variable,
    mem_len: Variable,
    ctx: Value,
    window: Value,
    regslot: StackSlot,
    callslot: StackSlot,
    h: HelperRefs,
    callees: HashMap<u32, FuncRef>,
    infos: &'m [FnInfo],
    type_canon: &'m [u32],
    sig_fn: Signature,
    /// Cranelift block of every leader pc.
    blk: Vec<Option<Block>>,
    /// Resume targets: (return pc, block taking the mode as parameter).
    sites: Vec<(u32, Block)>,
    /// Index of the instruction being lowered.
    idx: u32,
}

fn mf() -> MemFlagsData {
    let mut f = MemFlagsData::new();
    f.set_notrap();
    f.set_endianness(Endianness::Little);
    f
}

fn terminates(op: Op) -> bool {
    matches!(op, Op::Jmp | Op::BrIf | Op::BrIfz | Op::BrTable | Op::Ret | Op::Unreachable | Op::Call | Op::CallIndirect | Op::Yield)
}

impl<'a, 'm> Fc<'a, 'm> {
    fn build(&mut self, f: &efevm::Function) -> Result<(), JitError> {
        let size = self.nregs.max(self.np);
        self.nregs = size;
        let max_win = f
            .code
            .iter()
            .filter_map(|i| match i.op {
                Op::Call => {
                    let n = self.infos[i.a as usize];
                    Some(n.np.max(n.nr) as usize)
                }
                Op::CallIndirect => {
                    let t = &self.vm.data().types[i.a as usize];
                    Some(t.params.len().max(t.results.len()))
                }
                _ => None,
            })
            .max()
            .unwrap_or(0);
        self.regslot = self.b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, (size.max(1) * 8) as u32, 3));
        self.callslot = self.b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, (max_win.max(1) * 8) as u32, 3));
        self.vars = (0..size).map(|_| self.b.declare_var(I64)).collect();
        self.mem_base = self.b.declare_var(I64);
        self.mem_len = self.b.declare_var(I64);

        let entry = self.b.create_block();
        self.b.append_block_params_for_function_params(entry);
        let low = self.b.create_block();
        let setup = self.b.create_block();
        let normal = self.b.create_block();
        let resume = self.b.create_block();
        self.b.switch_to_block(entry);
        self.b.seal_block(entry);
        let ps = self.b.block_params(entry).to_vec();
        self.ctx = ps[0];
        self.window = ps[1];
        let mode = ps[2];
        // Native stack check, before anything else.
        let sp = self.b.ins().get_stack_pointer(I64);
        let lim = self.b.ins().load(I64, mf(), self.ctx, JitCtx::OFF_STACK_LIMIT);
        let is_low = self.b.ins().icmp(IntCC::UnsignedLessThan, sp, lim);
        self.b.ins().brif(is_low, low, &[], setup, &[]);
        self.b.set_cold_block(low);
        self.b.seal_block(low);
        self.b.seal_block(setup);

        self.b.switch_to_block(low);
        let fv = self.b.ins().iconst(I32, self.fidx as i64);
        self.b.ins().call(self.h.stack_low, &[self.ctx, fv, self.window, mode]);
        let one = self.b.ins().iconst(I32, 1);
        self.b.ins().return_(&[one]);

        self.b.switch_to_block(setup);
        self.reload_mem();
        self.b.ins().brif(mode, resume, &[], normal, &[]);
        self.b.seal_block(normal);
        self.b.seal_block(resume);

        // Leader blocks.
        let code_len = f.code.len();
        self.blk = vec![None; code_len + 1];
        let leaders: Vec<(u32, u32)> = self.vm.blocks(self.fidx).to_vec();
        for (pc, _) in &leaders {
            self.blk[*pc as usize] = Some(self.b.create_block());
        }

        // Normal entry: parameters from the window, other registers zero.
        self.b.switch_to_block(normal);
        for r in 0..size {
            let v = if r < self.np {
                self.b.ins().load(I64, MemFlagsData::new(), self.window, (r * 8) as i32)
            } else {
                self.b.ins().iconst(I64, 0)
            };
            self.b.def_var(self.vars[r], v);
        }
        let first = self.blk[0].ok_or(JitError::Codegen { func: self.fidx, message: "no leader at pc 0".into() })?;
        self.b.ins().jump(first, &[]);

        // Code.
        for (k, (pc, cost)) in leaders.iter().enumerate() {
            let end = leaders.get(k + 1).map_or(code_len as u32, |l| l.0);
            let block = self.blk[*pc as usize].unwrap();
            self.b.switch_to_block(block);
            self.idx = *pc;
            self.budget_check(*pc, *cost);
            for i in *pc..end {
                self.idx = i;
                let inst = f.code[i as usize];
                self.inst(f, inst, i)?;
            }
            if !terminates(f.code[(end - 1) as usize].op) {
                let next =
                    self.blk[end as usize].ok_or(JitError::Codegen { func: self.fidx, message: "fallthrough off the end".into() })?;
                self.b.ins().jump(next, &[]);
            }
        }

        // Resume entry (after the call sites are known).
        self.b.switch_to_block(resume);
        let fv = self.b.ins().iconst(I32, self.fidx as i64);
        let slot = self.b.ins().stack_addr(I64, self.regslot, 0);
        let call = self.b.ins().call(self.h.resume_frame, &[self.ctx, fv, slot]);
        let pc = self.b.inst_results(call)[0];
        for r in 0..size {
            let v = self.b.ins().stack_load(I64, I64, self.regslot, (r * 8) as i32);
            self.b.def_var(self.vars[r], v);
        }
        let inner = self.b.ins().load(I32, MemFlagsData::new(), self.ctx, JitCtx::OFF_RESUME_INNER);
        let inner_d = self.b.create_block();
        let call_d = self.b.create_block();
        let bad = self.b.create_block();
        self.b.ins().brif(inner, inner_d, &[], call_d, &[]);
        self.b.switch_to_block(inner_d);
        let mut sw = Switch::new();
        for (pc, _) in &leaders {
            sw.set_entry(*pc as u128, self.blk[*pc as usize].unwrap());
        }
        sw.emit(&mut self.b, pc, bad);
        self.b.switch_to_block(call_d);
        let mut sw = Switch::new();
        let sites = std::mem::take(&mut self.sites);
        for (retpc, site) in sites {
            let tramp = self.b.create_block();
            self.b.switch_to_block(tramp);
            let m = self.b.ins().iconst(I32, 1);
            self.b.ins().jump(site, &[m.into()]);
            sw.set_entry(retpc as u128, tramp);
        }
        self.b.switch_to_block(call_d);
        sw.emit(&mut self.b, pc, bad);
        self.b.switch_to_block(bad);
        self.b.set_cold_block(bad);
        self.idx = 0;
        self.emit_trap(TRAP_UNREACHABLE);
        self.b.seal_all_blocks();
        Ok(())
    }

    // ---- small helpers ----

    fn get(&mut self, r: u32) -> Value {
        self.b.use_var(self.vars[r as usize])
    }
    fn set(&mut self, r: u32, v: Value) {
        self.b.def_var(self.vars[r as usize], v);
    }
    fn ic(&mut self, t: Type, v: i64) -> Value {
        self.b.ins().iconst(t, v)
    }
    fn ctx_load(&mut self, t: Type, off: i32) -> Value {
        self.b.ins().load(t, MemFlagsData::new(), self.ctx, off)
    }
    fn ctx_store(&mut self, v: Value, off: i32) {
        self.b.ins().store(MemFlagsData::new(), v, self.ctx, off);
    }
    fn reload_mem(&mut self) {
        let base = self.ctx_load(I64, JitCtx::OFF_MEM_BASE);
        let len = self.ctx_load(I64, JitCtx::OFF_MEM_LEN);
        self.b.def_var(self.mem_base, base);
        self.b.def_var(self.mem_len, len);
    }

    /// Reads register `r` as a value of type `t`.
    fn rd(&mut self, r: u32, t: Type) -> Value {
        let v = self.get(r);
        match t {
            I64 => v,
            I32 => self.b.ins().ireduce(I32, v),
            F32 => {
                let x = self.b.ins().ireduce(I32, v);
                self.b.ins().bitcast(F32, MemFlagsData::new(), x)
            }
            _ => self.b.ins().bitcast(F64, MemFlagsData::new(), v),
        }
    }

    /// Writes a result of any type into register `r` (zero-extending narrow ints, bit-casting floats).
    fn wr(&mut self, r: u32, v: Value) {
        let t = self.b.func.dfg.value_type(v);
        let out = match t {
            I64 => v,
            F32 => {
                let x = self.b.ins().bitcast(I32, MemFlagsData::new(), v);
                self.b.ins().uextend(I64, x)
            }
            F64 => self.b.ins().bitcast(I64, MemFlagsData::new(), v),
            _ => self.b.ins().uextend(I64, v),
        };
        self.set(r, out);
    }

    fn bin(&mut self, i: Inst, t: Type, f: impl FnOnce(&mut FunctionBuilder<'a>, Value, Value) -> Value) {
        let x = self.rd(i.b, t);
        let y = self.rd(i.c, t);
        let r = f(&mut self.b, x, y);
        self.wr(i.a, r);
    }
    fn un(&mut self, i: Inst, t: Type, f: impl FnOnce(&mut FunctionBuilder<'a>, Value) -> Value) {
        let x = self.rd(i.b, t);
        let r = f(&mut self.b, x);
        self.wr(i.a, r);
    }
    fn icmp(&mut self, i: Inst, t: Type, cc: IntCC) {
        self.bin(i, t, |b, x, y| b.ins().icmp(cc, x, y));
    }
    fn fcmp(&mut self, i: Inst, t: Type, cc: FloatCC) {
        self.bin(i, t, |b, x, y| b.ins().fcmp(cc, x, y));
    }

    fn emit_trap(&mut self, kind: u32) {
        let k = self.ic(I32, kind as i64);
        let f = self.ic(I32, self.fidx as i64);
        let i = self.ic(I32, self.idx as i64);
        self.b.ins().call(self.h.trap, &[self.ctx, k, f, i]);
        let two = self.ic(I32, 2);
        self.b.ins().return_(&[two]);
    }

    /// Traps with `kind` when `bad` is nonzero, else continues.
    fn guard(&mut self, bad: Value, kind: u32) {
        let (tb, cb) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(bad, tb, &[], cb, &[]);
        self.b.set_cold_block(tb);
        self.b.seal_block(tb);
        self.b.seal_block(cb);
        self.b.switch_to_block(tb);
        self.emit_trap(kind);
        self.b.switch_to_block(cb);
    }

    /// Traps with `kind` unless `ok` is nonzero.
    fn guard_ok(&mut self, ok: Value, kind: u32) {
        let (tb, cb) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(ok, cb, &[], tb, &[]);
        self.b.set_cold_block(tb);
        self.b.seal_block(tb);
        self.b.seal_block(cb);
        self.b.switch_to_block(tb);
        self.emit_trap(kind);
        self.b.switch_to_block(cb);
    }

    /// Stores every register into the register slot; returns the slot address.
    fn spill(&mut self) -> Value {
        for r in 0..self.nregs {
            let v = self.get(r as u32);
            self.b.ins().stack_store(I64, v, self.regslot, (r * 8) as i32);
        }
        self.b.ins().stack_addr(I64, self.regslot, 0)
    }

    /// Leader entry: stop with a budget suspension when the counter is `<= 0`, else charge.
    fn budget_check(&mut self, pc: u32, cost: u32) {
        let bud = self.ctx_load(I64, JitCtx::OFF_BUDGET);
        let zero = self.ic(I64, 0);
        let le = self.b.ins().icmp(IntCC::SignedLessThanOrEqual, bud, zero);
        let (sb, cb) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(le, sb, &[], cb, &[]);
        self.b.set_cold_block(sb);
        self.b.seal_block(sb);
        self.b.seal_block(cb);
        self.b.switch_to_block(sb);
        let slot = self.spill();
        let (k, f, p, s) =
            (self.ic(I32, SUSPEND_BUDGET as i64), self.ic(I32, self.fidx as i64), self.ic(I32, pc as i64), self.ic(I32, self.nregs as i64));
        self.b.ins().call(self.h.save_inner, &[self.ctx, k, f, p, slot, s]);
        let one = self.ic(I32, 1);
        self.b.ins().return_(&[one]);
        self.b.switch_to_block(cb);
        let c = self.ic(I64, cost as i64);
        let nb = self.b.ins().isub(bud, c);
        self.ctx_store(nb, JitCtx::OFF_BUDGET);
    }

    fn block_at(&self, pc: u32) -> Block {
        self.blk[pc as usize].expect("leader")
    }

    /// Bounds-checked effective address for an access of `size` bytes.
    fn addr(&mut self, base: u32, off: u32, size: i64) -> Value {
        let b = self.get(base);
        let o = self.ic(I64, off as i64);
        let ea = self.b.ins().iadd(b, o);
        let c1 = self.b.ins().icmp(IntCC::UnsignedLessThan, ea, b);
        let s = self.ic(I64, size);
        let end = self.b.ins().iadd(ea, s);
        let c2 = self.b.ins().icmp(IntCC::UnsignedLessThan, end, ea);
        let len = self.b.use_var(self.mem_len);
        let c3 = self.b.ins().icmp(IntCC::UnsignedGreaterThan, end, len);
        let c12 = self.b.ins().bor(c1, c2);
        let bad = self.b.ins().bor(c12, c3);
        self.guard(bad, TRAP_OOB);
        let mb = self.b.use_var(self.mem_base);
        self.b.ins().iadd(mb, ea)
    }

    fn load(&mut self, i: Inst, size: i64, f: impl FnOnce(&mut FunctionBuilder<'a>, Value) -> Value) {
        let p = self.addr(i.b, i.c, size);
        let v = f(&mut self.b, p);
        self.wr(i.a, v);
    }
    fn store(&mut self, i: Inst, size: i64, f: impl FnOnce(&mut FunctionBuilder<'a>, Value, Value)) {
        let v = self.get(i.a);
        let p = self.addr(i.b, i.c, size);
        f(&mut self.b, v, p);
    }

    fn fconst32(&mut self, v: f32) -> Value {
        self.b.ins().f32const(Ieee32::with_float(v))
    }
    fn fconst64(&mut self, v: f64) -> Value {
        self.b.ins().f64const(Ieee64::with_float(v))
    }

    /// Trapping float to int conversion with the interpreter's range constants.
    fn trunc_trap(&mut self, i: Inst, from: Type, to: Type, signed: bool) {
        let x = self.rd(i.b, from);
        let nan = self.b.ins().fcmp(FloatCC::Unordered, x, x);
        self.guard(nan, TRAP_INVALID_CONV);
        // (lower bound, lower inclusive, upper bound exclusive)
        let (lo, lo_inc, hi): (f64, bool, f64) = match (to == I32, signed, from == F32) {
            (true, true, true) => (-2147483904.0, false, 2147483648.0),
            (true, true, false) => (-2147483649.0, false, 2147483648.0),
            (true, false, _) => (-1.0, false, 4294967296.0),
            (false, true, _) => (-9223372036854775808.0, true, 9223372036854775808.0),
            (false, false, _) => (-1.0, false, 18446744073709551616.0),
        };
        let (l, h) =
            if from == F32 { (self.fconst32(lo as f32), self.fconst32(hi as f32)) } else { (self.fconst64(lo), self.fconst64(hi)) };
        let c1 = self.b.ins().fcmp(if lo_inc { FloatCC::GreaterThanOrEqual } else { FloatCC::GreaterThan }, x, l);
        let c2 = self.b.ins().fcmp(FloatCC::LessThan, x, h);
        let ok = self.b.ins().band(c1, c2);
        self.guard_ok(ok, TRAP_OVERFLOW);
        let r = if signed { self.b.ins().fcvt_to_sint_sat(to, x) } else { self.b.ins().fcvt_to_uint_sat(to, x) };
        self.wr(i.a, r);
    }

    fn trunc_sat(&mut self, i: Inst, from: Type, to: Type, signed: bool) {
        let x = self.rd(i.b, from);
        let r = if signed { self.b.ins().fcvt_to_sint_sat(to, x) } else { self.b.ins().fcvt_to_uint_sat(to, x) };
        self.wr(i.a, r);
    }

    fn div_rem(&mut self, i: Inst, t: Type, signed: bool, rem: bool) {
        let x = self.rd(i.b, t);
        let y = self.rd(i.c, t);
        let zero = self.ic(t, 0);
        let z = self.b.ins().icmp(IntCC::Equal, y, zero);
        self.guard(z, TRAP_DIV0);
        let r = if signed {
            let m1 = self.ic(t, -1);
            let is_m1 = self.b.ins().icmp(IntCC::Equal, y, m1);
            if !rem {
                let min = if t == I32 { i32::MIN as u32 as i64 } else { i64::MIN };
                let minv = self.ic(t, min);
                let is_min = self.b.ins().icmp(IntCC::Equal, x, minv);
                let bad = self.b.ins().band(is_min, is_m1);
                self.guard(bad, TRAP_OVERFLOW);
                self.b.ins().sdiv(x, y)
            } else {
                // x % -1 == 0: divide by 1 instead (also avoids the hardware overflow).
                let one = self.ic(t, 1);
                let y2 = self.b.ins().select(is_m1, one, y);
                self.b.ins().srem(x, y2)
            }
        } else if rem {
            self.b.ins().urem(x, y)
        } else {
            self.b.ins().udiv(x, y)
        };
        self.wr(i.a, r);
    }

    fn mem_status_guard(&mut self, st: Value) {
        self.guard(st, TRAP_OOB);
    }

    // ---- calls ----

    /// Loads the call results from the call slot into the window registers.
    fn load_results(&mut self, base: u32, nr: usize) {
        for k in 0..nr {
            let v = self.b.ins().stack_load(I64, I64, self.callslot, (k * 8) as i32);
            self.set(base + k as u32, v);
        }
    }

    /// The common tail of a call: dispatch on the callee status.
    fn finish_call(&mut self, status: Value, base: u32, nr: usize, may_host: bool, restore: Option<(Value, Value)>, next: Block) {
        let (okb, slow) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(status, slow, &[], okb, &[]);
        self.b.set_cold_block(slow);
        self.b.seal_block(slow);
        self.b.seal_block(okb);
        self.b.switch_to_block(okb);
        if let Some((d, ru)) = restore {
            self.ctx_store(d, JitCtx::OFF_DEPTH);
            self.ctx_store(ru, JitCtx::OFF_REGS_USED);
        }
        self.load_results(base, nr);
        self.b.ins().jump(next, &[]);

        self.b.switch_to_block(slow);
        let two = self.ic(I32, 2);
        let is2 = self.b.ins().icmp(IntCC::Equal, status, two);
        let (trapb, rest) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(is2, trapb, &[], rest, &[]);
        self.b.seal_block(trapb);
        self.b.seal_block(rest);
        self.b.switch_to_block(trapb);
        let (f, i) = (self.ic(I32, self.fidx as i64), self.ic(I32, self.idx as i64));
        self.b.ins().call(self.h.trap_frame, &[self.ctx, f, i]);
        self.b.ins().return_(&[two]);

        self.b.switch_to_block(rest);
        let susb = self.b.create_block();
        if may_host {
            let three = self.ic(I32, 3);
            let is3 = self.b.ins().icmp(IntCC::Equal, status, three);
            let hyb = self.b.create_block();
            self.b.ins().brif(is3, hyb, &[], susb, &[]);
            self.b.seal_block(hyb);
            self.b.switch_to_block(hyb);
            // Host yield: results are in the window; this activation is the innermost.
            self.load_results(base, nr);
            let slot = self.spill();
            let (k, f, p, s) = (
                self.ic(I32, SUSPEND_YIELD as i64),
                self.ic(I32, self.fidx as i64),
                self.ic(I32, self.idx as i64 + 1),
                self.ic(I32, self.nregs as i64),
            );
            self.b.ins().call(self.h.save_inner, &[self.ctx, k, f, p, slot, s]);
            let one = self.ic(I32, 1);
            self.b.ins().return_(&[one]);
        } else {
            self.b.ins().jump(susb, &[]);
        }
        self.b.seal_block(susb);
        self.b.switch_to_block(susb);
        let slot = self.spill();
        let (f, p, s, bs) =
            (self.ic(I32, self.fidx as i64), self.ic(I32, self.idx as i64 + 1), self.ic(I32, self.nregs as i64), self.ic(I32, base as i64));
        self.b.ins().call(self.h.save_frame, &[self.ctx, f, p, slot, s, bs]);
        let one = self.ic(I32, 1);
        self.b.ins().return_(&[one]);
    }

    fn store_window(&mut self, base: u32, np: usize) -> Value {
        for k in 0..np {
            let v = self.get(base + k as u32);
            self.b.ins().stack_store(I64, v, self.callslot, (k * 8) as i32);
        }
        self.b.ins().stack_addr(I64, self.callslot, 0)
    }

    /// Depth and register-stack checks of a call into a module function, then accounting.
    fn enter_checks(&mut self, size: Value /* I64 */, d: Value, ru: Value) {
        let d64 = self.b.ins().uextend(I64, d);
        let one = self.ic(I64, 1);
        let nd = self.b.ins().iadd(d64, one);
        let md = self.ctx_load(I32, JitCtx::OFF_MAX_DEPTH);
        let md64 = self.b.ins().uextend(I64, md);
        let bad = self.b.ins().icmp(IntCC::UnsignedGreaterThan, nd, md64);
        self.guard(bad, TRAP_STACK_OVERFLOW);
        let nru = self.b.ins().iadd(ru, size);
        let mr = self.ctx_load(I64, JitCtx::OFF_MAX_REGS);
        let bad = self.b.ins().icmp(IntCC::UnsignedGreaterThan, nru, mr);
        self.guard(bad, TRAP_STACK_OVERFLOW);
        let nd32 = self.b.ins().ireduce(I32, nd);
        self.ctx_store(nd32, JitCtx::OFF_DEPTH);
        self.ctx_store(nru, JitCtx::OFF_REGS_USED);
    }

    fn call_direct(&mut self, g: u32, base: u32) {
        let info = self.infos[g as usize];
        let (np, nr) = (info.np as usize, info.nr as usize);
        let is_import = g < self.nimports;
        let next = self.block_at(self.idx + 1);
        let site = self.b.create_block();
        let mode = self.b.append_block_param(site, I32);
        let zero = self.ic(I32, 0);
        self.b.ins().jump(site, &[zero.into()]);
        self.b.switch_to_block(site);
        if !is_import {
            self.sites.push((self.idx + 1, site));
        }
        let restore = if is_import {
            None
        } else {
            let d = self.ctx_load(I32, JitCtx::OFF_DEPTH);
            let ru = self.ctx_load(I64, JitCtx::OFF_REGS_USED);
            let size = self.ic(I64, info.size as i64);
            self.enter_checks(size, d, ru);
            Some((d, ru))
        };
        let win = self.store_window(base, np);
        let callee = self.callees[&g];
        let call = self.b.ins().call(callee, &[self.ctx, win, mode]);
        let status = self.b.inst_results(call)[0];
        self.reload_mem();
        self.finish_call(status, base, nr, is_import, restore, next);
    }

    fn call_indirect(&mut self, type_idx: u32, areg: u32, base: u32) {
        let t = self.vm.data().types[type_idx as usize].clone();
        let (np, nr) = (t.params.len(), t.results.len());
        let want = self.type_canon[type_idx as usize];
        let next = self.block_at(self.idx + 1);
        let site = self.b.create_block();
        let mode = self.b.append_block_param(site, I32);
        let zero = self.ic(I32, 0);
        self.b.ins().jump(site, &[zero.into()]);
        self.b.switch_to_block(site);
        self.sites.push((self.idx + 1, site));
        // Table lookup.
        let r = self.rd(areg, I32);
        let idx = self.b.ins().uextend(I64, r);
        let tl = self.ctx_load(I64, JitCtx::OFF_TABLE_LEN);
        let oob = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, idx, tl);
        self.guard(oob, TRAP_UNDEF_ELEM);
        let tbl = self.ctx_load(I64, JitCtx::OFF_TABLE);
        let esz = self.ic(I64, TableEntry::SIZE);
        let off = self.b.ins().imul(idx, esz);
        let ent = self.b.ins().iadd(tbl, off);
        let code = self.b.ins().load(I64, MemFlagsData::new(), ent, TableEntry::OFF_CODE);
        let null = self.b.ins().icmp_imm_u(IntCC::Equal, code, 0);
        self.guard(null, TRAP_UNDEF_ELEM);
        let canon = self.b.ins().load(I32, MemFlagsData::new(), ent, TableEntry::OFF_CANON);
        let wantv = self.ic(I32, want as i64);
        let mism = self.b.ins().icmp(IntCC::NotEqual, canon, wantv);
        self.guard(mism, TRAP_TYPE_MISMATCH);
        let is_host = self.b.ins().load(I32, MemFlagsData::new(), ent, TableEntry::OFF_IS_HOST);
        let d = self.ctx_load(I32, JitCtx::OFF_DEPTH);
        let ru = self.ctx_load(I64, JitCtx::OFF_REGS_USED);
        let (callb, mp) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(is_host, callb, &[], mp, &[]);
        self.b.seal_block(mp);
        self.b.switch_to_block(mp);
        let sz32 = self.b.ins().load(I32, MemFlagsData::new(), ent, TableEntry::OFF_SIZE);
        let sz = self.b.ins().uextend(I64, sz32);
        self.enter_checks(sz, d, ru);
        self.b.ins().jump(callb, &[]);
        self.b.seal_block(callb);
        self.b.switch_to_block(callb);
        let win = self.store_window(base, np);
        let s = self.b.import_signature(self.sig_fn.clone());
        let call = self.b.ins().call_indirect(s, code, &[self.ctx, win, mode]);
        let status = self.b.inst_results(call)[0];
        self.reload_mem();
        self.finish_call(status, base, nr, true, Some((d, ru)), next);
    }
}
