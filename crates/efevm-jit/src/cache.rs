//! Bounded in-memory reuse of compiled code (roadmap J4.2). Nothing here is ever written to
//! or read from disk: native code lives only as long as the process.

use std::sync::Arc;

use efevm::{Instance, Module};

use crate::backend::JitBackend;
use crate::compile::{JitCode, JitError, JitOptions, MAX_JIT_REGISTERS, OptLevel, compile, host_isa};

/// Version of the contract between generated code and this crate (the `JitCtx` layout, the
/// function signature, status codes and helpers); part of the cache key.
const HELPER_ABI: u32 = 1;

/// Most modules (compiled or refused) a [`CodeCache`] remembers.
pub const DEFAULT_MAX_ENTRIES: usize = 128;
/// Most native code bytes a [`CodeCache`] keeps alive on its own.
pub const DEFAULT_MAX_CODE_BYTES: usize = 32 << 20;

/// Counters of what a [`CodeCache`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CodeCacheStats {
    /// Cranelift compiles that succeeded.
    pub compiles: u64,
    /// Requests answered from memory without compiling (refusals included).
    pub hits: u64,
    /// Compiles that failed (the module stays on the interpreter).
    pub failures: u64,
    pub evictions: u64,
    /// Entries held now.
    pub entries: usize,
    /// Native code bytes of those entries.
    pub code_bytes: usize,
}

/// Why [`CodeCache::enable`] left an instance on the interpreter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub error: JitError,
    /// Name of the function the error is about, when the module has a name section.
    pub function: Option<String>,
    /// True the first time this module is refused, false when remembered.
    pub first: bool,
}

struct Entry {
    key: [u8; 32],
    result: Result<Arc<JitCode>, JitError>,
    used: u64,
}

/// An LRU cache of compiled modules, keyed by everything that decides the machine code.
pub struct CodeCache {
    entries: Vec<Entry>,
    max_entries: usize,
    max_code_bytes: usize,
    clock: u64,
    stats: CodeCacheStats,
}

impl Default for CodeCache {
    fn default() -> Self {
        CodeCache::new(DEFAULT_MAX_ENTRIES, DEFAULT_MAX_CODE_BYTES)
    }
}

fn module_digest(module: &Module) -> [u8; 32] {
    *blake3::hash(&module.encode()).as_bytes()
}

/// Digest of the module bytes, the helper ABI, the Cranelift version, the target, its CPU
/// features and flags, and the limits that change what is generated or how it runs.
fn cache_key(module: &Module, opts: &JitOptions) -> Result<[u8; 32], JitError> {
    let isa = host_isa(opts)?;
    let mut h = blake3::Hasher::new();
    let mut field = |b: &[u8]| {
        h.update(&(b.len() as u64).to_le_bytes());
        h.update(b);
    };
    field(&module_digest(module));
    field(&HELPER_ABI.to_le_bytes());
    field(cranelift_codegen::VERSION.as_bytes());
    field(isa.triple().to_string().as_bytes());
    field(isa.flags().to_string().as_bytes());
    for f in isa.isa_flags() {
        field(f.to_string().as_bytes());
    }
    field(&[u8::from(opts.opt_level == OptLevel::Speed)]);
    field(&(opts.max_native_stack as u64).to_le_bytes());
    field(&MAX_JIT_REGISTERS.to_le_bytes());
    Ok(*h.finalize().as_bytes())
}

impl CodeCache {
    pub fn new(max_entries: usize, max_code_bytes: usize) -> Self {
        CodeCache { entries: Vec::new(), max_entries: max_entries.max(1), max_code_bytes, clock: 0, stats: CodeCacheStats::default() }
    }

    pub fn stats(&self) -> CodeCacheStats {
        self.stats
    }

    /// The code for `module`, from memory or compiled now. A failure is remembered too, so a
    /// refused module is not compiled again.
    pub fn get(&mut self, module: &Module, opts: &JitOptions) -> Result<Arc<JitCode>, Refusal> {
        let key = cache_key(module, opts).map_err(|error| Refusal { error, function: None, first: true })?;
        self.clock += 1;
        let clock = self.clock;
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
            e.used = clock;
            self.stats.hits += 1;
            return e.result.clone().map_err(|error| refusal(module, error, false));
        }
        let result = compile(module, opts);
        match &result {
            Ok(_) => self.stats.compiles += 1,
            Err(_) => self.stats.failures += 1,
        }
        self.entries.push(Entry { key, result: result.clone(), used: clock });
        self.stats.code_bytes += result.as_ref().map_or(0, |c| c.code_bytes());
        self.trim();
        result.map_err(|error| refusal(module, error, true))
    }

    /// Installs a backend for the instance's module, or says why it stays interpreted.
    pub fn enable<H: 'static>(&mut self, inst: &mut Instance<H>, opts: &JitOptions) -> Result<(), Refusal> {
        let code = self.get(inst.module(), opts)?;
        // The code may come from an equal module decoded separately: the backend is bound to
        // this instance's, whose bytes the key matched.
        let backend = JitBackend::<H>::bound(code, inst.module().clone());
        inst.set_backend(Some(Box::new(backend)));
        Ok(())
    }

    /// Evicts the least recently used entries over either bound, keeping the newest one.
    /// Running instances keep their code through their own `Arc`.
    fn trim(&mut self) {
        while self.entries.len() > 1 && (self.entries.len() > self.max_entries || self.stats.code_bytes > self.max_code_bytes) {
            let Some(oldest) = self.entries.iter().enumerate().min_by_key(|(_, e)| e.used).map(|(i, _)| i) else { break };
            let e = self.entries.swap_remove(oldest);
            self.stats.code_bytes -= e.result.as_ref().map_or(0, |c| c.code_bytes());
            self.stats.evictions += 1;
        }
        self.stats.entries = self.entries.len();
    }
}

fn refusal(module: &Module, error: JitError, first: bool) -> Refusal {
    let function = error.func().and_then(|f| module.data().names.funcs.iter().find(|(i, _)| *i == f).map(|(_, n)| n.clone()));
    Refusal { error, function, first }
}
