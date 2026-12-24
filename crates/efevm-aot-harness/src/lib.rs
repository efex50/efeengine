//! Test support for AOT: the differential tests build modules at run time, so they cannot be
//! linked in by a build script. Here the object `efevm-aot` emits (and checks) is linked with
//! `cc -shared` next to one forwarding stub per helper, loaded, and the stubs are pointed at
//! the helpers of the running test binary. The code under test is exactly the object a build
//! would link; only the way it reaches memory differs.
//!
//! **Never a dependency of anything shipped**: it loads native code from a temporary file.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use efevm::{Instance, Module};
use efevm_jit::{AotEntry, AotModule, JitBackend, JitCode, JitError, JitOptions};

type Entries = &'static [AotEntry];

fn stubs() -> String {
    let n = efevm_jit::HELPERS.len();
    let mut s = String::from(".text\n");
    for (i, h) in efevm_jit::HELPERS.iter().enumerate() {
        let name = h.name;
        let _ = writeln!(s, ".globl {name}\n.hidden {name}\n{name}: jmp *.Lslots+{}(%rip)", i * 8);
    }
    let _ = writeln!(s, ".data\n.globl efeaot_slots\nefeaot_slots:\n.Lslots: .zero {}", n * 8);
    s.push_str(".section .note.GNU-stack,\"\",@progbits\n");
    s
}

fn load(module: &Module) -> Result<Entries, JitError> {
    static LOADED: OnceLock<Mutex<HashMap<[u8; 32], Entries>>> = OnceLock::new();
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let mut loaded = LOADED.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    let digest = efevm_jit::module_digest(module);
    if let Some(e) = loaded.get(&digest) {
        return Ok(e);
    }
    let emitted = match efevm_aot::emit(module, "efeaot") {
        Ok(e) => e,
        Err(efevm_aot::AotError::Compile(e)) => return Err(e),
        Err(e) => panic!("{e}"),
    };
    let dir = std::env::temp_dir().join(format!("efeaot-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let entries = link_and_load(&dir, &emitted);
    let _ = std::fs::remove_dir_all(&dir);
    loaded.insert(digest, entries);
    Ok(entries)
}

fn link_and_load(dir: &Path, emitted: &efevm_aot::Emitted) -> Entries {
    let (obj, asm, so) = (dir.join("module.o"), dir.join("stubs.s"), dir.join("module.so"));
    std::fs::write(&obj, &emitted.object).expect("write object");
    std::fs::write(&asm, stubs()).expect("write stubs");
    let status =
        Command::new("cc").args(["-shared", "-nostdlib", "-Wl,-z,defs", "-o"]).arg(&so).args([&obj, &asm]).status().expect("run cc");
    assert!(status.success(), "linking the AOT object failed");
    // SAFETY: a library this process just built from a checked object and the stubs above; it
    // has no constructors. It is leaked, so the entries stay valid.
    unsafe {
        let lib = Box::leak(Box::new(libloading::Library::new(&so).expect("load")));
        let slots = *lib.get::<*mut *const u8>(b"efeaot_slots\0").expect("slots");
        for (i, (_, address)) in efevm_jit::helper_addresses().into_iter().enumerate() {
            slots.add(i).write(address);
        }
        let entries: Vec<AotEntry> = emitted.symbols.iter().map(|s| *lib.get::<AotEntry>(s.as_bytes()).expect("entry")).collect();
        Vec::leak(entries)
    }
}

/// The AOT code of `module` as the engine would get it from a registered table.
pub fn aot_module(name: &'static str, module: &Module) -> Result<&'static AotModule, JitError> {
    let entries = load(module)?;
    let features: &'static [&'static str] = Vec::leak(efevm_aot::CPU_FEATURES.map(|(_, f)| f).to_vec());
    Ok(tampered(name, efevm_jit::HELPER_ABI, efevm_jit::helper_table_hash(), efevm_jit::module_digest(module), features, entries))
}

fn tampered(
    name: &'static str,
    abi: u32,
    helpers: [u8; 32],
    digest: [u8; 32],
    cpu_features: &'static [&'static str],
    entries: Entries,
) -> &'static AotModule {
    // SAFETY: `entries` were lowered from the module of `digest` by this process (`load`); a
    // test that alters the other fields does so to see the artifact refused.
    Box::leak(Box::new(unsafe { AotModule::new(name, abi, helpers, digest, cpu_features, entries) }))
}

/// A field of an artifact to falsify, for the refusal tests.
#[derive(Clone, Copy, Debug)]
pub enum Tamper {
    Abi,
    HelperTable,
    CpuFeature,
    /// One entry too few.
    Functions,
}

/// [`aot_module`] with one field of its description wrong. Such an artifact must be refused.
pub fn tampered_aot_module(name: &'static str, module: &Module, what: Tamper) -> &'static AotModule {
    let mut entries = load(module).expect("compile");
    let (mut abi, mut helpers) = (efevm_jit::HELPER_ABI, efevm_jit::helper_table_hash());
    let mut features: &'static [&'static str] = &["sse4.1"];
    match what {
        Tamper::Abi => abi += 1,
        Tamper::HelperTable => helpers[0] ^= 1,
        Tamper::CpuFeature => features = &["sse4.1", "no-such-feature"],
        Tamper::Functions => entries = &entries[..entries.len() - 1],
    }
    tampered(name, abi, helpers, efevm_jit::module_digest(module), features, entries)
}

/// The counterpart of `efevm_jit::compile` on AOT code.
pub fn code(module: &Module, opts: &JitOptions) -> Result<Arc<JitCode>, JitError> {
    let aot = aot_module("test", module)?;
    Ok(efevm_jit::load_aot(module, aot, opts).expect("a freshly built artifact loads"))
}

/// The counterpart of `efevm_jit::enable` on AOT code.
pub fn enable<H: 'static>(inst: &mut Instance<H>, opts: &JitOptions) -> Result<(), JitError> {
    let code = code(inst.module(), opts)?;
    inst.set_backend(Some(Box::new(JitBackend::<H>::new(code))));
    Ok(())
}
