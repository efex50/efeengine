//! Deterministic mutation fuzz of the tools: language-server message sequences and framing,
//! the debugger, `.efapi` readers and the binding generators. `EFESCRIPT_FUZZ=N` multiplies
//! the number of iterations (long runs); the default keeps the suite short.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use efescript::asm::assemble;
use efescript::debugger::Debugger;
use efescript::host_std::{std_registry, StdEnv, StdOptions};
use efescript::lsp::{serve, Server};
use efescript::prelude::CaptureHost;
use efevm::api::ApiIndex;
use efevm::Module;
use lsp_server::{Message, Notification, Request, RequestId};
use serde_json::{json, Value};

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
            (self.next() % n as u64) as usize
        }
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len())]
    }
}

fn iterations(base: usize) -> usize {
    base * std::env::var("EFESCRIPT_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(1)
}

const SNIPPETS: &[&str] = &[
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    ",",
    ":",
    ".",
    "\"",
    "'",
    ";",
    "#",
    "@",
    "->",
    "=",
    "\n",
    "\t",
    "    ",
    "\r",
    "é",
    "\u{1F600}",
    "\u{0}",
    "use \"/dev/zero\" as z\n",
    "use \"../x.efa\"\n",
    "z.a",
    "import ",
    "from engine import ",
    "func ",
    "class ",
    "fn ",
    "export ",
    "99999999999999999999",
    "4294967295",
    "self.",
    "engine.",
    "std.",
];

fn mutate(src: &str, rng: &mut Rng) -> String {
    let mut v: Vec<char> = src.chars().collect();
    for _ in 0..1 + rng.below(4) {
        let n = v.len();
        match rng.below(6) {
            0 if n > 0 => {
                v.remove(rng.below(n));
            }
            1 => {
                let at = rng.below(n + 1);
                let s = *rng.pick(SNIPPETS);
                v.splice(at..at, s.chars());
            }
            2 if n > 0 => v.truncate(rng.below(n)),
            3 if n > 1 => {
                let (a, b) = (rng.below(n), rng.below(n));
                v.swap(a, b);
            }
            4 if n > 0 => {
                // repeat a slice
                let a = rng.below(n);
                let b = (a + 1 + rng.below(80)).min(n);
                let part: Vec<char> = v[a..b].to_vec();
                v.splice(a..a, part);
            }
            _ if n > 0 => {
                let a = rng.below(n);
                let b = (a + 1 + rng.below(80)).min(n);
                v.drain(a..b);
            }
            _ => {}
        }
    }
    v.into_iter().collect()
}

/// (language id, text) of every `.efa` and `.buke` file below `examples/`.
fn sources() -> Vec<(&'static str, String)> {
    fn walk(d: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for p in rd.flatten().map(|e| e.path()) {
            if p.is_dir() {
                if !p.ends_with("target") && !p.ends_with("node_modules") {
                    walk(&p, out);
                }
            } else if p.extension().is_some_and(|x| x == "efa" || x == "buke") {
                out.push(p);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    walk(&root.join("examples"), &mut files);
    walk(&root.join("../../examples"), &mut files);
    files.sort();
    files
        .iter()
        .map(|p| {
            let lang = if p.extension().is_some_and(|x| x == "buke") { "buke" } else { "efa" };
            (lang, std::fs::read_to_string(p).expect("example"))
        })
        .collect()
}

fn std_index() -> ApiIndex {
    std_registry::<CaptureHost>(&StdOptions::default()).index()
}

fn fixture_index() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/guest_test.efapi")).expect("fixture")
}

fn number(rng: &mut Rng) -> u64 {
    match rng.below(5) {
        0 => u64::from(u32::MAX),
        1 => u64::from(u32::MAX - 1),
        2 => 1 << 31,
        _ => rng.below(120) as u64,
    }
}

fn position(rng: &mut Rng) -> Value {
    json!({"line": number(rng), "character": number(rng)})
}

/// A random JSON value put in place of a random node of `v`.
fn damage(v: &mut Value, rng: &mut Rng) {
    let replacement = |rng: &mut Rng| match rng.below(8) {
        0 => Value::Null,
        1 => json!(-1),
        2 => json!(u64::MAX),
        3 => json!(1.5),
        4 => json!(""),
        5 => json!([]),
        6 => json!({}),
        _ => json!("file:///%zz%é%\u{1F600}"),
    };
    let children = match v {
        Value::Object(m) => m.values_mut().collect::<Vec<_>>(),
        Value::Array(a) => a.iter_mut().collect(),
        _ => Vec::new(),
    };
    let n = children.len();
    if n == 0 || rng.below(4) == 0 {
        *v = replacement(rng);
    } else if let Some(c) = children.into_iter().nth(rng.below(n)) {
        damage(c, rng);
    }
}

const METHODS: &[&str] = &[
    "textDocument/hover",
    "textDocument/definition",
    "textDocument/completion",
    "textDocument/signatureHelp",
    "textDocument/documentSymbol",
];

fn random_message(id: i32, uri: &str, lang: &str, text: &str, rng: &mut Rng) -> Message {
    let doc = json!({"uri": uri});
    let (method, mut params, is_request) = match rng.below(10) {
        0 => ("textDocument/didOpen", json!({"textDocument": {"uri": uri, "languageId": lang, "version": 1, "text": text}}), false),
        1 => {
            let changes = if rng.below(3) == 0 {
                json!([{"text": mutate(text, rng)}])
            } else {
                json!([{"range": {"start": position(rng), "end": position(rng)}, "text": *rng.pick(SNIPPETS)}])
            };
            ("textDocument/didChange", json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": changes}), false)
        }
        2 => ("textDocument/didSave", json!({"textDocument": doc, "text": mutate(text, rng)}), false),
        3 if rng.below(4) == 0 => ("textDocument/didClose", json!({"textDocument": doc}), false),
        _ => {
            let m = *rng.pick(METHODS);
            // Mostly a position inside the text, sometimes anywhere.
            let pos = if rng.below(5) == 0 {
                position(rng)
            } else {
                let line = rng.below(text.lines().count() + 1);
                let width = text.lines().nth(line).map_or(0, str::len);
                json!({"line": line, "character": rng.below(width + 2)})
            };
            (m, json!({"textDocument": doc, "position": pos}), true)
        }
    };
    if rng.below(12) == 0 {
        damage(&mut params, rng);
    }
    if is_request {
        Message::Request(Request::new(RequestId::from(id), method.to_string(), params))
    } else {
        Message::Notification(Notification::new(method.to_string(), params))
    }
}

/// The server hides panics behind `catch_unwind`; its two "internal error" messages are
/// therefore the failures to look for.
fn assert_no_internal_error(out: &[Message], sent: &Message) {
    for m in out {
        let text = format!("{m:?}");
        assert!(!text.contains("internal error"), "panic handling {sent:?}");
    }
}

#[test]
fn mutated_lsp_sessions_never_panic() {
    let dir = std::env::temp_dir().join(format!("efescript_fuzz_lsp_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let api = dir.join("game.efapi");
    let sources = sources();
    let mut rng = Rng(0x5EED_1234_ABCD_0001);
    for session in 0..iterations(150) {
        let index = if session % 2 == 0 { std_index().to_json() } else { fixture_index() };
        std::fs::write(&api, index).expect("write index");
        let mut server = Server::new(Some(api.clone()));
        server.handle(Message::Request(Request::new(RequestId::from(0), "initialize".into(), json!({"capabilities": {}}))));
        let (lang, base) = rng.pick(&sources);
        let text = if rng.below(3) == 0 { base.clone() } else { mutate(base, &mut rng) };
        let uri = if rng.below(8) == 0 { "untitled:scratch".to_string() } else { format!("file://{}/doc.{lang}", dir.display()) };
        let open = Message::Notification(Notification::new(
            "textDocument/didOpen".into(),
            json!({"textDocument": {"uri": uri, "languageId": lang, "version": 1, "text": text}}),
        ));
        let out = server.handle(open.clone());
        assert_no_internal_error(&out, &open);
        for id in 1..40 {
            let msg = random_message(id, &uri, lang, &text, &mut rng);
            let out = server.handle(msg.clone());
            assert_no_internal_error(&out, &msg);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn frame(body: &str) -> Vec<u8> {
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

#[test]
fn mutated_lsp_streams_never_panic() {
    let mut good = Vec::new();
    good.extend(frame(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#));
    good.extend(frame(r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"untitled:a","languageId":"efa","version":1,"text":"fn f() {\n}"}}}"#));
    good.extend(frame(r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":"untitled:a"},"position":{"line":0,"character":1}}}"#));
    let bad: &[&[u8]] = &[
        b"Content-Length: 18446744073709551615\r\n\r\n{}",
        b"Content-Length: 999999999999\r\n\r\n",
        b"Content-Length: -1\r\n\r\n",
        b"Content-Length: x\r\n\r\n",
        b"Content-Type: a\r\n\r\n",
        b"\r\n\r\n",
        b"\xff\xfe\r\n\r\n",
        b"Content-Length: 2\r\n\r\n\xff\xfe",
        b"Content-Length: 100000\r\n\r\n[[[[[[",
    ];
    let mut rng = Rng(0x5EED_1234_ABCD_0002);
    for i in 0..iterations(400) {
        let mut stream = good.clone();
        for _ in 0..1 + rng.below(5) {
            let at = rng.below(stream.len() + 1);
            match rng.below(4) {
                0 => {
                    let part = *rng.pick(bad);
                    stream.splice(at..at, part.iter().copied());
                }
                1 if at < stream.len() => stream[at] = rng.next() as u8,
                2 => stream.truncate(at),
                _ => stream.insert(at, *rng.pick(b"{}[]\":,\r\n0123456789")),
            }
        }
        let mut server = Server::new(None);
        let mut out = Vec::new();
        let r = catch_unwind(AssertUnwindSafe(|| serve(&mut server, &mut stream.as_slice(), &mut out)));
        assert!(r.is_ok(), "panic on stream {i}: {:?}", String::from_utf8_lossy(&stream));
        assert!(!String::from_utf8_lossy(&out).contains("internal error"), "panic on stream {i}");
    }
}

/// A string of valid debugger commands with damaged arguments.
fn command(rng: &mut Rng) -> String {
    let cmd = *rng.pick(&["break", "delete", "step", "next", "continue", "regs", "mem", "bt", "list", "where", "help", "b", "x"]);
    let arg = *rng.pick(&[
        "",
        "main",
        "1",
        "0",
        "doc.efa:1",
        "doc.efa:4294967295",
        ":",
        "a:",
        "18446744073709551615",
        "18446744073709551615 16",
        "0 18446744073709551615",
        "0xffffffffffffffff 1",
        "1024 70000000",
        "0 67108864",
        "é",
    ]);
    format!("{cmd} {arg}")
}

fn debug_session(module: Module, source: &str, rng: &mut Rng) {
    let reg = std_registry::<CaptureHost>(&StdOptions::default());
    let Ok(mut dbg) = Debugger::new(module, &reg.imports(), "main", Some(reg.index())) else { return };
    dbg.add_source("doc.efa", source);
    let mut env = StdEnv::new(CaptureHost::new());
    let mut out = Vec::new();
    for _ in 0..25 {
        let mut c = command(rng);
        // `continue` and `next` of an endless program would run the whole step limit.
        if c.starts_with("continue") || c.starts_with("next") {
            c = "step".into();
        }
        let _ = dbg.command(&c, &mut env, &mut out);
        out.clear();
    }
}

#[test]
fn debugger_on_mutated_programs_never_panics() {
    let sources = sources();
    let mut rng = Rng(0x5EED_1234_ABCD_0003);
    for i in 0..iterations(600) {
        let (lang, base) = rng.pick(&sources);
        if *lang != "efa" {
            continue;
        }
        let text = if i % 2 == 0 { base.clone() } else { mutate(base, &mut rng) };
        let Ok(mut module) = assemble(&text, "doc.efa") else { continue };
        // A module file may carry any line table.
        if rng.below(3) == 0 {
            let mut data = module.data().clone();
            for f in &mut data.lines.funcs {
                for e in &mut f.entries {
                    if rng.below(3) == 0 {
                        e.line = number(&mut rng) as u32;
                        e.column = number(&mut rng) as u32;
                    }
                }
            }
            let Ok(m) = Module::new(data) else { continue };
            module = m;
        }
        let r = catch_unwind(AssertUnwindSafe(|| debug_session(module, &text, &mut rng)));
        assert!(r.is_ok(), "panic on iteration {i}:\n{text}");
    }
}

#[test]
fn mutated_api_indices_never_panic() {
    let bases = [std_index().to_json(), fixture_index()];
    let mut rng = Rng(0x5EED_1234_ABCD_0004);
    for i in 0..iterations(1500) {
        let base = rng.pick(&bases);
        let text = if i % 2 == 0 {
            let mut v: Value = serde_json::from_str(base).expect("base index");
            for _ in 0..1 + rng.below(3) {
                damage(&mut v, &mut rng);
            }
            v.to_string()
        } else {
            mutate(base, &mut rng)
        };
        let r = catch_unwind(|| {
            if let Ok(ix) = ApiIndex::from_json(&text) {
                let _ = efescript::rustgen::generate(&ix);
                let _ = efescript::cgen::generate(&ix);
            }
        });
        assert!(r.is_ok(), "panic on iteration {i}:\n{text}");
    }
}
