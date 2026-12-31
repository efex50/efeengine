#!/usr/bin/env bash
# Runtime crates reach the host only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
# This is the source scan: it also sees cfg'd-out wasm code and `web_sys` calls, which clippy
# (clippy.toml) does not.
#
#   scripts/check_platform_boundary.sh               scan the guarded crates
#   scripts/check_platform_boundary.sh --self-test   every kind of violation must be caught,
#                                                    by the scan and by clippy.toml
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
exec python3 -I - "$root" "$@" <<'PY'
import os, pathlib, re, subprocess, sys

GUARDED = ["core", "audio", "video", "ui", "world-ui", "particles", "render3d", "multiplayer", "storage", "navigation"]

# Matched against full paths, after resolving the first segment through the file's `use`s.
PATH_RULES = [
    ("fs", r"^std::(fs|os::\w+::fs)(::|$)"),
    ("fs", r"(^|::)(File::(open|create|create_new)|OpenOptions)($|::)"),
    ("path query", r"(^|::)Path::(exists|try_exists|is_file|is_dir|is_symlink|read_dir|read_link|metadata|symlink_metadata|canonicalize)$"),
    ("socket", r"^std::(net::(Tcp\w+|Udp\w+|ToSocketAddrs|\*)|os::\w+::net)(::|$)"),
    ("clock", r"(^|::)(Instant|SystemTime)::now$"),
    ("thread", r"^std::thread::(spawn|sleep|sleep_until|scope|park_timeout|Builder|available_parallelism)($|::)"),
    ("env", r"^std::env::(var|var_os|vars|vars_os|set_var|remove_var|args|args_os|current_dir|set_current_dir|current_exe|temp_dir|home_dir)$"),
    ("process", r"^std::process::(exit|id|Command::new)$"),
    ("web", r"^web_sys::(Worker::new\w*|WorkerOptions|WebSocket|Storage|Performance|CacheStorage|Cache|XmlHttpRequest|Idb\w+|FileSystem\w+)($|::)"),
]
# Matched against code with comments and string contents blanked.
CODE_RULES = [
    ("path query", r"\.\s*(exists|try_exists|is_file|is_dir|is_symlink|read_dir|read_link|metadata|symlink_metadata|canonicalize)\s*\(\s*\)"),
    ("socket", r"\.\s*to_socket_addrs\s*\("),
    ("web", r"\.\s*(performance|local_storage|session_storage|indexed_db|caches|fetch_with_\w+)\s*\("),
    ("web", r"\bWorker::new_with_options\b"),
    ("web", r"js_(namespace|name)\s*=\s*\[?\s*(performance|localStorage|indexedDB|fetch|Worker|WebSocket)\b"),
]
# Matched against string literals (inline JS, `Reflect::get` keys) and `.js` files.
JS_RULES = [
    ("web", r"\bperformance\s*\.\s*now\b|\bnew\s+(Worker|WebSocket|XMLHttpRequest)\b|\bfetch\s*\(|^(localStorage|indexedDB)$|\b(localStorage|indexedDB)\s*\."),
]
MARKER = re.compile(r"platform-exception\b:?[ \t]*(.*)")

TOKEN = re.compile(r"""
    (?P<line>//[^\n]*)
  | (?P<block>/\*.*?\*/)
  | (?P<raw>\b[bc]?r(?P<h>\#*)".*?"(?P=h))
  | (?P<str>(?:\b[bc])?"(?:\\.|[^"\\])*")
  | (?P<chr>'(?:\\[^']+|[^\\'\n])')
""", re.S | re.X)


def lex(src):
    """Returns (code with comments and literals blanked, [(offset, string)], {line: comment})."""
    strings, comments = [], {}

    def blank(m):
        text, kind = m.group(), m.lastgroup
        if kind in ("line", "block"):
            comments[src.count("\n", 0, m.start()) + 1] = text
        elif kind in ("str", "raw"):
            body = text[text.index('"') + 1 : text.rindex('"')]
            strings.append((m.start(), body))
        return re.sub(r"[^\n]", " ", text)

    return TOKEN.sub(blank, src), strings, comments


