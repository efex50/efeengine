//! The build step behind the single-threaded variant: its module must have unshared memory and no
//! atomic instructions, or a page without cross-origin isolation cannot instantiate and run it.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use wasmparser::{Operator, Parser, Payload, TypeRef};

pub fn single_threaded(path: &Path) -> Result<()> {
    let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    check(&data).with_context(|| format!("{} is not a single-threaded module", path.display()))
}

macro_rules! define_is_atomic {
    ($(@$proposal:ident $op:ident $({ $($payload:tt)* })? => $visit:ident ($($ann:tt)*))*) => {
        fn is_atomic(op: &Operator) -> bool {
            match op {
                $(Operator::$op { .. } => stringify!($proposal) == "threads",)*
                _ => false,
            }
        }
    };
}
wasmparser::for_each_operator!(define_is_atomic);

fn check(wasm: &[u8]) -> Result<()> {
    let mut memories = 0;
    for payload in Parser::new(0).parse_all(wasm) {
        match payload? {
            Payload::ImportSection(imports) => {
                for import in imports.into_imports() {
                    if let TypeRef::Memory(memory) = import?.ty {
                        memories += 1;
                        if memory.shared {
                            bail!("it imports a shared memory");
                        }
                    }
                }
            }
            Payload::MemorySection(section) => {
                for memory in section {
                    memories += 1;
                    if memory?.shared {
                        bail!("its memory is shared");
                    }
                }
            }
            Payload::CodeSectionEntry(body) => {
                let mut ops = body.get_operators_reader()?;
                while !ops.eof() {
                    let op = ops.read()?;
                    if is_atomic(&op) {
                        bail!("it has atomic instructions ({op:?})");
                    }
                }
            }
            _ => {}
        }
    }
    if memories == 0 {
        bail!("it has no memory (not a wasm module of a game)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A module with one memory of the given limits flags and one function with `body`.
    fn module(memory_flags: u8, body: &[u8]) -> Vec<u8> {
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        wasm.extend([1, 4, 1, 0x60, 0, 0]); // type () -> ()
        wasm.extend([3, 2, 1, 0]); // one function
        wasm.extend([5, 4, 1, memory_flags, 1, 1]); // memory min 1, max 1
        wasm.extend([10, body.len() as u8 + 4, 1, body.len() as u8 + 2, 0]);
        wasm.extend(body);
        wasm.push(0x0b);
        wasm
    }

    #[test]
    fn accepts_only_unshared_memory_without_atomics() {
        check(&module(0x01, &[0x01])).unwrap();
        let shared = check(&module(0x03, &[0x01])).unwrap_err();
        assert!(shared.to_string().contains("shared"), "{shared}");
        // atomic.fence
        let fence = check(&module(0x01, &[0xfe, 0x03, 0x00])).unwrap_err();
        assert!(fence.to_string().contains("AtomicFence"), "{fence}");
        assert!(check(b"\0asm\x01\0\0\0").is_err());
    }
}
