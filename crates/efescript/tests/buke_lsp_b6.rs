//! B6 / P15 acceptance and feature-table integration tests for the Büke language server.

use efescript::lsp::Server;
use efevm::api::{ApiIndex, ApiType, HostFn, NamespaceInfo, Prim, StructDesc};
use lsp_server::{Message, Notification, Request, RequestId};
use serde_json::{json, Value};
use std::path::PathBuf;

fn api_index() -> ApiIndex {
    let ns = |n: &str| NamespaceInfo { name: n.into(), version: 1, owner: "engine".into(), doc: format!("The {n} namespace.") };
    let mut transform = StructDesc::repr_c(
        "Transform",
        "engine",
        "Entity transform.",
        &[("position".into(), Prim::F32, 2, "World position.".into()), ("rotation".into(), Prim::F32, 1, String::new())],
    )
    .expect("Transform layout");
    transform.component = Some(1);
    let vec2_wire = StructDesc::repr_c(
        "BukeVec2",
        "",
        "Wire Vec2.",
        &[("x".into(), Prim::F64, 1, String::new()), ("y".into(), Prim::F64, 1, String::new())],
    )
    .expect("BukeVec2 layout");
    let pair = StructDesc::repr_c(
        "Pair",
        "math_mod",
        "A pair of ints.",
        &[("a".into(), Prim::I32, 1, String::new()), ("b".into(), Prim::I32, 1, String::new())],
    )
    .expect("Pair layout");
    let mut ix = ApiIndex {
        game: "b6".into(),
        namespaces: vec![
            ns("engine.log"),
            ns("engine.time"),
            ns("engine.world"),
            NamespaceInfo { name: "math_mod".into(), version: 1, owner: "math_mod".into(), doc: "Math provider mod.".into() },
        ],
        types: vec![transform, vec2_wire, pair],
        functions: vec![
            HostFn::new("engine.log", "info").param("msg", ApiType::Str).doc("Logs a line."),
            HostFn::new("engine.world", "spawn").result("e", ApiType::Entity).doc("Spawns an entity."),
            HostFn::new("engine.world", "get").param("e", ApiType::Entity).param("t", ApiType::I32).doc("Reads a component."),
            HostFn::new("math_mod", "format_vec")
                .param("pos", ApiType::Struct("BukeVec2".into()))
                .param("label", ApiType::Str)
                .param("__buke_out_str", ApiType::Bytes)
                .result("written", ApiType::I64)
                .doc("Formats a vector."),
            HostFn::new("math_mod", "encode")
                .param("seed", ApiType::I32)
                .param("__buke_out_bytes", ApiType::Bytes)
                .result("written", ApiType::I64)
                .doc("Encodes bytes."),
            HostFn::new("math_mod", "make_pair")
                .param("a", ApiType::I32)
                .param("b", ApiType::I32)
                .param("__buke_out_struct", ApiType::Struct("Pair".into()))
                .doc("Builds a pair."),
            HostFn::new("math_mod", "shift_vec")
                .param("v", ApiType::Struct("BukeVec2".into()))
                .param("__buke_out_struct", ApiType::Struct("BukeVec2".into()))
                .doc("Shifts a vector."),
        ],
        events: vec![],
    };
    ix.sort();
    ix
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("efescript_buke_lsp_b6_{name}_{}", std::process::id()));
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

struct Session {
    server: Server,
    dir: PathBuf,
    uri: String,
}

