//! Integration and CLI acceptance tests for the standalone Buke runner (design §7, work package P10).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use efescript::host_std::{FsLimits, MAX_OUTPUT_BYTES, OUTPUT_TRUNCATED};
use efescript::prelude::CaptureHost;
use efescript::run_buke::{load_buke_source, run_buke, BukeEnv, BukeRunOptions};

const BIN: &str = env!("CARGO_BIN_EXE_efescript");
const ROOT: &str = env!("CARGO_MANIFEST_DIR");

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "efescript-buke-p10-{tag}-{}-{}-{nanos}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.0.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(&p, text).expect("write temp file");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn s(p: &Path) -> &str {
    p.to_str().expect("temp path is UTF-8")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn efescript(args: &[&str]) -> Output {
    Command::new(BIN).args(args).current_dir(ROOT).output().expect("spawn efescript")
}

fn efescript_with_stdin(args: &[&str], input: &[u8]) -> Output {
    use std::io::Write;
    let mut child = Command::new(BIN)
        .args(args)
        .current_dir(ROOT)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn efescript");
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input);
    }
    child.wait_with_output().expect("wait efescript")
}

fn run_src(src: &str, opts: &BukeRunOptions) -> (efescript::run_v2::Outcome, String, Option<buke_rt::BukeStats>, bool) {
    let prog = load_buke_source(src, "test.buke", None).expect("compile standalone");
    let cap = CaptureHost::shared();
    let mut env = BukeEnv::new(cap.clone(), &opts.limits);
    let outcome = run_buke(&prog, &mut env, opts);
    let out = cap.borrow().out_string();
    (outcome, out, env.stats(), env.is_output_truncated())
}

#[test]
fn run_buke_main_and_init() {
    let dir = TempDir::new("main-init");

    // Top-level statements run before init(), which runs before main(), all exactly once.
    let f = dir.write(
        "order.buke",
        r#"
var log = []
log.push("top")

func init():
    log.push("init")

func main() -> int:
    log.push("main")
    print(f"{log[0]},{log[1]},{log[2]}")
    return 7
"#,
    );
    let o = efescript(&["run", s(&f)]);
    assert_eq!(o.status.code(), Some(7), "stderr: {}", stderr(&o));
    assert_eq!(stdout(&o), "top,init,main\n");

    // No main: top-level and init() still run once and exit 0.
    let f = dir.write(
        "nomain.buke",
        r#"
print("top")
func init():
    print("init")
"#,
    );
    let o = efescript(&["run", s(&f)]);
    assert_eq!(o.status.code(), Some(0), "stderr: {}", stderr(&o));
    assert_eq!(stdout(&o), "top\ninit\n");

    // Returning null exits 0.
    let f = dir.write(
        "ret_null.buke",
        r#"
func main():
    print("hi")
    return null
"#,
    );
    let o = efescript(&["run", s(&f)]);
    assert_eq!(o.status.code(), Some(0), "stderr: {}", stderr(&o));
    assert_eq!(stdout(&o), "hi\n");

    // std.exit overrides main's return value and stops immediately.
    let f = dir.write(
        "exit_wins.buke",
        r#"
import std
func main() -> int:
    print("before")
    std.exit(19)
    print("after")
    return 3
"#,
    );
    let o = efescript(&["run", s(&f)]);
    assert_eq!(o.status.code(), Some(19), "stderr: {}", stderr(&o));
    assert_eq!(stdout(&o), "before\n");
}

