//! No string of an `.efapi` file leaves the comment, literal or listing entry it is written
//! into: a hostile index generates the same declarations as a plain one.

use std::path::Path;
use std::process::Command;

use efevm::api::{ApiIndex, ApiType, EventDesc, FieldDesc, HostFn, NamespaceInfo, Prim, StructDesc};
use quote::ToTokens;

/// Every way out of a comment or literal that the generators' languages know.
const EVIL: &str = "x\nfn pwned() {}\r\n*/ int pwned(void); /*\rfn pwned() {}\u{2028}fn pwned() {}\u{2029}\"\n#define PWNED 1\n\
                    ```\nfn pwned() {}\n~~~\n{}{{ ??/\n*??/\n/ \\\n??=define PWNED 2 \u{202e}\u{2066}\0\u{1b}[2J' `\\\"; \\u{41} \\";

/// An index whose free strings are all `text`, with names that C or Rust reserve.
fn index(text: &str) -> ApiIndex {
    let s = || text.to_string();
    let names = ["int", "match", "unix", "int32_t", "NULL", "size_t", "__LINE__", "_Bool", "EFE_API_H", "INT8_MAX", "ns_VERSION", "type"];
    let mut t = StructDesc::new("Point", 48, 4);
    for (i, n) in names.iter().enumerate() {
        let mut f = FieldDesc::new(*n, u32::try_from(i).unwrap() * 4, Prim::U32, 1);
        f.doc = s();
        t = t.field(f);
    }
    t.doc = s();
    t.owner = s();
    t.component = Some(3);
    let mut f = HostFn::new("game.core", "call").doc(text).result("out", ApiType::I32);
    for n in names {
        f = f.param(n, ApiType::I32);
    }
    f = f.param("__s", ApiType::Str).param("p", ApiType::Struct("Point".into()));
    f.owner = s();
    let event = EventDesc { namespace: "game.core".into(), name: "hit".into(), payload: Some("Point".into()), doc: s(), owner: s() };
    let mut ix = ApiIndex {
        game: s(),
        namespaces: vec![NamespaceInfo { name: "game.core".into(), version: 1, owner: s(), doc: s() }],
        types: vec![t],
        functions: vec![f],
        events: vec![event],
    };
    ix.sort();
    ix
}

fn export(dir: &Path, name: &str, ix: &ApiIndex, args: &[&str]) -> String {
    let path = dir.join(format!("{name}.efapi"));
    std::fs::write(&path, ix.to_json()).expect("write");
    let out = Command::new(env!("CARGO_BIN_EXE_efescript")).args(args).arg(&path).output().expect("run");
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("UTF-8")
}

