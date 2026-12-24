//! Runtime side of trusted build-time AOT (roadmap J4.3).
//!
//! `efevm-aot` compiles modules to an object file in a build script and generates a table of
//! [`AotModule`]s that is linked into the application. Here a module whose digest is in the
//! table gets a [`JitCode`] made of those entries, so it runs through the same backend (fuel,
//! traps, suspension, memory growth) as JIT code. Nothing is loaded from a file at run time.

use std::ffi::c_void;
use std::sync::Arc;

use efevm::Module;

use crate::compile::{JitCode, JitOptions};

/// Version of the contract between generated code and this crate: the `JitCtx` layout, the
/// function signature, the status codes and the `efevm_abi1_*` helper symbols. Bump it (and
/// the symbol prefix) on any change.
pub const HELPER_ABI: u32 = 1;

/// The helper symbols generated code may reference. An AOT object with any other undefined
/// symbol is rejected at build time.
pub const HELPER_SYMBOLS: [&str; 9] = [
    "efevm_abi1_trap",
    "efevm_abi1_trap_frame",
    "efevm_abi1_save_inner",
    "efevm_abi1_save_frame",
    "efevm_abi1_stack_low",
    "efevm_abi1_resume_frame",
    "efevm_abi1_grow",
    "efevm_abi1_copy",
    "efevm_abi1_fill",
];

/// A compiled function: `(context, window, mode) -> status`.
pub type AotEntry = unsafe extern "C" fn(*mut c_void, *mut u64, i32) -> i32;

/// One ahead-of-time compiled module in an application's table.
#[derive(Debug)]
pub struct AotModule {
    abi: u32,
    digest: [u8; 32],
    cpu_features: &'static [&'static str],
    entries: &'static [AotEntry],
}

impl AotModule {
    /// Describes compiled code. Generated tables call this; nothing else should.
    ///
    /// # Safety
    ///
    /// `entries` must be, in function index order (import thunks first), the functions that
    /// this build of `efevm-jit` lowered from exactly the module whose [`module_digest`] is
    /// `digest`, compiled for a CPU needing no more than `cpu_features`. Running any other
    /// code through this table is undefined behaviour.
    pub const unsafe fn new(abi: u32, digest: [u8; 32], cpu_features: &'static [&'static str], entries: &'static [AotEntry]) -> Self {
        AotModule { abi, digest, cpu_features, entries }
    }

    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    /// Whether the code was made for this helper ABI and this CPU has every feature it uses.
    pub fn runs_here(&self) -> bool {
        self.abi == HELPER_ABI && self.cpu_features.iter().all(|f| cpu_has(f))
    }
}

fn cpu_has(feature: &str) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        match feature {
            "sse3" => std::arch::is_x86_feature_detected!("sse3"),
            "ssse3" => std::arch::is_x86_feature_detected!("ssse3"),
            "sse4.1" => std::arch::is_x86_feature_detected!("sse4.1"),
            "sse4.2" => std::arch::is_x86_feature_detected!("sse4.2"),
            "popcnt" => std::arch::is_x86_feature_detected!("popcnt"),
            _ => false,
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = feature;
        false
    }
}

/// The identity of a module for AOT tables and the code cache: blake3 of its encoded bytes.
pub fn module_digest(module: &Module) -> [u8; 32] {
    *blake3::hash(&module.encode()).as_bytes()
}

/// The code of `module` from `aot`, or `None` when the digest, the ABI, the CPU or the number
/// of functions does not match (the caller then compiles or interprets).
pub fn load_aot(module: &Module, aot: &AotModule, opts: &JitOptions) -> Option<Arc<JitCode>> {
    if !aot.runs_here() || aot.entries.len() != module.data().num_funcs() as usize || aot.digest != module_digest(module) {
        return None;
    }
    let entries = aot.entries.iter().map(|&e| e as *const u8).collect();
    Some(JitCode::from_static(module, entries, opts.max_native_stack))
}
