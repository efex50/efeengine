//! Language server for `.efa` (E4.4) and `.buke` ([`buke`](self::buke)): `efescript lsp [--api FILE.efapi]` over stdio.
//!
//! [`Server`] is the whole protocol state machine: [`Server::handle`] takes one incoming
//! message and returns the messages to send, so it is testable without stdio.
//! [`run_stdio`] only frames messages around it.

mod analysis;
mod buke;
mod framing;
mod project;
mod text;

use crate::asm::{self, ast::Module, AsmOptions};
use efevm::api::ApiIndex;
use efevm::Op;
use lsp_server::{Message, Notification, Request, RequestId, Response};
use lsp_types as lt;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const INTERNAL_ERROR: i32 = -32603;
const NOT_INITIALIZED: i32 = -32002;

/// The largest document kept (a larger `didOpen`, `didChange` or `didSave` is refused).
const MAX_DOCUMENT: usize = 16 * 1024 * 1024;
/// The most diagnostics published per file.
const MAX_DIAGNOSTICS: usize = 1000;

type Reply = Result<Value, (i32, String)>;

struct Doc {
    /// The normalised file path of the URI (`None` for a non-file URI).
    path: Option<PathBuf>,
    text: String,
    version: Option<i32>,
    /// The last AST that parsed (kept while the text has syntax errors).
    module: Option<Module>,
    /// `Some` for a `.buke` document, which the Büke adapter answers for.
    buke: Option<buke::State>,
}

#[derive(Default)]
struct ApiState {
    /// The `--api` files, in the order given; their merge is `index`.
    paths: Vec<PathBuf>,
    /// The (modified time, length) of each path when the index was last loaded.
    stamps: Vec<Option<(SystemTime, u64)>>,
    index: Option<ApiIndex>,
}

#[expect(clippy::struct_excessive_bools, reason = "independent protocol flags")]
pub struct Server {
    initialized: bool,
    shutdown: bool,
    exited: bool,
    explicit_api: bool,
    watch_dynamic: bool,
    root: Option<PathBuf>,
    docs: HashMap<String, Doc>,
    api: ApiState,
    /// The diagnostics last published per URI (other files of a program are published only
    /// when they change).
    last: HashMap<String, Vec<Value>>,
    /// Per program root: the URIs of files that are not open but got diagnostics.
    extras: HashMap<PathBuf, HashSet<String>>,
}

fn log(kind: u32, message: impl Into<String>) -> Message {
    Message::Notification(Notification::new("window/logMessage".to_string(), json!({"type": kind, "message": message.into()})))
}

fn invalid(msg: impl Into<String>) -> (i32, String) {
    (INVALID_PARAMS, msg.into())
}

macro_rules! params {
    ($t:ty, $v:expr) => {
        serde_json::from_value::<$t>($v).map_err(|e| invalid(format!("malformed params: {e}")))?
    };
}

