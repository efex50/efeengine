use super::*;
use crate::asm::lexer::lex;
use crate::asm::{parse as parse_src, Diagnostics};

const TOUR: &str = r##"; tour.efa: exercises the whole language
import std.println(i64, i64)
import std.print_i64(i64)
import std.print_f64(f64)
import std.print_char(i32)

memory 1 4
const LIMIT = 10
const PI = 3.14159
const NEWLINE = '\n'

global counter: i64 = 0
global mut total: f64 = 1.5
export global mut ticks: i32 = -1

table [inc, null, twice]

msg    db "hello world!", NEWLINE, 0
words  dw 1, 2, 0xffff
floats dd 1.5, nan:0x7fc00001
reals  dq 2.5, -0.0, inf
buf    resb 64

fn inc(x: i64) -> i64 {
    i64.add x, x, 1                 ; immediate source
    ret x
}

fn twice(x: i64) -> i64 {
    i64.add x, x, x
    ret x
}

fn swap(a: i64, b: i64) -> (i64, i64) {
    ret (b, a)                      ; window copy
}

fn half(x: f64) -> f64 {
    f64.div x, x, 2                 ; integer literal in a float slot
    ret x
}

fn raw_demo(a: i64, r1: i64) -> i64 {      ; r1 is an unnamed parameter
    reg idx
    const.i32 idx, 0
    mov r4, a                       ; window for the raw calls, base r4
    call_indirect (i64) -> i64, idx, r4
    call inc, r4
    ret r4
}

fn never() {
    unreachable
}

export fn main() -> i32 {
    reg i, acc, t, f, x, y, h
    nregs 12
    const.i64 acc, 0
    const.i64 i, LIMIT
loop:
    i64.eqz t, i
    br_if t, done
    i64.add acc, acc, i
    i64.sub i, i, 1
    jmp loop
done:
    call std.print_i64(acc)
    call std.print_char(NEWLINE)
    call std.println(msg, msg.len)
    call swap(acc, 7) -> (x, y)
    call inc(x) -> x
    call_indirect (i64) -> i64, 2(acc) -> y       ; immediate index: twice
    const.i32 t, 0
    call_indirect (i64) -> i64, t(acc) -> y       ; register index: inc
    call raw_demo(acc, 0) -> x
    i64.store 42, buf, 8            ; immediate source and base symbol
    i64.load x, buf, 8
    i32.store8 'A', buf, 1
    i32.load8_u t, buf, 1
    i64.load y, buf                 ; offset omitted
    f64.load f, reals, 8
    f64.add f, f, PI
    call half(f) -> f
    call std.print_f64(f)
    const.f32 h, 1.5
    f32.add h, h, 2
    f64.promote_f32 f, h
    i64.trunc_f64_s x, f
    i32.wrap_i64 t, x
    select x, t, 1, 2
    global.get y, counter
    i64.add y, y, 1
    global.set counter, y
    global.set total, 2.5
    global.set ticks, -5
    memory.size x
    memory.grow y, 1
    memory.fill buf, 0, 16
    memory.copy buf, msg, msg.len
    nop
    yield
    i32.wrap_i64 t, acc
    br_table t, [first, second], other
first:
    call std.print_char('1')
    jmp finish
second:
    call std.print_char('2')
    jmp finish
other:
    call std.print_char('?')
finish:
    ret 0
}
"##;

fn ok(src: &str) -> Module {
    match parse_src(src, "t.efa") {
        Ok(m) => m,
        Err(d) => panic!("unexpected diagnostics:\n{}", d),
    }
}

fn errs(src: &str) -> Vec<Diagnostic> {
    match parse_src(src, "t.efa") {
        Ok(m) => panic!("expected errors, parsed {:?}", m),
        Err(Diagnostics(d)) => d,
    }
}

/// Asserts that exactly one diagnostic exists, with the message part at line:column.
fn one_err(src: &str, msg: &str, line: u32, col: u32) -> Diagnostic {
    let d = errs(src);
    assert_eq!(d.len(), 1, "diagnostics: {:?}", d);
    let e = d.into_iter().next().unwrap();
    assert!(e.message.contains(msg), "message {:?} lacks {:?}", e.message, msg);
    assert_eq!((e.line, e.column), (line, col), "position of {:?}", e.message);
    e
}

fn func(m: &Module, i: usize) -> &FuncDecl {
    match &m.items[i] {
        Item::Func(f) => f,
        other => panic!("not a function: {:?}", other),
    }
}

/// Parses the statements of `fn f() {` + lines + `}`; statement lines start at line 2.
fn body(lines: &str) -> Vec<Stmt> {
    let m = ok(&format!("fn f() {{\n{}\n}}\n", lines));
    func(&m, 0).body.clone()
}

fn inst(line: &str) -> Inst {
    let mut b = body(line);
    match b.remove(0).kind {
        StmtKind::Inst(i) => i,
        other => panic!("not an instruction: {:?}", other),
    }
}

fn name(op: &Operand) -> &str {
    match op {
        Operand::Name(i) => &i.name,
        other => panic!("not a name: {:?}", other),
    }
}