#[test]
fn main_result_and_default_edge_cases() {
    let opts = BukeRunOptions::default();

    // Default arguments (including a large int > 48 bits and a str) work on main.
    let (o, out, _, _) = run_src(
        r#"
func main(a = 3, label = "ok", big = 1099511627776) -> int:
    print(f"{label}:{a}:{big}")
    return a + 2
"#,
        &opts,
    );
    assert_eq!(o.exit_code, 5, "{:?}", o.error);
    assert_eq!(out, "ok:3:1099511627776\n");

    // Boundary i32 values succeed.
    let (o, _, _, _) = run_src("func main() -> int:\n    return 2147483647\n", &opts);
    assert_eq!(o.exit_code, i32::MAX, "{:?}", o.error);
    let (o, _, _, _) = run_src("func main() -> int:\n    return -2147483648\n", &opts);
    assert_eq!(o.exit_code, i32::MIN, "{:?}", o.error);

    // Non-int or out-of-range dynamic returns trap with exit 3.
    for body in [
        "return 2147483648",
        "return -2147483649",
        "return 1125899906842624",
        "return true",
        "return false",
        "return \"0\"",
        "return 0.0",
        "return [0]",
    ] {
        let src = format!("func main():\n    {body}\n");
        let (o, _, _, _) = run_src(&src, &opts);
        assert_eq!(o.exit_code, 3, "body `{body}` should trap, got {:?}", o);
        assert!(o.error.as_deref().unwrap_or("").contains("main must return"), "body `{body}`: {:?}", o.error);
    }

    // Dynamic `null` or `int` works when return type is undeclared.
    let (o, _, _, _) = run_src("func main():\n    if true:\n        return 9\n    return null\n", &opts);
    assert_eq!(o.exit_code, 9, "{:?}", o.error);
    let (o, _, _, _) = run_src("func main():\n    pass\n", &opts);
    assert_eq!(o.exit_code, 0, "{:?}", o.error);
}

#[test]
fn buke_namespace_and_engine_items_rejected() {
    let dir = TempDir::new("reject");
    let cases = [
        ("import_buke.buke", "import buke\n", "buke"),
        ("import_buke_alias.buke", "import buke as b\n", "buke"),
        ("from_buke.buke", "from buke import trap\n", "buke"),
        ("from_buke_sub.buke", "from buke.sub import x\n", "buke"),
        ("req_param.buke", "func main(x: int) -> int:\n    return x\n", "required"),
        ("bad_ret_str.buke", "func main() -> str:\n    return \"hi\"\n", "main"),
        ("bad_ret_bool.buke", "func main() -> bool:\n    return true\n", "main"),
        ("bad_ret_float.buke", "func main() -> float:\n    return 1.0\n", "main"),
        ("frame_fn.buke", "func frame(dt: float):\n    pass\n", "frame"),
        ("script_cls.buke", "@script\nclass P:\n    var x: int = 0\n", "@script"),
        ("comp_cls.buke", "@component\nclass C:\n    x: int\n", "@component"),
        ("event_cls.buke", "@event\nclass E:\n    x: int\n", "@event"),
        ("provide_fn.buke", "@provide\nfunc p() -> int:\n    return 1\n", "@provide"),
    ];
    for (name, src, needle) in cases {
        let p = dir.write(name, src);
        let o = efescript(&["run", s(&p)]);
        assert_eq!(o.status.code(), Some(2), "{name}: stdout={} stderr={}", stdout(&o), stderr(&o));
        assert!(o.stdout.is_empty(), "{name}: expected empty stdout");
        let err = stderr(&o);
        assert!(err.contains(needle), "{name}: expected `{needle}` in stderr:\n{err}");
    }
}

#[test]
fn declaration_only_api_fails_linking() {
    let dir = TempDir::new("decl-api");
    let mut reg: efevm::api::HostRegistry<()> = efevm::api::HostRegistry::new();
    reg.set_game("fakegame");
    reg.define_namespace("engine.world", 1, "engine", "Fake engine.").expect("define ns");
    reg.register(efevm::api::HostFn::new("engine.world", "ping").doc("Unimplemented in standalone."), |_, _, _| {
        Ok(efevm::HostOk::Continue)
    })
    .expect("register fn");
    let api = dir.write("game.efapi", &reg.index().to_json());
    let prog = dir.write("uses_engine.buke", "import engine.world\nfunc main() -> int:\n    world.ping()\n    return 0\n");
    let o = efescript(&["run", s(&prog), "--api", s(&api)]);
    assert_eq!(o.status.code(), Some(2), "stderr: {}", stderr(&o));
    let err = stderr(&o);
    assert!(err.contains("cannot link") && err.contains("engine.world"), "stderr: {err}");
}

