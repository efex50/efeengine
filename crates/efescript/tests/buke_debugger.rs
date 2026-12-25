//! Integration and acceptance tests for the standalone Buke source debugger (P14, design §9).

use std::io::Cursor;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use efescript::debugger::BukeDebugger;
use efescript::prelude::CaptureHost;
use efescript::run_buke::{load_buke_source, run_buke_metered, BukeEnv, BukeRunOptions};
use efevm::api::{ApiIndex, FieldDesc, StructDesc};
use efevm::Prim;

const BIN: &str = env!("CARGO_BIN_EXE_efescript");

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("efescript_buke_dbg_{tag}_{}_{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("create temp dir");
        TempDir(p)
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::write(&p, text).expect("write temp file");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn efescript_cli(args: &[&str], stdin_bytes: &[u8]) -> Output {
    use std::io::Write;
    let mut child =
        Command::new(BIN).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn efescript");
    if let Some(mut sin) = child.stdin.take() {
        sin.write_all(stdin_bytes).expect("write stdin");
    }
    child.wait_with_output().expect("wait efescript")
}

fn sample_api() -> ApiIndex {
    let mut api = ApiIndex::default();
    api.types.push(StructDesc {
        name: "Transform".into(),
        size: 20,
        align: 4,
        fields: vec![
            FieldDesc::new("position", 0, Prim::F32, 3),
            FieldDesc::new("scale", 12, Prim::F32, 1),
            FieldDesc::new("flags", 16, Prim::U32, 1),
        ],
        doc: String::new(),
        owner: "engine".into(),
        component: Some(1),
        readonly: false,
    });
    api
}

type CapHost = std::rc::Rc<std::cell::RefCell<CaptureHost>>;

fn start_dbg(src: &str, file: &str, api: Option<&ApiIndex>, opts: &BukeRunOptions) -> (BukeDebugger<CapHost>, BukeEnv<CapHost>, CapHost) {
    let prog = load_buke_source(src, file, api).unwrap_or_else(|e| panic!("compile failed:\n{e}\n{src}"));
    let cap = CaptureHost::shared();
    let mut env = BukeEnv::new(cap.clone(), &opts.limits);
    let dbg = BukeDebugger::new(prog, &mut env, opts).unwrap_or_else(|o| panic!("debugger init failed: {o:?}"));
    (dbg, env, cap)
}

fn run_ref(src: &str, file: &str, api: Option<&ApiIndex>, opts: &BukeRunOptions) -> (efescript::run_v2::Outcome, u64, String) {
    let prog = load_buke_source(src, file, api).unwrap_or_else(|e| panic!("compile failed:\n{e}\n{src}"));
    let cap = CaptureHost::shared();
    let mut env = BukeEnv::new(cap.clone(), &opts.limits);
    let (outcome, used) = run_buke_metered(&prog, &mut env, opts);
    let out = cap.borrow().out_string();
    (outcome, used, out)
}

fn cmd(
    dbg: &mut BukeDebugger<std::rc::Rc<std::cell::RefCell<CaptureHost>>>,
    env: &mut BukeEnv<std::rc::Rc<std::cell::RefCell<CaptureHost>>>,
    line: &str,
) -> (bool, String) {
    let mut out = Vec::new();
    let cont = dbg.command(line, env, &mut out).expect("command io");
    (cont, String::from_utf8_lossy(&out).into_owned())
}

#[test]
fn debug_break_step_next_finish() {
    let src = "\
func leaf(a: int) -> int:
    var b: int = a + 10
    return b

func middle(x: int) -> int:
    var y: int = leaf(x)
    var z: int = y * 2
    return z

func main() -> int:
    var res: int = middle(5)
    print(res)
    return 0
";
    let opts = BukeRunOptions::default();
    let (mut dbg, mut env, cap) = start_dbg(src, "prog.buke", None, &opts);

    // Non-executable lines are rejected.
    let (_, bad_blank) = cmd(&mut dbg, &mut env, "break 4");
    assert!(bad_blank.contains("not an executable statement"), "{bad_blank}");
    let (_, bad_header) = cmd(&mut dbg, &mut env, "break 1");
    assert!(bad_header.contains("not an executable statement"), "{bad_header}");
    let (_, bad_zero) = cmd(&mut dbg, &mut env, "break 0");
    assert!(bad_zero.contains("line number must be >= 1"), "{bad_zero}");
    let (_, bad_file) = cmd(&mut dbg, &mut env, "break missing.buke:2");
    assert!(bad_file.contains("unknown source file"), "{bad_file}");
    let (_, bad_oob) = cmd(&mut dbg, &mut env, "break 999");
    assert!(bad_oob.contains("not an executable statement"), "{bad_oob}");

    // `break file:line` works with tail match too.
    let (_, bp1) = cmd(&mut dbg, &mut env, "break prog.buke:11");
    assert!(bp1.contains("breakpoint 1 at main (prog.buke:11)"), "{bp1}");
    let (_, bp2) = cmd(&mut dbg, &mut env, "break 2");
    assert!(bp2.contains("breakpoint 2 at leaf (prog.buke:2)"), "{bp2}");

    // `continue` runs to main:11 (skipping synthetic $main/$init).
    let (cont, s) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont);
    assert!(s.contains("breakpoint hit") && s.contains("main at prog.buke:11"), "{s}");

    // Default `bt` hides synthetic `$main`/`$init`; `bt all` exposes them.
    let (_, bt) = cmd(&mut dbg, &mut env, "bt");
    assert!(bt.contains("#0  main at prog.buke:11"), "{bt}");
    assert!(!bt.contains("$main") && !bt.contains("$init"), "synthetic frames must be hidden:\n{bt}");
    let (_, bt_all) = cmd(&mut dbg, &mut env, "bt all");
    assert!(bt_all.contains("[synthetic]") && bt_all.contains("$main"), "{bt_all}");

    // `step` enters `middle`.
    let (cont, s) = cmd(&mut dbg, &mut env, "step");
    assert!(cont);
    assert!(s.contains("middle at prog.buke:6"), "{s}");

    // `next` steps over `leaf(x)` without stopping unless breakpoint 2 is deleted first.
    let (_, del) = cmd(&mut dbg, &mut env, "delete 2");
    assert!(del.contains("deleted breakpoint 2"), "{del}");
    let (cont, s) = cmd(&mut dbg, &mut env, "next");
    assert!(cont);
    assert!(s.contains("middle at prog.buke:7"), "next should land on line 7:\n{s}");

    // Re-add breakpoint inside `leaf` and check `frame N` + `finish`.
    let (_, _) = cmd(&mut dbg, &mut env, "break 2");
    let (_, _) = cmd(&mut dbg, &mut env, "delete 1");
    // Restart fresh to test `step` into `leaf` and `finish` from selected frame 1 (`middle`).
    let (mut dbg2, mut env2, cap2) = start_dbg(src, "prog.buke", None, &opts);
    let _ = cmd(&mut dbg2, &mut env2, "break 2");
    let (cont, s) = cmd(&mut dbg2, &mut env2, "continue");
    assert!(cont && s.contains("leaf at prog.buke:2"), "{s}");
    let (_, bt2) = cmd(&mut dbg2, &mut env2, "bt");
    assert!(
        bt2.contains("#0  leaf at prog.buke:2") && bt2.contains("#1  middle at prog.buke:6") && bt2.contains("#2  main at prog.buke:11"),
        "caller positions must use call site lines:\n{bt2}"
    );
    // Select frame 1 (`middle`), verify caller local `x = 5`, then `finish` `middle` straight back to `main`.
    let (_, fr) = cmd(&mut dbg2, &mut env2, "frame 1");
    assert!(fr.contains("middle at prog.buke:6"), "{fr}");
    let (_, px) = cmd(&mut dbg2, &mut env2, "print x");
    assert!(px.contains("int: 5"), "{px}");
    let (cont, fin) = cmd(&mut dbg2, &mut env2, "finish");
    assert!(cont);
    assert!(fin.contains("main at prog.buke:11"), "finish on caller frame should return to main:\n{fin}");
    let (cont, done) = cmd(&mut dbg2, &mut env2, "continue");
    assert!(!cont && done.contains("program finished: 0"), "{done}");
    assert_eq!(cap2.borrow().out_string(), "30\n");

    // `continue` executes current instruction before re-testing breakpoint (loop test).
    let loop_src = "\
func main() -> int:
    var i: int = 0
    while i < 3:
        i += 1
    print(i)
    return 0
";
    let (mut ldbg, mut lenv, lcap) = start_dbg(loop_src, "loop.buke", None, &opts);
    let _ = cmd(&mut ldbg, &mut lenv, "break 4");
    for expected in [0, 1, 2] {
        let (cont, hit) = cmd(&mut ldbg, &mut lenv, "continue");
        assert!(cont && hit.contains("breakpoint hit") && hit.contains("loop.buke:4"), "iter {expected}:\n{hit}");
        let (_, pi) = cmd(&mut ldbg, &mut lenv, "print i");
        assert!(pi.contains(&format!("int: {expected}")), "iter {expected}: {pi}");
    }
    let (cont, done) = cmd(&mut ldbg, &mut lenv, "continue");
    assert!(!cont && done.contains("program finished: 0"), "{done}");
    assert_eq!(lcap.borrow().out_string(), "3\n");

    // Also finish first debugger run cleanly and verify `list`, `where`, `regs`, `stepi`, `help`, `quit`.
    let (_, lst) = cmd(&mut dbg, &mut env, "list");
    assert!(lst.contains(">    7 |"), "{lst}");
    let (_, wh) = cmd(&mut dbg, &mut env, "where");
    assert!(wh.contains("middle at prog.buke:7"), "{wh}");
    let (_, rg) = cmd(&mut dbg, &mut env, "regs");
    assert!(rg.contains("r0"), "{rg}");
    let (cont, si) = cmd(&mut dbg, &mut env, "stepi");
    assert!(cont && !si.is_empty(), "{si}");
    let (_, h) = cmd(&mut dbg, &mut env, "help");
    assert!(h.contains("buke_inspect") && h.contains("tasks") && h.contains("finish"), "{h}");
    let (cont, _) = cmd(&mut dbg, &mut env, "continue");
    assert!(!cont);
    assert_eq!(cap.borrow().out_string(), "30\n");

    // Prelude frames are hidden by default in `bt` and shown in `bt all`.
    let prelude_src = "\
func main() -> int:
    var xs := [3, 1, 2]
    var ys := sorted(xs, key = fn(v: int) -> int: -v)
    print(ys[0])
    return 0
";
    let (mut pdbg, mut penv, pcap) = start_dbg(prelude_src, "prelude.buke", None, &opts);
    // Line 3 contains both `main` and the `key` lambda — verify multiple executable functions on one line!
    let (_, bp_multi) = cmd(&mut pdbg, &mut penv, "break 3");
    assert!(bp_multi.contains(','), "line 3 should bind both main and key lambda:\n{bp_multi}");
    let (cont, _) = cmd(&mut pdbg, &mut penv, "continue");
    assert!(cont); // stops in main at line 3
    let (cont, hit_lam) = cmd(&mut pdbg, &mut penv, "continue");
    assert!(cont && hit_lam.contains("breakpoint hit"), "{hit_lam}");
    let (_, bt_user) = cmd(&mut pdbg, &mut penv, "bt");
    assert!(
        !bt_user.contains("sorted") && !bt_user.contains("$init") && !bt_user.contains("$main"),
        "prelude/synthetic must be hidden:\n{bt_user}"
    );
    let (_, bt_full) = cmd(&mut pdbg, &mut penv, "bt all");
    assert!(bt_full.contains("[synthetic]"), "{bt_full}");
    let (cont, _) = cmd(&mut pdbg, &mut penv, "quit");
    assert!(!cont);
    assert_eq!(pcap.borrow().out_string(), "");
}