// ---- items --------------------------------------------------------------------------

#[test]
fn empty_module() {
    assert!(ok("").items.is_empty());
    assert!(ok("\n; comment\n\n").items.is_empty());
}

#[test]
fn import_item() {
    let m = ok("import std.println(i64, i64)\nimport a.b.c(f32) -> f64\nimport x.y() -> (i32, i64)\nimport x.z()\n");
    assert_eq!(m.items.len(), 4);
    let Item::Import(i) = &m.items[0] else { panic!() };
    assert_eq!(i.qualified.name, "std.println");
    assert_eq!(i.split(), Some(("std", "println")));
    assert_eq!(i.params.iter().map(|t| t.ty).collect::<Vec<_>>(), vec![Ty::I64, Ty::I64]);
    assert!(i.results.is_empty());
    assert_eq!(i.span, Span::new(1, 1, 28));
    assert_eq!(i.qualified.span, Span::new(1, 8, 11));
    let Item::Import(i) = &m.items[1] else { panic!() };
    assert_eq!(i.split(), Some(("a.b", "c")));
    assert_eq!(i.results[0].ty, Ty::F64);
    assert_eq!(i.results[0].span, Span::new(2, 22, 3));
    let Item::Import(i) = &m.items[2] else { panic!() };
    assert!(i.params.is_empty());
    assert_eq!(i.results.len(), 2);
    let Item::Import(i) = &m.items[3] else { panic!() };
    assert!(i.params.is_empty() && i.results.is_empty());
}

#[test]
fn memory_item() {
    let m = ok("memory 1\nmemory 2 PAGES\nmemory 0x10 64\n");
    let Item::Memory(a) = &m.items[0] else { panic!() };
    assert_eq!(a.min, Operand::Int(1, Span::new(1, 8, 1)));
    assert!(a.max.is_none());
    assert_eq!(a.span, Span::new(1, 1, 8));
    let Item::Memory(b) = &m.items[1] else { panic!() };
    assert_eq!(name(b.max.as_ref().unwrap()), "PAGES");
    let Item::Memory(c) = &m.items[2] else { panic!() };
    assert_eq!(c.min, Operand::Int(16, Span::new(3, 8, 4)));
}

#[test]
fn const_item() {
    let m = ok("const A = 123\nconst B = -1.5e3\nconst C = 'x'\nconst D = nan\n");
    let vals: Vec<&Operand> = m
        .items
        .iter()
        .map(|i| match i {
            Item::Const(c) => &c.value,
            _ => panic!(),
        })
        .collect();
    assert!(matches!(vals[0], Operand::Int(123, _)));
    assert!(matches!(vals[1], Operand::Float(s, _) if s == "-1.5e3"));
    assert!(matches!(vals[2], Operand::Char('x', _)));
    assert!(matches!(vals[3], Operand::Float(s, _) if s == "nan"));
    let Item::Const(c) = &m.items[0] else { panic!() };
    assert_eq!(c.name.name, "A");
    assert_eq!(c.name.span, Span::new(1, 7, 1));
    assert_eq!(c.span, Span::new(1, 1, 13));
}

#[test]
fn global_items() {
    let m = ok(
        "global a: i64 = 0\nglobal mut b: f64 = 1.5\nexport global c: i32 = -1\nexport global mut d: f32 = inf\nglobal e: i64 = msg.len\n",
    );
    let g = |i: usize| match &m.items[i] {
        Item::Global(g) => g.clone(),
        _ => panic!(),
    };
    assert!(!g(0).exported && !g(0).mutable);
    assert!(!g(1).exported && g(1).mutable);
    assert!(g(2).exported && !g(2).mutable);
    assert!(g(3).exported && g(3).mutable);
    assert_eq!(g(1).ty.ty, Ty::F64);
    assert_eq!(g(3).name.name, "d");
    assert_eq!(g(2).span, Span::new(3, 1, 25));
    assert_eq!(name(&g(4).init), "msg.len");
}

#[test]
fn global_named_mut_is_not_the_keyword() {
    let m = ok("global mut: i64 = 0\n");
    let Item::Global(g) = &m.items[0] else { panic!() };
    assert!(!g.mutable);
    assert_eq!(g.name.name, "mut");
}

#[test]
fn table_item() {
    let m = ok("table [f1, null, std.println]\ntable []\ntable [only]\n");
    let Item::Table(t) = &m.items[0] else { panic!() };
    assert_eq!(t.entries.len(), 3);
    assert!(matches!(&t.entries[0], TableEntry::Func(i) if i.name == "f1"));
    assert!(matches!(&t.entries[1], TableEntry::Null(s) if *s == Span::new(1, 12, 4)));
    assert!(matches!(&t.entries[2], TableEntry::Func(i) if i.name == "std.println"));
    let Item::Table(t) = &m.items[1] else { panic!() };
    assert!(t.entries.is_empty());
}