fn temp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("efescript_hostile_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

fn no_stray_characters(text: &str) {
    let stray = text.chars().find(|&c| c != '\n' && c != '\t' && (c.is_control() || "\u{2028}\u{2029}\u{202e}\u{2066}".contains(c)));
    assert_eq!(stray, None);
}

/// The items without their docs, and without the values that carry the game name and hash.
fn declarations(items: Vec<syn::Item>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        match item {
            syn::Item::Mod(m) => {
                out.push(format!("mod {}", m.ident));
                out.extend(declarations(m.content.map(|c| c.1).unwrap_or_default()));
                out.push("end".into());
            }
            syn::Item::Const(c) if c.ident == "API_GAME" || c.ident == "API_HASH" => out.push(c.ident.to_string()),
            mut other => {
                if let syn::Item::Struct(s) = &mut other {
                    s.attrs.retain(|a| !a.path().is_ident("doc"));
                    s.fields.iter_mut().for_each(|f| f.attrs.retain(|a| !a.path().is_ident("doc")));
                }
                let text = other.to_token_stream().to_string();
                // Drop the doc attributes of the items nested in impls and extern blocks.
                let mut rest = text.as_str();
                let mut kept = String::new();
                while let Some(at) = rest.find("# [doc = ") {
                    kept.push_str(&rest[..at]);
                    let literal = &rest[at + "# [doc = ".len()..];
                    let end = literal.find("\"]").expect("end of doc") + 2;
                    rest = &literal[end..];
                }
                kept.push_str(rest);
                out.push(kept.split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
    }
    out
}

#[test]
fn rust_bindings_hold_only_the_expected_items() {
    let dir = temp("rust");
    let parse = |name: &str, text: &str| {
        let code = export(&dir, name, &index(text), &["api-export", "--rust"]);
        no_stray_characters(&code);
        declarations(syn::parse_file(&code).unwrap_or_else(|e| panic!("{e}\n{code}")).items)
    };
    assert_eq!(parse("plain", "plain"), parse("evil", EVIL));
}

#[test]
fn c_bindings_compile_and_hold_only_the_expected_declarations() {
    let dir = temp("c");
    let compiler = |args: &[&str], file: &Path| Command::new("cc").args(args).arg(file).output();
    if Command::new("cc").arg("--version").output().is_err() {
        eprintln!("no C compiler: skipped");
        return;
    }
    let declarations = |name: &str, text: &str| {
        let header = export(&dir, name, &index(text), &["api-export", "--c"]);
        no_stray_characters(&header);
        let path = dir.join(format!("{name}.c"));
        std::fs::write(&path, format!("#define EFE_API_IMPLEMENTATION\n{header}")).expect("write");
        for std in ["-std=c11", "-std=gnu11"] {
            let out = compiler(&[std, "-trigraphs", "-fsyntax-only"], &path).expect("cc");
            assert!(out.status.success(), "{std}: {}\n{header}", String::from_utf8_lossy(&out.stderr));
        }
        // Preprocessed, so comments are gone; the game name and hash are the only difference.
        let out = compiler(&["-std=c11", "-trigraphs", "-E", "-P"], &path).expect("cc -E");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.lines().filter(|l| !l.contains("efe_api_hash_bytes")).map(str::to_string).collect::<Vec<_>>()
    };
    assert_eq!(declarations("plain", "plain"), declarations("evil", EVIL));
}

#[test]
fn a_reserved_function_name_is_an_error() {
    for (ns, name) in [("and", "eq"), ("static", "assert"), ("char8", "t"), ("int32", "t"), ("_", "Bool")] {
        let ix = ApiIndex {
            namespaces: vec![NamespaceInfo { name: ns.into(), version: 1, owner: "o".into(), doc: "d".into() }],
            functions: vec![HostFn::new(ns, name).doc("d")],
            ..ApiIndex::default()
        };
        assert!(efescript::cgen::generate(&ix).is_err(), "{ns}_{name}");
    }
}

#[test]
fn listings_keep_docs_inside_their_entry() {
    let dir = temp("list");
    let text = export(&dir, "evil", &index(EVIL), &["api"]);
    no_stray_characters(&text);
    let headings: Vec<&str> = text.lines().filter(|l| !l.starts_with(' ') && l.ends_with(':')).collect();
    assert_eq!(headings, ["namespaces:", "types:", "functions:"]);
    assert!(text.lines().all(|l| !l.starts_with("  ") || !l.trim_start().starts_with("fn pwned") || l.starts_with("      ")), "{text}");
}

#[test]
fn an_overlong_debugger_command_is_skipped() {
    use efescript::debugger::Debugger;
    use efescript::host_std::{std_registry, StdEnv, StdOptions};
    use efescript::prelude::CaptureHost;
    let m = efescript::asm::assemble("export fn main() {\n    ret\n}\n", "t.efa").expect("assembles");
    let reg = std_registry::<CaptureHost>(&StdOptions::default());
    let mut dbg = Debugger::new(m, &reg.imports(), "main", None).expect("debugger");
    let input = format!("{}\nwhere\n", "a".repeat(100_000));
    let mut out = Vec::new();
    dbg.run_script(&mut StdEnv::new(CaptureHost::new()), &mut input.as_bytes(), &mut out).expect("script");
    let out = String::from_utf8_lossy(&out);
    assert!(out.contains("command line too long") && out.contains("main at t.efa"), "{out}");
    assert!(out.len() < 1000, "{out}");
}
