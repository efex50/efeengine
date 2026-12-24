//! Emission and object validation only: nothing here links or runs the generated code.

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

    let emitted = efevm_aot::emit(&module).unwrap();
    assert_eq!(emitted.symbols.len(), 2);
    assert_eq!(emitted.digest, efevm_jit::module_digest(&module));
    efevm_aot::check_object(&emitted.object).unwrap();
    assert!(efevm_aot::check_object(b"not an object").is_err());
}