#[test]
fn data_items() {
    let m = ok("a db \"hi\", 10, 0xff, 'c', K\nb dw 1, 2\nc dd 1, 2.5\nd dq 1, -0.5\ne resb 64\n");
    let d = |i: usize| match &m.items[i] {
        Item::Data(d) => d.clone(),
        _ => panic!(),
    };
    assert_eq!(d(0).kind, DataKind::Db);
    assert_eq!(d(0).values.len(), 5);
    assert!(matches!(&d(0).values[0], Operand::Str(b, _) if b == b"hi"));
    assert!(matches!(&d(0).values[3], Operand::Char('c', _)));
    assert_eq!(name(&d(0).values[4]), "K");
    assert_eq!(d(0).kind_span, Span::new(1, 3, 2));
    assert_eq!(d(0).name.span, Span::new(1, 1, 1));
    assert_eq!(d(0).span, Span::new(1, 1, 27));
    assert_eq!(d(1).kind, DataKind::Dw);
    assert_eq!(d(2).kind, DataKind::Dd);
    assert!(matches!(&d(2).values[1], Operand::Float(s, _) if s == "2.5"));
    assert_eq!(d(3).kind, DataKind::Dq);
    assert_eq!(d(4).kind, DataKind::Resb);
    assert_eq!(d(4).values, vec![Operand::Int(64, Span::new(5, 8, 2))]);
}

#[test]
fn data_line_continuation_after_comma() {
    let m = ok("big db 1, 2,\n    3, 4, ; c\n\n    \"x\"\nnext dw 1\n");
    assert_eq!(m.items.len(), 2);
    let Item::Data(d) = &m.items[0] else { panic!() };
    assert_eq!(d.values.len(), 5);
    let Item::Data(d) = &m.items[1] else { panic!() };
    assert_eq!(d.name.name, "next");
}

#[test]
fn function_headers() {
    let m = ok("fn a() {\n nop\n}\nexport fn b(x: i64, y: f32) -> i32 {\n ret\n}\nfn c(r0: i64) -> (i64, f64) {\n ret\n}\n");
    let a = func(&m, 0);
    assert!(!a.exported && a.params.is_empty() && a.results.is_empty());
    assert_eq!(a.span, Span::new(1, 1, 8));
    assert_eq!(a.end, Span::new(3, 1, 1));
    let b = func(&m, 1);
    assert!(b.exported);
    assert_eq!(b.name.name, "b");
    assert_eq!(b.params.len(), 2);
    assert_eq!(b.params[1].name.name, "y");
    assert_eq!(b.params[1].ty.ty, Ty::F32);
    assert_eq!(b.results.len(), 1);
    assert_eq!(b.span, Span::new(4, 1, 36));
    let c = func(&m, 2);
    assert_eq!(c.params[0].name.name, "r0");
    assert_eq!(c.results.iter().map(|t| t.ty).collect::<Vec<_>>(), vec![Ty::I64, Ty::F64]);
}

#[test]
fn items_in_any_order_and_blank_lines() {
    let m = ok("\n\nfn f() {\n ret\n}\n\n\nmemory 1\nx db 1\nimport a.b()\nconst K = 1\n");
    assert_eq!(m.items.len(), 5);
    assert!(matches!(m.items[0], Item::Func(_)));
    assert!(matches!(m.items[4], Item::Const(_)));
    assert_eq!(m.items[1].span().line, 8);
}

#[test]
fn crlf_source() {
    let m = ok("fn f() {\r\n    ret\r\n}\r\n");
    assert_eq!(func(&m, 0).body.len(), 1);
}

// ---- statements ---------------------------------------------------------------------

#[test]
fn labels_and_statements() {
    let b = body("loop:\n  nop\na: b: ret\ndone: ret acc\nend:");
    let kinds: Vec<String> = b
        .iter()
        .map(|s| match &s.kind {
            StmtKind::Label(i) => format!("label {}", i.name),
            StmtKind::Inst(i) => format!("inst {}", i.mnemonic),
            _ => "other".to_string(),
        })
        .collect();
    assert_eq!(kinds, ["label loop", "inst nop", "label a", "label b", "inst ret", "label done", "inst ret", "label end"]);
    assert_eq!(b[0].span, Span::new(2, 1, 5));
    assert_eq!(b[2].span, Span::new(4, 1, 2));
    assert_eq!(b[3].span, Span::new(4, 4, 2));
}

