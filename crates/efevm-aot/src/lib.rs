//! Trusted build-time AOT (roadmap J4.3), for use from a build script.
//!
//! [`build`] lowers first-party modules with `efevm-jit`'s own lowering into Linux x86-64
//! object files, checks every symbol and relocation ([`check_object`]), puts them in a static
//! library that the application's normal link step links in, and writes a Rust table of
//! [`efevm_jit::AotModule`]s keyed by module digest. At run time a module with a matching
//! digest runs the linked code; everything else is unaffected.
//!
//! This is for code shipped as part of the application. User mods never go through it, and
//! nothing is loaded from a file at run time.
//!
//! No linker is run here: the objects only reference the helper symbols, which exist in the
//! final link, so the linker `rustc` uses for the application resolves them (`rust-lld` by
//! default on `x86_64-unknown-linux-gnu`). `ar` (through the `cc` crate) makes the archive.
//!
//! ```no_run
//! // build.rs
//! let bytes = std::fs::read("kernels.efvm").unwrap();
//! let module = efevm::Module::decode(&bytes).unwrap();
//! let settings = efevm_aot::Settings { runtime: "::efeengine_core::efevm_jit".into(), ..Default::default() };
//! efevm_aot::build(&[("kernels", &module)], &settings).unwrap();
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
