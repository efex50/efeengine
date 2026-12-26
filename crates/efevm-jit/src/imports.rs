//! The host table generated code calls through, described: a module's imports with their
//! resolved signatures, in module order (roadmap J0.3).

use efevm::{FuncType, Module};

/// One import of a module. `index` is its function index: the number the import's thunk
/// passes to `RunCx::call_host`, and the value `call` / table entries use to name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportDesc<'m> {
    pub namespace: &'m str,
    pub name: &'m str,
    pub ty: &'m FuncType,
    pub index: u32,
}

/// The imports of `module` in module order. Linking (`Instance::new`) has checked that each
/// signature equals the host function's.
pub fn import_table(module: &Module) -> Vec<ImportDesc<'_>> {
    let data = module.data();
    data.imports
        .iter()
        .enumerate()
        .filter_map(|(i, imp)| {
            let ty = data.types.get(imp.type_idx as usize)?;
            Some(ImportDesc { namespace: &imp.namespace, name: &imp.name, ty, index: i as u32 })
        })
        .collect()
}