#[test]
fn runner_gc() {
    let mut opts = BukeRunOptions::default();
    opts.limits.max_heap_bytes = 512 * 1024;
    let src = r#"
func main() -> int:
    var keep = ["alive", "ok"]
    var i = 0
    while i < 4000:
        var garbage = f"item-{i}-" + "abcdefghij"
        var lst = [garbage, i, [i, i + 1]]
        if i == 2000:
            gc_collect()
        i += 1
    print(f"{keep[0]}:{keep[1]}:{len(keep)}")
    return 0
"#;
    let (o, out, stats, _) = run_src(src, &opts);
    assert_eq!(o.exit_code, 0, "stderr: {:?}", o.error);
    assert_eq!(out, "alive:ok:2\n");
    let stats = stats.expect("heap stats present");
    assert!(stats.collections > 0, "expected GC collections, got {stats:?}");
    assert!(stats.freed_total > 0, "expected freed objects, got {stats:?}");
    assert_eq!(stats.skipped_collections, 0, "metadata must be installed so no GC skips: {stats:?}");

    // Also confirm explicit --heap-bytes through the CLI succeeds while collecting.
    let dir = TempDir::new("gc-cli");
    let f = dir.write("gc.buke", src);
    let o = efescript(&["run", s(&f), "--heap-bytes", "524288"]);
    assert_eq!(o.status.code(), Some(0), "stderr: {}", stderr(&o));
    assert_eq!(stdout(&o), "alive:ok:2\n");
}

#[test]
fn runner_budget() {
    let dir = TempDir::new("budget");
    let f = dir.write("spin.buke", "func main() -> int:\n    var i = 0\n    while true:\n        i += 1\n    return i\n");

    let o = efescript(&["run", s(&f), "--budget", "5000"]);
    assert_eq!(o.status.code(), Some(3), "stderr: {}", stderr(&o));
    assert!(stderr(&o).contains("budget"), "stderr: {}", stderr(&o));

    // Default budget also terminates runaway loops.
    let o = efescript(&["run", s(&f)]);
    assert_eq!(o.status.code(), Some(3), "stderr: {}", stderr(&o));
    assert!(stderr(&o).contains("10000000"), "stderr: {}", stderr(&o));

    // A module requiring more memory pages than configured is rejected with exit 2.
    let hello = dir.write("hello.buke", "print(\"hi\")\n");
    let o = efescript(&["run", s(&hello), "--memory-pages", "0"]);
    assert_eq!(o.status.code(), Some(2), "stderr: {}", stderr(&o));
    assert!(stderr(&o).contains("memory pages"), "stderr: {}", stderr(&o));
}