def matching(code, i, open_, close):
    depth = 0
    for j in range(i, len(code)):
        depth += (code[j] == open_) - (code[j] == close)
        if depth == 0:
            return j
    return len(code) - 1


def item_end(code, i):
    """End of the item or statement that starts at `i` (after its attributes)."""
    while True:
        m = re.compile(r"\s*#\[").match(code, i)
        if not m:
            break
        i = matching(code, m.end() - 1, "[", "]") + 1
    is_let = re.compile(r"\s*let\b").match(code, i)
    depth, j = 0, i
    while j < len(code):
        c = code[j]
        if c in "([":
            depth += 1
        elif c in ")]":
            depth -= 1
        elif c == "{":
            end = matching(code, j, "{", "}")
            if depth == 0 and not is_let:
                return end
            j = end
        elif c == "}" or (depth <= 0 and (c == ";" or (c == "," and depth == 0 and not is_let and "fn" not in code[i:j].split()))):
            return j
        j += 1
    return len(code) - 1


def attributes(code, src):
    """Returns (test-only ranges, excepted ranges, offsets of exceptions without a reason)."""
    tests, excepted, unreasoned = [], [], []
    for m in re.finditer(r"#(!?)\[", code):
        end = matching(code, m.end() - 1, "[", "]")
        inner, text = m.group(1) == "!", src[m.end() : end]
        rng = lambda: (m.start(), len(code) if inner else item_end(code, end + 1))
        flat = re.sub(r"\s", "", code[m.end() : end])
        if flat == "test" or re.match(r"cfg\((all\()?([^()]*(\([^()]*\))?,)*test[,)]", flat):
            tests.append(rng())
        elif re.match(r"(allow|expect)\(|cfg_attr\(", flat) and re.search(r"\b(allow|expect)\s*\(\s*clippy::disallowed_(methods|types)", text):
            if re.search(r'\breason\s*=\s*"\s*[^"\s]', text):
                excepted.append(rng())
            elif not flat.startswith("cfg_attr(test"):
                unreasoned.append(m.start())
    return tests, excepted, unreasoned


def use_leaves(tree, prefix=""):
    """Flattens `a::{b, c as d}` into [(alias, full path)]."""
    tree = tree.strip()
    brace = tree.find("{")
    if brace >= 0:
        head = prefix + tree[:brace]
        depth, start, parts = 0, brace + 1, []
        for i in range(brace, len(tree)):
            depth += (tree[i] == "{") - (tree[i] == "}")
            if (tree[i] == "," and depth == 1) or (tree[i] == "}" and depth == 0):
                parts.append(tree[start:i])
                start = i + 1
        return [leaf for p in parts if p.strip() for leaf in use_leaves(p, head)]
    name, _, alias = tree.partition(" as ")
    path = (prefix + name.strip()).replace(" ", "").removeprefix("::").removesuffix("::self")
    return [(alias.strip() or path.rsplit("::", 1)[-1], path)]


