use super::*;
use efevm::{FuncType, FunctionBuilder, Inst, ModuleBuilder, Op, Shape, ValType};

/// Encoded bytes without the lines section (and without names when `names` is false).
fn strip(m: &Module, names: bool) -> Vec<u8> {
    let mut data = m.data().clone();
    data.lines = Default::default();
    if !names {
        data.names = Default::default();
    }
    Module::new(data).expect("verified").encode()
}

fn roundtrip(m: &Module, names: bool) -> String {
    let text = disassemble(m);
    let back = match crate::asm::assemble(&text, "dis.efa") {
        Ok(b) => b,
        Err(e) => panic!("reassembly failed: {e}\n--- text ---\n{text}"),
    };
    assert_eq!(strip(m, names), strip(&back, names), "bytes differ\n--- text ---\n{text}");
    text
}

fn ty(p: &[ValType], r: &[ValType]) -> FuncType {
    FuncType::new(p.iter().copied(), r.iter().copied())
}

fn all_ops_module(named: bool) -> Module {
    use ValType::*;
    let mut mb = ModuleBuilder::new();
    let imp = mb.import("std", "println", ty(&[I64, I64], &[]));
    let callee_ty = ty(&[I64, I64], &[I64]);
    let callee = mb.declare_func(callee_ty.clone());
    let main = mb.declare_func(ty(&[I64], &[I64]));
    let g0 = mb.global_i64(false, -5);
    let g1 = mb.global_f64(true, 1.5);
    let g2 = mb.global_i32(true, -1);
    let g3 = mb.global_f32(false, 0.1);
    let _ = (g0, g2, g3);
    mb.table(vec![Some(callee), None, Some(imp)]);
    mb.memory(1, Some(4));
    mb.data(1024, b"hello world!");
    mb.data(1040, &[1, 2, 3]);
    mb.data(2048, &[0xff, b'A', b'B', b'C', 0, b'"', b'\\']);
    let t_callee = mb.add_type(callee_ty);
    let t_other = mb.add_type(ty(&[F32], &[]));
    let t_multi = mb.add_type(ty(&[], &[I32, I64]));

    let mut cb = FunctionBuilder::new(3);
    cb.op3(Op::I64Add, 2, 0, 1);
    cb.ret(2);
    mb.define(callee, cb);

    let mut fb = FunctionBuilder::new(16);
    let top = fb.new_label();
    let mid = fb.new_label();
    let end = fb.new_label();
    fb.bind(top);
    fb.nop();
    fb.bind(mid);
    for &op in Op::ALL {
        match op.shape() {
            Shape::None => fb.emit(Inst::new(op, 0, 0, 0)),
            Shape::D => fb.op1(op, 1),
            Shape::DA => fb.op2(op, 1, 2),
            Shape::DAB | Shape::ABC => fb.emit(Inst::new(op, 1, 2, 3)),
            Shape::ConstI32 => fb.const_i32(1, -7),
            Shape::ConstI64 => fb.const_i64(1, i64::MIN + 12345),
            Shape::ConstF32 => fb.const_f32(1, 0.1),
            Shape::ConstF64 => fb.const_f64(1, -0.0),
            Shape::Select => fb.select(1, 2, 3, 4),
            Shape::Load => fb.load(op, 1, 2, 16),
            Shape::Store => fb.store(op, 1, 2, 0xffff_fff0),
            Shape::GlobalGet => fb.global_get(1, g1),
            Shape::GlobalSet => fb.global_set(g1, 2),
            Shape::Jmp => fb.jmp(top),
            Shape::Br => {
                if op == Op::BrIf {
                    fb.br_if(2, mid)
                } else {
                    fb.br_ifz(2, end)
                }
            }
            Shape::BrTable => {
                fb.br_table(2, &[top, mid, mid], end);
                fb.br_table(3, &[], top);
            }
            Shape::Call => {
                fb.call(callee, 4);
                fb.call(imp, 5);
            }
            Shape::CallIndirect => {
                fb.call_indirect(t_callee, 3, 4);
                fb.call_indirect(t_other, 3, 10);
                fb.call_indirect(t_multi, 0, 8);
            }
            Shape::Ret => fb.ret(5),
        }
    }
    fb.bind(end);
    fb.ret(0);
    mb.define(main, fb);

    mb.export_func("main", main);
    mb.export_global("ticks", g1);
    if named {
        mb.func_name(imp, "std.println");
        mb.func_name(callee, "callee");
        mb.func_name(main, "main");
        mb.reg_name(callee, 0, "a");
        mb.reg_name(callee, 1, "b");
        mb.reg_name(callee, 2, "sum");
        mb.reg_name(main, 0, "n");
        mb.reg_name(main, 1, "x");
        mb.reg_name(main, 2, "y");
    }
    mb.finish().expect("module verifies")
}

