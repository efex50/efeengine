//! Compiling a module into executable memory, and the owner of native code ([`JitCode`]).

use std::fmt;
use std::sync::Arc;

use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::Linkage;
use efevm::{Module as VmModule, Op};

use crate::abi::HELPERS;
use crate::ctx::TableEntry;
use crate::helpers::*;
use crate::lower::{func_infos, lower};

/// Optimisation level of the generated code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptLevel {
    None,
    Speed,
}

/// Options of [`compile`] and [`crate::enable`].
#[derive(Clone, Debug)]
pub struct JitOptions {
    pub opt_level: OptLevel,
    /// Native stack the generated code may use below the address where `run` started. When it
    /// is used up, the fiber continues in the interpreter (so deep recursion behaves exactly
    /// like the interpreter). The thread must have at least this much stack plus headroom for
    /// host functions. Default 1 MiB.
    pub max_native_stack: usize,
    /// Run Cranelift's IR verifier (default: only in debug builds).
    pub verify: bool,
    /// Most registers a function may have to be compiled; above it the function is
    /// interpreted. Default and ceiling: [`MAX_JIT_REGISTERS`].
    pub max_registers: u32,
}

impl Default for JitOptions {
    fn default() -> Self {
        JitOptions {
            opt_level: OptLevel::Speed,
            max_native_stack: 1 << 20,
            verify: cfg!(debug_assertions),
            max_registers: MAX_JIT_REGISTERS,
        }
    }
}

/// Why a function, or the whole module, was not compiled. It runs in the interpreter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitError {
    /// The host has no Cranelift ISA, or is not a 64-bit host.
    UnsupportedHost(String),
    /// An op could not be lowered.
    Unsupported { func: u32, op: Op },
    /// Cranelift failed on a function.
    Codegen { func: u32, message: String },
    /// Cranelift's module layer failed.
    Module(String),
    /// A function has more registers than [`MAX_JIT_REGISTERS`]: every register is an SSA
    /// variable (a block parameter of every join point), so compile time and frame size grow
    /// with it, and Cranelift's block-parameter count is capped at 65535.
    TooManyRegisters { func: u32, nregs: u32 },
}

/// Most registers (`nregs`) a function may have to be compiled.
pub const MAX_JIT_REGISTERS: u32 = 4096;

impl fmt::Display for JitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JitError::UnsupportedHost(m) => write!(f, "jit: unsupported host: {m}"),
            JitError::Unsupported { func, op } => write!(f, "jit: function {func}: unsupported op {}", op.name()),
            JitError::Codegen { func, message } => write!(f, "jit: function {func}: {message}"),
            JitError::Module(m) => write!(f, "jit: {m}"),
            JitError::TooManyRegisters { func, nregs } => {
                write!(f, "jit: function {func} has {nregs} registers (the JIT compiles at most {MAX_JIT_REGISTERS})")
            }
        }
    }
}

impl std::error::Error for JitError {}

impl JitError {
    /// The function index the error is about, if it is about one.
    pub fn func(&self) -> Option<u32> {
        match self {
            JitError::Unsupported { func, .. } | JitError::Codegen { func, .. } | JitError::TooManyRegisters { func, .. } => Some(*func),
            JitError::UnsupportedHost(_) | JitError::Module(_) => None,
        }
    }
}

/// Compiled code for one module. Owns the executable memory; freed on drop.
pub struct JitCode {
    pub(crate) module: VmModule,
    jit: Option<JITModule>,
    /// Native entry per function index (imports: their thunk).
    pub(crate) entries: Vec<*const u8>,
    pub(crate) table: Vec<TableEntry>,
    pub(crate) max_native_stack: usize,
    code_bytes: usize,
    interpreted: Vec<JitError>,
}

impl JitCode {
    /// Machine code bytes this value owns (0 for code linked into the application).
    pub fn code_bytes(&self) -> usize {
        self.code_bytes
    }

    /// The functions that were not compiled, one error each, in function index order. Compiled
    /// callers run them in the interpreter.
    pub fn interpreted(&self) -> &[JitError] {
        &self.interpreted
    }

    pub(crate) fn is_interpreted(&self, func: u32) -> bool {
        self.interpreted.iter().any(|e| e.func() == Some(func))
    }

