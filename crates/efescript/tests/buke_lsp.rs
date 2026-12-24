//! E6.4: the language server on `.buke` files, driven through `Server::handle`. No engine code
//! runs: the API index is built here and read from a `.efapi` file.

use efescript::lsp::Server;
use efevm::api::{ApiIndex, ApiType, HostFn, NamespaceInfo, Prim, StructDesc};
use lsp_server::{Message, Notification, Request, RequestId};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn index() -> ApiIndex {
    let ns = |n: &str| NamespaceInfo { name: n.into(), version: 1, owner: "engine".into(), doc: format!("The {n} namespace.") };
    let transform = StructDesc::repr_c(
        "Transform",
        "engine",
        "Where an entity is.",
        &[("position".into(), Prim::F32, 2, "World position.".into()), ("rotation".into(), Prim::F32, 1, String::new())],
    )
    .expect("layout");
    let mut transform = transform;
    transform.component = Some(1);
    let mut ix = ApiIndex {
        game: "t".into(),
        namespaces: vec![ns("engine.log"), ns("engine.world")],
        types: vec![transform],
        functions: vec![
            HostFn::new("engine.log", "info").param("msg", ApiType::Str).doc("Logs a line."),
            HostFn::new("engine.world", "spawn").result("e", ApiType::Entity).doc("Spawns an entity."),
            HostFn::new("engine.world", "get").param("e", ApiType::Entity).param("t", ApiType::I32).doc("Reads a component."),
        ],
        events: vec![],
    };
    ix.sort();
    ix
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("efescript_buke_lsp_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

fn req(id: i32, method: &str, params: Value) -> Message {
    Message::Request(Request::new(RequestId::from(id), method.to_string(), params))
}

fn notif(method: &str, params: Value) -> Message {
    Message::Notification(Notification::new(method.to_string(), params))
}

struct Session {
    server: Server,
    dir: PathBuf,
    uri: String,
}

impl Session {
    fn new(name: &str) -> Session {
        let dir = temp_dir(name);
        let api = dir.join("game.efapi");
        std::fs::write(&api, index().to_json()).expect("write the index");
        let mut server = Server::new(Some(api));
        let out = server.handle(req(1, "initialize", json!({"capabilities": {}})));
        let caps = &result(&out, 1)["capabilities"];
        assert_eq!(caps["documentSymbolProvider"], true);
        assert!(caps["signatureHelpProvider"].is_object());
        server.handle(notif("initialized", json!({})));
        let uri = format!("file://{}/main.buke", dir.display());
        Session { server, dir, uri }
    }

    fn open(&mut self, text: &str) -> Vec<Value> {
        let out = self.server.handle(notif(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": self.uri, "languageId": "buke", "version": 1, "text": text}}),
        ));
        diagnostics(&out)
    }

    fn change(&mut self, text: &str) -> Vec<Value> {
        let out = self.server.handle(notif(
            "textDocument/didChange",
            json!({"textDocument": {"uri": self.uri, "version": 2}, "contentChanges": [{"text": text}]}),
        ));
        diagnostics(&out)
    }

    fn ask(&mut self, method: &str, line: u32, character: u32) -> Value {
        let params = json!({"textDocument": {"uri": self.uri}, "position": {"line": line, "character": character}});
        let out = self.server.handle(req(9, method, params));
        result(&out, 9)
    }

    fn labels(&mut self, line: u32, character: u32) -> Vec<String> {
        let v = self.ask("textDocument/completion", line, character);
        let mut l: Vec<String> = v.as_array().expect("items").iter().map(|i| i["label"].as_str().expect("label").to_string()).collect();
        l.sort();
        l
    }

    fn hover(&mut self, line: u32, character: u32) -> String {
        self.ask("textDocument/hover", line, character)["contents"]["value"].as_str().unwrap_or("").to_string()
    }
}

fn result(out: &[Message], id: i32) -> Value {
    out.iter()
        .find_map(|m| match m {
            Message::Response(r) if r.id == RequestId::from(id) => Some(r.response_result.clone().expect("a result")),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no response {id} in {out:?}"))
}

fn diagnostics(out: &[Message]) -> Vec<Value> {
    out.iter()
        .find_map(|m| match m {
            Message::Notification(n) if n.method == "textDocument/publishDiagnostics" => n.params["diagnostics"].as_array().cloned(),
            _ => None,
        })
        .expect("diagnostics were published")
}

const SOURCE: &str = r#"from engine import world, log, Transform

const SPEED := 10.0

func move(e: Entity, dt: float = 0.0) -> float:
    var t := world.get(e, Transform)
    if t == null:
        return 0.0
    var step := SPEED * dt
    t.position.x += step
    log.info("moved")
    return t.position.x

@script
class Player:
    var hits := 0

    func update(e: Entity, dt: float):
        self.hits += 1
        move(e, dt)
"#;

#[test]
fn diagnostics_use_utf16_columns() {
    let mut s = Session::new("diags");
    assert_eq!(s.open(SOURCE), Vec::<Value>::new());
    let d = s.change("var a := \"\u{1F600}\" + nope\n");
    assert_eq!(d.len(), 1, "{d:?}");
    assert!(d[0]["message"].as_str().expect("message").contains("nope"));
    // the emoji is one character and two UTF-16 units
    assert_eq!(d[0]["range"]["start"], json!({"line": 0, "character": 16}));
    assert_eq!(d[0]["range"]["end"], json!({"line": 0, "character": 20}));
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn completion_of_locals_host_functions_and_fields() {
    let mut s = Session::new("completion");
    s.open(SOURCE);
    // line 9, after `    t.`
    assert_eq!(s.labels(9, 6), ["position", "rotation"]);
    // `t.position.`
    assert_eq!(s.labels(9, 15), ["dot", "length", "normalized", "x", "y"]);
    // `log.`
    assert_eq!(s.labels(10, 8), ["info"]);
    // a bare position inside `move` sees its locals, parameters and the module
    let l = s.labels(9, 4);
    for name in ["t", "step", "e", "dt", "SPEED", "move", "world", "log", "Transform", "print", "while"] {
        assert!(l.iter().any(|x| x == name), "{name} missing from {l:?}");
    }
    assert!(!l.iter().any(|x| x == "self"), "{l:?}");
    // `self.` in a method
    assert_eq!(s.labels(18, 13), ["hits", "update"]);
    // import lines
    s.change("from engine.world import \n");
    assert_eq!(s.labels(0, 25), ["get", "spawn"]);
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn incomplete_edits_keep_the_last_good_analysis() {
    let mut s = Session::new("incomplete");
    s.open(SOURCE);
    // a new line with a dangling dot: the file does not parse
    let edited = SOURCE.replace("    log.info(\"moved\")\n", "    log.info(\"moved\")\n    t.position.\n");
    assert!(!s.change(&edited).is_empty());
    assert_eq!(s.labels(11, 15), ["dot", "length", "normalized", "x", "y"]);
    assert!(s.hover(9, 4).contains("`t`: Transform?"), "{}", s.hover(9, 4));
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn hover_signature_help_and_definition() {
    let mut s = Session::new("hover");
    s.open(SOURCE);
    assert!(s.hover(10, 9).contains("engine.log.info(msg: str)"), "{}", s.hover(10, 9));
    assert!(s.hover(10, 9).contains("Logs a line."));
    assert!(s.hover(9, 6).contains("Transform.position: Vec2"), "{}", s.hover(9, 6));
    assert!(s.hover(5, 20).contains("get(entity: Entity, T) -> T?"), "{}", s.hover(5, 20));
    assert!(s.hover(19, 9).contains("func move(e: Entity, dt: float) -> float"), "{}", s.hover(19, 9));
    // nothing inside a comment or on an empty position
    assert_eq!(s.ask("textDocument/hover", 1, 0), Value::Null);

    // after `move(e, ` the second parameter is active
    let h = s.ask("textDocument/signatureHelp", 19, 16);
    assert_eq!(h["signatures"][0]["label"], "move(e: Entity, dt: float) -> float");
    assert_eq!(h["activeParameter"], 1);
    let h = s.ask("textDocument/signatureHelp", 10, 13);
    assert_eq!(h["signatures"][0]["label"], "info(msg: str)");
    assert_eq!(s.ask("textDocument/signatureHelp", 2, 3), Value::Null);

    // `step` used on line 9 is declared on line 8; `self.hits` in the class body
    let d = s.ask("textDocument/definition", 9, 21);
    assert_eq!(d["range"]["start"], json!({"line": 8, "character": 8}));
    let d = s.ask("textDocument/definition", 18, 14);
    assert_eq!(d["range"]["start"], json!({"line": 15, "character": 8}));
    let d = s.ask("textDocument/definition", 19, 9);
    assert_eq!(d["range"]["start"], json!({"line": 4, "character": 5}));
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn document_symbols_are_nested() {
    let mut s = Session::new("symbols");
    s.open(SOURCE);
    let out = s.server.handle(req(5, "textDocument/documentSymbol", json!({"textDocument": {"uri": s.uri}})));
    let v = result(&out, 5);
    let names: Vec<&str> = v.as_array().expect("symbols").iter().filter_map(|x| x["name"].as_str()).collect();
    assert_eq!(names, ["SPEED", "move", "Player"]);
    let class = &v[2];
    let members: Vec<&str> = class["children"].as_array().expect("children").iter().filter_map(|x| x["name"].as_str()).collect();
    assert_eq!(members, ["hits", "update"]);
    assert_eq!(class["range"]["start"]["line"], 14);
    assert_eq!(class["range"]["end"]["line"], 19);
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// `@component` and `@event` only compile in a mod; the mod id comes from `mod.toml`.
#[test]
fn a_file_under_mod_toml_is_analysed_as_that_mod() {
    let mut s = Session::new("mod");
    std::fs::create_dir_all(s.dir.join("src")).expect("src");
    std::fs::write(s.dir.join("mod.toml"), "[mod]\nid = \"coins\"\nversion = \"1.0.0\"\n").expect("mod.toml");
    s.uri = format!("file://{}/src/main.buke", s.dir.display());
    let src = "from engine import world\n\n@component\nclass Coin:\n    value: i32\n\nfunc f():\n    var c := world.get(world.spawn(), Coin)\n    if c != null:\n        c.value = 1\n";
    assert_eq!(s.open(src), Vec::<Value>::new());
    assert_eq!(s.labels(9, 10), ["value"]);
    // the same text outside a mod is an error
    s.uri = "file:///elsewhere/main.buke".into();
    assert!(!s.open(src).is_empty());
    let _ = std::fs::remove_dir_all(&s.dir);
}

fn bump_mtime(path: &Path) {
    let f = std::fs::OpenOptions::new().write(true).open(path).expect("open");
    f.set_modified(SystemTime::now() + Duration::from_secs(5)).expect("mtime");
}

#[test]
fn an_api_change_reanalyses_the_open_file() {
    let mut s = Session::new("reload");
    let src = "from engine import log\n\nfunc f():\n    log.warn(\"x\")\n";
    assert!(!s.open(src).is_empty(), "`warn` is not in the index yet");
    let mut ix = index();
    ix.functions.push(HostFn::new("engine.log", "warn").param("msg", ApiType::Str).doc("Warns."));
    ix.sort();
    let path = s.dir.join("game.efapi");
    std::fs::write(&path, ix.to_json()).expect("rewrite");
    bump_mtime(&path);
    let out = s.server.handle(notif("workspace/didChangeWatchedFiles", json!({"changes": []})));
    assert_eq!(diagnostics(&out), Vec::<Value>::new());
    assert_eq!(s.labels(3, 8), ["info", "warn"]);
    let _ = std::fs::remove_dir_all(&s.dir);
}