#[test]
fn debug_shadowed_locals() {
    let src = "\
func demo(x: int) -> int:
    var outer_only: int = 100
    if x > 0:
        var x: str = \"inner\"
        print(x)
        var scoped: int = 99
        print(scoped)
    return x + outer_only

func main() -> int:
    print(demo(7))
    return 0
";
    let opts = BukeRunOptions::default();
    let (mut dbg, mut env, cap) = start_dbg(src, "shadow.buke", None, &opts);

    let _ = cmd(&mut dbg, &mut env, "break 2");
    let _ = cmd(&mut dbg, &mut env, "break 5");
    let _ = cmd(&mut dbg, &mut env, "break 8");

    // Before inner scope: `x` is int 7; `scoped` is unavailable.
    let (cont, _) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont);
    let (_, p1) = cmd(&mut dbg, &mut env, "print x");
    assert!(p1.contains("int: 7"), "before shadow: {p1}");
    let (_, unavail_before) = cmd(&mut dbg, &mut env, "print scoped");
    assert!(unavail_before.contains("<unavailable:"), "scoped before entry: {unavail_before}");
    let (_, missing) = cmd(&mut dbg, &mut env, "print does_not_exist");
    assert!(missing.contains("no variable"), "{missing}");

    // Inside inner scope: `x` is str 'inner'.
    let (cont, _) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont);
    let (_, loc) = cmd(&mut dbg, &mut env, "locals");
    assert!(loc.contains("x: str: 'inner'"), "inside shadow locals:\n{loc}");
    assert!(loc.contains("outer_only: int: 100"), "outer_only still live:\n{loc}");
    let (_, p2) = cmd(&mut dbg, &mut env, "print x");
    assert!(p2.contains("str: 'inner'"), "inside shadow print: {p2}");

    // After inner scope: `x` reverts to int 7, `scoped` is unavailable again.
    let (cont, _) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont);
    let (_, p3) = cmd(&mut dbg, &mut env, "print x");
    assert!(p3.contains("int: 7"), "after shadow: {p3}");
    let (_, unavail_after) = cmd(&mut dbg, &mut env, "print scoped");
    assert!(unavail_after.contains("<unavailable:"), "scoped after exit: {unavail_after}");

    let (cont, done) = cmd(&mut dbg, &mut env, "continue");
    assert!(!cont && done.contains("program finished: 0"), "{done}");
    assert_eq!(cap.borrow().out_string(), "inner\n99\n107\n");

    // Local shadowing a module global must resolve back to the global outside the inner scope.
    let gsrc = "\
var g: int = 123
func check(flag: bool):
    if flag:
        var g: str = \"local\"
        print(g)
    print(g)