#[cfg(unix)]
#[test]
fn fs_symlink_escape() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new("symlink");
    let root = dir.0.join("root");
    let outside = dir.0.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), b"top-secret").unwrap();
    symlink(&outside, root.join("dir_link")).unwrap();
    symlink(outside.join("secret.txt"), root.join("file_link")).unwrap();
    symlink("../outside/secret.txt", root.join("rel_link")).unwrap();
    symlink(outside.join("new.txt"), root.join("dangling_link")).unwrap();
    std::fs::write(root.join("real.txt"), b"inside").unwrap();
    symlink(root.join("real.txt"), root.join("abs_in")).unwrap();
    symlink("real.txt", root.join("rel_in")).unwrap();

    let prog = dir.write(
        "esc.buke",
        r#"
import std.fs
func slice_str(b: bytes, n: int) -> str:
    var out = bytes(n)
    var i = 0
    while i < n:
        out[i] = b[i]
        i += 1
    return str(out)
func main() -> int:
    var buf = bytes(32)
    var data = bytes("pwn")
    var paths = ["dir_link/secret.txt", "file_link", "rel_link", "abs_in", "../outside/secret.txt", "/etc/passwd"]
    for p in paths:
        if fs.read_file(p, buf) != -2:
            print(f"READ-ALLOWED:{p}")
            return 1
    var wpaths = ["dir_link/new.txt", "file_link", "rel_link", "dangling_link", "../outside/new.txt", "/tmp/pwn_buke"]
    for p in wpaths:
        if fs.write_file(p, data) != -2:
            print(f"WRITE-ALLOWED:{p}")
            return 1
    if fs.read_file("rel_in", buf) != 6 or fs.read_file("real.txt", buf) != 6:
        print("REAL-FAILED")
        return 1
    print(slice_str(buf, 6))
    return 0
"#,
    );
    let o = efescript(&["run", s(&prog), "--fs-root", s(&root)]);
    assert_eq!(o.status.code(), Some(0), "stdout={} stderr={}", stdout(&o), stderr(&o));
    assert_eq!(stdout(&o), "inside\n");
    assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap(), b"top-secret");
    assert!(!outside.join("new.txt").exists());
}

#[cfg(unix)]
#[test]
fn fs_replace_race() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new("race");
    let root = dir.0.join("root");
    let outside = dir.0.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let secret = outside.join("secret.txt");
    std::fs::write(&secret, b"SECRET!").unwrap();
    let target = root.join("slot");
    std::fs::write(&target, b"SAFE---").unwrap();
    let temp_file = root.join(".swap_file");
    let temp_link = root.join(".swap_link");

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let target_bg = target.clone();
    let secret_bg = secret.clone();
    let swapper = std::thread::spawn(move || {
        let mut toggle = false;
        while !stop_bg.load(Ordering::Relaxed) {
            toggle = !toggle;
            if toggle {
                let _ = std::fs::remove_file(&temp_link);
                if symlink(&secret_bg, &temp_link).is_ok() {
                    let _ = std::fs::rename(&temp_link, &target_bg);
                }
            } else {
                let _ = std::fs::write(&temp_file, b"SAFE---");
                let _ = std::fs::rename(&temp_file, &target_bg);
            }
        }
    });

    let prog = load_buke_source(
        r#"
import std.fs
func slice_str(b: bytes, n: int) -> str:
    var out = bytes(n)
    var i = 0
    while i < n:
        out[i] = b[i]
        i += 1
    return str(out)
func main() -> int:
    var buf = bytes(16)
    var payload = bytes("ATTACK!")
    var i = 0
    while i < 400:
        var n = fs.read_file("slot", buf)
        if n > 0:
            var txt = slice_str(buf, n)
            if txt != "SAFE---" and txt != "ATTACK!":
                print(f"LEAK:{txt}")
                return 1
        var w = fs.write_file("slot", payload)
        if w != 0 and w != -1 and w != -2:
            print(f"BADW:{w}")
            return 1
        i += 1
    return 0
"#,
        "race.buke",
        None,
    )
    .expect("compile race");
    let opts = BukeRunOptions { fs_root: Some(root.clone()), ..Default::default() };
    let cap = CaptureHost::shared();
    let mut env = BukeEnv::new(cap.clone(), &opts.limits);
    let outcome = run_buke(&prog, &mut env, &opts);
    stop.store(true, Ordering::Relaxed);
    swapper.join().expect("join swapper");

    assert_eq!(outcome.exit_code, 0, "out={} err={:?}", cap.borrow().out_string(), outcome.error);
    assert_eq!(std::fs::read(&secret).unwrap(), b"SECRET!", "outside secret was modified!");
}