/// `file:///a/b%20c` to `/a/b c`.
fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let mut b = rest.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let digit = |c: u8| char::from(c).to_digit(16);
    while let Some((&first, tail)) = b.split_first() {
        let decoded = match tail {
            [h, l, after @ ..] if first == b'%' => {
                digit(*h).zip(digit(*l)).and_then(|(h, l)| u8::try_from((h << 4) | l).ok()).map(|v| (v, after))
            }
            _ => None,
        };
        let (byte, next) = decoded.unwrap_or((first, tail));
        out.push(byte);
        b = next;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

fn file_name_of(uri: &str) -> String {
    uri.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(uri).to_string()
}

impl Server {
    /// `api`: the `--api` file, when given on the command line.
    pub fn new(api: Option<PathBuf>) -> Server {
        Server::with_apis(api.into_iter().collect())
    }

    /// `apis`: the `--api` files, when given on the command line. Several are merged the same
    /// way as `efescript build --api` (`ApiIndex::merge`).
    pub fn with_apis(apis: Vec<PathBuf>) -> Server {
        Server {
            initialized: false,
            shutdown: false,
            exited: false,
            explicit_api: !apis.is_empty(),
            watch_dynamic: false,
            root: None,
            docs: HashMap::new(),
            api: ApiState { paths: apis, ..ApiState::default() },
            last: HashMap::new(),
            extras: HashMap::new(),
        }
    }

    /// True after the `exit` notification.
    pub fn exited(&self) -> bool {
        self.exited
    }

    /// Process exit code: 0 when `exit` followed `shutdown`, else 1.
    pub fn exit_code(&self) -> i32 {
        i32::from(!self.shutdown)
    }

    /// Whether an API index is loaded.
    pub fn has_index(&self) -> bool {
        self.api.index.is_some()
    }

    /// Handles one incoming message; returns the messages to send (responses, notifications,
    /// requests to the client). Never panics: an internal panic becomes an error response.
    pub fn handle(&mut self, msg: Message) -> Vec<Message> {
        let id = if let Message::Request(r) = &msg { Some(r.id.clone()) } else { None };
        match catch_unwind(AssertUnwindSafe(|| self.handle_inner(msg))) {
            Ok(v) => v,
            Err(_) => match id {
                Some(id) => vec![Message::Response(Response::new_err(id, INTERNAL_ERROR, "internal error".into()))],
                None => vec![log(1, "internal error while handling a notification")],
            },
        }
    }

    fn handle_inner(&mut self, msg: Message) -> Vec<Message> {
        let mut out = Vec::new();
        if self.exited {
            return out;
        }
        match msg {
            Message::Request(req) => {
                if self.initialized {
                    self.refresh(&mut out);
                }
                self.request(req, &mut out);
            }
            Message::Notification(n) => {
                if self.initialized && n.method != "exit" && n.method != "workspace/didChangeWatchedFiles" {
                    self.refresh(&mut out);
                }
                self.notification(n, &mut out);
            }
            Message::Response(_) => {}
        }
        out
    }

    // ---- the API index ----

    /// Reloads the index when one of its files changed (or `force`). True when a new index was
    /// loaded. Several files are merged with `ApiIndex::merge`; a file that fails keeps the
    /// previous index.
    fn reload(&mut self, force: bool, out: &mut Vec<Message>) -> bool {
        if self.api.paths.is_empty() {
            return false;
        }
        let stamps: Vec<Option<(SystemTime, u64)>> =
            self.api.paths.iter().map(|p| std::fs::metadata(p).ok().and_then(|m| Some((m.modified().ok()?, m.len())))).collect();
        if !force && stamps == self.api.stamps {
            return false;
        }
        self.api.stamps = stamps;
        let names: Vec<String> = self.api.paths.iter().map(|p| p.display().to_string()).collect();
        let mut indices = Vec::with_capacity(self.api.paths.len());
        for path in self.api.paths.clone() {
            let loaded =
                crate::read::text(&path).map_err(|e| e.to_string()).and_then(|t| ApiIndex::from_json(&t).map_err(|e| e.to_string()));
            match loaded {
                Ok(ix) => indices.push(ix),
                Err(e) => {
                    out.push(log(1, format!("efescript: cannot load API index {}: {e}", path.display())));
                    return false;
                }
            }
        }
        let refs: Vec<&ApiIndex> = indices.iter().collect();
        match ApiIndex::merge(&refs) {
            Ok(ix) => {
                out.push(log(3, format!("efescript: loaded API index {}", names.join(", "))));
                self.api.index = Some(ix);
                true
            }
            Err(e) => {
                out.push(log(1, format!("efescript: cannot merge API indices {}: {e}", names.join(", "))));
                false
            }
        }
    }

    fn refresh(&mut self, out: &mut Vec<Message>) {
        if self.reload(false, out) {
            let all = self.publish_all();
            out.extend(all);
        }
    }

    /// Looks for a single `*.efapi` in the workspace root (not recursive).
    fn discover(&mut self, out: &mut Vec<Message>) {
        let Some(root) = self.root.clone() else { return };
        let mut found: Vec<PathBuf> = match std::fs::read_dir(&root) {
            Ok(rd) => {
                rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "efapi") && p.is_file()).collect()
            }
            Err(_) => Vec::new(),
        };
        found.sort();
        match found.len() {
            1 => self.api.paths = found,
            0 => out.push(log(3, "efescript: no .efapi file in the workspace root; running without an API index")),
            n => out.push(log(2, format!("efescript: {n} .efapi files in the workspace root; running without an API index (use --api)"))),
        }
    }

    // ---- requests ----

    fn request(&mut self, req: Request, out: &mut Vec<Message>) {
        let Request { id, method, params } = req;
        let reply: Reply = if method == "initialize" {
            self.initialize(&params, out)
        } else if !self.initialized {
            Err((NOT_INITIALIZED, "server not initialized".into()))
        } else if self.shutdown && method != "shutdown" {
            Err((INVALID_REQUEST, "server is shutting down".into()))
        } else {
            match method.as_str() {
                "shutdown" => {
                    self.shutdown = true;
                    Ok(Value::Null)
                }
                "textDocument/hover" => self.hover(params),
                "textDocument/definition" => self.definition(params),
                "textDocument/completion" => self.completion(params),
                "textDocument/signatureHelp" => self.signature_help(params),
                "textDocument/documentSymbol" => self.document_symbols(params),
                _ => Err((METHOD_NOT_FOUND, format!("unsupported request `{method}`"))),
            }
        };
        out.push(Message::Response(match reply {
            Ok(v) => Response::new_ok(id, v),
            Err((code, msg)) => Response::new_err(id, code, msg),
        }));
    }

    fn initialize(&mut self, p: &Value, out: &mut Vec<Message>) -> Reply {
        if self.initialized {
            return Err((INVALID_REQUEST, "already initialized".into()));
        }
        let root_uri = p.pointer("/workspaceFolders/0/uri").or_else(|| p.get("rootUri")).and_then(Value::as_str).and_then(uri_to_path);
        self.root = root_uri.or_else(|| p.get("rootPath").and_then(Value::as_str).map(PathBuf::from));
        self.watch_dynamic =
            p.pointer("/capabilities/workspace/didChangeWatchedFiles/dynamicRegistration").and_then(Value::as_bool) == Some(true);
        self.initialized = true;
        if !self.explicit_api {
            self.discover(out);
        }
        self.reload(true, out);
        Ok(json!({
            "capabilities": {
                "textDocumentSync": {"openClose": true, "change": 1, "save": {"includeText": false}},
                "definitionProvider": true,
                "hoverProvider": true,
                "completionProvider": {"triggerCharacters": [".", "@"]},
                "signatureHelpProvider": {"triggerCharacters": ["(", ","]},
                "documentSymbolProvider": true
            },
            "serverInfo": {"name": "efescript-lsp", "version": env!("CARGO_PKG_VERSION")}
        }))
    }

    fn doc(&self, uri: &str) -> Result<&Doc, (i32, String)> {
        self.docs.get(uri).ok_or_else(|| invalid(format!("unknown document {uri}")))
    }

    fn hover(&self, v: Value) -> Reply {
        let p = params!(lt::HoverParams, v);
        let tp = p.text_document_position_params;
        let doc = self.doc(tp.text_document.uri.as_str())?;
        if let Some(state) = &doc.buke {
            return Ok(buke::hover(state, self.api.index.as_ref(), &doc.text, tp.position.line, tp.position.character));
        }
        let lines = text::lines(&doc.text);
        let Some(line) = lines.get(text::to_usize(tp.position.line)) else { return Ok(Value::Null) };
        let Some((s, e, word)) = text::word_at(line, text::char_col(line, tp.position.character)) else {
            return Ok(Value::Null);
        };
        let md = match self.alias_item(doc, &word) {
            Some(hit) => Some(hit.hover()),
            None => doc
                .module
                .as_ref()
                .and_then(|m| analysis::event_hover(self.api.index.as_ref(), m, tp.position.line.saturating_add(1), &word))
                .or_else(|| analysis::hover_text(self.api.index.as_ref(), &word)),
        };
        let Some(md) = md else { return Ok(Value::Null) };
        let l = tp.position.line;
        Ok(json!({
            "contents": {"kind": "markdown", "value": md},
            "range": text::range_json(l, text::utf16_col(line, s), l, text::utf16_col(line, e))
        }))
    }

    fn definition(&self, v: Value) -> Reply {
        let p = params!(lt::GotoDefinitionParams, v);
        let tp = p.text_document_position_params;
        let uri = tp.text_document.uri.as_str();
        let doc = self.doc(uri)?;
        if let Some(state) = &doc.buke {
            let (l, c) = (tp.position.line, tp.position.character);
            return Ok(buke::definition(state, self.api.index.as_ref(), uri, &doc.text, l, c));
        }
        let lines = text::lines(&doc.text);
        let Some(line) = lines.get(text::to_usize(tp.position.line)) else { return Ok(Value::Null) };
        let Some((_, _, word)) = text::word_at(line, text::char_col(line, tp.position.character)) else {
            return Ok(Value::Null);
        };
        let Some(m) = &doc.module else { return Ok(Value::Null) };
        if let Some(hit) = self.alias_item(doc, &word) {
            let tl = text::lines(&hit.text);
            return Ok(json!({"uri": hit.uri, "range": text::span_range(&tl, hit.item.name_span)}));
        }
        match analysis::definition(m, tp.position.line.saturating_add(1), &word) {
            Some(span) => Ok(json!({"uri": uri, "range": text::span_range(&lines, span)})),
            None => Ok(Value::Null),
        }
    }

    fn completion(&self, v: Value) -> Reply {
        let p = params!(lt::CompletionParams, v);
        let tp = p.text_document_position;
        let doc = self.doc(tp.text_document.uri.as_str())?;
        if let Some(state) = &doc.buke {
            return Ok(buke::completion(state, self.api.index.as_ref(), &doc.text, tp.position.line, tp.position.character));
        }
        let lines = text::lines(&doc.text);
        let l = tp.position.line;
        let line = lines.get(text::to_usize(l)).copied().unwrap_or("");
        let cc = text::char_col(line, tp.position.character);
        let Some((start, prefix)) = text::prefix_at(line, cc) else { return Ok(json!([])) };
        let range = text::range_json(l, text::utf16_col(line, start), l, text::utf16_col(line, cc));
        let mut items: Vec<Value> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut add = |label: String, kind: u32, detail: String, doc: String| {
            if !seen.insert(label.clone()) {
                return;
            }
            let mut it = json!({
                "label": label, "kind": kind, "detail": detail, "filterText": label,
                "textEdit": {"range": range.clone(), "newText": label}
            });
            if let Some(fields) = it.as_object_mut().filter(|_| !doc.is_empty()) {
                fields.insert("documentation".into(), json!({"kind": "markdown", "value": doc}));
            }
            items.push(it);
        };
        if text::slice_chars(line, 0, start).trim() == "import event" {
            if let Some(ix) = &self.api.index {
                for (label, detail, d) in analysis::event_candidates(ix) {
                    add(label, 20, detail, d);
                }
            }
            return Ok(Value::Array(items));
        }
        if let Some((alias, _)) = prefix.split_once('.') {
            if let Some(target) = self.alias_file(doc, alias) {
                for it in analysis::public_items(&target.module) {
                    add(format!("{alias}.{}", it.name), it.kind, it.detail, it.doc);
                }
                return Ok(Value::Array(items));
            }
        }
        if let Some(ix) = &self.api.index {
            for f in &ix.functions {
                add(f.qualified(), 3, f.signature_text(), f.doc.clone());
            }
            for (label, detail, d) in analysis::struct_constants(ix) {
                add(label, 21, detail, d);
            }
        }
        if let Some(m) = &doc.module {
            for (label, kind, detail) in analysis::local_symbols(m, l.saturating_add(1)) {
                add(label, kind, detail, String::new());
            }
        }
        for op in Op::ALL {
            add(op.name().to_string(), 14, op.shape().operands().to_string(), String::new());
        }
        Ok(Value::Array(items))
    }

    /// Büke documents only; `.efa` has no signature help.
    fn signature_help(&self, v: Value) -> Reply {
        let p = params!(lt::SignatureHelpParams, v);
        let tp = p.text_document_position_params;
        let doc = self.doc(tp.text_document.uri.as_str())?;
        Ok(doc
            .buke
            .as_ref()
            .map_or(Value::Null, |s| buke::signature_help(s, self.api.index.as_ref(), &doc.text, tp.position.line, tp.position.character)))
    }

    fn document_symbols(&self, v: Value) -> Reply {
        let p = params!(lt::DocumentSymbolParams, v);
        let doc = self.doc(p.text_document.uri.as_str())?;
        Ok(doc.buke.as_ref().map_or(json!([]), |s| buke::document_symbols(s, &doc.text)))
    }

    // ---- notifications ----

    fn notification(&mut self, n: Notification, out: &mut Vec<Message>) {
        let Notification { method, params: p } = n;
        match method.as_str() {
            "exit" => self.exited = true,
            "initialized" => {
                if self.watch_dynamic {
                    out.push(Message::Request(Request::new(
                        RequestId::from("efescript-watch".to_string()),
                        "client/registerCapability".to_string(),
                        json!({"registrations": [{
                            "id": "efapi-watch",
                            "method": "workspace/didChangeWatchedFiles",
                            "registerOptions": {"watchers": [{"globPattern": "**/*.efapi"}]}
                        }]}),
                    )));
                }
            }
            _ if !self.initialized => {}
            "textDocument/didOpen" => match serde_json::from_value::<lt::DidOpenTextDocumentParams>(p) {
                Ok(p) => {
                    let d = p.text_document;
                    let uri = d.uri.as_str().to_string();
                    if d.text.len() > MAX_DOCUMENT {
                        out.push(too_large(&uri));
                        return;
                    }
                    self.docs.insert(
                        uri.clone(),
                        Doc {
                            path: uri_to_path(&uri).map(|p| project::normalize(&p)),
                            text: d.text,
                            version: Some(d.version),
                            module: None,
                            buke: buke::is_buke(&uri, Some(&d.language_id)).then(buke::State::default),
                        },
                    );
                    self.update_doc(&uri, out);
                }
                Err(e) => out.push(log(1, format!("malformed didOpen: {e}"))),
            },
            "textDocument/didChange" => match serde_json::from_value::<lt::DidChangeTextDocumentParams>(p) {
                Ok(p) => {
                    let uri = p.text_document.uri.as_str().to_string();
                    if let Some(doc) = self.docs.get_mut(&uri) {
                        doc.version = Some(p.text_document.version);
                        for c in p.content_changes {
                            if c.text.len() > MAX_DOCUMENT.saturating_sub(if c.range.is_some() { doc.text.len() } else { 0 }) {
                                out.push(too_large(&uri));
                                continue;
                            }
                            match c.range {
                                None => doc.text = c.text,
                                Some(r) => text::apply_edit(
                                    &mut doc.text,
                                    (r.start.line, r.start.character),
                                    (r.end.line, r.end.character),
                                    &c.text,
                                ),
                            }
                        }
                        self.update_doc(&uri, out);
                    }
                }
                Err(e) => out.push(log(1, format!("malformed didChange: {e}"))),
            },
            "textDocument/didSave" => {
                if let Ok(p) = serde_json::from_value::<lt::DidSaveTextDocumentParams>(p) {
                    let uri = p.text_document.uri.as_str().to_string();
                    if let Some(t) = p.text.filter(|t| t.len() <= MAX_DOCUMENT) {
                        if let Some(d) = self.docs.get_mut(&uri) {
                            d.text = t;
                        }
                    }
                    if self.docs.contains_key(&uri) {
                        self.update_doc(&uri, out);
                    }
                }
            }
            "textDocument/didClose" => {
                if let Ok(p) = serde_json::from_value::<lt::DidCloseTextDocumentParams>(p) {
                    let uri = p.text_document.uri.as_str().to_string();
                    if let Some(doc) = self.docs.remove(&uri) {
                        out.push(publish(&uri, None, &[]));
                        self.last.remove(&uri);
                        // The buffer is gone: the other open files of its program see the disk.
                        if let Some(path) = doc.path.filter(|_| doc.buke.is_none()) {
                            self.publish_program(Some(project::program_root(&path)), None, false, out);
                        }
                    }
                }
            }
            "workspace/didChangeWatchedFiles" => {
                if !self.explicit_api && self.api.paths.is_empty() {
                    self.discover(out);
                }
                if self.reload(true, out) {
                    let all = self.publish_all();
                    out.extend(all);
                }
            }
            _ => {}
        }
    }

    // ---- other files of a program ----

    /// The file a `use` alias of `doc` names: an open buffer, else the disk.
    fn alias_file(&self, doc: &Doc, alias: &str) -> Option<AliasFile> {
        let path = analysis::use_path(doc.module.as_ref()?, alias)?;
        let full = project::normalize(&doc.path.as_ref()?.parent()?.join(path));
        if let Some((uri, d)) = self.docs.iter().find(|(_, d)| d.path.as_ref() == Some(&full)) {
            let module = d.module.clone().or_else(|| asm::parse(&d.text, "").ok())?;
            return Some(AliasFile { uri: uri.clone(), text: d.text.clone(), module });
        }
        let text = crate::read::text(&full).ok()?;
        let module = asm::parse(&text, "").ok()?;
        Some(AliasFile { uri: project::path_to_uri(&full), text, module })
    }

    /// `alias.item` (`m.square`, `m.msg.len`, `m.Point.size`) of `word`, found in the file
    /// the alias names.
    fn alias_item(&self, doc: &Doc, word: &str) -> Option<AliasHit> {
        let (alias, rest) = word.split_once('.')?;
        let target = self.alias_file(doc, alias)?;
        let item = analysis::find_item(&target.module, rest)?;
        Some(AliasHit { uri: target.uri, text: target.text, item })
    }

    // ---- diagnostics ----

    fn update_doc(&mut self, uri: &str, out: &mut Vec<Message>) {
        if self.docs.get(uri).is_some_and(|d| d.buke.is_some()) {
            return self.update_buke(uri, out);
        }
        if let Some(doc) = self.docs.get_mut(uri) {
            if let Ok(m) = asm::parse(&doc.text, "") {
                doc.module = Some(m);
            }
        }
        let Some(doc) = self.docs.get(uri) else { return };
        if let Some(path) = doc.path.as_ref() {
            let root = project::program_root(path);
            self.publish_program(Some(root), Some(uri), false, out);
        } else {
            let diags = self.diagnose_single(doc, &file_name_of(uri));
            let version = doc.version;
            out.push(publish(uri, version, &diags));
        }
    }

    /// A `.buke` file is a module of its own: only its own diagnostics are published.
    fn update_buke(&mut self, uri: &str, out: &mut Vec<Message>) {
        let api = self.api.index.as_ref();
        let Some(doc) = self.docs.get_mut(uri) else { return };
        let mod_id = doc.path.as_deref().and_then(buke::mod_id_of);
        let Some(state) = doc.buke.as_mut() else { return };
        let diags = state.update(&doc.text, api, mod_id.as_deref());
        out.push(publish(uri, doc.version, &diags));
    }

    /// A document that is not a file: a program of one in-memory file.
    fn diagnose_single(&self, doc: &Doc, name: &str) -> Vec<Value> {
        let opts = AsmOptions { api: self.api.index.as_ref(), ..Default::default() };
        let lines = text::lines(&doc.text);
        match asm::assemble_with(&doc.text, name, &opts) {
            Ok(_) => Vec::new(),
            Err(ds) => ds.0.iter().take(MAX_DIAGNOSTICS).map(|d| lsp_diag(d, &lines)).collect(),
        }
    }

    /// Assembles the program with root file `root` (open buffers over the disk) and returns
    /// its diagnostics by file path.
    fn diagnose_program(&self, root: &Path) -> HashMap<PathBuf, Vec<asm::Diagnostic>> {
        let bufs: HashMap<PathBuf, &str> = self.docs.values().filter_map(|d| Some((d.path.clone()?, d.text.as_str()))).collect();
        let base = root.parent().map(Path::to_path_buf).unwrap_or_default();
        let rel = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let src = project::BufSource { base, bufs: &bufs };
        let opts = AsmOptions { api: self.api.index.as_ref(), ..Default::default() };
        let mut by_file: HashMap<PathBuf, Vec<asm::Diagnostic>> = HashMap::new();
        if let Err(ds) = asm::assemble_program(&rel, &src, &opts) {
            for d in ds.0 {
                let key = if d.file.is_empty() { root.to_path_buf() } else { project::normalize(Path::new(&d.file)) };
                by_file.entry(key).or_default().push(d);
            }
        }
        by_file
    }

    /// Publishes the diagnostics of the program rooted at `root` (`None`: documents that are
    /// not files are skipped) to every open file of it and to the other files that have
    /// errors. `primary` is always published; the others only when they changed, or `force`.
    fn publish_program(&mut self, root: Option<PathBuf>, primary: Option<&str>, force: bool, out: &mut Vec<Message>) {
        let Some(root) = root else { return };
        let by_file = self.diagnose_program(&root);
        let mut group: Vec<String> = self
            .docs
            .iter()
            .filter(|(_, d)| d.buke.is_none() && d.path.as_ref().is_some_and(|p| project::program_root(p) == root))
            .map(|(u, _)| u.clone())
            .collect();
        group.sort();
        if let Some(p) = primary {
            if let Some(k) = group.iter().position(|u| u == p) {
                let u = group.remove(k);
                group.insert(0, u);
            }
        }
        // (uri, version, diagnostics) of every file to consider.
        let mut jobs: Vec<(String, Option<i32>, Vec<Value>)> = Vec::new();
        let mut open_paths: HashSet<PathBuf> = HashSet::new();
        for uri in &group {
            let Some(doc) = self.docs.get(uri) else { continue };
            let Some(path) = doc.path.clone() else { continue };
            let lines = text::lines(&doc.text);
            let mut diags: Vec<asm::Diagnostic> = by_file.get(&path).cloned().unwrap_or_default();
            // A file the program does not reach still shows its own syntax errors.
            if let Err(own) = asm::parse(&doc.text, &path.to_string_lossy()) {
                for d in own.0 {
                    if !diags.iter().any(|x| (x.line, x.column, &x.message) == (d.line, d.column, &d.message)) {
                        diags.push(d);
                    }
                }
                diags.sort_by_key(|d| (d.line, d.column));
            }
            jobs.push((uri.clone(), doc.version, diags.iter().take(MAX_DIAGNOSTICS).map(|d| lsp_diag(d, &lines)).collect()));
            open_paths.insert(path);
        }
        let mut extra_paths: Vec<&PathBuf> = by_file.keys().filter(|p| !open_paths.contains(*p)).collect();
        extra_paths.sort();
        let mut new_extras: HashSet<String> = HashSet::new();
        for path in extra_paths {
            let Some(diags) = by_file.get(path) else { continue };
            let text = crate::read::text(path).unwrap_or_default();
            let lines = text::lines(&text);
            let uri = project::path_to_uri(path);
            new_extras.insert(uri.clone());
            jobs.push((uri, None, diags.iter().take(MAX_DIAGNOSTICS).map(|d| lsp_diag(d, &lines)).collect()));
        }
        for (uri, version, diags) in jobs {
            let changed = self.last.get(&uri).map_or(!diags.is_empty(), |l| *l != diags);
            if force || changed || primary == Some(uri.as_str()) {
                out.push(publish(&uri, version, &diags));
            }
            self.last.insert(uri, diags);
        }
        let old = self.extras.remove(&root).unwrap_or_default();
        for uri in old.difference(&new_extras) {
            if !self.docs.contains_key(uri) {
                out.push(publish(uri, None, &[]));
                self.last.remove(uri);
            }
        }
        self.extras.insert(root, new_extras);
    }

    fn publish_all(&mut self) -> Vec<Message> {
        let mut out = Vec::new();
        let mut roots: Vec<PathBuf> = Vec::new();
        let mut uris: Vec<String> = self.docs.keys().cloned().collect();
        uris.sort();
        for uri in &uris {
            let Some(doc) = self.docs.get(uri) else { continue };
            if doc.buke.is_some() {
                self.update_buke(uri, &mut out);
                continue;
            }
            if let Some(p) = &doc.path {
                let r = project::program_root(p);
                if !roots.contains(&r) {
                    roots.push(r.clone());
                    self.publish_program(Some(r), None, true, &mut out);
                }
            } else {
                let diags = self.diagnose_single(doc, &file_name_of(uri));
                out.push(publish(uri, doc.version, &diags));
            }
        }
        out
    }
}