#[test]
fn every_opcode_prints() {
    let m = all_ops_module(true);
    let text = disassemble(&m);
    for &op in Op::ALL {
        assert!(text.lines().any(|l| l.trim_start().split(' ').next() == Some(op.name())), "missing {}", op.name());
    }
    assert!(text.contains("pad0 resb "), "{text}");
    assert!(text.contains("br_table y, [L"), "{text}");
    assert!(text.contains("call_indirect () -> (i32, i64), n, r8"), "{text}");
}

#[test]
fn many_unnamed_functions_roundtrip() {
    let mut mb = ModuleBuilder::new();
    mb.memory(1, None);
    for _ in 0..70 {
        let f = mb.declare_func(ty(&[], &[]));
        let mut fb = FunctionBuilder::new(0);
        fb.ret(0);
        mb.define(f, fb);
    }
    let m = mb.finish().expect("verifies");
    let text = disassemble(&m);
    assert!(text.contains("fn _f32()") && text.contains("fn _f64()"), "{text}");
    roundtrip(&m, false);
}

#[test]
fn output_parses() {
    for m in [all_ops_module(true), all_ops_module(false), hello_module()] {
        let text = disassemble(&m);
        if let Err(e) = crate::asm::parse(&text, "dis.efa") {
            panic!("does not parse: {e}\n{text}");
        }
    }
}

#[test]
fn every_opcode_roundtrips() {
    roundtrip(&all_ops_module(true), true);
    roundtrip(&all_ops_module(false), false);
}

#[test]
fn no_names_section() {
    let m = all_ops_module(false);
    let text = disassemble(&m);
    assert!(text.contains("fn f1(r0: i64, r1: i64) -> i64 {"), "{text}");
    assert!(text.contains("export fn main(r0: i64) -> i64 {") || text.contains("export fn f2("), "{text}");
    assert!(text.contains("i64.add r2, r0, r1"), "{text}");
    assert!(text.contains("import std.println(i64, i64)"), "{text}");
}

fn hello_module() -> Module {
    use ValType::*;
    let mut mb = ModuleBuilder::new();
    let p = mb.import("std", "println", ty(&[I64, I64], &[]));
    let main = mb.declare_func(ty(&[], &[]));
    mb.memory(1, None);
    mb.data(1024, b"hello world!");
    let mut fb = FunctionBuilder::new(2);
    fb.const_i64(0, 1024);
    fb.const_i64(1, 12);
    fb.call(p, 0);
    fb.ret(0);
    mb.define(main, fb);
    mb.export_func("main", main);
    mb.func_name(p, "std.println");
    mb.func_name(main, "main");
    mb.finish().expect("verifies")
}

#[test]
fn hello_is_readable() {
    let text = disassemble(&hello_module());
    let expected = "import std.println(i64, i64)\n\nmemory 1\n\ndata0 db \"hello world!\"\n\n\
                    export fn main() {\n    const.i64 r0, 1024\n    const.i64 r1, 12\n    \
                    call std.println, r0\n    ret r0\n}\n";
    assert_eq!(text, expected);
}

#[test]
fn hello_roundtrips() {
    roundtrip(&hello_module(), true);
}

#[test]
fn nregs_printed_only_when_different() {
    use ValType::*;
    let mut mb = ModuleBuilder::new();
    let f = mb.declare_func(ty(&[I64], &[I64]));
    let mut fb = FunctionBuilder::new(9);
    fb.op2(Op::Mov, 1, 0);
    fb.ret(1);
    mb.define(f, fb);
    let m = mb.finish().expect("verifies");
    let text = disassemble(&m);
    assert!(text.contains("    nregs 9\n"), "{text}");
    let m2 = all_ops_module(true);
    // computed value matches: no nregs lines in the callee
    let t2 = disassemble(&m2);
    assert!(!t2.contains("fn callee(a: i64, b: i64) -> i64 {\n    reg sum\n    nregs"), "{t2}");
}