#[cfg(unix)]
#[test]
fn fs_special_file_denied() {
    let dir = TempDir::new("special");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let fifo = root.join("pipe");
    let status = Command::new("mkfifo").arg(&fifo).status().expect("mkfifo");
    assert!(status.success(), "mkfifo failed");
    let fifo_r = root.join("pipe_reader");
    let status = Command::new("mkfifo").arg(&fifo_r).status().expect("mkfifo");
    assert!(status.success(), "mkfifo failed");
    std::fs::create_dir(root.join("subdir")).unwrap();

    // Hold `pipe_reader` open with O_RDWR (never blocks on Linux) so `O_WRONLY | O_NONBLOCK`
    // succeeds and `fstat` must reject the FIFO before writing. A sentinel byte afterwards proves
    // the guest wrote nothing into the FIFO.
    let mut keep_fifo = std::fs::OpenOptions::new().read(true).write(true).open(&fifo_r).expect("open fifo O_RDWR");

    let prog = dir.write(
        "fifo.buke",
        r#"
import std.fs
func main() -> int:
    var buf = bytes(16)
    var data = bytes("hi")
    if fs.read_file("pipe", buf) != -2:
        print("FIFO-READ-NOT-DENIED")
        return 1
    if fs.write_file("pipe", data) != -2:
        print("FIFO-WRITE-NOT-DENIED")
        return 1
    if fs.write_file("pipe_reader", data) != -2:
        print("FIFO-WITH-READER-NOT-DENIED")
        return 1
    if fs.read_file("subdir", buf) != -1:
        print("DIR-READ-BAD")
        return 1
    if fs.write_file("subdir", data) != -1:
        print("DIR-WRITE-BAD")
        return 1
    return 0
"#,
    );
    let start = Instant::now();
    let o = efescript(&["run", s(&prog), "--fs-root", s(&root)]);
    assert!(start.elapsed() < Duration::from_secs(5), "FIFO open blocked for {:?}", start.elapsed());
    {
        use std::io::{Read, Write};
        keep_fifo.write_all(b"Z").expect("write sentinel");
        let mut first = [0u8; 1];
        keep_fifo.read_exact(&mut first).expect("read sentinel");
        assert_eq!(&first, b"Z", "guest data must never be written to a FIFO");
    }
    assert_eq!(o.status.code(), Some(0), "stdout={} stderr={}", stdout(&o), stderr(&o));
}

#[test]
fn stdin_denied() {
    let dir = TempDir::new("stdin");
    let f = dir.write(
        "ask.buke",
        r#"
import std
func slice_str(b: bytes, n: int) -> str:
    var out = bytes(n)
    var i = 0
    while i < n:
        out[i] = b[i]
        i += 1
    return str(out)
func main() -> int:
    var buf = bytes(32)
    var n = std.read_line(buf)
    if n < 0:
        print("EOF")
        return 0
    print(slice_str(buf, n))
    return 0
"#,
    );

    // Without --allow-stdin: stdin returns EOF (-1).
    let o = efescript_with_stdin(&["run", s(&f)], b"secret line\n");
    assert_eq!(o.status.code(), Some(0), "stderr: {}", stderr(&o));
    assert_eq!(stdout(&o), "EOF\n");

    // With --allow-stdin: stdin is readable.
    let o = efescript_with_stdin(&["run", s(&f), "--allow-stdin"], b"secret line\n");
    assert_eq!(o.status.code(), Some(0), "stderr: {}", stderr(&o));
    assert_eq!(stdout(&o), "secret line\n");

    // debug subcommand rejects --allow-stdin because stdin is reserved for commands.
    let o = efescript(&["debug", s(&f), "--allow-stdin"]);
    assert_eq!(o.status.code(), Some(2), "stderr: {}", stderr(&o));
    assert!(stderr(&o).contains("--allow-stdin"), "stderr: {}", stderr(&o));
}

