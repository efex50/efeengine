//! Unit tests for the compiler-owned semantic index ([`crate::analysis`]).

use super::*;
use crate::check::Type;
use crate::compile;
use efevm::api::{ApiIndex, ApiType, HostFn, NamespaceInfo};

fn empty_api() -> ApiIndex {
    ApiIndex::default()
}

fn std_time_api() -> ApiIndex {
    let mut ix = ApiIndex {
        game: "test".into(),
        namespaces: vec![NamespaceInfo { name: "std.time".into(), version: 1, owner: "std".into(), doc: "Time helpers.".into() }],
        types: vec![],
        functions: vec![HostFn::new("std.time", "now_ms").result("ms", ApiType::I64)],
        events: vec![],
    };
    ix.sort();
    ix
}

#[test]
fn normal_compile_unchanged_by_analysis() {
    let src = "class A:\n    var x: int = 1\n    func inc(d: int) -> int:\n        self.x += d\n        return self.x\nfunc main() -> int:\n    var a := A()\n    return a.inc(2)\n";
    let api = empty_api();
    let c1 = compile(src, "m.buke", &api).expect("compile 1");
    let sem = analyze_module(src, &api, None);
    assert!(sem.diagnostics.is_empty(), "{:?}", sem.diagnostics);
    assert!(sem.index.checked);
    let c2 = compile(src, "m.buke", &api).expect("compile 2");
    assert_eq!(c1.module.encode(), c2.module.encode());
    assert_eq!(c1.metadata.symbols, c2.metadata.symbols);
    assert_eq!(c1.metadata.classes.len(), c2.metadata.classes.len());
    assert_eq!(c1.metadata.targets.len(), c2.metadata.targets.len());
}

#[test]
fn semantic_index_inheritance_overrides_and_super() {
    let src = "\
class Base:
    var hp: int = 10
    func speak() -> str:
        return \"base\"
class Mid(Base):
    var armor: int = 2
class Sub(Mid):
    func speak() -> str:
        return super.speak()
";
    let res = analyze_module(src, &empty_api(), None);
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    let sub = res.index.class_by_name("Sub").expect("Sub");
    let mid = res.index.class_by_name("Mid").expect("Mid");
    let base = res.index.class_by_name("Base").expect("Base");
    assert_eq!(sub.ancestors, vec![mid.id, base.id]);
    let hp = res.index.class_member(sub.id, "hp").expect("hp");
    assert_eq!(hp.declaring_class, base.id);
    assert_eq!(hp.inherited_from.as_deref(), Some("Base"));
    let speak = res.index.class_member(sub.id, "speak").expect("speak");
    assert_eq!(speak.declaring_class, sub.id);
    assert_eq!(speak.overrides.as_ref().map(|o| o.base_class), Some(base.id));
    let super_speak = res.index.super_member(sub.id, "speak").expect("super.speak");
    assert_eq!(super_speak.declaring_class, base.id);
}

#[test]
fn semantic_index_captures_and_effects() {
    let src = "\
from std import time
func leaf():
    await time.sleep(0.1)
func mid():
    leaf()
func spawner():
    spawn_task(mid)
func outer(n: int) -> int:
    var acc: int = 0
    func inner(d: int) -> int:
        acc += d
        return acc + n
    return inner(1)
";
    let res = analyze_module(src, &std_time_api(), None);
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    let leaf = res.index.module_decl("leaf").expect("leaf");
    let mid = res.index.module_decl("mid").expect("mid");
    let spawner = res.index.module_decl("spawner").expect("spawner");
    let outer = res.index.module_decl("outer").expect("outer");
    assert!(leaf.effect.as_ref().is_some_and(|e| e.direct_suspend && e.may_suspend));
    assert!(mid.effect.as_ref().is_some_and(|e| !e.direct_suspend && e.may_suspend));
    assert!(spawner.effect.as_ref().is_some_and(|e| e.direct_spawn && e.may_spawn && !e.may_suspend));
    assert!(outer.effect.as_ref().is_none_or(|e| !e.may_suspend && !e.may_spawn));
    let inner = res.index.closures.iter().find(|c| c.name == "inner").expect("inner");
    assert_eq!(inner.captures.len(), 2);
    assert!(inner.captures.iter().any(|c| c.origin_name == "acc" && c.by_cell && c.origin_decl.is_some()));
    // Parameters are mutable in Büke, so `n` is captured by cell as well.
    assert!(inner.captures.iter().any(|c| c.origin_name == "n" && c.by_cell && c.origin_decl.is_some()));
}

#[test]
fn semantic_index_narrowing_and_any_safe_ops() {
    let src = "\
class Dog:
    func bark() -> str:
        return \"woof\"
func f(x: Any) -> str:
    if x is Dog:
        return x.bark()
    return \"\"
";
    let res = analyze_module(src, &empty_api(), None);
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    let dog = res.index.class_by_name("Dog").expect("Dog");
    let any_ops: Vec<&str> = member_specs(&Type::Any).iter().map(|m| m.name).collect();
    assert!(!any_ops.contains(&"bark"));
    assert!(any_ops.contains(&"len"));
    assert!(any_ops.contains(&"is_empty"));
    assert!(any_ops.contains(&"sort"));
    let narrowed_scope = res.index.scopes.iter().find(|s| !s.narrowings.is_empty()).expect("narrowed scope");
    assert_eq!(narrowed_scope.narrowings[0].ty, Type::Class(dog.id));
}

#[test]
fn semantic_index_missing_engine_filter_preserves_real_errors() {
    let src = "\
from engine import world, Transform
var bad: int = \"oops\"
var missing := not_from_engine
func f():
    var t := world.get(missing, Transform)
    var _ = t
";
    let res = analyze_module(src, &empty_api(), None);
    let filtered = filter_missing_engine_diagnostics(res.diagnostics, &res.index.engine_aliases);
    let msgs: Vec<&str> = filtered.iter().map(|d| d.message.as_str()).collect();
    assert!(!msgs.iter().any(|m| m.contains("`engine`") || m.contains("`world`") || m.contains("`Transform`")), "{msgs:?}");
    assert!(msgs.iter().any(|m| m.contains("mismatched types")), "{msgs:?}");
    assert!(msgs.iter().any(|m| m.contains("not_from_engine")), "{msgs:?}");
}

#[test]
fn semantic_index_every_prefix_never_panics() {
    let sample = include_str!("../../../efescript/tests/fixtures/buke_lsp_sample.buke");
    let api = std_time_api();
    for (idx, _) in sample.char_indices() {
        let prefix = &sample[..idx];
        let _ = analyze_module(prefix, &api, None);
    }
    let _ = analyze_module(sample, &api, None);
}
