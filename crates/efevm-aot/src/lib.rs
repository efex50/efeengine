//! Trusted build-time AOT (roadmap J4.3), for use from a build script.
//!
//! [`build`] compiles first-party modules to Linux x86-64 object files, checks every symbol
//! and relocation, puts them in a static library that is linked into the application, and
//! writes a Rust table of [`efevm_jit::AotModule`]s keyed by module digest. At run time a
//! module with a matching digest runs the linked code; everything else is unaffected.
//!
//! This is for code shipped as part of the application. User mods never go through it, and
//! nothing is loaded from a file at run time.
//!
//! ```no_run
//! // build.rs
//! let module = efevm::Module::decode(&std::fs::read("kernels.efvm").unwrap()).unwrap();
//! efevm_aot::build(&[&module], &efevm_aot::Settings::default()).unwrap();
//! // main.rs: include!(concat!(env!("OUT_DIR"), "/efevm_aot_table.rs")); // EFEVM_AOT_MODULES
//! ```

mod check;
mod emit;
mod link;

pub use check::check_object;
pub use emit::{CPU_FEATURES, Emitted, emit};
pub use link::{Settings, build};

/// Why an AOT build failed.
#[derive(Debug)]
pub enum AotError {
    Compile(efevm_jit::JitError),
    /// Cranelift's object layer or target setup failed.
    Backend(String),
    /// The object references or relocates something it must not.
    Rejected(String),
    Io(std::io::Error),
}

impl std::fmt::Display for AotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AotError::Compile(e) => write!(f, "aot: {e}"),
            AotError::Backend(m) => write!(f, "aot: {m}"),
            AotError::Rejected(m) => write!(f, "aot: object rejected: {m}"),
            AotError::Io(e) => write!(f, "aot: {e}"),
        }
    }
}

impl std::error::Error for AotError {}

impl From<std::io::Error> for AotError {
    fn from(e: std::io::Error) -> Self {
        AotError::Io(e)
    }
}