#[test]
fn output_cap_shared_across_buke_and_std() {
    // Interleaved ordering between Buke print and std.println is preserved.
    let opts = BukeRunOptions::default();
    let (o, out, _, truncated) = run_src(
        r#"
import std
func main() -> int:
    print("first")
    std.println("second")
    print("third")
    return 0
"#,
        &opts,
    );
    assert_eq!(o.exit_code, 0, "{:?}", o.error);
    assert!(!truncated);
    assert_eq!(out, "first\nsecond\nthird\n");

    // Total output across Buke print alone is capped at 1 MiB (never truncated early at 64 KiB!).
    let (o, out, _, truncated) = run_src(
        r#"
func main() -> int:
    var chunk = "a" * 1000
    var i = 0
    while i < 1100:
        print(chunk)
        i += 1
    return 0
"#,
        &opts,
    );
    assert_eq!(o.exit_code, 0, "{:?}", o.error);
    assert!(truncated, "expected output truncation past 1 MiB");
    assert!(out.len() > 100_000, "must not truncate early at 64 KiB, got {}", out.len());
    assert!(out.len() <= MAX_OUTPUT_BYTES + OUTPUT_TRUNCATED.len(), "len {}", out.len());
    assert!(out.ends_with(std::str::from_utf8(OUTPUT_TRUNCATED).unwrap()), "missing marker");

    // Shared cap across Buke print and std.println combined.
    let mut small = BukeRunOptions::default();
    small.limits.max_output_bytes = 2500;
    let (o, out, _, truncated) = run_src(
        r#"
import std
func main() -> int:
    print("x" * 1000)
    std.println("y" * 1000)
    print("z" * 1000)
    return 0
"#,
        &small,
    );
    assert_eq!(o.exit_code, 0, "{:?}", o.error);
    assert!(truncated);
    assert!(out.len() <= 2500 + OUTPUT_TRUNCATED.len());
    assert!(out.starts_with(&"x".repeat(1000)));
    assert!(out.contains(&"y".repeat(1000)));
    assert!(!out.contains("zzz"));

    // A single Buke `print` > 64 KiB is NOT truncated early by BukeHeap::OUTPUT_CAP.
    let (o, out, _, truncated) = run_src(
        r#"
func main() -> int:
    print("q" * 100000)
    return 0
"#,
        &opts,
    );
    assert_eq!(o.exit_code, 0, "{:?}", o.error);
    assert!(!truncated);
    assert_eq!(out.len(), 100_001);

    // Non-string `print` that crosses the output cap truncates cleanly instead of trapping.
    let mut tiny = BukeRunOptions::default();
    tiny.limits.max_output_bytes = 12;
    let (o, out, _, truncated) = run_src(
        r#"
func main() -> int:
    print("123456")
    print([1, 2, 3, 4, 5, 6, 7, 8, 9, 10])
    return 0
"#,
        &tiny,
    );
    assert_eq!(o.exit_code, 0, "{:?}", o.error);
    assert!(truncated);
    assert_eq!(out, "123456\n[output truncated]\n");
}

#[test]
fn adversarial_edge_cases() {
    // Keyword call to main() inside Buke alongside standalone default-arg entry.
    let opts = BukeRunOptions::default();
    let (o, out, _, _) = run_src(
        r#"
func main(a: int = 2, b: int = 3) -> int:
    if b == 3:
        var r = main(b = 10)
        print(f"nested:{r}")
        return r
    return a + b
"#,
        &opts,
    );
    assert_eq!(o.exit_code, 12, "{:?}", o.error);
    assert_eq!(out, "nested:12\n");

    // gc_collect() immediately before std.exit() still exits cleanly with the requested code.
    let (o, out, _, _) = run_src(
        r#"
import std
func main() -> int:
    gc_collect()
    std.exit(7)
    print("unreachable")
    return 1
"#,
        &opts,
    );
    assert_eq!(o.exit_code, 7, "{:?}", o.error);
    assert!(out.is_empty());

    // Calling a null receiver traps cleanly with exit 3 and file:line:col traceback.
    let dir = TempDir::new("null-recv");
    let f = dir.write("null_recv.buke", "class Box:\n    var v: int = 1\nfunc main() -> int:\n    var b: Box = null\n    return b.v\n");
    let o = efescript(&["run", s(&f)]);
    assert_eq!(o.status.code(), Some(3), "stderr: {}", stderr(&o));
    assert!(stderr(&o).contains("null_recv.buke:5:"), "stderr: {}", stderr(&o));

    // Parent path that is a regular file returns -1 (not -2).
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("plain"), b"x").unwrap();
    let p = dir.write(
        "file_parent.buke",
        "import std.fs\nfunc main() -> int:\n    var b = bytes(4)\n    if fs.read_file(\"plain/child\", b) != -1:\n        return 1\n    return 0\n",
    );
    let o = efescript(&["run", s(&p), "--fs-root", s(&root)]);
    assert_eq!(o.status.code(), Some(0), "stderr: {}", stderr(&o));
}

