#![no_main]
//! `.efvm` bytes: decode and verify, and run what verifies with stub host functions, a small
//! budget and small limits.

use efevm::{ApiType, FuncType, HostFn, HostOk, HostRegistry, Imports, Instance, Limits, Module};
use libfuzzer_sys::fuzz_target;

const LIMITS: Limits = Limits { max_memory_pages: 16, max_call_depth: 64, max_registers: 4096, max_fibers: 4 };
const BUDGET: u64 = 10_000;

fuzz_target!(|data: &[u8]| {
    let _ = Module::decode(data);
    // Without a matching checksum almost no mutant would reach the section decoders.
    let mut sealed = data.to_vec();
    efevm::binary::seal(&mut sealed);
    let Ok(module) = Module::decode(&sealed) else { return };
    assert_eq!(Module::decode(&module.encode()).map(|m| m.data().clone()), Ok(module.data().clone()), "encode is not a round trip");

    // The namespace versions and events of the original would only make linking fail.
    let mut data = module.data().clone();
    data.api = None;
    data.events.clear();
    let module = Module::new(data).unwrap_or(module);
    let Some(imports) = stubs(&module) else { return };
    let Ok(mut instance) = Instance::new(&module, &imports, LIMITS) else { return };

    let data = module.data();
    let exported = data.exports.iter().filter_map(|e| match e.kind {
        efevm::ExportKind::Func(f) => Some(f),
        efevm::ExportKind::Global(_) => None,
    });
    let defined = data.imports.len() as u32..data.num_funcs();
    for func in exported.chain(defined).take(8) {
        let params = module.func_type(func).map_or(0, |t| t.params.len());
        let args: Vec<u64> = (0..params as u64).collect();
        let Ok(fiber) = instance.spawn_func(func, &args) else { continue };
        for _ in 0..4 {
            if matches!(instance.resume(fiber, &mut (), BUDGET), efevm::Exit::Done | efevm::Exit::Trap(_)) {
                break;
            }
        }
        instance.remove_fiber(fiber);
    }
});

/// A host function returning zeros for every import of `module`, where the registry allows one.
fn stubs(module: &Module) -> Option<Imports<()>> {
    let mut registry = HostRegistry::<()>::new();
    let data = module.data();
    for import in &data.imports {
        let ty: &FuncType = data.types.get(import.type_idx as usize)?;
        registry.define_namespace(&import.namespace, 1, "fuzz", "Fuzz.").ok()?;
        let mut desc = HostFn::new(&import.namespace, &import.name).doc("Fuzz.");
        for (i, t) in ty.params.iter().enumerate() {
            desc = desc.param(format!("p{i}"), ApiType::from_val(*t));
        }
        for (i, t) in ty.results.iter().enumerate() {
            desc = desc.result(format!("r{i}"), ApiType::from_val(*t));
        }
        // A duplicate import is fine; the first registration stays.
        let _ = registry.register(desc, |_, _, _| Ok(HostOk::Continue));
    }
    Some(registry.imports())
}
