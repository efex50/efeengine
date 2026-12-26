//! Module to relocatable ELF object.

use cranelift_codegen::settings::{self, Configurable};
use cranelift_module::Linkage;
use cranelift_object::{ObjectBuilder, ObjectModule};
use efevm::Module;

use crate::AotError;

/// What the generated code requires of an x86-64 CPU (`x86-64-v2` without the 64-bit
/// compare-and-swap extras). Checked again at run time before the code is used.
pub const CPU_FEATURES: [(&str, &str); 5] =
    [("has_sse3", "sse3"), ("has_ssse3", "ssse3"), ("has_sse41", "sse4.1"), ("has_sse42", "sse4.2"), ("has_popcnt", "popcnt")];

const TRIPLE: &str = "x86_64-unknown-linux-gnu";

/// One compiled module.
pub struct Emitted {
    /// The relocatable object.
    pub object: Vec<u8>,
    /// Symbol of every function, in function index order (import thunks first).
    pub symbols: Vec<String>,
    /// [`efevm_jit::module_digest`] of the module.
    pub digest: [u8; 32],
}

fn backend(e: impl std::fmt::Display) -> AotError {
    AotError::Backend(e.to_string())
}

/// Compiles every function of `module` into one object and checks it ([`crate::check_object`]).
/// Symbols are named `{prefix}_{module digest}_{function index}`.
pub fn emit(module: &Module, prefix: &str) -> Result<Emitted, AotError> {
    let mut flags = settings::builder();
    for (k, v) in [("use_colocated_libcalls", "false"), ("is_pic", "true"), ("opt_level", "speed"), ("enable_verifier", "true")] {
        flags.set(k, v).map_err(backend)?;
    }
    let mut isa = cranelift_codegen::isa::lookup_by_name(TRIPLE).map_err(backend)?;
    for (flag, _) in CPU_FEATURES {
        isa.enable(flag).map_err(backend)?;
    }
    let isa = isa.finish(settings::Flags::new(flags)).map_err(backend)?;

    let digest = efevm_jit::module_digest(module);
    let prefix = format!("{prefix}_{}", digest[..12].iter().map(|b| format!("{b:02x}")).collect::<String>());
    let builder = ObjectBuilder::new(isa, prefix.clone(), cranelift_module::default_libcall_names()).map_err(backend)?;
    let mut om = ObjectModule::new(builder);
    let lowered = efevm_jit::lower(module, &mut om, &prefix, Linkage::Export, efevm_jit::MAX_JIT_REGISTERS).map_err(AotError::Compile)?;
    // A build is strict where the JIT would interpret one function: the author can act on it.
    if let Some(e) = lowered.interpreted.into_iter().next() {
        return Err(AotError::Compile(e));
    }
    let mut product = om.finish();
    // Without this marker GNU ld gives the whole program an executable stack.
    product.object.add_section(Vec::new(), b".note.GNU-stack".to_vec(), cranelift_object::object::SectionKind::Metadata);
    let object = product.emit().map_err(backend)?;
    crate::check_object(&object)?;
    let symbols = (0..module.data().num_funcs()).map(|g| format!("{prefix}_{g}")).collect();
    Ok(Emitted { object, symbols, digest })
}