#[test]
fn fs_io_caps() {
    let dir = TempDir::new("io-caps");
    let prog = load_buke_source(
        r#"
import std.fs
func main() -> int:
    var big = bytes(5)
    if fs.write_file("a", big) != -2:
        return 1
    var ok = bytes(4)
    if fs.write_file("a", ok) != 0:
        return 2
    if fs.read_file("a", big) != -2:
        return 3
    if fs.read_file("a", ok) != 4:
        return 4
    # Cumulative cap is 8 bytes: another write of 1 byte must be denied.
    if fs.write_file("b", bytes(1)) != -2:
        return 5
    return 0
"#,
        "caps.buke",
        None,
    )
    .expect("compile caps");
    let mut opts = BukeRunOptions { fs_root: Some(dir.0.clone()), ..Default::default() };
    opts.limits.fs_max_op_bytes = 4;
    opts.limits.fs_max_total_bytes = 8;
    let cap = CaptureHost::shared();
    let mut env = BukeEnv::new(cap, &opts.limits);
    let outcome = run_buke(&prog, &mut env, &opts);
    assert_eq!(outcome.exit_code, 0, "{:?}", outcome.error);
    let _ = FsLimits::default();
}

#[test]
fn cli_exit_codes_and_bad_options() {
    let dir = TempDir::new("cli");
    let good = dir.write("ok.buke", "func main() -> int:\n    return 3\n");
    let o = efescript(&["run", s(&good)]);
    assert_eq!(o.status.code(), Some(3), "stderr: {}", stderr(&o));

    // Compile error prints diagnostics on stderr and exits 2.
    let bad = dir.write("bad.buke", "var x: int = \"nope\"\n");
    let o = efescript(&["run", s(&bad)]);
    assert_eq!(o.status.code(), Some(2));
    assert!(o.stdout.is_empty());
    let err = stderr(&o);
    assert!(err.contains("bad.buke") && err.contains("mismatched types"), "stderr: {err}");

    // Runtime error prints Buke traceback with file:line:column and exits 3.
    let trap = dir.write("boom.buke", "func inner(d: int) -> int:\n    return 1 // d\nfunc main() -> int:\n    return inner(0)\n");
    let o = efescript(&["run", s(&trap)]);
    assert_eq!(o.status.code(), Some(3));
    let err = stderr(&o);
    assert!(err.contains("boom.buke:2:"), "expected file:line:col in stderr:\n{err}");
    assert!(err.contains("inner") && err.contains("main"), "stderr: {err}");

    // Bad/missing/misplaced options exit 2.
    for args in [
        vec!["run", s(&good), "--budget", "nope"],
        vec!["run", s(&good), "--budget"],
        vec!["run", s(&good), "--memory-pages", "-1"],
        vec!["run", s(&good), "--memory-pages"],
        vec!["run", s(&good), "--heap-bytes", "abc"],
        vec!["run", s(&good), "--heap-bytes"],
        vec!["run", s(&good), "--fs-root"],
        vec!["run", s(&good), "--bogus"],
        vec!["run", s(&good), s(&bad)],
        vec!["run", "examples/hello.efa", "--memory-pages", "64"],
        vec!["run", "examples/hello.efa", "--heap-bytes", "1024"],
        vec!["run", "examples/hello.efa", "--allow-stdin"],
    ] {
        let o = efescript(&args);
        assert_eq!(o.status.code(), Some(2), "args {args:?}: stdout={} stderr={}", stdout(&o), stderr(&o));
    }

    // --fs-root flag value ending in .buke does not trick v2 routing.
    let dec = dir.0.join("decoy.buke");
    std::fs::create_dir_all(&dec).unwrap();
    let o = efescript(&["run", "--fs-root", s(&dec), "examples/hello.efa"]);
    assert_eq!(o.status.code(), Some(0), "stderr: {}", stderr(&o));
    assert_eq!(stdout(&o), "hello world!\n");
}