def scan_rust(src):
    code, strings, comments = lex(src)
    tests, excepted, unreasoned = attributes(code, src)
    inside = lambda ranges, i: any(a <= i <= b for a, b in ranges)
    line_of = lambda i: src.count("\n", 0, i) + 1
    hits, aliases, paths = [], {}, []

    blanked = list(code)
    for m in re.finditer(r"\buse\s+([^;]+);", code):
        for alias, path in use_leaves(re.sub(r"\s+", " ", m.group(1))):
            if not inside(tests, m.start()):
                aliases.setdefault(alias, set()).add(path)
                # report the line of the leaf, not of the `use`
                at = m.start() + max(0, m.group().find(path.rsplit("::", 1)[-1]))
                paths.append((at, path))
        for i in range(m.start(), m.end()):
            if blanked[i] != "\n":
                blanked[i] = " "
    body = "".join(blanked)
    for m in re.finditer(r"(?<![\w.])(?:::\s*)?[A-Za-z_]\w*(?:\s*::\s*[A-Za-z_]\w*)+", body):
        path = re.sub(r"\s", "", m.group()).removeprefix("::")
        head, _, rest = path.partition("::")
        for full in aliases.get(head, {head}):
            paths.append((m.start(), f"{full}::{rest}"))

    for at, path in paths:
        if path.startswith("efeengine_platform::"):
            continue
        for kind, rule in PATH_RULES:
            if re.search(rule, path):
                hits.append((at, kind, path))
                break
    for kind, rule in CODE_RULES:
        hits += [(m.start(), kind, re.sub(r"\s", "", m.group())) for m in re.finditer(rule, code)]
    for at, text in strings:
        for kind, rule in JS_RULES:
            hits += [(at, kind, m.group()) for m in re.finditer(rule, text)]

    lines = code.split("\n")

    def marker(line):
        """The reason of a `// platform-exception:` on this line or in the comment block above."""
        n = line
        while n == line or (n > 0 and n in comments and not lines[n - 1].strip()) or (n > 0 and lines[n - 1].strip().startswith("#[")):
            m = MARKER.search(comments.get(n, ""))
            if m:
                return m.group(1).strip()
            n -= 1
        return None

    found = {}
    for at, kind, what in hits:
        if inside(tests, at) or inside(excepted, at):
            continue
        line = line_of(at)
        reason = marker(line)
        if not reason:
            found.setdefault((line, kind), what + (" (platform-exception without a reason)" if reason == "" else ""))
    for at in unreasoned:
        if not inside(tests, at):
            found[(line_of(at), "exception")] = "allow/expect of a disallowed_* lint without `reason`"
    return sorted((line, kind, what) for (line, kind), what in found.items())


def test_only_files(files):
    """Files behind `#[cfg(test)] mod name;`, with their submodules."""
    skip = set()
    for f in files:
        src = f.read_text()
        code = lex(src)[0]
        ranges = attributes(code, src)[0]
        base = f.parent if f.name in ("lib.rs", "main.rs", "mod.rs") else f.with_suffix("")
        for m in re.finditer(r"\bmod\s+(\w+)\s*;", code):
            if any(a <= m.start() <= b for a, b in ranges):
                skip |= {base / f"{m[1]}.rs", base / m[1]}
    return skip


def check(root):
    violations = []
    for crate in GUARDED:
        src = root / "crates" / crate / "src"
        files = sorted(src.rglob("*.rs"))
        skip = test_only_files(files)
        for f in files + sorted(src.rglob("*.js")):
            if f in skip or any(p in skip for p in f.parents):
                continue
            if f.suffix == ".js":
                text = f.read_text().split("\n")
                hits = [(n, "web", line.strip()) for n, line in enumerate(text, 1)
                        if any(re.search(r, line) for _, r in JS_RULES)
                        and not MARKER.search(line + (text[n - 2] if n > 1 else ""))]
            else:
                hits = scan_rust(f.read_text())
            violations += [(f.relative_to(root), *h) for h in hits]
    return violations


# --- self-test -----------------------------------------------------------------------------------