/// A file of the program found through a `use` alias.
struct AliasFile {
    uri: String,
    text: String,
    module: Module,
}

/// An `alias.item` reference resolved to its declaration.
struct AliasHit {
    uri: String,
    text: String,
    item: analysis::PubItem,
}

impl AliasHit {
    fn hover(&self) -> String {
        let tl = text::lines(&self.text);
        let decl = tl
            .get(text::to_usize(self.item.item_span.line).saturating_sub(1))
            .map(|l| l.trim().trim_end_matches('{').trim_end().to_string())
            .unwrap_or_default();
        let mut md = format!("```\n{decl}\n```\n\n`{}`: {}", self.item.name, self.item.detail);
        if !self.item.doc.is_empty() {
            md.push_str("\n\n");
            md.push_str(&self.item.doc);
        }
        md.push_str("\n\ndefined in `");
        md.push_str(&file_name_of(&self.uri));
        md.push('`');
        md
    }
}

fn lsp_diag(d: &asm::Diagnostic, lines: &[&str]) -> Value {
    let mut msg = d.message.clone();
    if let Some(n) = &d.note {
        msg.push_str("\nnote: ");
        msg.push_str(n);
    }
    json!({
        "range": text::span_range(lines, d.span()),
        "severity": 1,
        "source": "efescript",
        "message": msg
    })
}

