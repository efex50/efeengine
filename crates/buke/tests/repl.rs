//! The append-only REPL compiler: transactional inputs, stable indices, redefinition.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::{ReplCompiler, ReplHost, ReplUnit};
use common::{Heap, Obj};
use efevm::*;

struct Host<'a>(&'a mut Heap, u64);

impl ReplHost for Host<'_> {
    fn session_dict(&mut self) -> u64 {
        self.1
    }
    fn intern_str(&mut self, s: &str) -> u64 {
        self.0.new_str(s)
    }
}

struct Session {
    reg: HostRegistry<Heap>,
    repl: ReplCompiler,
    heap: Heap,
    dict: u64,
}

impl Session {
    fn new() -> Session {
        let (reg, ix) = common::api();
        let mut heap = Heap::default();
        let dict = heap.alloc(Obj::Dict(Vec::new()));
        Session { reg, repl: ReplCompiler::new(&ix), heap, dict }
    }

    fn compile(&mut self, src: &str) -> Result<ReplUnit, String> {
        let mut host = Host(&mut self.heap, self.dict);
        self.repl.compile_input(src, &mut host).map_err(|e| e.to_string())
    }

    fn exec(&mut self, u: &ReplUnit) -> Result<String, String> {
        let mut inst = Instance::new(&u.module, &self.reg.imports(), Limits::default()).map_err(|e| format!("link: {e}"))?;
        let r = inst.call(&u.export, &[], &mut self.heap, 10_000_000).map_err(|e| e.to_string())?;
        Ok(self.heap.fmt(r[0], true))
    }

    fn eval(&mut self, src: &str) -> String {
        let u = self.compile(src).unwrap_or_else(|e| panic!("compile failed: {e}\n{src}"));
        self.exec(&u).unwrap_or_else(|e| panic!("run failed: {e}\n{src}"))
    }
}

fn check_sites(u: &ReplUnit) {
    assert_eq!(u.metadata.roots, *u.roots);
    let d = u.module.data();
    let nimp = d.imports.len();
    for (fi, f) in d.functions.iter().enumerate() {
        for (pc, i) in f.code.iter().enumerate() {
            if matches!(i.op, Op::Call | Op::CallIndirect) {
                let regs = u.roots.sites.get(&((nimp + fi) as u32, pc as u32 + 1)).expect("site");
                assert!(regs.iter().all(|r| *r < f.nregs));
            }
        }
    }
}

#[test]
fn variables_and_expressions_persist() {
    let mut s = Session::new();
    assert_eq!(s.eval("var x := 5\n"), "null");
    assert_eq!(s.eval("x + 1\n"), "6");
    assert_eq!(s.eval("x = x * 2\nx\n"), "10");
    assert_eq!(s.eval("var l := [1, 2]\nl.push(x)\nl\n"), "[1, 2, 10]");
    assert_eq!(s.eval("len(l)\n"), "3");
    assert_eq!(s.eval("const K = 4\nK * x\n"), "40");
}

#[test]
fn functions_across_inputs() {
    let mut s = Session::new();
    s.eval("func fib(n: int) -> int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n");
    assert_eq!(s.eval("fib(12)\n"), "144");
    s.eval("func twice(n: int) -> int:\n    return fib(n) * 2\n");
    assert_eq!(s.eval("twice(10)\n"), "110");
    s.eval("var base := 100\nfunc addb(n: int) -> int:\n    return n + base\n");
    assert_eq!(s.eval("addb(1)\n"), "101");
    s.eval("base = 200\n");
    assert_eq!(s.eval("addb(1)\n"), "201");
}

#[test]
fn indices_are_stable_and_redefinition_appends() {
    let mut s = Session::new();
    let u1 = s.compile("func f() -> int:\n    return 1\n").unwrap();
    s.exec(&u1).unwrap();
    let nimp = s.repl.import_count();
    // 3 prelude trampolines (`map`, `filter`, `sorted`) are installed once before the first user input.
    let prelude_targets = 3;
    assert_eq!(s.repl.table_len(), prelude_targets + 1);
    let u2 = s.compile("func g() -> int:\n    return f() + 10\n").unwrap();
    s.exec(&u2).unwrap();
    assert_eq!(s.repl.table_len(), prelude_targets + 2);
    assert_eq!(s.eval("g()\n"), "11");
    let before = s.repl.table_len();
    let u3 = s.compile("func f() -> int:\n    return 2\n").unwrap();
    s.exec(&u3).unwrap();
    assert_eq!(s.repl.table_len(), before + 1);
    let (t1, t3) = (u1.module.data().table.clone(), u3.module.data().table.clone());
    assert_eq!(&t3[..t1.len()], &t1[..], "old table entries never move");
    assert_eq!(u3.module.data().imports.len(), nimp);
    for (i, f) in u1.module.data().functions.iter().enumerate() {
        assert_eq!(f.code, u3.module.data().functions[i].code, "old function bodies never change");
    }
    // late binding: the already defined g sees the new f
    assert_eq!(s.eval("g()\n"), "12");
    check_sites(&u3);
}