#[test]
fn reg_and_nregs() {
    let b = body("reg a, b, c\nreg d\nnregs 12\nnregs N");
    let StmtKind::Reg(r) = &b[0].kind else { panic!() };
    assert_eq!(r.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c"]);
    assert_eq!(b[0].span, Span::new(2, 1, 11));
    let StmtKind::Reg(r) = &b[1].kind else { panic!() };
    assert_eq!(r.len(), 1);
    assert!(matches!(&b[2].kind, StmtKind::Nregs(Operand::Int(12, _))));
    assert_eq!(b[2].span, Span::new(4, 1, 8));
    assert!(matches!(&b[3].kind, StmtKind::Nregs(Operand::Name(i)) if i.name == "N"));
}

#[test]
fn simple_operand_forms() {
    let i = inst("i64.add d, 5, -7");
    assert_eq!(i.mnemonic, "i64.add");
    assert_eq!(i.mnemonic_span, Span::new(2, 1, 7));
    assert_eq!(i.span, Span::new(2, 1, 16));
    assert_eq!(name(&i.operands[0]), "d");
    assert_eq!(i.operands[1], Operand::Int(5, Span::new(2, 12, 1)));
    assert_eq!(i.operands[2], Operand::Int(-7, Span::new(2, 15, 2)));

    let i = inst("  const.f64 x, 1.5e3");
    assert_eq!(i.mnemonic_span.column, 3);
    assert!(matches!(&i.operands[1], Operand::Float(s, _) if s == "1.5e3"));
    for (text, want) in [("inf", "inf"), ("-inf", "-inf"), ("nan", "nan"), ("nan:0x7fc00001", "nan:0x7fc00001")] {
        let i = inst(&format!("const.f32 x, {}", text));
        assert!(matches!(&i.operands[1], Operand::Float(s, _) if s == want), "{}", text);
    }
    let i = inst("i32.store8 'A', buf, 1");
    assert!(matches!(i.operands[0], Operand::Char('A', _)));
    let i = inst("nop");
    assert!(i.operands.is_empty());
    let i = inst("global.get y, msg.len");
    assert_eq!(name(&i.operands[1]), "msg.len");
    let i = inst("i64.add a, b, c ; trailing comment");
    assert_eq!(i.operands.len(), 3);
    let i = inst("i64.add a,\n    b,\n    c");
    assert_eq!(i.operands.len(), 3);
}

#[test]
fn call_sugar_forms() {
    let i = inst("call f(a, 7) -> (x, y)");
    assert_eq!(name(&i.operands[0].clone().into_call_callee()), "f");
    let Operand::Call(c) = &i.operands[0] else { panic!() };
    assert_eq!(c.args.len(), 2);
    assert_eq!(c.results.len(), 2);
    assert_eq!(c.span, Span::new(2, 6, 17));
    assert_eq!(i.operands.len(), 1);

    let Operand::Call(c) = &inst("call f(a) -> x").operands[0] else { panic!() };
    assert_eq!(c.results.len(), 1);
    let Operand::Call(c) = &inst("call std.println(msg, msg.len)").operands[0] else { panic!() };
    assert_eq!(name(&c.callee), "std.println");
    assert!(c.results.is_empty());
    let Operand::Call(c) = &inst("call f()").operands[0] else { panic!() };
    assert!(c.args.is_empty() && c.results.is_empty());
    let Operand::Call(c) = &inst("call f () -> ()").operands[0] else { panic!() };
    assert!(c.results.is_empty());
    let Operand::Call(c) = &inst("call f(a,\n b) -> x").operands[0] else { panic!() };
    assert_eq!(c.args.len(), 2);
}

// Small helper so the test above can read the callee of the first operand.
trait IntoCallee {
    fn into_call_callee(self) -> Operand;
}
impl IntoCallee for Operand {
    fn into_call_callee(self) -> Operand {
        match self {
            Operand::Call(c) => c.callee,
            other => other,
        }
    }
}

#[test]
fn call_indirect_forms() {
    let i = inst("call_indirect (i64, i64) -> i64, idx(a, b) -> x");
    let Operand::Signature(s) = &i.operands[0] else { panic!("{:?}", i.operands) };
    assert_eq!(s.params.len(), 2);
    assert_eq!(s.results.len(), 1);
    assert_eq!(s.span, Span::new(2, 15, 17));
    let Operand::Call(c) = &i.operands[1] else { panic!() };
    assert_eq!(name(&c.callee), "idx");
    assert_eq!(c.results.len(), 1);

    let i = inst("call_indirect (i64) -> i64, 2(acc) -> y");
    let Operand::Call(c) = &i.operands[1] else { panic!() };
    assert!(matches!(c.callee, Operand::Int(2, _)));
    let i = inst("call_indirect (i64) -> (), 'a'(acc)");
    let Operand::Signature(s) = &i.operands[0] else { panic!() };
    assert!(s.results.is_empty());
    let Operand::Call(c) = &i.operands[1] else { panic!() };
    assert!(matches!(c.callee, Operand::Char('a', _)));

    let i = inst("call_indirect () -> (i64, f32), idx, r4");
    let Operand::Signature(s) = &i.operands[0] else { panic!() };
    assert!(s.params.is_empty());
    assert_eq!(s.results.iter().map(|t| t.ty).collect::<Vec<_>>(), vec![Ty::I64, Ty::F32]);
    assert_eq!(i.operands.len(), 3);
    assert_eq!(name(&i.operands[2]), "r4");

    // without `->` it is a tuple, not a signature
    let i = inst("call_indirect (i64), idx, r4");
    assert!(matches!(&i.operands[0], Operand::Tuple(t, _) if t.len() == 1));
}

#[test]
fn raw_call_and_ret_forms() {
    let i = inst("call f, r5");
    assert_eq!(i.operands.len(), 2);
    assert_eq!(name(&i.operands[1]), "r5");
    let i = inst("ret");
    assert!(i.operands.is_empty());
    let i = inst("ret a");
    assert_eq!(name(&i.operands[0]), "a");
    let i = inst("ret 0");
    assert!(matches!(i.operands[0], Operand::Int(0, _)));
    let i = inst("ret (a, 5, 'x')");
    let Operand::Tuple(t, s) = &i.operands[0] else { panic!() };
    assert_eq!(t.len(), 3);
    assert_eq!(*s, Span::new(2, 5, 11));
    let i = inst("ret ()");
    assert!(matches!(&i.operands[0], Operand::Tuple(t, _) if t.is_empty()));
    let i = inst("ret (a)");
    assert!(matches!(&i.operands[0], Operand::Tuple(t, _) if t.len() == 1));
}

#[test]
fn br_table_label_list() {
    let i = inst("br_table idx, [a, b, c], default");
    let Operand::Labels(l, s) = &i.operands[1] else { panic!() };
    assert_eq!(l.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c"]);
    assert_eq!(*s, Span::new(2, 15, 9));
    assert_eq!(name(&i.operands[2]), "default");
    let i = inst("br_table idx, [], d");
    assert!(matches!(&i.operands[1], Operand::Labels(l, _) if l.is_empty()));
    let i = inst("br_table idx, [a,\n b], d");
    assert!(matches!(&i.operands[1], Operand::Labels(l, _) if l.len() == 2));
}

#[test]
fn nested_and_odd_operands_parse_syntactically() {
    // The parser accepts call sugar anywhere; the lowering rejects what has no meaning.
    let i = inst("i64.add a, f(g(1), h()) -> x, 3");
    assert_eq!(i.operands.len(), 3);
    assert!(matches!(&i.operands[1], Operand::Call(_)));
    let i = inst("mov a, \"str\"");
    assert!(matches!(&i.operands[1], Operand::Str(b, _) if b == b"str"));
    // any name, even a keyword, is a mnemonic word here (the lowering decides)
    let i = inst("frobnicate a");
    assert_eq!(i.mnemonic, "frobnicate");
}

// ---- the design's examples ----------------------------------------------------------

#[test]
fn design_section_1_hello() {
    let m = ok("; hello.efa\nimport std.println(i64, i64)          ; pointer, length\n\nmsg db \"hello world!\"\n\nexport fn main() {\n    call std.println(msg, msg.len)\n    ret\n}\n");
    assert_eq!(m.items.len(), 3);
    let f = func(&m, 2);
    assert!(f.exported);
    assert_eq!(f.body.len(), 2);
}

#[test]
fn design_section_4_sum() {
    let m = ok("export fn sum(n: i64) -> i64 {\n    reg acc, t                    ; named registers (after the parameters)\n    const.i64 acc, 0\nloop:\n    i64.eqz t, n\n    br_if t, done\n    i64.add acc, acc, n\n    i64.sub n, n, 1               ; immediate in a source position (section 5)\n    jmp loop\ndone:\n    ret acc\n}\n");
    let f = func(&m, 0);
    assert_eq!(f.body.len(), 10);
    assert_eq!(f.name.name, "sum");
}

#[test]
fn design_section_3_items() {
    ok("import ns.name(i64, i64) -> i64\nimport ns.two(i64) -> (i64, i64)\nmemory 1 2\nconst NAME = 123\nglobal NAME2: i64 = 0\nglobal mut NAME3: f64 = 1.5\ntable [f1, f2, f3]\nNAME4 db \"text\", 10, 0xff\nNAME5 dw 1, 2\nNAME6 dd 1, 2\nNAME7 dq 1, 2\nNAME8 resb 64\nfn NAME9(a: i64) -> i64 {\n ret a\n}\n");
}

#[test]
fn section_15_complete_example() {
    let m = ok(TOUR);
    assert_eq!(m.items.len(), 24);
    let imports = m.items.iter().filter(|i| matches!(i, Item::Import(_))).count();
    let funcs: Vec<&FuncDecl> = m.items.iter().filter_map(|i| if let Item::Func(f) = i { Some(f) } else { None }).collect();
    assert_eq!(imports, 4);
    assert_eq!(funcs.len(), 7);
    let names: Vec<&str> = funcs.iter().map(|f| f.name.name.as_str()).collect();
    assert_eq!(names, ["inc", "twice", "swap", "half", "raw_demo", "never", "main"]);
    let main = funcs[6];
    assert!(main.exported);
    assert_eq!(main.results[0].ty, Ty::I32);
    assert_eq!(main.body.len(), 58);
    let labels = main.body.iter().filter(|s| matches!(s.kind, StmtKind::Label(_))).count();
    assert_eq!(labels, 6);
    assert!(matches!(&main.body[0].kind, StmtKind::Reg(r) if r.len() == 7));
    assert!(matches!(&main.body[1].kind, StmtKind::Nregs(Operand::Int(12, _))));
    let raw = funcs[4];
    assert_eq!(raw.params[1].name.name, "r1");
    // every statement span is on a line inside the body
    for s in &main.body {
        assert!(s.span.line > main.span.line && s.span.line < main.end.line);
    }
}

// ---- errors -------------------------------------------------------------------------

#[test]
fn err_missing_comma_between_operands() {
    // `i64.add a b`: `b` is at column 15
    one_err("fn f() {\n    i64.add a b\n    ret\n}\n", "expected `,` or end of line after operand, found `b`", 2, 15);
}

#[test]
fn err_brace_after_operand() {
    one_err("fn f() {\n    i64.add a, b {\n    ret\n}\n", "expected `,` or end of line after operand, found `{`", 2, 18);
}

#[test]
fn err_missing_operand_after_comma() {
    // the lexer drops the newline after `,`, so the next line is where the operand is
    // expected; here the file ends after the comma
    let d = errs("fn f() {\n    i64.add a,");
    assert!(d.iter().any(|e| e.message.contains("expected an operand, found end of line")), "{:?}", d);
}

#[test]
fn err_unclosed_paren_in_call() {
    one_err("fn f() {\n    call g(a, b\n    ret\n}\n", "expected `,` or `)` after the argument, found end of line", 2, 16);
}

#[test]
fn err_bad_operand_token() {
    one_err("fn f() {\n    mov a, )\n    ret\n}\n", "expected an operand, found `)`", 2, 12);
    one_err("fn f() {\n    mov a, ->\n    ret\n}\n", "expected an operand, found `->`", 2, 12);
}

#[test]
fn err_const_without_equals() {
    one_err("const X 5\n", "expected `=` after the constant name, found `5`", 1, 9);
}

#[test]
fn err_global_without_colon() {
    one_err("global g i64 = 0\n", "expected `:` after the global name, found `i64`", 1, 10);
}

#[test]
fn err_global_bad_type() {
    one_err("global g: i65 = 0\n", "expected a type (`i32`, `i64`, `f32` or `f64`), found `i65`", 1, 11);
}

#[test]
fn import_without_signature() {
    let m = ok("import std.println\nimport a.b.c() -> i64\n");
    let Item::Import(i) = &m.items[0] else { panic!() };
    assert!(!i.has_sig && i.params.is_empty() && i.results.is_empty());
    let Item::Import(i) = &m.items[1] else { panic!() };
    assert!(i.has_sig && i.results.len() == 1);
    one_err("import std.println -> i64\n", "end of line", 1, 20);
}

#[test]
fn err_import_without_namespace() {
    one_err("import println(i64)\n", "must be qualified", 1, 8);
}

#[test]
fn err_import_missing_result_type() {
    one_err("import std.x(i64) ->\n", "expected a type", 1, 21);
}

#[test]
fn err_empty_result_list() {
    one_err("fn f() -> () {\n ret\n}\n", "`-> ()` is not allowed", 1, 11);
}

#[test]
fn err_param_without_colon() {
    one_err("fn f(a i64) {\n ret\n}\n", "expected `:` after the parameter name, found `i64`", 1, 8);
}

#[test]
fn err_bad_top_level_word() {
    one_err("foo bar\n", "expected `db`, `dw`, `dd`, `dq` or `resb` after the data name `foo`, found `bar`", 1, 5);
    one_err("foo\n", "after the data name `foo`, found end of line", 1, 4);
}

#[test]
fn err_junk_at_top_level() {
    one_err("= 3\n", "expected an item", 1, 1);
    one_err("}\n", "unexpected `}`", 1, 1);
}

#[test]
fn err_export_something_else() {
    one_err("export x\n", "expected `fn` or `global` after `export`, found `x`", 1, 8);
}

#[test]
fn err_table_missing_comma() {
    one_err("table [f g]\n", "expected `,` or `]` after the table entry, found `g`", 1, 10);
    one_err("table f\n", "expected `[` after `table`, found `f`", 1, 7);
}

#[test]
fn err_label_list_entry() {
    one_err("fn f() {\n    br_table t, [a, 1], d\n    ret\n}\n", "expected a label name, found `1`", 2, 21);
}

#[test]
fn err_signature_element_not_a_type() {
    one_err("fn f() {\n    call_indirect (i64, x) -> i64, i(a)\n    ret\n}\n", "expected a type", 2, 25);
}

#[test]
fn err_reg_without_names() {
    one_err("fn f() {\n    reg\n    ret\n}\n", "expected a register name, found end of line", 2, 8);
}

#[test]
fn err_statement_starts_with_number() {
    one_err("fn f() {\n    5 6\n    ret\n}\n", "expected an instruction, found `5`", 2, 5);
}

#[test]
fn err_brace_after_label() {
    one_err("fn f() {\nx: }\n", "`}` must stand alone on its line", 2, 4);
}

#[test]
fn err_junk_after_closing_brace() {
    one_err("fn f() {\n ret\n} nop\n", "expected end of line after `}`, found `nop`", 3, 3);
}

#[test]
fn err_open_brace_must_end_line() {
    let d = errs("fn f() { ret\n}\n");
    assert!(d[0].message.contains("expected end of line after `{`, found `ret`"), "{:?}", d);
    assert_eq!((d[0].line, d[0].column), (1, 10));
    assert_eq!(d.len(), 1);
}

#[test]
fn err_brace_on_next_line() {
    let d = errs("fn f()\n{\n ret\n}\n");
    assert_eq!(d.len(), 1);
    assert!(d[0].message.contains("same line"));
    assert_eq!((d[0].line, d[0].column), (2, 1));
}

#[test]
fn err_unclosed_function_is_one_error() {
    let src = "fn f() {\n    nop\n    nop\n    mov a, 1\n    ret\n";
    let e = one_err(src, "expected `}` to close function `f`, found end of file", 6, 1);
    assert_eq!(e.note.as_deref(), Some("the function starts at line 1"));
    // lots of lines, still exactly one error
    let mut long = String::from("fn f() {\n");
    for _ in 0..300 {
        long.push_str("    i64.add a, b, c\n");
    }
    assert_eq!(errs(&long).len(), 1);
}

#[test]
fn err_missing_close_brace_before_next_function() {
    let d = errs("fn a() {\n    nop\nfn b() {\n    ret\n}\nconst X = 1\n");
    assert_eq!(d.len(), 1, "{:?}", d);
    assert!(d[0].message.contains("expected `}` to close function `a`, found `fn`"));
    assert_eq!((d[0].line, d[0].column), (3, 1));
}

#[test]
fn err_too_deeply_nested() {
    let src = format!("fn f() {{\n    mov a, {}x{}\n    ret\n}}\n", "f(".repeat(200), ")".repeat(200));
    let d = errs(&src);
    assert!(d.iter().any(|e| e.message.contains("nested too deeply")), "{:?}", d);
    let src = format!("fn f() {{\n    mov a, {}x{}\n}}\n", "(".repeat(5000), ")".repeat(5000));
    assert!(!errs(&src).is_empty());
}

// ---- several errors and recovery ----------------------------------------------------

#[test]
fn many_errors_in_one_file() {
    let src = "\
const X 5
global g i64 = 0
import println(i64)
fn f(a i64) {
    mov a, )
    i64.add a b
    ret
}
table [f g]
q
";
    let d = errs(src);
    let lines: Vec<u32> = d.iter().map(|e| e.line).collect();
    // const, global, import, fn header (its body is skipped), table, q
    assert_eq!(lines, vec![1, 2, 3, 4, 9, 10], "{:?}", d);
}

#[test]
fn recovery_inside_a_body_keeps_going() {
    let src = "fn f() {\n    mov a, )\n    nop\n    i64.add a b\n    ret 0 0\n    ret\n}\nconst OK = 1\nbad\n";
    let d = errs(src);
    let lines: Vec<(u32, u32)> = d.iter().map(|e| (e.line, e.column)).collect();
    assert_eq!(lines, vec![(2, 12), (4, 15), (5, 11), (9, 4)], "{:?}", d);
}

#[test]
fn recovery_resumes_with_good_items_after_a_bad_line() {
    let src = "const X 5\nconst Y = 6\nfn f() {\n ret\n}\n";
    let (toks, lex_diags) = lex(src, "t.efa");
    assert!(lex_diags.is_empty());
    let (m, d) = parse(&toks, src, "t.efa");
    assert_eq!(d.len(), 1);
    // the good items after the bad line are in the module
    assert_eq!(m.items.len(), 2);
    assert!(matches!(&m.items[0], Item::Const(c) if c.name.name == "Y"));
    assert!(matches!(&m.items[1], Item::Func(_)));
}

#[test]
fn recovery_keeps_statements_around_a_bad_one() {
    let src = "fn f() {\n    nop\n    mov a, )\n    ret\n}\n";
    let (toks, _) = lex(src, "t.efa");
    let (m, d) = parse(&toks, src, "t.efa");
    assert_eq!(d.len(), 1);
    let f = func(&m, 0);
    let mnemonics: Vec<&str> = f
        .body
        .iter()
        .map(|s| match &s.kind {
            StmtKind::Inst(i) => i.mnemonic.as_str(),
            _ => "?",
        })
        .collect();
    assert_eq!(mnemonics, ["nop", "ret"]);
    assert_eq!(f.end, Span::new(5, 1, 1));
}

#[test]
fn bad_header_skips_the_whole_function() {
    // one error for the header, none for the body lines
    let d = errs("fn f(a i64) {\n    mov a, )\n    zzz zzz\n}\nconst X = 1\n");
    assert_eq!(d.len(), 1, "{:?}", d);
}

#[test]
fn diagnostics_carry_file_and_source_line() {
    let d = errs("fn f() {\n    i64.add a b\n}\n");
    assert_eq!(d[0].file, "t.efa");
    assert_eq!(d[0].source_line, "    i64.add a b");
    assert!(d[0].to_string().contains("t.efa:2:15"));
}

#[test]
fn lexer_errors_do_not_stop_the_parser() {
    // the stray `@` is the lexer's error; the parser still sees a valid file around it
    let d = errs("const A = 1\nconst B = @ 2\nconst C 3\n");
    let lines: Vec<u32> = d.iter().map(|e| e.line).collect();
    assert_eq!(lines, vec![2, 3]);
}

#[test]
fn no_cascade_after_lexer_errors() {
    for src in [
        "z db \"\\xZZ\"\n",
        "x db ''\n",
        "y db 'ab'\n",
        "w db 170141183460469231731687303715884105728 abc\n",
        "fn f() {\n    mov a, 'ab'\n    ret\n}\n",
    ] {
        assert_eq!(errs(src).len(), 1, "{:?}", src);
    }
}

#[test]
fn brace_on_a_statement_line_closes_the_function() {
    let d = errs("fn g() { ret }\n");
    assert_eq!(d.len(), 1, "{:?}", d);
    assert!(d[0].message.contains("end of line after `{`"));
    let d = errs("fn g() {\n    ret }\nconst X = 1\n");
    assert_eq!(d.len(), 1, "{:?}", d);
    assert!(d[0].message.contains("must stand alone"));
    assert_eq!((d[0].line, d[0].column), (2, 9));
    let d = errs("fn g() {\n    ret a, b }\n    nop\n");
    assert_eq!(d.len(), 2, "{:?}", d); // the brace, then the stray `nop` at top level
}

// ---- robustness ---------------------------------------------------------------------

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() >> 11) as usize % n
        }
    }
}