# One per kind and spelling; each must be reported.
BAD = [
    "fn f() { std::fs::read(\"a\"); }",
    "use std::{fs, io};",
    "use std::fs::File;\nfn f() { File::open(\"a\"); }",
    "fn f(p: &std::path::Path) -> bool { p.exists() }",
    "fn f(p: &std::path::Path) -> bool { p.is_file() }",
    "fn f(p: &std::path::Path) -> bool { p.is_dir() }",
    "fn f(p: &std::path::Path) { p.read_dir(); }",
    "fn f(p: &std::path::Path) { p.metadata(); }",
    "use std::path::Path;\nfn f(v: &[&Path]) { v.iter().filter(|p| Path::is_file(p)); }",
    "use std::net::{SocketAddr, UdpSocket};",
    "fn f() { std::net::TcpListener::bind(\"a\"); }",
    "use std::time::Instant;\nfn f() { Instant::now(); }",
    "fn f() { std::time::SystemTime::now(); }",
    "use iced_core::time::Instant;\nfn f() { Instant::now(); }",
    "use std::thread;\nfn f() { thread::spawn(|| {}); }",
    "fn f() { std::thread::sleep(d); }",
    "fn f() { std::thread::Builder::new(); }",
    "use std::env;\nfn f() { env::var(\"A\"); }",
    "fn f() { std::env::args(); }",
    "fn f() { std::env::temp_dir(); }",
    "use std::process::Command;\nfn f() { Command::new(\"ls\"); }",
    "fn f() { std::process::exit(1); }",
    "fn f() -> u32 { std::process::id() }",
    "fn f(w: web_sys::Window) { w.fetch_with_str(\"a\"); }",
    "fn f(w: web_sys::Window) { w.performance().map(|p| p.now()); }",
    "fn f(w: web_sys::Window) { w.local_storage(); }",
    "fn f(w: web_sys::Window) { w.indexed_db(); }",
    "use web_sys::Worker;\nfn f() { Worker::new(\"a.js\"); }",
    "fn f() { web_sys::WebSocket::new(\"ws://a\"); }",
    "#[wasm_bindgen(inline_js = \"export function t() { return performance.now() }\")]\nextern \"C\" {}",
    "#[cfg(target_arch = \"wasm32\")]\nfn f() { js_sys::eval(\"new Worker('a.js')\"); }",
    "#[cfg(not(test))]\nfn f() { std::fs::read(\"a\"); }",
    "#[expect(clippy::disallowed_methods)]\nfn f() { std::fs::read(\"a\"); }",
    "// platform-exception:\nfn f() { std::fs::read(\"a\"); }",
    "#[cfg(test)]\nmod t {}\nfn f() { std::fs::read(\"a\"); }",
]
# None of these may be reported.
GOOD = [
    "struct S { worker: Option<web_sys::Worker> }",  # a handle from `platform::thread`
    "use std::{path::{Path, PathBuf}, time::{Duration, Instant}, net::SocketAddr, sync::{Arc, mpsc}, io::{Read, Write}, thread::JoinHandle, process::{Child, Stdio}};",
    "use efeengine_platform::{fs, thread, time::Instant};\nfn f() { fs::mount(\"a\", \"b\"); thread::spawn(|| 1); Instant::now(); }",
    "fn f() { efeengine_platform::process::exit(0); efeengine_platform::env::var(\"A\"); env!(\"A\"); }",
    "struct Command;\nimpl Command { fn new() -> Self { Command } }\nfn f() { Command::new(); }",
    "// std::fs::read in a comment\n/* Instant::now() */\nfn f() { log(\"std::env::var is not used; localStorage disabled\"); }",
    "#[cfg(test)]\nmod tests {\n    fn f() { std::fs::read(\"a\"); std::thread::sleep(d); }\n}",
    "#[test]\nfn f() { std::fs::read(\"a\"); }",
    "#[cfg(all(test, not(target_arch = \"wasm32\")))]\nfn f() { std::fs::read(\"a\"); }",
    "#[expect(clippy::disallowed_methods, reason = \"why\")]\nfn f() {\n    std::fs::read(\"a\");\n}",
    "fn f() {\n    #[expect(clippy::disallowed_methods, reason = \"why\")]\n    let t = std::time::Instant::now();\n}",
    "// platform-exception: why\nfn f() { std::fs::read(\"a\"); }",
    "fn f() { std::fs::read(\"a\"); } // platform-exception: why",
]
# Each line must be reported by clippy with clippy.toml.
CLIPPY_BAD = [
    "let _ = std::fs::read(\"a\");", "let _ = std::fs::File::open(\"a\");", "let _ = std::fs::File::create(\"a\");",
    "let _ = p.exists();", "let _ = p.is_file();", "let _ = p.is_dir();", "let _ = p.read_dir();", "let _ = p.metadata();",
    "let _ = std::net::UdpSocket::bind(\"a\");", "let _ = std::net::TcpStream::connect(\"a\");",
    "let _ = std::time::Instant::now();", "let _ = std::time::SystemTime::now();",
    "let _ = std::thread::spawn(|| {});", "std::thread::sleep(Default::default());", "let _ = std::thread::Builder::new();",
    "let _ = std::env::var(\"A\");", "let _ = std::env::args();", "let _ = std::env::temp_dir();",
    "let _ = std::process::Command::new(\"a\");", "let _ = std::process::id();", "std::process::exit(0);",
]