func main() -> int:
    check(true)
    return 0
";
    let (mut gdbg, mut genv, gcap) = start_dbg(gsrc, "gshadow.buke", None, &opts);
    let _ = cmd(&mut gdbg, &mut genv, "break 5");
    let _ = cmd(&mut gdbg, &mut genv, "break 6");
    let (cont, _) = cmd(&mut gdbg, &mut genv, "continue");
    assert!(cont);
    let (_, inner_g) = cmd(&mut gdbg, &mut genv, "print g");
    assert!(inner_g.contains("str: 'local'"), "{inner_g}");
    let (cont, _) = cmd(&mut gdbg, &mut genv, "continue");
    assert!(cont);
    let (_, outer_g) = cmd(&mut gdbg, &mut genv, "print g");
    assert!(outer_g.contains("int: 123"), "expected global after inner scope ended: {outer_g}");
    let (cont, _) = cmd(&mut gdbg, &mut genv, "continue");
    assert!(!cont);
    assert_eq!(gcap.borrow().out_string(), "local\n123\n");
}

#[test]
fn debug_optional_struct() {
    use efescript::debugger::inspect::{
        format_inspected_tree, format_inspected_value, inspect_frame_locals, lookup_path_in_frame, LookupResult,
    };
    use efevm::api::{ApiType, HostFn, HostRegistry};
    use efevm::{HostOk, Instance, Limits};

    let api = sample_api();
    let src = "\
class Base:
    var base_id: int = 42

class Child(Base):
    var label: str = \"node\"
    func describe() -> str:
        return self.label

func inspect_here(t: Transform, v: Vec3, obj: Child, items: List[Any], d: Dict[str, Any]):
    var count: int = 1
    var inc := fn(step: int) -> int:
        count += step
        return count
    var bound := obj.describe
    var got := inc(4)
    print(got)

func main() -> int:
    var full_t: Transform
    full_t.position = Vec3(1.5, 2.5, 3.5)
    full_t.scale = 4.0
    full_t.flags = 9
    var v: Vec3 = Vec3(7.0, 8.0, 9.0)
    var obj := Child()
    var cyc: List[Any] = []
    cyc.push(cyc)
    var d: Dict[str, Any] = {\"k\": v}
    inspect_here(full_t, v, obj, cyc, d)
    return 0
";
    let opts = BukeRunOptions::default();
    let (mut dbg, mut env, cap) = start_dbg(src, "opt.buke", Some(&api), &opts);
    let _ = cmd(&mut dbg, &mut env, "break 16");
    let (cont, hit) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont && hit.contains("opt.buke:16"), "{hit}");

    // Non-optional struct and nested field path.
    let (_, pt) = cmd(&mut dbg, &mut env, "buke_inspect t");
    assert!(pt.contains("Transform") && pt.contains("position") && pt.contains("1.5"), "{pt}");
    let (_, p_pos) = cmd(&mut dbg, &mut env, "buke_inspect t.position");
    assert!(p_pos.contains("Vec3(1.5, 2.5, 3.5)"), "{p_pos}");

    // Vector.
    let (_, pv) = cmd(&mut dbg, &mut env, "buke_inspect v");
    assert!(pv.contains("Vec3(7, 8, 9)") || pv.contains("Vec3(7.0, 8.0, 9.0)"), "{pv}");

    // Class instance with inherited field and bound method receiver.
    let (_, po) = cmd(&mut dbg, &mut env, "buke_inspect obj");
    assert!(po.contains("Child") && po.contains("base_id") && po.contains("42") && po.contains("label"), "{po}");
    let (_, pb) = cmd(&mut dbg, &mut env, "buke_inspect bound");
    assert!(pb.contains("BoundMethod") && pb.contains("receiver") && pb.contains("Child"), "{pb}");

    // Captured cell variable (`count` was mutated by `inc(4)` from 1 to 5).
    let (_, pc) = cmd(&mut dbg, &mut env, "buke_inspect count");
    assert!(pc.contains("Cell") && pc.contains("5"), "{pc}");
    let (_, pinc) = cmd(&mut dbg, &mut env, "buke_inspect inc");
    assert!(pinc.contains("Callable") && pinc.contains("capture[0]") && pinc.contains("5"), "{pinc}");

    // Cycle detection on self-referential list.
    let (_, pcyc) = cmd(&mut dbg, &mut env, "buke_inspect items");
    assert!(pcyc.contains("<cycle"), "cycle must be detected:\n{pcyc}");

    // Nested dict lookup.
    let (_, pd) = cmd(&mut dbg, &mut env, "buke_inspect d[\"k\"]");
    assert!(pd.contains("Vec3("), "{pd}");

    // Optional struct (`engine.world.get` produces `Type::OptStruct` with a real flag register).
    struct OptHost {
        present: bool,
        heap: buke_rt::BukeHeap,
        meta: std::sync::Arc<buke::metadata::RuntimeMeta>,
        roots: std::sync::Arc<buke::abi::RootMaps>,
    }
    impl buke_rt::BukeHost for OptHost {
        fn buke_heap(&mut self) -> Result<&mut buke_rt::BukeHeap, efevm::Trap> {
            Ok(&mut self.heap)
        }
        fn buke_heap_ref(&self) -> Option<&buke_rt::BukeHeap> {
            Some(&self.heap)
        }
        fn buke_roots(&self) -> Option<std::sync::Arc<buke::abi::RootMaps>> {
            Some(self.roots.clone())
        }
        fn buke_meta(&self) -> Option<std::sync::Arc<buke::metadata::RuntimeMeta>> {
            Some(self.meta.clone())
        }
    }
    let mut reg: HostRegistry<OptHost> = HostRegistry::new();
    reg.set_game("opt-test");
    buke_rt::register(&mut reg).expect("register buke");
    reg.define_namespace("engine.world", 1, "world", "World").expect("ns");
    reg.register(
        HostFn::new("engine.world", "get")
            .doc("Mock world.get.")
            .param("entity", ApiType::Entity)
            .param("comp", ApiType::I32)
            .param("out", ApiType::I64)
            .result("found", ApiType::I32),
        |caller, args, res| {
            let out = args.i64(2)?.cast_unsigned();
            if caller.host().present {
                let mut bytes = [0u8; 20];
                bytes[0..4].copy_from_slice(&1.5f32.to_le_bytes());
                bytes[4..8].copy_from_slice(&2.5f32.to_le_bytes());
                bytes[8..12].copy_from_slice(&3.5f32.to_le_bytes());
                bytes[12..16].copy_from_slice(&4.0f32.to_le_bytes());
                bytes[16..20].copy_from_slice(&9u32.to_le_bytes());
                caller.memory_mut().write(out, &bytes)?;
                res.set_i32(0, 0)?;
            } else {
                res.set_i32(0, 1)?;
            }
            Ok(HostOk::Continue)
        },
    )
    .expect("register world.get");
    let mut world_api = reg.index();
    world_api.types.extend(sample_api().types);
    let opt_src = "\
from engine import world, Transform
func check(e: Entity) -> int:
    var opt := world.get(e, Transform)
    if opt != null:
        return 1
    return 0
";
    let compiled = buke::compile(opt_src, "opt_world.buke", &world_api).expect("compile opt_world");
    let imports = reg.imports();
    let check_fn = compiled.debug.functions.iter().find(|f| f.name == "check").expect("check fn");
    let stop_pc = check_fn.stmts.iter().find(|s| s.line == 4).expect("stmt line 4").pc;
    for present in [false, true] {
        let mut inst = Instance::new(&compiled.module, &imports, Limits::default()).expect("inst");
        let mut host = OptHost {
            present,
            heap: buke_rt::BukeHeap::new(buke_rt::BukeQuota::default()),
            meta: compiled.metadata.clone(),
            roots: std::sync::Arc::new(compiled.roots.clone()),
        };
        let ent = host.heap.box_entity(1).expect("box entity");
        let fib = inst.spawn_func(check_fn.func, &[ent]).expect("spawn check");
        loop {
            if inst.fiber_location(fib) == Some((check_fn.func, stop_pc)) {
                break;
            }
            let (exit, _) = inst.step_units(fib, &mut host);
            assert!(matches!(exit, efevm::Exit::OutOfBudget), "unexpected exit {exit:?}");
        }
        let frames = inst.fiber_frames(fib).expect("frames");
        let fv = frames.last().expect("inner frame");
        let locals = inspect_frame_locals(fv, fv.pc, &[], Some(&host.meta), &compiled.debug, Some(&host.heap));
        let (_, opt_val) = locals.iter().find(|(n, _)| n == "opt").expect("opt local");
        let summary = format_inspected_value(opt_val);
        if present {
            assert!(summary.contains("Transform?") && summary.contains("1.5") && summary.contains("flags=9"), "{summary}");
            match lookup_path_in_frame("opt.position", fv, fv.pc, &[], Some(&host.meta), &compiled.debug, Some(&host.heap)) {
                LookupResult::Found(pos) => assert!(format_inspected_tree("opt.position", &pos).contains("Vec3(1.5, 2.5, 3.5)")),
                other => panic!(
                    "expected opt.position found, got {}",
                    match other {
                        LookupResult::Unavailable(u) => u.text,
                        _ => "not found".into(),
                    }
                ),
            }
        } else {
            assert_eq!(summary, "Transform?: null", "absent optional struct must print null: {summary}");
        }
    }

    // Inspection bounds: wide list (>64 children) and deep list (>depth 4) stay bounded to 16 KiB.
    let big_src = "\
func main() -> int:
    var wide: List[int] = []
    var i: int = 0
    while i < 100:
        wide.push(i)
        i += 1
    var deep: List[Any] = [1]
    var j: int = 0
    while j < 8:
        deep = [deep]
        j += 1
    print(len(wide))
    return 0
";
    let (mut bdbg, mut benv, _) = start_dbg(big_src, "big.buke", None, &opts);
    let _ = cmd(&mut bdbg, &mut benv, "break 12");
    let (cont, _) = cmd(&mut bdbg, &mut benv, "continue");
    assert!(cont);
    let (_, wide_out) = cmd(&mut bdbg, &mut benv, "buke_inspect wide");
    assert!(wide_out.len() <= buke_rt::MAX_INSPECT_BYTES + 1, "exceeded 16 KiB: {}", wide_out.len());
    assert!(wide_out.contains("more omitted") || wide_out.contains("children truncated"), "{wide_out}");
    let (_, deep_out) = cmd(&mut bdbg, &mut benv, "buke_inspect deep");
    assert!(deep_out.len() <= buke_rt::MAX_INSPECT_BYTES + 1, "exceeded 16 KiB: {}", deep_out.len());
    assert!(deep_out.contains("depth limit") || deep_out.contains("more omitted"), "{deep_out}");

    let (cont, done) = cmd(&mut dbg, &mut env, "continue");
    assert!(!cont && done.contains("program finished: 0"), "{done}");
    assert_eq!(cap.borrow().out_string(), "5\n");
}