#[test]
fn never_panics_on_mutated_source() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let alphabet: Vec<char> = "ab_9 ,:=-(){}[]\"'\\;\n>.xi64".chars().collect();
    let seeds: [&str; 3] = [
        TOUR,
        "export fn sum(n: i64) -> i64 {\n    reg acc, t\nloop:\n    br_if t, done\n    jmp loop\ndone:\n    ret acc\n}\n",
        "import std.println(i64, i64)\nmsg db \"hi\", 10\nexport fn main() {\n    call std.println(msg, msg.len)\n    ret\n}\n",
    ];
    let mut runs = 0;
    for seed in seeds {
        let base: Vec<char> = seed.chars().collect();
        for _ in 0..140 {
            let mut s = base.clone();
            for _ in 0..1 + rng.below(5) {
                let at = rng.below(s.len());
                match rng.below(6) {
                    0 => {
                        if !s.is_empty() {
                            s.remove(at);
                        }
                    }
                    1 => {
                        if !s.is_empty() {
                            let c = s[at];
                            s.insert(at, c);
                        }
                    }
                    2 => {
                        if at + 1 < s.len() {
                            s.swap(at, at + 1);
                        }
                    }
                    3 => {
                        let c = alphabet[rng.below(alphabet.len())];
                        s.insert(at.min(s.len()), c);
                    }
                    4 => {
                        // delete a whole line
                        let text: String = s.iter().collect();
                        let mut lines: Vec<&str> = text.split('\n').collect();
                        let l = rng.below(lines.len());
                        lines.remove(l);
                        s = lines.join("\n").chars().collect();
                    }
                    _ => s.truncate(at),
                }
            }
            let text: String = s.into_iter().collect();
            let _ = parse_src(&text, "fuzz.efa");
            runs += 1;
        }
    }
    assert!(runs >= 400);
}

