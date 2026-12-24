//! Emission and object validation only: nothing here links or runs the generated code.

use cranelift_object::object::{
    self, Architecture, BinaryFormat, Endianness, RelocationFlags, RelocationKind, SectionKind, SymbolFlags, SymbolKind, SymbolScope, write,
};
use efevm::{FuncType, FunctionBuilder, Inst, ModuleBuilder, Op, ValType};

#[test]
fn a_module_with_a_host_call_and_a_trap_emits_an_accepted_object() {
    let ty = || FuncType::new(vec![ValType::I64; 2], vec![ValType::I64]);
    let mut mb = ModuleBuilder::new();
    let host = mb.import("env", "f", ty());
    let main = mb.declare_func(ty());
    mb.table(vec![Some(main), Some(host)]);
    let mut b = FunctionBuilder::new(3);
    b.emit(Inst::new(Op::I64DivS, 2, 0, 1));
    b.emit(Inst::new(Op::Call, host, 0, 0));
    b.emit(Inst::new(Op::Ret, 0, 0, 0));
    mb.define(main, b);
    mb.export_func("main", main);
    let module = mb.finish().unwrap();

    let emitted = efevm_aot::emit(&module, "efeaot").unwrap();
    assert_eq!(emitted.symbols.len(), 2);
    assert_eq!(emitted.digest, efevm_jit::module_digest(&module));
    efevm_aot::check_object(&emitted.object).unwrap();
    assert!(efevm_aot::check_object(b"not an object").is_err());
}

fn elf(build: impl FnOnce(&mut write::Object<'_>, write::SectionId)) -> Vec<u8> {
    let mut o = write::Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    let text = o.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    o.append_section_data(text, &[0xc3; 16], 16);
    build(&mut o, text);
    o.write().unwrap()
}

/// A `call` in `text` at offset 1 against the undefined symbol `name`.
fn call_to(o: &mut write::Object<'_>, text: write::SectionId, name: &str) {
    let symbol = o.add_symbol(write::Symbol {
        name: name.as_bytes().to_vec(),
        value: 0,
        size: 0,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: false,
        section: write::SymbolSection::Undefined,
        flags: SymbolFlags::None,
    });
    let flags = RelocationFlags::Generic { kind: RelocationKind::PltRelative, encoding: object::RelocationEncoding::X86Branch, size: 32 };
    o.add_relocation(text, write::Relocation { offset: 1, symbol, addend: -4, flags }).unwrap();
}

#[test]
fn only_helpers_may_be_undefined_and_nothing_may_be_writable() {
    let rejected = |bytes: Vec<u8>| efevm_aot::check_object(&bytes).unwrap_err().to_string();
    efevm_aot::check_object(&elf(|o, t| call_to(o, t, efevm_jit::HELPERS[0].name))).unwrap();
    assert!(rejected(elf(|o, t| call_to(o, t, "puts"))).contains("undefined symbol `puts`"));
    assert!(rejected(elf(|o, t| call_to(o, t, "efevm_abi1_exit"))).contains("undefined symbol"));
    let writable = elf(|o, _| {
        let s = o.add_section(Vec::new(), b".data".to_vec(), SectionKind::Data);
        o.append_section_data(s, &[0; 8], 8);
    });
    assert!(rejected(writable).contains(".data"));
    // run by the loader before `main`
    let constructor = elf(|o, _| {
        let s = o.add_section(Vec::new(), b".init_array".to_vec(), SectionKind::Data);
        o.section_mut(s).flags = object::SectionFlags::Elf { sh_type: object::elf::SHT_INIT_ARRAY, sh_flags: object::elf::SHF_ALLOC };
        o.append_section_data(s, &[0; 8], 8);
    });
    assert!(rejected(constructor).contains(".init_array"));
}

#[test]
fn a_build_for_another_target_has_an_empty_table_and_bad_set_names_are_refused() {
    let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    // SAFETY: no other test of this binary reads or writes these variables.
    unsafe {
        std::env::set_var("OUT_DIR", out);
        std::env::set_var("TARGET", "aarch64-unknown-linux-gnu");
    }
    let settings = |name: &str| efevm_aot::Settings { name: name.into(), ..Default::default() };
    let path = efevm_aot::build(&[], &settings("other")).unwrap();
    let table = std::fs::read_to_string(path).unwrap();
    assert!(table.contains("pub static OTHER_MODULES: &[::efevm_jit::AotModule] = &[\n];"), "{table}");
    assert!(!table.contains("extern"));
    for bad in ["", "a b", "a-b", "../x"] {
        assert!(efevm_aot::build(&[], &settings(bad)).is_err(), "{bad:?}");
    }
}
