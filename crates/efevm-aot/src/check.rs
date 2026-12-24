//! Build-time validation of an emitted object: what it may reference, and how.

use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationKind, RelocationTarget, SectionKind};

use crate::AotError;

fn reject(m: String) -> AotError {
    AotError::Rejected(m)
}

/// Accepts an x86-64 ELF object whose only undefined symbols are the helpers of
/// [`efevm_jit::HELPERS`], which has no section that is writable or run by the loader (data,
/// TLS, constructors), and whose relocations are all in code, PC-relative, and aimed at a
/// function of the object or at a helper.
pub fn check_object(bytes: &[u8]) -> Result<(), AotError> {
    let file = object::File::parse(bytes).map_err(|e| reject(e.to_string()))?;
    if file.format() != object::BinaryFormat::Elf || file.architecture() != object::Architecture::X86_64 {
        return Err(reject("not an x86-64 ELF object".into()));
    }
    let is_helper = |name: &str| efevm_jit::HELPERS.iter().any(|h| h.name == name);
    for s in file.symbols() {
        let name = s.name().map_err(|e| reject(e.to_string()))?;
        if s.is_undefined() && !name.is_empty() && !is_helper(name) {
            return Err(reject(format!("undefined symbol `{name}`")));
        }
    }
    for section in file.sections() {
        let name = section.name().map_err(|e| reject(e.to_string()))?;
        // Allowed: code, constants, the empty stack marker and the object's own bookkeeping.
        let allowed =
            matches!(section.kind(), SectionKind::Text | SectionKind::ReadOnlyData | SectionKind::ReadOnlyString | SectionKind::Metadata)
                || name == ".note.GNU-stack"
                || section.size() == 0;
        if !allowed {
            return Err(reject(format!("section `{name}` ({:?})", section.kind())));
        }
        for (offset, rel) in section.relocations() {
            let at = format!("relocation at {name}+{offset:#x}");
            if section.kind() != SectionKind::Text {
                return Err(reject(format!("{at}: outside code")));
            }
            if !matches!(rel.kind(), RelocationKind::Relative | RelocationKind::PltRelative | RelocationKind::GotRelative) {
                return Err(reject(format!("{at}: kind {:?}", rel.kind())));
            }
            let RelocationTarget::Symbol(index) = rel.target() else {
                return Err(reject(format!("{at}: not against a symbol")));
            };
            let target = file.symbol_by_index(index).map_err(|e| reject(e.to_string()))?;
            let target_name = target.name().map_err(|e| reject(e.to_string()))?;
            let local = !target.is_undefined()
                && target.section_index().and_then(|i| file.section_by_index(i).ok()).is_some_and(|s| s.kind() == SectionKind::Text);
            if !local && !(target.is_undefined() && is_helper(target_name)) {
                return Err(reject(format!("{at}: target `{target_name}`")));
            }
        }
    }
    Ok(())
}