    /// Code that lives as long as the program: `entries` must be the lowering of `module`
    /// (checked by the caller, [`crate::load_aot`]).
    pub(crate) fn from_static(module: &VmModule, entries: Vec<*const u8>, max_native_stack: usize) -> Arc<JitCode> {
        let table = call_table(module, &entries);
        Arc::new(JitCode { module: module.clone(), jit: None, entries, table, max_native_stack, code_bytes: 0, interpreted: Vec::new() })
    }
}

// SAFETY: the code and tables are immutable after `compile`; the `JITModule` is only touched
// again in `Drop`, when no `Arc` (so no running backend) exists any more.
unsafe impl Send for JitCode {}
// SAFETY: see above.
unsafe impl Sync for JitCode {}

impl Drop for JitCode {
    fn drop(&mut self) {
        if let Some(j) = self.jit.take() {
            // SAFETY: nothing can call into the code any more: every user holds an `Arc`.
            unsafe { j.free_memory() };
        }
    }
}

impl fmt::Debug for JitCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JitCode").field("functions", &self.entries.len()).finish()
    }
}

/// The indirect-call table of `module` over its native `entries`.
fn call_table(module: &VmModule, entries: &[*const u8]) -> Vec<TableEntry> {
    let data = module.data();
    let nimports = data.imports.len();
    let (infos, _) = func_infos(module);
    data.table
        .iter()
        .map(|e| match e {
            Some(g) if (*g as usize) < entries.len() => TableEntry {
                code: entries[*g as usize],
                canon: infos[*g as usize].canon,
                size: infos[*g as usize].size,
                is_host: ((*g as usize) < nimports) as u32,
                _pad: 0,
            },
            _ => TableEntry { code: std::ptr::null(), canon: 0, size: 0, is_host: 0, _pad: 0 },
        })
        .collect()
}

/// The ISA `compile` generates for: this CPU, with the flags of `opts`.
pub(crate) fn host_isa(opts: &JitOptions) -> Result<OwnedTargetIsa, JitError> {
    let mut flags = settings::builder();
    let set = |f: &mut settings::Builder, k: &str, v: &str| f.set(k, v).map_err(|e| JitError::UnsupportedHost(e.to_string()));
    set(&mut flags, "use_colocated_libcalls", "false")?;
    set(&mut flags, "is_pic", "false")?;
    set(&mut flags, "opt_level", if opts.opt_level == OptLevel::Speed { "speed" } else { "none" })?;
    set(&mut flags, "enable_verifier", if opts.verify { "true" } else { "false" })?;
    cranelift_native::builder()
        .map_err(|e| JitError::UnsupportedHost(e.to_string()))?
        .finish(settings::Flags::new(flags))
        .map_err(|e| JitError::UnsupportedHost(e.to_string()))
}

/// The address of every helper of [`HELPERS`], in its order.
pub fn helper_addresses() -> [(&'static str, *const u8); HELPERS.len()] {
    let addresses: [*const u8; HELPERS.len()] = [
        h_trap as *const u8,
        h_trap_frame as *const u8,
        h_save_inner as *const u8,
        h_save_frame as *const u8,
        h_stack_low as *const u8,
        h_resume_frame as *const u8,
        h_grow as *const u8,
        h_copy as *const u8,
        h_fill as *const u8,
    ];
    std::array::from_fn(|i| (HELPERS[i].name, addresses[i]))
}

/// Compiles the functions of `module`. One that cannot be compiled is left to the interpreter
/// ([`JitCode::interpreted`]); it is an error only when none can be.
pub fn compile(module: &VmModule, opts: &JitOptions) -> Result<Arc<JitCode>, JitError> {
    let mut jb = JITBuilder::with_isa(host_isa(opts)?, cranelift_module::default_libcall_names());
    for (name, address) in helper_addresses() {
        jb.symbol(name, address);
    }
    let mut jm = JITModule::new(jb);
    let lowered = lower(module, &mut jm, "f", Linkage::Local, opts.max_registers)?;
    jm.finalize_definitions().map_err(|e| JitError::Module(e.to_string()))?;
    let entries: Vec<*const u8> = lowered.funcs.iter().map(|id| jm.get_finalized_function(*id)).collect();
    let table = call_table(module, &entries);
    Ok(Arc::new(JitCode {
        module: module.clone(),
        jit: Some(jm),
        entries,
        table,
        max_native_stack: opts.max_native_stack,
        code_bytes: lowered.code_bytes,
        interpreted: lowered.interpreted,
    }))
}
