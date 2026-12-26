//! Regressions: inputs that used to panic, overflow the stack or allocate without bound.

use std::io::Write;
use std::process::{Command, Stdio};

use efescript::asm::assemble;
use efescript::debugger::Debugger;
use efescript::host_std::{std_registry, StdEnv, StdOptions};
use efescript::lsp::{serve, Server};
use efescript::prelude::CaptureHost;
use efevm::api::{ApiIndex, HostFn, NamespaceInfo};
use efevm::Module;
use lsp_server::{Message, Notification, Request, RequestId};
use serde_json::{json, Value};

fn request(s: &mut Server, id: i32, method: &str, params: Value) -> String {
    format!("{:?}", s.handle(Message::Request(Request::new(RequestId::from(id), method.into(), params))))
}

fn open(s: &mut Server, text: &str) {
    s.handle(Message::Notification(Notification::new(
        "textDocument/didOpen".into(),
        json!({"textDocument": {"uri": "untitled:a", "languageId": "efa", "version": 1, "text": text}}),
    )));
}

#[test]
fn positions_at_the_end_of_the_number_range() {
    let mut s = Server::new(None);
    request(&mut s, 1, "initialize", json!({"capabilities": {}}));
    open(&mut s, "fn f() {\n    ret\n}\n");
    let at = json!({"textDocument": {"uri": "untitled:a"}, "position": {"line": u32::MAX, "character": u32::MAX}});
    for (id, method) in ["hover", "definition", "completion", "signatureHelp"].iter().enumerate() {
        let out = request(&mut s, i32::try_from(id).unwrap() + 2, &format!("textDocument/{method}"), at.clone());
        assert!(!out.contains("internal error"), "{method}: {out}");
    }
}

#[test]
fn a_huge_content_length_is_not_allocated() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_efescript"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    child.stdin.take().expect("stdin").write_all(b"Content-Length: 18446744073709551615\r\n\r\n{}").expect("write");
    let out = child.wait_with_output().expect("wait");
    // Ended by the end of input (no `exit` came), not by an abort.
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn the_server_goes_on_after_a_malformed_message() {
    let frame = |body: &str| format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let mut input = frame("[[[[");
    input += &frame(&"[".repeat(100_000));
    input += "Content-Length: nope\r\n\r\n";
    input += &frame(r#"{"jsonrpc":"2.0","id":7,"method":"initialize","params":{"capabilities":{}}}"#);
    let mut out = Vec::new();
    serve(&mut Server::new(None), &mut input.as_bytes(), &mut out).expect("serve");
    assert!(String::from_utf8_lossy(&out).contains("\"id\":7"));
}

#[test]
fn listing_a_line_past_the_end_of_the_source() {
    let m = assemble("export fn main() {\n    nop\n    ret\n}\n", "doc.efa").expect("assembles");
    let mut data = m.data().clone();
    for e in data.lines.funcs.iter_mut().flat_map(|f| f.entries.iter_mut()) {
        e.line = u32::MAX;
    }
    let module = Module::new(data).expect("verifies");
    let reg = std_registry::<CaptureHost>(&StdOptions::default());
    let mut dbg = Debugger::new(module, &reg.imports(), "main", None).expect("debugger");
    dbg.add_source("doc.efa", "one line\n");
    let mut out = Vec::new();
    dbg.command("list", &mut StdEnv::new(CaptureHost::new()), &mut out).expect("list");
}

#[test]
fn a_namespace_of_very_many_segments_is_an_error() {
    let name = vec!["a"; 100_000].join(".");
    let mut ix = ApiIndex {
        namespaces: vec![NamespaceInfo { name: name.clone(), version: 1, owner: "t".into(), doc: String::new() }],
        functions: vec![HostFn::new(&name, "f")],
        ..ApiIndex::default()
    };
    ix.sort();
    assert!(efescript::rustgen::generate(&ix).unwrap_err().to_string().contains("segments"));
    assert!(efescript::cgen::generate(&ix).is_err());
}

#[cfg(unix)]
#[test]
fn an_endless_file_is_an_error() {
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_efescript")).args(args).output().expect("run");
    for args in [["api", "/dev/zero"], ["inspect", "/dev/zero"], ["run", "/dev/zero"]] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stderr).contains("larger than"), "{args:?}");
    }
}
