//! B2 step D2: `@script` classes. The export `Player(entity, dt, state) -> state` is called by
//! hand against the test host: state 0 creates the instance and calls `ready` (not `update`),
//! a later call with the returned state calls `update`.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use common::Heap;
use efevm::*;

struct Rig {
    inst: Instance<Heap>,
    heap: Heap,
}

fn rig(src: &str) -> Rig {
    let (reg, ix) = common::api();
    let compiled = buke::compile(src, "test.buke", &ix).unwrap_or_else(|e| panic!("compile failed: {e}\n{src}"));
    let inst = Instance::new(&compiled.module, &reg.imports(), Limits::default()).expect("link");
    let heap = Heap { meta: Some(compiled.metadata.clone()), ..Default::default() };
    Rig { inst, heap }
}

impl Rig {
    /// Calls the entry `class` and returns the new state.
    fn step(&mut self, class: &str, entity: u64, dt: f32, state: u64) -> u64 {
        let r = self
            .inst
            .call(class, &[entity, dt.to_bits() as u64, state], &mut self.heap, 10_000_000)
            .unwrap_or_else(|e| panic!("entry failed: {e}"));
        assert_eq!(r.len(), 1);
        r[0]
    }

    fn call_init(&mut self) {
        self.inst.call("init", &[], &mut self.heap, 10_000_000).expect("init");
    }

    fn lines(&self) -> Vec<String> {
        self.heap.out.lines().map(str::to_string).collect()
    }
}

const PLAYER: &str = "\
@script
class Player:
    \"A player.\"
    var hp: int = 10
    var t := 0.0
    speed: float = 2.0
    name: str = \"p\"
    var items: List = []
    var untyped

    func ready(e: Entity):
        print(\"ready\")
        self.hp += 5
        self.items.push(self.hp)

    func update(e: Entity, dt: float):
        self.t += dt * self.speed
        self.bump()
        print(f(self.t, self.hp, len(self.items)))

    func bump():
        self.hp += 1

func f(t: float, hp: int, n: int):
    return str(t) + \" \" + str(hp) + \" \" + str(n)
";

#[test]
fn state_zero_creates_and_runs_ready_then_update_persists() {
    let mut r = rig(PLAYER);
    let s0 = r.step("Player", 7, 0.5, 0);
    assert_ne!(s0, 0, "the instance handle is the state");
    assert_eq!(r.lines(), ["ready"], "state 0 runs ready, not update");
    let s1 = r.step("Player", 7, 0.5, s0);
    assert_eq!(s1, s0, "the handle stays the same");
    let s2 = r.step("Player", 7, 0.25, s1);
    assert_eq!(s2, s0);
    assert_eq!(r.lines(), ["ready", "1.0 16 1", "1.5 17 1"]);
}

#[test]
fn instances_are_independent() {
    let mut r = rig(PLAYER);
    let a = r.step("Player", 1, 0.5, 0);
    let b = r.step("Player", 2, 0.5, 0);
    assert_ne!(a, b);
    r.step("Player", 1, 1.0, a);
    r.step("Player", 1, 1.0, a);
    r.step("Player", 2, 1.0, b);
    assert_eq!(r.lines(), ["ready", "ready", "2.0 16 1", "4.0 17 1", "2.0 16 1"]);
}

#[test]
fn update_only_and_ready_only_and_empty_classes() {
    let mut r =
        rig("@script\nclass U:\n    var n = 0\n    func update(e: Entity, dt: float):\n        self.n += 1\n        print(self.n)\n");
    let s = r.step("U", 1, 0.1, 0);
    assert!(r.lines().is_empty(), "no ready: nothing runs on creation");
    r.step("U", 1, 0.1, s);
    r.step("U", 1, 0.1, s);
    assert_eq!(r.lines(), ["1", "2"]);

    let mut r = rig("@script\nclass R:\n    func ready(e: Entity):\n        print(\"r\")\n");
    let s = r.step("R", 1, 0.1, 0);
    r.step("R", 1, 0.1, s);
    assert_eq!(r.lines(), ["r"]);

    let mut r = rig("@script\nclass E:\n    pass\n");
    let s = r.step("E", 1, 0.1, 0);
    assert_eq!(r.step("E", 1, 0.1, s), s);
}

#[test]
fn entity_and_module_state() {
    let src = "\
var total = 0
@script
class Counter:
    var last: Entity
    func ready(e: Entity):
        self.last = e
        total += 1
    func update(e: Entity, dt: float):
        total += 10
        print(self.last == e)
        print(total)
";
    let mut r = rig(src);
    r.call_init();
    let s = r.step("Counter", 5, 0.1, 0);
    r.step("Counter", 5, 0.1, s);
    assert_eq!(r.lines(), ["true", "11"]);
}

#[test]
fn survives_a_garbage_collection_between_frames() {
    // the handle is only in the caller's state; the object keeps its data across calls
    let src = "\
@script
class G:
    var xs: List = []
    func update(e: Entity, dt: float):
        self.xs.push(len(self.xs))
        gc_collect()
        print(self.xs)
";
    let mut r = rig(src);
    let s = r.step("G", 1, 0.1, 0);
    r.step("G", 1, 0.1, s);
    r.step("G", 1, 0.1, s);
    assert_eq!(r.lines(), ["[0]", "[0, 1]"]);
}

#[test]
fn a_script_class_adds_one_export_and_roots() {
    let (_reg, ix) = common::api();
    let c = buke::compile(PLAYER, "test.buke", &ix).unwrap();
    let names: Vec<String> = c.module.data().exports.iter().map(|e| e.name.clone()).collect();
    assert!(names.iter().any(|i| i == "Player") && names.iter().any(|i| i == "init"), "{names:?}");
}

fn diag(src: &str) -> String {
    common::compile_err(src)
}

#[test]
fn bad_classes_are_diagnosed() {
    assert!(diag("@component\nclass P:\n    x: int\n").contains("`@component` can only be used in a mod"));
    assert!(diag("@event\nclass P:\n    x: int\n").contains("`@event` can only be used in a mod"));
    assert!(diag("@provide\nfunc f():\n    pass\n").contains("`@provide` can only be used in a mod"));
    let (_reg, ix) = common::api();
    assert!(buke::compile("class P:\n    var a = 1\n", "test.buke", &ix).is_ok());
    assert!(buke::compile("@script\nclass P:\n    var v := Vec2(0.0, 0.0)\n", "test.buke", &ix).is_ok());
    assert!(buke::compile("@script\nclass P:\n    v: Vec2\n", "test.buke", &ix).is_ok());
    assert!(diag("@script\nclass P:\n    func update(e: Entity):\n        pass\n").contains("update(e: Entity, dt: float)"));
    assert!(diag("@script\nclass P:\n    func ready(e: int):\n        pass\n").contains("ready(e: Entity)"));
    assert!(diag("@script\nclass P:\n    func ready(e: Entity):\n        self.nope = 1\n").contains("class `P` has no field `nope`"));
    assert!(diag("@script\nclass P:\n    func ready(e: Entity):\n        self.nope()\n").contains("class `P` has no method `nope`"));
    assert!(diag("@script\nclass P:\n    var a = 1\n    var a = 2\n").contains("declared twice"));
    assert!(diag("func P():\n    pass\n@script\nclass P:\n    pass\n").contains("already defined"));
    assert!(diag("@script\nclass init:\n    pass\n").contains("export name"));
    assert!(diag("@script\nclass P(Q):\n    pass\n").contains("inheritance"));
}