#[test]
fn float_edge_cases() {
    use ValType::*;
    let mut mb = ModuleBuilder::new();
    let f = mb.declare_func(ty(&[], &[]));
    mb.memory(0, None);
    let g_a = mb.global(F64, false, 0x7ff8_0000_0000_0001);
    let g_b = mb.global(F32, true, u64::from(0xffc0_0000u32));
    let _ = (g_a, g_b);
    mb.global_f64(false, -0.0);
    mb.global_f32(false, 0.1);
    mb.global_f64(false, f64::INFINITY);
    mb.global_f32(false, f32::NEG_INFINITY);
    let mut fb = FunctionBuilder::new(2);
    for bits in [
        0x7ff8_0000_0000_0000u64,
        0x7ff8_0000_0000_0001,
        0xfff8_0000_0000_0000,
        0x7ff0_0000_0000_0001,
        (-0.0f64).to_bits(),
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        1e300f64.to_bits(),
        5e-324f64.to_bits(),
        0.1f64.to_bits(),
        f64::MAX.to_bits(),
    ] {
        fb.emit(Inst::new(Op::ConstF64, 0, bits as u32, (bits >> 32) as u32));
    }
    for bits in [
        0x7fc0_0000u32,
        0x7fc0_0001,
        0xffc0_0000,
        0x7f80_0001,
        (-0.0f32).to_bits(),
        f32::INFINITY.to_bits(),
        f32::NEG_INFINITY.to_bits(),
        0.1f32.to_bits(),
        1e-45f32.to_bits(),
        f32::MAX.to_bits(),
        1e20f32.to_bits(),
    ] {
        fb.emit(Inst::new(Op::ConstF32, 1, bits, 0));
    }
    fb.ret(0);
    mb.define(f, fb);
    let m = mb.finish().expect("verifies");
    let text = disassemble(&m);
    assert!(text.contains("const.f64 r0, nan\n"), "{text}");
    assert!(text.contains("const.f64 r0, nan:0x7ff8000000000001\n"), "{text}");
    assert!(text.contains("const.f64 r0, nan:0xfff8000000000000\n"), "{text}");
    assert!(text.contains("const.f64 r0, -0.0\n"), "{text}");
    assert!(text.contains("const.f32 r1, 0.1\n"), "{text}");
    assert!(text.contains("const.f32 r1, nan:0x7fc00001\n"), "{text}");
    assert!(text.contains("const.f32 r1, -inf\n"), "{text}");
    assert!(text.contains("memory 0\n"), "{text}");
    roundtrip(&m, false);
}

#[test]
fn section_15_example_roundtrips() {
    let src = include_str!("../../docs/efa-syntax.md");
    let start = match src.find("## 15.") {
        Some(s) => s,
        None => panic!("section 15 missing"),
    };
    let rest = &src[start..];
    let a = rest.find("```\n").map(|i| i + 4).unwrap_or(0);
    let b = rest[a..].find("```").map(|i| i + a).unwrap_or(rest.len());
    let program = &rest[a..b];
    let m = match crate::asm::assemble(program, "tour.efa") {
        Ok(m) => m,
        Err(e) => panic!("tour does not assemble: {e}"),
    };
    let text = roundtrip(&m, true);
    // second generation is a fixed point
    let again = crate::asm::assemble(&text, "dis.efa").expect("assembles");
    assert_eq!(text, disassemble(&again));
}

#[test]
fn hello_and_sum_from_text_roundtrip() {
    let hello = "import std.println(i64, i64)\nmsg db \"hello world!\"\nexport fn main() {\n    \
                 call std.println(msg, msg.len)\n    ret\n}\n";
    let sum = "export fn sum(n: i64) -> i64 {\n    reg acc, t\n    const.i64 acc, 0\nloop:\n    \
               i64.eqz t, n\n    br_if t, done\n    i64.add acc, acc, n\n    i64.sub n, n, 1\n    \
               jmp loop\ndone:\n    ret acc\n}\n";
    for (name, src) in [("hello.efa", hello), ("sum.efa", sum)] {
        let m = match crate::asm::assemble(src, name) {
            Ok(m) => m,
            Err(e) => panic!("{name}: {e}"),
        };
        roundtrip(&m, true);
    }
}

#[test]
fn sanitising_and_warnings() {
    use ValType::*;
    let mut mb = ModuleBuilder::new();
    let a = mb.declare_func(ty(&[I64], &[]));
    let b = mb.declare_func(ty(&[], &[]));
    let c = mb.declare_func(ty(&[], &[]));
    mb.memory(1, None);
    for f in [a, b, c] {
        let mut fb = FunctionBuilder::new(4);
        fb.ret(0);
        mb.define(f, fb);
    }
    mb.func_name(a, "1bad.name");
    mb.func_name(b, "r5");
    mb.func_name(c, "r5");
    mb.reg_name(a, 0, "import");
    mb.reg_name(a, 2, "far");
    mb.export_func("other", b);
    mb.data(1030, &[1]);
    let m = mb.finish().expect("verifies");
    let text = disassemble(&m);
    assert!(text.contains("fn _1bad_name(_import: i64)"), "{text}");
    assert!(text.contains("fn _r5() {"), "{text}");
    assert!(text.contains("fn _r5_2() {"), "{text}");
    assert!(text.contains("; warning: export \"other\" of function _r5 cannot be expressed"), "{text}");
    assert!(text.contains("; warning: register names not contiguous"), "{text}");
    assert!(text.contains("; warning: data segment at offset 1030"), "{text}");
}