#[test]
fn std_math_and_bytes_fs_roundtrip() {
    let dir = TempDir::new("math-fs");
    let prog = dir.write(
        "m.buke",
        r#"
import std.math
import std.fs
func slice_str(b: bytes, n: int) -> str:
    var out = bytes(n)
    var i = 0
    while i < n:
        out[i] = b[i]
        i += 1
    return str(out)
func main() -> int:
    var v = math.sqrt(16.0) + math.clamp(9.0, 0.0, 2.0)
    print(f"{v:.1f}")
    var data = bytes("hello buke")
    if fs.write_file("note.txt", data) != 0:
        return 1
    var buf = bytes(16)
    var n = fs.read_file("note.txt", buf)
    if n != 10:
        return 2
    print(slice_str(buf, n))
    return 0
"#,
    );
    // Denied by default without --fs-root.
    let o = efescript(&["run", s(&prog)]);
    assert_eq!(o.status.code(), Some(1), "stderr: {}", stderr(&o));
    assert_eq!(stdout(&o), "6.0\n");

    // Allowed under --fs-root.
    let o = efescript(&["run", s(&prog), "--fs-root", s(&dir.0)]);
    assert_eq!(o.status.code(), Some(0), "stderr: {}", stderr(&o));
    assert_eq!(stdout(&o), "6.0\nhello buke\n");
}

fn parse_path_deps(manifest: &Path) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(manifest).expect("read Cargo.toml");
    let base = manifest.parent().expect("manifest dir");
    let mut deps = Vec::new();
    let mut in_deps = false;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            in_deps = line == "[dependencies]"
                || line.ends_with(".dependencies]")
                || line == "[build-dependencies]"
                || line.ends_with(".build-dependencies]");
            continue;
        }
        if !in_deps {
            continue;
        }
        if let Some(pos) = line.find("path") {
            let tail = &line[pos..];
            if let Some(q1) = tail.find('"') {
                if let Some(q2) = tail[q1 + 1..].find('"') {
                    let rel = &tail[q1 + 1..q1 + 1 + q2];
                    let dep_dir = base.join(rel).canonicalize().unwrap_or_else(|_| base.join(rel));
                    deps.push(dep_dir);
                }
            }
        }
    }
    deps
}

#[test]
fn no_core_dependency() {
    let crates_dir = PathBuf::from(ROOT).parent().expect("crates dir").to_path_buf();
    let core_dir = crates_dir.join("core").canonicalize().expect("crates/core exists");
    let start = PathBuf::from(ROOT).canonicalize().expect("crates/efescript exists");
    let mut queue = VecDeque::from([start.clone()]);
    let mut seen = BTreeSet::new();
    let mut graph: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    while let Some(pkg) = queue.pop_front() {
        if !seen.insert(pkg.clone()) {
            continue;
        }
        let manifest = pkg.join("Cargo.toml");
        if !manifest.is_file() {
            continue;
        }
        let deps = parse_path_deps(&manifest);
        assert!(
            !deps.iter().any(|d| d == &core_dir),
            "crate {} depends on crates/core (direct or transitive from efescript)",
            pkg.display()
        );
        for d in &deps {
            if !seen.contains(d) {
                queue.push_back(d.clone());
            }
        }
        graph.insert(pkg, deps);
    }
    assert!(seen.contains(&start));
    assert!(!seen.contains(&core_dir), "efescript must never depend on efeengine-core: {graph:?}");
}
