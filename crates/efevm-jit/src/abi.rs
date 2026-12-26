//! The helper ABI: the one table of the Rust functions generated code may call, shared by the
//! lowering, the JIT's symbol registration and the AOT object check.

use crate::ctx::{self, JitCtx, TableEntry};

/// Version of the contract between generated code and this crate: the `JitCtx` layout, the
/// function signature, the status codes and the helper table. Bump it (and the `abi1` symbol
/// prefix) on any change of meaning; [`helper_table_hash`] catches changes of shape.
pub const HELPER_ABI: u32 = 1;

/// Machine type of a helper parameter or result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbiType {
    I32,
    I64,
}

/// Signature of one helper, in the platform's C calling convention.
#[derive(Clone, Copy, Debug)]
pub struct HelperDesc {
    pub name: &'static str,
    pub params: &'static [AbiType],
    pub result: Option<AbiType>,
}

const fn h(name: &'static str, params: &'static [AbiType], result: Option<AbiType>) -> HelperDesc {
    HelperDesc { name, params, result }
}

use AbiType::{I32, I64};

/// Every symbol generated code may import. The order is fixed: the lowering and
/// [`crate::helper_addresses`] index it.
pub const HELPERS: [HelperDesc; 9] = [
    h("efevm_abi1_trap", &[I64, I32, I32, I32], None),
    h("efevm_abi1_trap_frame", &[I64, I32, I32], None),
    h("efevm_abi1_save_inner", &[I64, I32, I32, I32, I64, I32], None),
    h("efevm_abi1_save_frame", &[I64, I32, I32, I64, I32, I32], None),
    h("efevm_abi1_stack_low", &[I64, I32, I64, I32], None),
    h("efevm_abi1_resume_frame", &[I64, I32, I64], Some(I32)),
    h("efevm_abi1_grow", &[I64, I64], Some(I64)),
    h("efevm_abi1_copy", &[I64, I64, I64, I64], Some(I32)),
    h("efevm_abi1_fill", &[I64, I64, I64, I64], Some(I32)),
];

/// Digest of everything generated code assumes about this crate: [`HELPER_ABI`], the helper
/// names and signatures, the context and table layouts and the status codes. An AOT artifact
/// records the value of the build that made it.
pub fn helper_table_hash() -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&HELPER_ABI.to_le_bytes());
    for d in &HELPERS {
        hash.update(d.name.as_bytes());
        hash.update(&[0, d.params.len() as u8]);
        for p in d.params {
            hash.update(&[*p as u8]);
        }
        hash.update(&[d.result.map_or(0xff, |r| r as u8)]);
    }
    let layout = [
        JitCtx::OFF_MEM_BASE,
        JitCtx::OFF_MEM_LEN,
        JitCtx::OFF_GLOBALS,
        JitCtx::OFF_BUDGET,
        JitCtx::OFF_DEPTH,
        JitCtx::OFF_MAX_DEPTH,
        JitCtx::OFF_REGS_USED,
        JitCtx::OFF_MAX_REGS,
        JitCtx::OFF_STACK_LIMIT,
        JitCtx::OFF_TABLE,
        JitCtx::OFF_TABLE_LEN,
        JitCtx::OFF_HOST_CALL,
        JitCtx::OFF_INTERP_CALL,
        JitCtx::OFF_RESUME_INNER,
        std::mem::size_of::<JitCtx>() as i32,
        TableEntry::OFF_CODE,
        TableEntry::OFF_CANON,
        TableEntry::OFF_SIZE,
        TableEntry::OFF_IS_HOST,
        TableEntry::SIZE as i32,
    ];
    let codes = [
        ctx::SUSPEND_YIELD,
        ctx::SUSPEND_BUDGET,
        ctx::SUSPEND_NATIVE_STACK,
        ctx::TRAP_OOB,
        ctx::TRAP_DIV0,
        ctx::TRAP_OVERFLOW,
        ctx::TRAP_INVALID_CONV,
        ctx::TRAP_UNREACHABLE,
        ctx::TRAP_STACK_OVERFLOW,
        ctx::TRAP_UNDEF_ELEM,
        ctx::TRAP_TYPE_MISMATCH,
    ];
    for v in layout {
        hash.update(&v.to_le_bytes());
    }
    for v in codes {
        hash.update(&v.to_le_bytes());
    }
    *hash.finalize().as_bytes()
}