#[test]
fn failed_input_leaves_the_session_untouched() {
    let mut s = Session::new();
    s.eval("var x := 1\nfunc f() -> int:\n    return x\n");
    let (t, n) = (s.repl.table_len(), s.repl.function_count());
    for bad in ["var y: int = \"a\"\n", "func h() -> int:\n    return undefined_name\n", "x +\n", "func f() -> str:\n    return 1\n"] {
        assert!(s.compile(bad).is_err(), "{bad}");
        assert_eq!((s.repl.table_len(), s.repl.function_count()), (t, n), "{bad}");
    }
    assert!(s.compile("y\n").is_err());
    assert!(s.compile("h()\n").is_err());
    assert_eq!(s.eval("f()\n"), "1");
    assert_eq!(s.eval("x + 1\n"), "2");
    assert_eq!(s.eval("var y := 7\ny\n"), "7");
}

#[test]
fn export_names_count_up() {
    let mut s = Session::new();
    let a = s.compile("1\n").unwrap();
    let b = s.compile("2\n").unwrap();
    assert_eq!(a.export, "$repl_eval_0");
    assert_eq!(b.export, "$repl_eval_1");
    assert_eq!(s.exec(&b).unwrap(), "2");
    assert_eq!(s.exec(&a).unwrap(), "1");
}

#[test]
fn late_binding_checks_what_the_name_holds() {
    let mut s = Session::new();
    s.eval("func f(a: int) -> int:\n    return a\n");
    s.eval("func caller() -> int:\n    return f(3)\n");
    assert_eq!(s.eval("caller()\n"), "3");
    s.eval("var f = 5\n");
    let u = s.compile("caller()\n").unwrap();
    assert!(s.exec(&u).is_err());
}

#[test]
fn defaults_of_session_functions() {
    let mut s = Session::new();
    s.eval("func f(a: int, b: int = 10) -> int:\n    return a + b\n");
    assert_eq!(s.eval("f(1)\n"), "11");
    assert_eq!(s.eval("f(1, 2)\n"), "3");
}

#[test]
fn modules_verify_and_use_fixed_imports() {
    let mut s = Session::new();
    let u1 = s.compile("print(1)\n").unwrap();
    let u2 = s.compile("print(engine.test.add(1, 2))\n").unwrap();
    assert_eq!(u1.module.data().imports, u2.module.data().imports);
    assert!(u2.module.data().imports.iter().any(|i| i.name == "add"));
    s.exec(&u2).unwrap();
    assert_eq!(s.heap.out, "3\n");
    check_sites(&u2);
}

#[test]
fn repl_metadata_grows_append_only() {
    let mut s = Session::new();
    let u1 = s.compile("func f(a: int, b: int = 1) -> int:\n    return a + b\n").unwrap();
    // 3 prelude trampolines (`map`, `filter`, `sorted`) precede user targets.
    let prelude_targets = 3;
    assert_eq!(u1.metadata.targets.len(), prelude_targets + 1);
    assert_eq!((u1.metadata.targets[prelude_targets].min_args, u1.metadata.targets[prelude_targets].max_args), (1, 2));
    assert!(u1.metadata.validate_for_module(&u1.module).is_ok());
    let m1 = u1.metadata.clone();
    s.exec(&u1).unwrap();

    let u2 = s.compile("func g() -> int:\n    return f(2)\n").unwrap();
    assert_eq!(u2.metadata.targets.len(), prelude_targets + 2);
    assert_eq!(&u2.metadata.targets[..m1.targets.len()], &m1.targets[..], "target IDs never move");
    for (k, v) in &m1.roots.sites {
        assert_eq!(u2.metadata.roots.sites.get(k), Some(v), "root site {k:?} changed");
    }
    assert!(u2.metadata.validate_for_module(&u2.module).is_ok());
    let m2 = u2.metadata.clone();
    s.exec(&u2).unwrap();

    // Failed compile leaves session metadata untouched.
    assert!(s.compile("func bad(x: int) -> str:\n    return x\n").is_err());
    assert_eq!(s.repl.metadata(), m2.as_ref());

    // Redefining `f` appends a new target without modifying earlier targets or sites.
    let u3 = s.compile("func f(x: int) -> int:\n    return x * 3\n").unwrap();
    assert_eq!(u3.metadata.targets.len(), prelude_targets + 3);
    assert_eq!(&u3.metadata.targets[..m2.targets.len()], &m2.targets[..]);
    assert_eq!((u3.metadata.targets[prelude_targets + 2].min_args, u3.metadata.targets[prelude_targets + 2].max_args), (1, 1));
    assert_ne!(u3.metadata.targets[prelude_targets + 2].function, u3.metadata.targets[prelude_targets].function);
    for (k, v) in &m2.roots.sites {
        assert_eq!(u3.metadata.roots.sites.get(k), Some(v), "root site {k:?} changed after redef");
    }
    assert!(u3.metadata.validate_for_module(&u3.module).is_ok());
    assert_eq!(s.repl.metadata(), u3.metadata.as_ref());
}
