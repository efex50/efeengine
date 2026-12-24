//! Runtime side of trusted build-time AOT (roadmap J4.3).
//!
//! `efevm-aot` compiles modules to an object file in a build script and generates a table of
//! [`AotModule`]s that is linked into the application. Here a module whose digest is in the
//! table gets a [`JitCode`] made of those entries, so it runs through the same backend (fuel,
//! traps, suspension, memory growth) as JIT code. Nothing is loaded from a file at run time.

use std::ffi::c_void;
use std::fmt;
use std::sync::Arc;

use efevm::{Instance, Module};

use crate::abi::{HELPER_ABI, helper_table_hash};
use crate::backend::JitBackend;
use crate::compile::{JitCode, JitOptions};

/// A compiled function: `(context, window, mode) -> status`.
pub type AotEntry = unsafe extern "C" fn(*mut c_void, *mut u64, i32) -> i32;

/// One ahead-of-time compiled module in an application's table.
#[derive(Debug)]
pub struct AotModule {
    name: &'static str,
    abi: u32,
    helpers: [u8; 32],
    digest: [u8; 32],
    cpu_features: &'static [&'static str],
    entries: &'static [AotEntry],
}

/// Why an [`AotModule`] is not used for a module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AotMismatch {
    /// The module is not the one the code was made from.
    Bytes,
    /// Made for another [`HELPER_ABI`].
    Abi { found: u32 },
    /// Made against another helper table or context layout ([`helper_table_hash`]).
    HelperTable,
    /// The code needs a CPU feature this machine does not have.
    CpuFeature(&'static str),
    /// The number of entries differs from the number of functions.
    Functions,
}

impl fmt::Display for AotMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AotMismatch::Bytes => f.write_str("the module bytes differ from the ones it was compiled from"),
            AotMismatch::Abi { found } => write!(f, "it was made for helper ABI {found}, this build has {HELPER_ABI}"),
            AotMismatch::HelperTable => f.write_str("it was made against a different helper table"),
            AotMismatch::CpuFeature(c) => write!(f, "this CPU lacks `{c}`"),
            AotMismatch::Functions => f.write_str("its function count differs from the module's"),
        }
    }
}

impl AotModule {
    /// Describes compiled code. Generated tables call this; nothing else should.
    ///
    /// # Safety
    ///
    /// `entries` must be, in function index order (import thunks first), the functions that
    /// `efevm-jit` lowered from exactly the module whose [`module_digest`] is `digest`, against
    /// the helper table whose hash is `helpers`, compiled for a CPU needing no more than
    /// `cpu_features`. Running any other code through this table is undefined behaviour.
    pub const unsafe fn new(
        name: &'static str,
        abi: u32,
        helpers: [u8; 32],
        digest: [u8; 32],
        cpu_features: &'static [&'static str],
        entries: &'static [AotEntry],
    ) -> Self {
        AotModule { name, abi, helpers, digest, cpu_features, entries }
    }

    /// The name the build gave the module; only used to report a stale artifact.
    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    /// Whether the code was made for this helper ABI and table and this CPU has every feature
    /// it uses.
    pub fn check_runtime(&self) -> Result<(), AotMismatch> {
        if self.abi != HELPER_ABI {
            return Err(AotMismatch::Abi { found: self.abi });
        }
        if self.helpers != helper_table_hash() {
            return Err(AotMismatch::HelperTable);
        }
        match self.cpu_features.iter().find(|f| !cpu_has(f)) {
            Some(f) => Err(AotMismatch::CpuFeature(f)),
            None => Ok(()),
        }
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

/// The code of `module` from `aot`. On any mismatch nothing of the artifact is ever called and
/// the caller compiles or interprets instead.
pub fn load_aot(module: &Module, aot: &AotModule, opts: &JitOptions) -> Result<Arc<JitCode>, AotMismatch> {
    if aot.digest != module_digest(module) {
        return Err(AotMismatch::Bytes);
    }
    aot.check_runtime()?;
    if aot.entries.len() != module.data().num_funcs() as usize {
        return Err(AotMismatch::Functions);
    }
    let entries = aot.entries.iter().map(|&e| e as *const u8).collect();
    Ok(JitCode::from_static(module, entries, opts.max_native_stack))
}

/// [`load_aot`] for the instance's module, installed as its backend.
pub fn enable_aot<H: 'static>(inst: &mut Instance<H>, aot: &AotModule, opts: &JitOptions) -> Result<(), AotMismatch> {
    let code = load_aot(inst.module(), aot, opts)?;
    inst.set_backend(Some(Box::new(JitBackend::<H>::new(code))));
    Ok(())
}