fn publish(uri: &str, version: Option<i32>, diags: &[Value]) -> Message {
    let mut p = json!({"uri": uri, "diagnostics": diags});
    if let Some((fields, v)) = p.as_object_mut().zip(version) {
        fields.insert("version".into(), json!(v));
    }
    Message::Notification(Notification::new("textDocument/publishDiagnostics".to_string(), p))
}

fn too_large(uri: &str) -> Message {
    log(1, format!("efescript: {uri} is larger than {MAX_DOCUMENT} bytes; the change is ignored"))
}

/// Reads framed messages from `input` and writes `server`'s replies to `output` until `exit`
/// or the end of input. Malformed messages are reported on stderr and skipped.
///
/// # Errors
/// When `output` cannot be written.
pub fn serve(server: &mut Server, input: &mut impl BufRead, output: &mut impl Write) -> std::io::Result<()> {
    while !server.exited() {
        let msg = match framing::read(input) {
            Ok(Some(m)) => m,
            Ok(None) => break,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                eprintln!("efescript lsp: {e}");
                continue;
            }
            Err(_) => break,
        };
        for reply in server.handle(msg) {
            reply.write(output)?;
            output.flush()?;
        }
    }
    Ok(())
}

/// Serves LSP on stdin/stdout and returns the process exit code (0 after `shutdown` + `exit`).
#[must_use]
pub fn run_stdio_code(apis: Vec<PathBuf>) -> i32 {
    let mut server = Server::with_apis(apis);
    if serve(&mut server, &mut std::io::stdin().lock(), &mut std::io::stdout()).is_err() {
        return 1;
    }
    server.exit_code()
}

/// [`run_stdio_code`] as an [`std::process::ExitCode`].
#[must_use]
pub fn run_stdio(apis: Vec<PathBuf>) -> std::process::ExitCode {
    std::process::ExitCode::from(u8::try_from(run_stdio_code(apis)).unwrap_or(1))
}