#[test]
fn never_panics_on_mutated_tokens() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (base, d) = lex(TOUR, "t.efa");
    assert!(d.is_empty());
    for _ in 0..300 {
        let mut t = base.clone();
        for _ in 0..1 + rng.below(6) {
            if t.len() < 2 {
                break;
            }
            let at = rng.below(t.len() - 1);
            match rng.below(4) {
                0 => {
                    t.remove(at);
                }
                1 => {
                    let x = t[at].clone();
                    t.insert(at, x);
                }
                2 => {
                    let other = rng.below(t.len() - 1);
                    t.swap(at, other);
                }
                _ => {
                    // replace by a random other token
                    let other = rng.below(t.len());
                    t[at] = t[other].clone();
                }
            }
        }
        // sometimes drop the trailing Eof/Newline too
        if rng.below(4) == 0 {
            let cut = rng.below(t.len() + 1);
            t.truncate(cut);
        }
        let _ = parse(&t, TOUR, "t.efa");
    }
    // degenerate streams
    let _ = parse(&[], "", "t.efa");
    let (only_eof, _) = lex("", "t.efa");
    let _ = parse(&only_eof, "", "t.efa");
    // a source shorter than the token spans claim
    let _ = parse(&base, "", "t.efa");
}

#[test]
fn never_panics_on_hostile_shapes() {
    for src in [
        "fn",
        "fn f(",
        "fn f() -> (",
        "fn f() {",
        "fn f() {\nx:",
        "{",
        "}}}}",
        "(((((",
        "import",
        "import a.b(",
        "table [",
        "table [a,",
        "x db",
        "x db ,",
        "export",
        "export export",
        "global mut",
        "fn f() {\n call (((\n}",
        "fn f() {\n [[[\n}",
        "fn f() {\n a: b: c:\n}",
        "fn f() {\n ret (a, b) -> (\n}",
    ] {
        let _ = parse_src(src, "t.efa");
        let _ = parse_src(&src.replace('\n', "\r\n"), "t.efa");
    }
}