#[test]
fn debug_wait_gc() {
    let src = "\
from std import time

func worker(tag: str):
    var held := [tag, \"keep-me\", [1, 2, 3]]
    await time.sleep(0.0)
    gc_collect()
    var junk := [\"a\", \"b\", \"c\"]
    print(held[0] + \":\" + held[1])

func main() -> int:
    var root := [\"main-keep\"]
    spawn_task(worker, \"w1\")
    spawn_task(worker, \"w2\")
    await time.sleep(0.0)
    gc_collect()
    await next_frame()
    await next_frame()
    print(root[0])
    return 0
";
    let opts = BukeRunOptions::default();
    let (ref_out, ref_used, ref_stdout) = run_ref(src, "wait_gc.buke", None, &opts);
    assert_eq!(ref_out.exit_code, 0, "err={:?}", ref_out.error);

    let (mut dbg, mut env, cap) = start_dbg(src, "wait_gc.buke", None, &opts);
    // Break in `worker` right after `await` and in `main` right after `gc_collect()`.
    let _ = cmd(&mut dbg, &mut env, "break 6");
    let _ = cmd(&mut dbg, &mut env, "break 16");

    // First breakpoint hit is line 16 in `main` (tick 1 resumes seq 0 ahead of seq 1/2).
    let (cont, hit_main) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont && hit_main.contains("wait_gc.buke:16"), "{hit_main}");
    let (_, tlist_main) = cmd(&mut dbg, &mut env, "tasks");
    assert!(
        tlist_main.contains("active") && tlist_main.contains("(+2 queued spawn(s) not yet started)"),
        "expected active main + 2 queued spawns at line 16:\n{tlist_main}"
    );

    // Next breakpoint hit is line 6 in `worker` (while `main` is waiting on its second `next_frame()`).
    let (cont, hit) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont && hit.contains("wait_gc.buke:6"), "{hit}");

    // `tasks` lists active, ready and waiting tasks.
    let (_, tlist) = cmd(&mut dbg, &mut env, "tasks");
    assert!(tlist.contains("active") && tlist.contains("waiting"), "expected active + waiting tasks:\n{tlist}");

    // Inspection pauses must NOT trigger collection.
    let before_gc = env.heap().map_or(0, |h| h.stats().collections);
    let _ = cmd(&mut dbg, &mut env, "locals");
    let _ = cmd(&mut dbg, &mut env, "buke_inspect held");
    let _ = cmd(&mut dbg, &mut env, "bt");
    // Select waiting task #0 (`main`) and inspect its rooted local `root`.
    let (_, sel0) = cmd(&mut dbg, &mut env, "task 0");
    assert!(sel0.contains("main"), "{sel0}");
    let (_, proot) = cmd(&mut dbg, &mut env, "buke_inspect root");
    assert!(proot.contains("main-keep"), "waiting task local must stay rooted:\n{proot}");
    let after_gc = env.heap().map_or(0, |h| h.stats().collections);
    assert_eq!(before_gc, after_gc, "inspection pauses must never collect");

    // Attempting `finish` on suspended task 0 is rejected cleanly.
    let (cont, fin_err) = cmd(&mut dbg, &mut env, "finish");
    assert!(cont && fin_err.contains("suspended"), "{fin_err}");

    // `step` across `gc_collect()` on line 6 treats the GC yield transparently and lands on line 7.
    let (cont, stepped) = cmd(&mut dbg, &mut env, "step");
    assert!(
        cont && stepped.contains("resuming active task") && stepped.contains("wait_gc.buke:7"),
        "GC yield must be transparent:\n{stepped}"
    );
    let gc_after_step = env.heap().map_or(0, |h| h.stats().collections);
    assert!(gc_after_step > before_gc, "gc_collect should have run during step");

    // Continue through the second worker's breakpoint on line 6 to completion and confirm exact parity with `run`.
    let (cont, hit_w2) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont && hit_w2.contains("wait_gc.buke:6"), "{hit_w2}");
    let (cont, done) = cmd(&mut dbg, &mut env, "continue");
    assert!(!cont && done.contains("program finished: 0"), "{done}");

    assert_eq!(cap.borrow().out_string(), ref_stdout);
    assert_eq!(dbg.used_budget(), ref_used, "budget must match run exactly");
    assert_eq!(dbg.outcome().map(|o| o.exit_code), Some(0));
}

#[test]
fn debug_budget_exhaustion() {
    let src = "\
func main() -> int:
    var i: int = 0
    while i < 1000:
        i += 1
    return 0
";
    // Budget 0 stops immediately without running any instructions.
    let mut zero_opts = BukeRunOptions::default();
    zero_opts.limits.budget = 0;
    let (mut dbg0, mut env0, _) = start_dbg(src, "zero.buke", None, &zero_opts);
    let (cont, out0) = cmd(&mut dbg0, &mut env0, "continue");
    assert!(!cont && out0.contains("budget exhausted"), "{out0}");
    assert_eq!(dbg0.used_budget(), 0);
    assert_eq!(dbg0.outcome().map(|o| o.exit_code), Some(3));

    // Tiny budget stops mid-loop with exit code 3 (even with a breakpoint on the loop body).
    let mut tight_opts = BukeRunOptions::default();
    tight_opts.limits.budget = 40;
    let (mut dbg, mut env, _) = start_dbg(src, "tight.buke", None, &tight_opts);
    let _ = cmd(&mut dbg, &mut env, "break 4");
    let out = loop {
        let (cont, msg) = cmd(&mut dbg, &mut env, "continue");
        if !cont {
            break msg;
        }
        assert!(msg.contains("breakpoint hit"), "{msg}");
    };
    assert!(out.contains("budget exhausted (40)"), "{out}");
    assert!(dbg.used_budget() <= 40);
    assert_eq!(dbg.outcome().map(|o| o.exit_code), Some(3));

    // Budget shared across spawned tasks also stops with exit code 3.
    let task_src = "\
from std import time
func spin():
    var j: int = 0
    while j < 1000:
        j += 1
func main() -> int:
    spawn_task(spin)
    await time.sleep(0.0)
    return 0
";
    let mut t_opts = BukeRunOptions::default();
    t_opts.limits.budget = 80;
    let (mut tdbg, mut tenv, _) = start_dbg(task_src, "t_budget.buke", None, &t_opts);
    let (cont, tout) = cmd(&mut tdbg, &mut tenv, "continue");
    assert!(!cont && tout.contains("budget exhausted (80)"), "{tout}");
    assert_eq!(tdbg.outcome().map(|o| o.exit_code), Some(3));

    // CLI exits 3 on exhausted budget.
    let dir = TempDir::new("budget");
    let f = dir.write("tight.buke", src);
    let o = efescript_cli(&["debug", f.to_str().unwrap(), "--budget", "30"], b"continue\n");
    assert_eq!(o.status.code(), Some(3), "stderr={}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stderr).contains("budget exhausted"));
}

#[test]
fn debug_parity_breakpoints_every_line() {
    let api = sample_api();
    let programs: &[(&str, &str, Option<&ApiIndex>)] = &[
        (
            "arith.buke",
            "func add(a: int, b: int) -> int:\n    var s: int = a + b\n    return s\nfunc main() -> int:\n    var total: int = 0\n    for i in 0..4:\n        total = add(total, i)\n    print(total)\n    return 0\n",
            None,
        ),
        (
            "classes_closures.buke",
            "class Counter:\n    var n: int = 0\n    func bump(d: int) -> int:\n        self.n += d\n        return self.n\nfunc main() -> int:\n    var c := Counter()\n    var f := fn(x: int) -> int:\n        return c.bump(x)\n    print(f(2))\n    print(f(5))\n    return 0\n",
            None,
        ),
        (
            "structs.buke",
            "func main() -> int:\n    var t: Transform\n    t.position = Vec3(1.0, 2.0, 3.0)\n    t.scale = 2.0\n    var p: Vec3 = t.position\n    print(p.x + p.y + p.z + t.scale)\n    return 0\n",
            Some(&api),
        ),
        (
            "tasks_gc.buke",
            "from std import time\nfunc job(n: int):\n    var xs := [n, n + 1]\n    await time.sleep(0.0)\n    gc_collect()\n    print(xs[0] + xs[1])\nfunc main() -> int:\n    spawn_task(job, 1)\n    spawn_task(job, 10)\n    await next_frame()\n    await next_frame()\n    print(\"done\")\n    return 0\n",
            None,
        ),
        (
            "prelude_sort.buke",
            "func main() -> int:\n    var xs := [4, 2, 5, 1, 3]\n    var ys := sorted(xs, key = fn(v: int) -> int: -v)\n    for y in ys:\n        print(y)\n    return 0\n",
            None,
        ),
    ];

    let opts = BukeRunOptions::default();
    for &(name, src, idx) in programs {
        let (ref_out, ref_used, ref_stdout) = run_ref(src, name, idx, &opts);
        assert_eq!(ref_out.exit_code, 0, "{name}: err={:?}", ref_out.error);

        let (mut dbg, mut env, cap) = start_dbg(src, name, idx, &opts);
        // Set a breakpoint on every executable line in the program.
        let mut bp_lines: Vec<u32> =
            dbg.loaded().compiled.debug.functions.iter().filter(|f| !f.synthetic).flat_map(|f| f.stmts.iter().map(|s| s.line)).collect();
        bp_lines.sort_unstable();
        bp_lines.dedup();
        assert!(!bp_lines.is_empty(), "{name}: expected executable lines");
        for line in bp_lines {
            let (_, msg) = cmd(&mut dbg, &mut env, &format!("break {line}"));
            assert!(msg.starts_with("breakpoint "), "{name} line {line}: {msg}");
        }

        let mut hits = 0usize;
        loop {
            let (cont, out) = cmd(&mut dbg, &mut env, "continue");
            if !cont {
                assert!(out.contains("program finished: 0"), "{name}: {out}");
                break;
            }
            assert!(out.contains("breakpoint hit"), "{name}: {out}");
            // Inspect locals at every stop without altering heap or scheduling.
            let _ = cmd(&mut dbg, &mut env, "locals");
            hits += 1;
            assert!(hits < 500, "{name}: too many hits");
        }
        assert!(hits > 0, "{name}: should have hit breakpoints");
        assert_eq!(cap.borrow().out_string(), ref_stdout, "{name}: stdout diverged");
        assert_eq!(dbg.used_budget(), ref_used, "{name}: used budget diverged");
    }
}

#[test]
fn debug_recursion_next_and_finish() {
    let src = "\
func fib(n: int) -> int:
    if n < 2:
        return n
    var a: int = fib(n - 1)
    var b: int = fib(n - 2)
    return a + b

func main() -> int:
    var r: int = fib(4)
    print(r)
    return 0
";
    let opts = BukeRunOptions::default();
    let (ref_out, ref_used, ref_stdout) = run_ref(src, "fib.buke", None, &opts);
    assert_eq!(ref_out.exit_code, 0);

    let (mut dbg, mut env, cap) = start_dbg(src, "fib.buke", None, &opts);
    let _ = cmd(&mut dbg, &mut env, "break 4");
    let (cont, hit) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont && hit.contains("fib.buke:4"), "{hit}");
    let (_, pn) = cmd(&mut dbg, &mut env, "print n");
    assert!(pn.contains("int: 4"), "{pn}");

    // Delete breakpoint so `next` skips the entire recursive `fib(3)` call tree.
    let _ = cmd(&mut dbg, &mut env, "delete 1");
    let (cont, nxt) = cmd(&mut dbg, &mut env, "next");
    assert!(cont && nxt.contains("fib.buke:5"), "next should land on line 5 in fib(4):\n{nxt}");
    let (_, pa) = cmd(&mut dbg, &mut env, "print a");
    assert!(pa.contains("int: 2"), "fib(3) == 2:\n{pa}");
    let (_, pn2) = cmd(&mut dbg, &mut env, "print n");
    assert!(pn2.contains("int: 4"), "still in fib(4):\n{pn2}");

    // Step into `fib(2)` and test `finish` returns straight to `fib(4)` (not `fib(1)`).
    let (cont, st) = cmd(&mut dbg, &mut env, "step");
    assert!(cont && st.contains("fib.buke:2"), "{st}");
    let (_, pn3) = cmd(&mut dbg, &mut env, "print n");
    assert!(pn3.contains("int: 2"), "{pn3}");
    let (cont, fin) = cmd(&mut dbg, &mut env, "finish");
    assert!(cont && fin.contains("fib.buke:5"), "finish from fib(2) should return to fib(4):\n{fin}");
    let (_, pn4) = cmd(&mut dbg, &mut env, "print n");
    assert!(pn4.contains("int: 4"), "{pn4}");

    let (cont, done) = cmd(&mut dbg, &mut env, "continue");
    assert!(!cont && done.contains("program finished: 0"), "{done}");
    assert_eq!(cap.borrow().out_string(), ref_stdout);
    assert_eq!(dbg.used_budget(), ref_used);
}

#[test]
fn debug_breakpoint_in_lambda_and_task() {
    let src = "\
from std import time

func run_task(base: int):
    var offset: int = 10
    var add := fn(x: int) -> int:
        offset += 1
        return base + offset + x
    await time.sleep(0.0)
    print(add(5))

func main() -> int:
    spawn_task(run_task, 100)
    await next_frame()
    print(\"main-done\")
    return 0
";
    let opts = BukeRunOptions::default();
    let (ref_out, ref_used, ref_stdout) = run_ref(src, "lam_task.buke", None, &opts);
    assert_eq!(ref_out.exit_code, 0, "err={:?}", ref_out.error);

    let (mut dbg, mut env, cap) = start_dbg(src, "lam_task.buke", None, &opts);
    // Line 6 is inside the lambda inside the spawned task; line 8 is in the task after lambda creation.
    let (_, bp_lam) = cmd(&mut dbg, &mut env, "break 6");
    assert!(bp_lam.starts_with("breakpoint "), "{bp_lam}");
    let (_, bp_task) = cmd(&mut dbg, &mut env, "break 8");
    assert!(bp_task.starts_with("breakpoint "), "{bp_task}");

    let (cont, hit1) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont && hit1.contains("lam_task.buke:8"), "{hit1}");
    let (_, tasks_out) = cmd(&mut dbg, &mut env, "tasks");
    assert!(tasks_out.contains("#1") && tasks_out.contains("active"), "{tasks_out}");

    let (cont, hit2) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont && hit2.contains("lam_task.buke:6"), "{hit2}");
    // Inside the lambda, captured variables `base` and `offset` are both readable with live values.
    let (_, pbase) = cmd(&mut dbg, &mut env, "print base");
    assert!(pbase.contains("int: 100"), "captured `base`: {pbase}");
    let (_, poff) = cmd(&mut dbg, &mut env, "print offset");
    assert!(poff.contains("Cell(int: 10)"), "cell capture `offset`: {poff}");
    let (cont, _) = cmd(&mut dbg, &mut env, "step");
    assert!(cont);
    let (_, poff2) = cmd(&mut dbg, &mut env, "print offset");
    assert!(poff2.contains("Cell(int: 11)"), "updated cell capture `offset`: {poff2}");

    let (cont, done) = cmd(&mut dbg, &mut env, "continue");
    assert!(!cont && done.contains("program finished: 0"), "{done}");
    assert_eq!(cap.borrow().out_string(), ref_stdout);
    assert_eq!(dbg.used_budget(), ref_used);
}

#[test]
fn debug_bad_commands_and_huge_lines() {
    let src = "\
import std
func main() -> int:
    var buf := bytes(16)
    var n := std.read_line(buf)
    print(n)
    return 0
";
    let opts = BukeRunOptions::default();
    let (mut dbg, mut env, cap) = start_dbg(src, "bad.buke", None, &opts);

    let huge_with_nl = format!("{}\n", "x".repeat(200_000));
    let mut script = Vec::new();
    script.extend_from_slice(b"nonexistent_cmd\n");
    script.extend_from_slice(b"continue extra\nstep 1\nnext 2\nfinish 3\nstepi 4\nlocals x\ntasks x\nlist x\nwhere x\nregs x\n");
    script.extend_from_slice(b"break\nbreak -5\nbreak 99999999999999999999\nbreak foo:bar\n");
    script.extend_from_slice(b"delete\ndelete abc\ndelete 99\n");
    script.extend_from_slice(b"bt garbage\nframe abc\nframe 999\ntask abc\ntask 999\n");
    script.extend_from_slice(b"print\nbuke_inspect\nbuke_inspect a.b.c.d.e.f.g.h.i.j\n");
    script.extend_from_slice(b"mem\nmem 0\nmem nope 4\nmem 0 nope\nmem 0 999999999999999\nmem 0x99999999 4\n");
    script.extend_from_slice(b"\xff\xfe\n");
    script.extend_from_slice(huge_with_nl.as_bytes());
    script.extend_from_slice(b"continue\n");
    script.extend_from_slice(b"locals\n");

    let mut input = Cursor::new(script);
    let mut out = Vec::new();
    dbg.run_script(&mut env, &mut input, &mut out).expect("run_script must not fail on bad input");
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("unknown command `nonexistent_cmd`"), "{text}");
    assert!(text.contains("invalid UTF-8 command"), "{text}");
    assert!(text.contains("command line too long"), "{text}");
    assert!(text.contains("program finished: 0"), "{text}");
    // Program stdin must remain denied (read_line sees EOF -> -1).
    assert_eq!(cap.borrow().out_string(), "-1\n");

    // Huge line with NO trailing newline also must not panic.
    let (mut dbg2, mut env2, _) = start_dbg(src, "bad2.buke", None, &opts);
    let huge_no_nl = vec![b'a'; 100_000];
    let mut out2 = Vec::new();
    dbg2.run_script(&mut env2, &mut Cursor::new(huge_no_nl), &mut out2).expect("no panic");
    assert!(String::from_utf8_lossy(&out2).contains("command line too long"));

    // CLI rejects --allow-stdin and enforces --fs-root denial and program stdin EOF.
    let dir = TempDir::new("cli");
    let f = dir.write(
        "stdin_fs.buke",
        "import std\nfrom std import fs\nfunc main() -> int:\n    var buf := bytes(16)\n    print(fs.read_file(\"secret.txt\", buf))\n    print(std.read_line(buf))\n    return 0\n",
    );
    let deny = efescript_cli(&["debug", f.to_str().unwrap(), "--allow-stdin"], b"continue\n");
    assert_eq!(deny.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&deny.stderr).contains("--allow-stdin"));

    let ok = efescript_cli(&["debug", f.to_str().unwrap()], b"continue\n");
    assert_eq!(ok.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&ok.stderr));
    let ok_out = String::from_utf8_lossy(&ok.stdout);
    assert!(ok_out.contains("program finished: 0"), "{ok_out}");
    assert!(ok_out.contains("-2\n"), "fs must be denied without --fs-root:\n{ok_out}");
    assert!(ok_out.contains("-1\n"), "stdin must return EOF (-1):\n{ok_out}");
}