impl Session {
    fn new(name: &str, with_api: bool) -> Session {
        let dir = temp_dir(name);
        let api = if with_api {
            let p = dir.join("game.efapi");
            std::fs::write(&p, api_index().to_json()).expect("write efapi");
            Some(p)
        } else {
            None
        };
        let mut server = Server::new(api);
        server.handle(req(1, "initialize", json!({"capabilities": {}})));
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

    fn symbols(&mut self) -> Value {
        let out = self.server.handle(req(5, "textDocument/documentSymbol", json!({"textDocument": {"uri": self.uri}})));
        result(&out, 5)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn lsp_inherited_member() {
    let mut s = Session::new("inherited", false);
    let src = "\
class Base:
    var hp: int = 10
    func speak() -> str:
        \"\"\"Base greeting.\"\"\"
        return \"base\"

class Mid(Base):
    var armor: int = 3
    func guard() -> bool:
        return true

class Sub(Mid):
    func speak() -> str:
        \"\"\"Sub greeting.\"\"\"
        return \"sub\"

func use_sub():
    var sub := Sub()
    var _a := sub.hp
    var _b := sub.guard()
    var _c := sub.speak()
";
    assert_eq!(s.open(src), Vec::<Value>::new());

    // Hover on inherited field `hp` (line 18, `    var _a := sub.hp` -> `hp` at col 18).
    let hp_hover = s.hover(18, 19);
    assert!(hp_hover.contains("Base.hp: int"), "{hp_hover}");
    assert!(hp_hover.contains("Declared on `Base` (inherited)."), "{hp_hover}");

    // Definition on inherited field `hp` jumps to `Base` line 1 col 8.
    let hp_def = s.ask("textDocument/definition", 18, 19);
    assert_eq!(hp_def["range"]["start"], json!({"line": 1, "character": 8}), "{hp_def}");

    // Definition on inherited method `guard` jumps to `Mid` line 8 col 9.
    let g_def = s.ask("textDocument/definition", 19, 19);
    assert_eq!(g_def["range"]["start"], json!({"line": 8, "character": 9}), "{g_def}");

    // Hover on overridden method `speak` shows declaring class and override origin.
    let sp_hover = s.hover(20, 19);
    assert!(sp_hover.contains("Declared on `Sub`."), "{sp_hover}");
    assert!(sp_hover.contains("Overrides `Base.speak` (line 3)."), "{sp_hover}");
    assert!(sp_hover.contains("Sub greeting."), "{sp_hover}");

    // Incomplete edit `    sub.` still offers all inherited members from last-valid index.
    let edited = src.replace("    var _c := sub.speak()\n", "    var _c := sub.speak()\n    sub.\n");
    assert!(!s.change(&edited).is_empty());
    let items = s.labels(21, 8);
    assert_eq!(items, ["armor", "guard", "hp", "speak"], "{items:?}");
}

#[test]
fn lsp_super_definition() {
    let mut s = Session::new("super_def", false);
    let src = "\
class Base:
    var tag: str = \"b\"
    func init(tag: str):
        self.tag = tag
    func speak() -> str:
        \"\"\"Base speak.\"\"\"
        return self.tag

class Mid(Base):
    var level: int = 1

class Sub(Mid):
    func init(tag: str):
        super.init(tag)
    func speak() -> str:
        func helper() -> str:
            return super.speak()
        return helper()
";
    assert_eq!(s.open(src), Vec::<Value>::new());

    // `super.init` (line 13, `init` at col 14) jumps to `Base.init` (line 2, col 9).
    let init_def = s.ask("textDocument/definition", 13, 15);
    assert_eq!(init_def["range"]["start"], json!({"line": 2, "character": 9}), "{init_def}");

    // `super.speak` inside nested `helper` (line 16, `speak` at col 25) jumps to `Base.speak` (line 4, col 9).
    let sp_def = s.ask("textDocument/definition", 16, 26);
    assert_eq!(sp_def["range"]["start"], json!({"line": 4, "character": 9}), "{sp_def}");

    // Hover on `super.speak` shows parent implementation and declaring class.
    let sp_hover = s.hover(16, 26);
    assert!(sp_hover.contains("super.speak() -> str"), "{sp_hover}");
    assert!(sp_hover.contains("Base"), "{sp_hover}");

    // Hover on `super` keyword points at immediate parent `Mid`.
    let sup_kw = s.ask("textDocument/definition", 16, 20);
    assert_eq!(sup_kw["range"]["start"], json!({"line": 8, "character": 6}), "{sup_kw}");

    // Completion after `super.` inside `init` offers `init` and `speak`, never fields (`tag`, `level`).
    let edited = src.replace("        super.init(tag)\n", "        super.init(tag)\n        super.\n");
    assert!(!s.change(&edited).is_empty());
    let init_items = s.labels(14, 14);
    assert_eq!(init_items, ["init", "speak"], "{init_items:?}");

    // Completion after `super.` inside ordinary method offers `speak` only (no `init`, no fields).
    let edited2 = src.replace("        return helper()\n", "        super.\n        return helper()\n");
    assert!(!s.change(&edited2).is_empty());
    let meth_items = s.labels(17, 14);
    assert_eq!(meth_items, ["speak"], "{meth_items:?}");
}

#[test]
fn lsp_capture_scope() {
    let mut s = Session::new("capture", false);
    let src = "\
func outer(scale: int) -> int:
    var count: int = 0
    if true:
        var count: str = \"inner\"
        func read_inner() -> str:
            return count
        var _s := read_inner()
    func bump(delta: int) -> int:
        count += delta
        return count * scale
    var add := fn(k: int) -> int: k + count
    return add(bump(1))
";
    assert_eq!(s.open(src), Vec::<Value>::new());

    // Inside `read_inner` (line 5), `count` resolves to shadowed inner `count: str` (line 3 col 12).
    let inner_def = s.ask("textDocument/definition", 5, 20);
    assert_eq!(inner_def["range"]["start"], json!({"line": 3, "character": 12}), "{inner_def}");
    let inner_hover = s.hover(5, 20);
    assert!(inner_hover.contains("Captured from enclosing scope."), "{inner_hover}");
    assert!(inner_hover.contains("str"), "{inner_hover}");

    // Inside `bump` (line 8), `count += delta` resolves to outer `count: int` (line 1 col 8).
    let outer_def = s.ask("textDocument/definition", 8, 9);
    assert_eq!(outer_def["range"]["start"], json!({"line": 1, "character": 8}), "{outer_def}");
    let outer_hover = s.hover(8, 9);
    assert!(outer_hover.contains("Captured from enclosing scope."), "{outer_hover}");
    assert!(outer_hover.contains("int"), "{outer_hover}");

    // Inside lambda `fn(k: int)` (line 10), `count` resolves to outer `count` (line 1 col 8).
    let lam_def = s.ask("textDocument/definition", 10, 40);
    assert_eq!(lam_def["range"]["start"], json!({"line": 1, "character": 8}), "{lam_def}");

    // Completion inside `bump` includes captured `count`, `scale`, local `delta`, and `outer`.
    let edited = src.replace("        return count * scale\n", "        \n        return count * scale\n");
    s.change(&edited);
    let items = s.labels(9, 8);
    for expected in ["count", "scale", "delta", "bump", "outer"] {
        assert!(items.iter().any(|x| x == expected), "{expected} missing from {items:?}");
    }
}

#[test]
fn lsp_provider_logical_signature() {
    let mut s = Session::new("provider", true);
    std::fs::create_dir_all(s.dir.join("src")).expect("src");
    std::fs::write(s.dir.join("mod.toml"), "[mod]\nid = \"demo\"\nversion = \"1.0.0\"\n").expect("mod.toml");
    s.uri = format!("file://{}/src/main.buke", s.dir.display());
    let src = "\
import math_mod

@provide
func tag_item(code: i32, raw: bytes) -> str:
    \"\"\"Tags an item.\"\"\"
    return \"ok\"

func use_providers():
    var _s := math_mod.format_vec(Vec2(1.0, 2.0), \"hi\")
    var _b := math_mod.encode(7)
    var _p := math_mod.make_pair(1, 2)
    var _v := math_mod.shift_vec(Vec2(0.0, 0.0))
    var _t := tag_item(1, bytes(\"a\"))
";
    assert_eq!(s.open(src), Vec::<Value>::new());

    // Imported providers hide `__buke_out_*` and `BukeVec2`.
    let sig_fmt = s.ask("textDocument/signatureHelp", 8, 50);
    assert_eq!(sig_fmt["signatures"][0]["label"], "format_vec(pos: Vec2, label: str) -> str", "{sig_fmt}");
    assert_eq!(sig_fmt["activeParameter"], 1, "{sig_fmt}");
    assert_eq!(sig_fmt["signatures"][0]["parameters"].as_array().expect("params").len(), 2);

    let h_enc = s.hover(9, 25);
    assert!(h_enc.contains("math_mod.encode(seed: int) -> bytes"), "{h_enc}");
    assert!(!h_enc.contains("__buke_out_bytes"), "{h_enc}");

    let h_pair = s.hover(10, 25);
    assert!(h_pair.contains("math_mod.make_pair(a: int, b: int) -> Pair"), "{h_pair}");
    assert!(!h_pair.contains("__buke_out_struct"), "{h_pair}");

    let h_vec = s.hover(11, 25);
    assert!(h_vec.contains("math_mod.shift_vec(v: Vec2) -> Vec2"), "{h_vec}");
    assert!(!h_vec.contains("BukeVec2"), "{h_vec}");

    // Local `@provide` preserves logical ABI types (`i32`, `bytes`, `str`).
    let h_local = s.hover(12, 16);
    assert!(h_local.contains("@provide func tag_item(code: i32, raw: bytes) -> str"), "{h_local}");
    let sig_local = s.ask("textDocument/signatureHelp", 12, 26);
    assert_eq!(sig_local["signatures"][0]["label"], "tag_item(code: i32, raw: bytes) -> str", "{sig_local}");

    // Completion on `math_mod.` shows logical signatures without hidden buffers.
    let edited = src.replace("    var _t := tag_item(1, bytes(\"a\"))\n", "    math_mod.\n    var _t := tag_item(1, bytes(\"a\"))\n");
    assert!(!s.change(&edited).is_empty());
    let comp = s.ask("textDocument/completion", 12, 13);
    let text = comp.to_string();
    assert!(text.contains("format_vec(pos: Vec2, label: str) -> str"), "{text}");
    assert!(!text.contains("__buke_out_"), "{text}");
    assert!(!text.contains("BukeVec2"), "{text}");
}

#[test]
fn lsp_utf16_recovery() {
    let mut s = Session::new("utf16_recovery", false);
    let src = "class Dog:\r\n    var name: str = \"😀\"\r\n    func bark() -> str:\r\n        return self.name\r\nfunc run(x: Any) -> str:\r\n    var prefix := \"😀日本語\"\r\n    if x is Dog:\r\n        return x.bark()\r\n    return prefix\r\n";
    assert_eq!(s.open(src), Vec::<Value>::new());

    // Hover over `prefix` on line 8 (`    return prefix`).
    assert!(s.hover(8, 12).contains("str"));

    // Document symbols handle CRLF line endings cleanly.
    let syms = s.symbols();
    assert_eq!(syms[0]["name"], "Dog");
    assert_eq!(syms[0]["range"]["start"]["line"], 0);
    assert_eq!(syms[0]["range"]["end"]["line"], 3);

    // Diagnostics use UTF-16 columns with surrogate pairs (emoji = 2 UTF-16 units) and CJK.
    let broken = "var s := \"😀日本\" + missing\r\n";
    let diags = s.change(broken);
    assert_eq!(diags.len(), 1, "{diags:?}");
    // `"var s := \""` (10) + `"😀"` (2) + `"日本"` (2) + `"\" + "` (4) = 18.
    assert_eq!(diags[0]["range"]["start"], json!({"line": 0, "character": 18}), "{diags:?}");
    assert_eq!(diags[0]["range"]["end"], json!({"line": 0, "character": 25}), "{diags:?}");

    // Recover last-valid index after restoring valid source and introducing an incomplete edit inside `if x is Dog:`.
    assert_eq!(s.change(src), Vec::<Value>::new());
    let edited = src.replace("        return x.bark()\r\n", "        x.\r\n        return x.bark()\r\n");
    assert!(!s.change(&edited).is_empty());
    // Narrowed `x.` inside `if x is Dog:` still resolves to `Dog` members from the kept index.
    assert_eq!(s.labels(7, 10), ["bark", "name"]);
    // Outside `if x is Dog:`, `x.` stays `Any` (only safe ops).
    let edited2 = src.replace("    return prefix\r\n", "    x.\r\n    return prefix\r\n");
    assert!(!s.change(&edited2).is_empty());
    let any_ops = s.labels(8, 6);
    assert!(!any_ops.iter().any(|x| x == "bark" || x == "name"), "{any_ops:?}");
    assert!(any_ops.iter().any(|x| x == "len"), "{any_ops:?}");
}

#[test]
fn feature_completion() {
    let mut s = Session::new("feat_completion", true);
    let src = "\
from engine import world, Transform
class Base:
    var id: int = 1
    func ping() -> int:
        return self.id
class Sub(Base):
    func go(x: Any, b: bytes):
        var t := world.get(world.spawn(), Transform)
        var _ = t
        var _b := b
        var _x := x
";
    assert_eq!(s.open(src), Vec::<Value>::new());

    // Bare position inside `Sub.go` includes constructors (`Sub`, `Base`, `Transform`), `self`, `super`, prelude, `bytes`, `spawn_task`, keywords (`await`, `fn`, `super`).
    let bare = s.labels(10, 8);
    for name in ["Base", "Sub", "Transform", "Vec2", "bytes", "spawn_task", "map", "filter", "sorted", "self", "super", "await", "fn"] {
        assert!(bare.iter().any(|x| x == name), "{name} missing from {bare:?}");
    }

    // `bytes` receiver offers only `is_empty`, `len`.
    let e_bytes = src.replace("        var _b := b\n", "        b.\n        var _b := b\n");
    s.change(&e_bytes);
    assert_eq!(s.labels(9, 10), ["is_empty", "len"]);

    // `Any` receiver offers ONLY safe dynamic operations (never `id`, `ping`, `position`).
    let e_any = src.replace("        var _x := x\n", "        x.\n        var _x := x\n");
    s.change(&e_any);
    let any_items = s.labels(10, 10);
    assert_eq!(any_items, ["copy", "get", "has", "is_empty", "keys", "len", "pop", "push", "sort"], "{any_items:?}");

    // `await ` offers valid await operations.
    let e_await = src.replace("        var _x := x\n", "        await \n        var _x := x\n");
    s.change(&e_await);
    let await_items = s.labels(10, 14);
    assert_eq!(await_items, ["next_frame", "time.next_frame", "time.sleep"], "{await_items:?}");

    // Struct fields.
    let e_struct = src.replace("        var _ = t\n", "        t.\n        var _ = t\n");
    s.change(&e_struct);
    assert_eq!(s.labels(8, 10), ["position", "rotation"]);

    // Decorator completion includes the system-side decorators.
    let e_dec = "@\n";
    s.change(e_dec);
    assert_eq!(s.labels(0, 1), ["client_system", "component", "event", "hybrid_system", "provide", "script", "server_system"]);
}

#[test]
fn system_side_hover_shows_decorator() {
    let mut s = Session::new("system_side_hover", false);
    let src = "@server_system\nfunc tick(dt: float):\n    pass\n@client_system\n@script\nclass Cam:\n    pass\n";
    assert_eq!(s.open(src), Vec::<Value>::new());
    let tick_hover = s.hover(1, 6);
    assert!(tick_hover.contains("@server_system func tick(dt: float)"), "{tick_hover}");
    assert!(tick_hover.contains("server engines"), "{tick_hover}");
    let cam_hover = s.hover(5, 7);
    assert!(cam_hover.contains("@client_system @script class Cam"), "{cam_hover}");
    assert!(cam_hover.contains("client engines"), "{cam_hover}");
}

#[test]
fn feature_hover() {
    let mut s = Session::new("feat_hover", false);
    let src = "\
from std import time
class Base:
    \"\"\"Base docs.\"\"\"
    func act(n: int = 2) -> int:
        \"\"\"Base act.\"\"\"
        return n
class Sub(Base):
    func act(n: int = 2) -> int:
        \"\"\"Sub act.\"\"\"
        return n + 1
func sleeper():
    await time.sleep(0.1)
func caller():
    sleeper()
func check(x: Any):
    var b := bytes(\"ok\")
    var _s := sorted([2, 1])
    if x is Sub:
        var _r := x.act()
        var _y := x
    var _ = b
    caller()
";
    assert_eq!(s.open(src), Vec::<Value>::new());

    // Hover on `Sub.act` shows declaring class, override origin, default, doc.
    let h_act = s.hover(18, 21);
    assert!(h_act.contains("Declared on `Sub`."), "{h_act}");
    assert!(h_act.contains("Overrides `Base.act` (line 4)."), "{h_act}");
    assert!(h_act.contains("`n = 2`"), "{h_act}");
    assert!(h_act.contains("Sub act."), "{h_act}");

    // Hover on narrowed `x` shows narrowed type `Sub` and declared type `Any`.
    let h_narrow = s.hover(19, 18);
    assert!(h_narrow.contains("`x`: Sub"), "{h_narrow}");
    assert!(h_narrow.contains("Declared type: `Any`."), "{h_narrow}");

    // Hover on `caller` shows transitive suspension capability with chain.
    let h_caller = s.hover(21, 6);
    assert!(h_caller.contains("may suspend"), "{h_caller}");
    assert!(h_caller.contains("sleeper"), "{h_caller}");

    // Hover on `sorted` shows prelude metadata.
    let h_sorted = s.hover(16, 16);
    assert!(h_sorted.contains("sorted"), "{h_sorted}");
    assert!(h_sorted.contains("prelude"), "{h_sorted}");

    // Hover on `b` shows `bytes`.
    let h_bytes = s.hover(20, 12);
    assert!(h_bytes.contains("bytes"), "{h_bytes}");
}

#[test]
fn feature_definition() {
    let mut s = Session::new("feat_def", false);
    let src = "\
class Base:
    var field: int = 1
    func init(v: int):
        self.field = v
    func show() -> int:
        return self.field
class Sub(Base):
    pass
func run() -> int:
    var sub := Sub(5)
    var cb := sub.show
    var xs := sorted([3, 1, 2])
    var _ = sub.field
    return cb() + xs[0]
";
    assert_eq!(s.open(src), Vec::<Value>::new());

    // Constructor call `Sub(5)` jumps to inherited `Base.init` (line 2, col 9).
    let ctor_def = s.ask("textDocument/definition", 9, 16);
    assert_eq!(ctor_def["range"]["start"], json!({"line": 2, "character": 9}), "{ctor_def}");

    // Bound method `sub.show` jumps to `Base.show` (line 4, col 9).
    let bm_def = s.ask("textDocument/definition", 10, 19);
    assert_eq!(bm_def["range"]["start"], json!({"line": 4, "character": 9}), "{bm_def}");

    // Prelude call `sorted` jumps to virtual `buke://prelude.buke` at `func sorted`.
    let pre_def = s.ask("textDocument/definition", 11, 16);
    assert_eq!(pre_def["uri"], "buke://prelude.buke", "{pre_def}");
    assert!(pre_def["range"]["start"]["line"].as_u64().expect("line") > 50, "{pre_def}");

    // Inherited field `sub.field` jumps to `Base.field` (line 1, col 8).
    let fld_def = s.ask("textDocument/definition", 12, 18);
    assert_eq!(fld_def["range"]["start"], json!({"line": 1, "character": 8}), "{fld_def}");
}

#[test]
fn feature_signature_help() {
    let mut s = Session::new("feat_sig", false);
    let src = "\
from std import time
class Greeter:
    func init(prefix: str, loud: bool = false):
        pass
    func greet(name: str, times: int = 1) -> str:
        return name
func run():
    var g := Greeter(\"hi\", true)
    var cb := g.greet
    var lam := fn(a: int, b: str) -> bool: true
    var _1 := g.greet(\"world\", 2)
    var _2 := cb(\"world\", 2)
    var _3 := lam(1, \"x\")
    var _4 := sorted([1, 2], key = fn(x): x)
    var _5 := bytes(\"abc\")
    spawn_task(run)
    await time.sleep(0.5)
";
    assert_eq!(s.open(src), Vec::<Value>::new());

    // Constructor.
    let ctor = s.ask("textDocument/signatureHelp", 7, 28);
    assert_eq!(ctor["signatures"][0]["label"], "Greeter(prefix: str, loud: bool) -> Greeter", "{ctor}");
    assert_eq!(ctor["activeParameter"], 1);

    // Virtual method call.
    let meth = s.ask("textDocument/signatureHelp", 10, 32);
    assert_eq!(meth["signatures"][0]["label"], "greet(name: str, times: int) -> str", "{meth}");
    assert_eq!(meth["activeParameter"], 1);

    // Bound method variable call.
    let bound = s.ask("textDocument/signatureHelp", 11, 27);
    assert_eq!(bound["signatures"][0]["label"], "cb(name: str, times: int) -> str", "{bound}");
    assert_eq!(bound["activeParameter"], 1);

    // Lambda variable call.
    let lam = s.ask("textDocument/signatureHelp", 12, 22);
    assert_eq!(lam["signatures"][0]["label"], "lam(a: int, b: str) -> bool", "{lam}");
    assert_eq!(lam["activeParameter"], 1);

    // Prelude keyword call.
    let pre = s.ask("textDocument/signatureHelp", 13, 35);
    assert_eq!(pre["signatures"][0]["label"], "sorted(items: List, key) -> List", "{pre}");
    assert_eq!(pre["activeParameter"], 1);

    // `bytes` builtin.
    let b = s.ask("textDocument/signatureHelp", 14, 21);
    assert_eq!(b["signatures"][0]["label"], "bytes(value)", "{b}");

    // `spawn_task`.
    let sp = s.ask("textDocument/signatureHelp", 15, 16);
    assert_eq!(sp["signatures"][0]["label"], "spawn_task(callable, ...args)", "{sp}");

    // `await time.sleep`.
    let sl = s.ask("textDocument/signatureHelp", 16, 22);
    assert_eq!(sl["signatures"][0]["label"], "sleep(seconds: float)", "{sl}");
}

#[test]
fn feature_diagnostics() {
    let mut s = Session::new("feat_diags", true);

    // Inheritance cycle.
    let d = s.open("class A(B):\n    pass\nclass B(A):\n    pass\n");
    assert!(d.iter().any(|x| x["message"].as_str().unwrap_or("").contains("cycle")), "{d:?}");

    // Invalid override.
    let d = s.change(
        "class Base:\n    func f(x: int) -> int:\n        return x\nclass Sub(Base):\n    func f(x: str) -> int:\n        return 1\n",
    );
    assert!(d.iter().any(|x| x["message"].as_str().unwrap_or("").contains("override")), "{d:?}");

    // Unknown field.
    let d = s.change("class A:\n    var x: int = 1\nfunc f():\n    var a := A()\n    var _ = a.nope\n");
    assert!(d.iter().any(|x| x["message"].as_str().unwrap_or("").contains("nope")), "{d:?}");

    // Invalid writeback on rvalue struct.
    let d = s.change("from engine import world, Transform\nfunc f():\n    world.get(world.spawn(), Transform).position.x = 1.0\n");
    assert!(!d.is_empty(), "expected invalid writeback diagnostic");

    // Bad capture (mutating a constant).
    let d = s.change("func f():\n    const X: int = 1\n    func g():\n        X = 2\n");
    assert!(d.iter().any(|x| x["message"].as_str().unwrap_or("").contains("constant")), "{d:?}");

    // Invalid type test (`List[int]` erased).
    let d = s.change("func f(x: Any) -> bool:\n    return x is List[int]\n");
    assert!(d.iter().any(|x| x["message"].as_str().unwrap_or("").contains("parameterized")), "{d:?}");

    // Forbidden suspension (transitive in `init`).
    let d = s.change("from engine import time\nfunc wait():\n    await time.sleep(0.1)\nfunc init():\n    wait()\n");
    assert!(d.iter().any(|x| x["message"].as_str().unwrap_or("").contains("not allowed")), "{d:?}");

    // Mod ABI error (`@provide` with `List` param).
    std::fs::create_dir_all(s.dir.join("src")).expect("src");
    std::fs::write(s.dir.join("mod.toml"), "[mod]\nid = \"badmod\"\nversion = \"1.0.0\"\n").expect("mod.toml");
    s.uri = format!("file://{}/src/main.buke", s.dir.display());
    let d = s.open("@provide\nfunc bad(xs: List):\n    pass\n");
    assert!(d.iter().any(|x| x["message"].as_str().unwrap_or("").contains("cannot cross mods")), "{d:?}");
}

#[test]
fn feature_document_symbols() {
    let mut s = Session::new("feat_symbols", true);
    std::fs::create_dir_all(s.dir.join("src")).expect("src");
    std::fs::write(s.dir.join("mod.toml"), "[mod]\nid = \"syms\"\nversion = \"1.0.0\"\n").expect("mod.toml");
    s.uri = format!("file://{}/src/main.buke", s.dir.display());
    let src = "\
@component
class Coin:
    value: i32

@event
class Picked:
    amount: i32

@provide
func score(n: i32) -> str:
    func inner() -> int:
        return 1
    var _ = inner()
    return \"ok\"

class Plain:
    var hp: int = 1
    func tick():
        func step():
            pass
        step()

@script
class Runner:
    var speed: float = 1.0
    func ready(e: Entity):
        pass
";
    assert_eq!(s.open(src), Vec::<Value>::new());
    let syms = s.symbols();
    let arr = syms.as_array().expect("symbols");
    let names: Vec<&str> = arr.iter().filter_map(|v| v["name"].as_str()).collect();
    assert_eq!(names, ["Coin", "Picked", "score", "Plain", "Runner"], "{syms}");
    assert_eq!(arr[0]["kind"], 23); // Component -> Struct
    assert_eq!(arr[0]["children"][0]["name"], "value");
    assert_eq!(arr[1]["kind"], 23); // Event -> Struct
    assert_eq!(arr[1]["children"][0]["name"], "amount");
    assert_eq!(arr[2]["detail"], "@provide func score(n: i32) -> str");
    assert_eq!(arr[2]["children"][0]["name"], "inner");
    assert_eq!(arr[3]["children"][0]["name"], "hp");
    assert_eq!(arr[3]["children"][1]["name"], "tick");
    assert_eq!(arr[3]["children"][1]["children"][0]["name"], "step");
    assert_eq!(arr[4]["children"][0]["name"], "speed");
    assert_eq!(arr[4]["children"][1]["name"], "ready");
}

#[test]
fn no_api_standalone_std_and_no_engine_cascade() {
    let mut s = Session::new("standalone_no_api", false);
    let src = "\
from engine import world, Transform
from std import time, math

func f(e: Entity) -> float:
    var _t := world.get(e, Transform)
    var _ms := time.now_ms()
    return math.floor(1.5)
";
    // Missing engine API produces NO cascading unresolved-engine diagnostics.
    assert_eq!(s.open(src), Vec::<Value>::new());

    // `std.` and `time.` offer standalone functions and await intrinsics.
    let edited = src.replace("    return math.floor(1.5)\n", "    time.\n    return math.floor(1.5)\n");
    s.change(&edited);
    let t_items = s.labels(6, 9);
    for expected in ["next_frame", "now_ms", "sleep", "unix_ms"] {
        assert!(t_items.iter().any(|x| x == expected), "{expected} missing from {t_items:?}");
    }

    // Real errors are still reported even when engine imports are present.
    let bad = "from engine import world\nvar x: int = \"bad\"\nfunc f():\n    world.spawn()\n";
    let diags = s.change(bad);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert!(diags[0]["message"].as_str().unwrap_or("").contains("mismatched types"), "{diags:?}");
}

#[test]
fn every_prefix_never_panics() {
    let sample = include_str!("fixtures/buke_lsp_sample.buke");
    for with_api in [false, true] {
        let mut s = Session::new(if with_api { "prefix_fuzz_api" } else { "prefix_fuzz_no_api" }, with_api);
        s.open("");
        for (idx, _) in sample.char_indices() {
            let prefix = &sample[..idx];
            let _ = s.change(prefix);
            let line = u32::try_from(prefix.matches('\n').count()).unwrap_or(0);
            let col = u32::try_from(prefix.rsplit('\n').next().unwrap_or("").encode_utf16().count()).unwrap_or(0);
            for method in ["textDocument/hover", "textDocument/completion", "textDocument/definition", "textDocument/signatureHelp"] {
                let out =
                    s.server.handle(req(9, method, json!({"textDocument": {"uri": s.uri}, "position": {"line": line, "character": col}})));
                let resp = out.iter().find_map(|m| match m {
                    Message::Response(r) if r.id == RequestId::from(9) => Some(r),
                    _ => None,
                });
                let r = resp.expect("response");
                assert!(r.response_result.is_ok(), "error on prefix {idx} ({method}): {:?}", r.response_result);
            }
            let out = s.server.handle(req(5, "textDocument/documentSymbol", json!({"textDocument": {"uri": s.uri}})));
            assert!(result(&out, 5).is_array());
        }
    }
}