def self_test(root):
    failed = [f"not caught:\n{s}" for s in BAD if not scan_rust(s)]
    failed += [f"false positive {scan_rust(s)}:\n{s}" for s in GOOD if scan_rust(s)]

    # A whole tree, so that the crate walk and test-file skipping are covered too.
    tmp = root / "target" / "platform-boundary-selftest"
    src = tmp / "tree" / "crates" / "core" / "src"
    src.mkdir(parents=True, exist_ok=True)
    (src / "lib.rs").write_text("#[cfg(test)]\nmod tests;\nmod a;\n")
    (src / "tests.rs").write_text("fn f() { std::fs::read(\"a\"); }\n")
    (src / "a.rs").write_text("fn f() { std::fs::read(\"a\"); }\n")
    (src / "a.js").write_text("const t = performance.now();\n")
    got = sorted(f"{v[0].name}:{v[1]}" for v in check(tmp / "tree"))
    if got != ["a.js:1", "a.rs:1"]:
        failed.append(f"tree scan reported {got}")

    probe = tmp / "clippy"
    (probe / "src").mkdir(parents=True, exist_ok=True)
    (probe / "Cargo.toml").write_text('[package]\nname = "probe"\nversion = "0.0.0"\nedition = "2024"\n[workspace]\n')
    body = "".join(f"    {line}\n" for line in CLIPPY_BAD)
    (probe / "src" / "lib.rs").write_text(f"pub fn f(p: &std::path::Path) {{\n{body}}}\n")
    env = dict(os.environ, CLIPPY_CONF_DIR=str(root), CARGO_TARGET_DIR=str(probe / "target"))
    os.utime(probe / "src" / "lib.rs")
    run = subprocess.run(["cargo", "clippy", "--quiet", "--message-format=short", "--",
                          "-W", "clippy::disallowed_methods", "-W", "clippy::disallowed_types"],
                         cwd=probe, env=env, capture_output=True, text=True)
    hit = {int(n) for n in re.findall(r"^src/lib\.rs:(\d+):", run.stderr, re.M)}
    missed = [line for n, line in enumerate(CLIPPY_BAD, 2) if n not in hit]
    if run.returncode or missed or "clippy.toml" in run.stderr:
        failed.append(f"clippy.toml: missed {missed}\n{run.stderr}")

    if failed:
        print("\n\n".join(failed), file=sys.stderr)
        sys.exit(1)
    print(f"self-test passed: {len(BAD)} violations caught, {len(GOOD)} allowed, {len(CLIPPY_BAD)} by clippy")


root = pathlib.Path(sys.argv[1])
if sys.argv[2:] == ["--self-test"]:
    self_test(root)
elif sys.argv[2:]:
    sys.exit("usage: check_platform_boundary.sh [--self-test]")
else:
    found = check(root)
    for f, line, kind, what in found:
        print(f"{f}:{line}: {kind}: {what}")
    if found:
        print(f"\n{len(found)} platform boundary violation(s); use efeengine_platform (docs/PLATFORM.md, \"Boundary\")", file=sys.stderr)
        sys.exit(1)
    print("platform boundary check passed")
PY