#[test]
fn debug_task_exit_and_large_string_cap() {
    // A spawned task calling `std.exit(7)` cancels a sleeping `main` immediately with exact parity.
    let exit_src = "\
from std import time
import std

func stopper():
    std.exit(7)

func main() -> int:
    spawn_task(stopper)
    await time.sleep(10.0)
    print(\"unreachable\")
    return 0
";
    let opts = BukeRunOptions::default();
    let (ref_out, ref_used, ref_stdout) = run_ref(exit_src, "exit_task.buke", None, &opts);
    assert_eq!(ref_out.exit_code, 7);

    let start = std::time::Instant::now();
    let (mut dbg, mut env, cap) = start_dbg(exit_src, "exit_task.buke", None, &opts);
    let _ = cmd(&mut dbg, &mut env, "break 5");
    let (cont, hit) = cmd(&mut dbg, &mut env, "continue");
    assert!(cont && hit.contains("exit_task.buke:5"), "{hit}");
    let (cont, done) = cmd(&mut dbg, &mut env, "continue");
    assert!(!cont && done.contains("program finished: 7"), "{done}");
    assert!(start.elapsed() < std::time::Duration::from_secs(2), "std.exit did not cancel sleeping task");
    assert_eq!(cap.borrow().out_string(), ref_stdout);
    assert_eq!(dbg.used_budget(), ref_used);
    assert_eq!(dbg.outcome().map(|o| o.exit_code), Some(7));

    // CLI exits with the guest's `std.exit` code.
    let dir = TempDir::new("exit_code");
    let f = dir.write("exit7.buke", exit_src);
    let cli = efescript_cli(&["debug", f.to_str().unwrap()], b"continue\n");
    assert_eq!(cli.status.code(), Some(7), "stderr={}", String::from_utf8_lossy(&cli.stderr));

    // Inspecting a 32 KiB string stays strictly bounded to 16 KiB.
    let str_src = "\
func main() -> int:
    var s: str = \"a\"
    var i: int = 0
    while i < 15:
        s = s + s
        i += 1
    print(len(s))
    return 0
";
    let (mut sdbg, mut senv, _) = start_dbg(str_src, "bigstr.buke", None, &opts);
    let _ = cmd(&mut sdbg, &mut senv, "break 7");
    let (cont, _) = cmd(&mut sdbg, &mut senv, "continue");
    assert!(cont);
    let (_, tree) = cmd(&mut sdbg, &mut senv, "buke_inspect s");
    assert!(tree.trim_end_matches('\n').len() <= buke_rt::MAX_INSPECT_BYTES, "exceeded 16 KiB: {}", tree.len());
    assert!(tree.contains("..."), "expected truncation marker on 32 KiB string");
}

#[test]
fn debug_waiting_task_stands_on_its_await() {
    let dir = TempDir::new("waitline");
    let src = "from std import time\nfunc w():\n    print(\"w\")\nfunc main():\n    spawn_task(w)\n    await time.sleep(0.02)\n    print(\"end\")\n";
    let file = dir.write("w.buke", src);
    let o = efescript_cli(&["debug", file.to_str().unwrap()], b"break 3\ncontinue\ntasks\ncontinue\n");
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("w.buke:6:"), "{out}");
    assert!(!out.contains("w.buke:7:"), "{out}");
}
