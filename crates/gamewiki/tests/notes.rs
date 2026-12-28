//! The hand-written notes of `docs/gamewiki`: links, reachability and `buke` blocks.
//!
//! A block is marked by the words after its fence: `buke run` (standalone; the `text` block after
//! it is the expected output), `buke compile` (standalone, not run), `buke script` (game script)
//! and `buke mod`. `rust` blocks are doctests, see `src/lib.rs`.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use efescript::prelude::CaptureHost;
use efescript::run_buke::{BukeEnv, BukeRunOptions, load_buke_source, run_buke};

/// Every `.md` file below the wiki, relative to it.
fn files() -> BTreeSet<PathBuf> {
    fn visit(dir: &Path, root: &Path, out: &mut BTreeSet<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, root, out);
            } else if path.extension().is_some_and(|x| x == "md") {
                out.insert(path.strip_prefix(root).unwrap().to_owned());
            }
        }
    }
    let mut out = BTreeSet::new();
    visit(&common::wiki(), &common::wiki(), &mut out);
    out
}

/// The hand-written ones.
fn notes() -> Vec<(PathBuf, String)> {
    files().into_iter().filter(|p| !p.starts_with("reference")).map(|p| (p.clone(), read(&p))).collect()
}

fn read(path: &Path) -> String {
    fs::read_to_string(common::wiki().join(path)).unwrap()
}

/// `(line, words after the fence, text)` of every code block, and the text outside of them.
fn split(note: &str) -> (Vec<(usize, String, String)>, String) {
    let (mut blocks, mut prose) = (Vec::new(), String::new());
    let mut open: Option<(usize, String, String)> = None;
    for (i, line) in note.lines().enumerate() {
        match (line.strip_prefix("```"), open.as_mut()) {
            (Some(info), None) => open = Some((i + 1, info.trim().to_owned(), String::new())),
            (Some(_), Some(_)) => blocks.extend(open.take()),
            (None, Some((_, _, text))) => {
                text.push_str(line);
                text.push('\n');
            }
            (None, None) => {
                prose.push_str(line);
                prose.push('\n');
            }
        }
    }
    assert!(open.is_none(), "a code block is not closed");
    (blocks, prose)
}

/// `a/b/../c` as `a/c`; `None` when it leaves the wiki.
fn normal(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(p) => out.push(p),
            _ => {}
        }
    }
    Some(out)
}

fn links(prose: &str) -> impl Iterator<Item = &str> {
    prose
        .split("](")
        .skip(1)
        .filter_map(|r| r.split_once(')'))
        .map(|(link, _)| link.split('#').next().unwrap_or(link))
        .filter(|l| !l.is_empty() && !l.contains("://") && !l.contains(' '))
}

#[test]
fn links_exist_and_reach_every_note() {
    let all = files();
    let mut missing = Vec::new();
    let mut seen = BTreeSet::new();
    let mut open = vec![PathBuf::from("SKILL.md")];
    while let Some(note) = open.pop() {
        if !seen.insert(note.clone()) {
            continue;
        }
        let (_, prose) = split(&read(&note));
        // doc comments in the generated pages link to things of their own
        let generated = note.starts_with("reference") && !note.ends_with("index.md");
        for link in links(&prose).filter(|_| !generated) {
            let target = note.parent().unwrap_or(Path::new("")).join(link);
            match normal(&target) {
                Some(t) if all.contains(&t) => open.push(t),
                _ if common::wiki().join(&target).exists() => {}
                _ => missing.push(format!("{}: {link}", note.display())),
            }
        }
    }
    assert!(missing.is_empty(), "broken links:\n{}", missing.join("\n"));
    let lost: Vec<_> = all.difference(&seen).collect();
    assert!(lost.is_empty(), "no path from SKILL.md leads to {lost:?}");
}

#[test]
fn every_note_is_a_doctest() {
    let lib = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs")).unwrap();
    let lost: Vec<_> = notes().into_iter().map(|(p, _)| p).filter(|p| !lib.contains(&format!("\"{}\";", p.display()))).collect();
    assert!(lost.is_empty(), "add to crates/gamewiki/src/lib.rs: {lost:?}");
}

/// The output of a standalone program that ends well.
fn run(src: &str) -> Result<String, String> {
    let prog = load_buke_source(src, "wiki.buke", None)?;
    let opts = BukeRunOptions::default();
    let host = CaptureHost::shared();
    let outcome = run_buke(&prog, &mut BukeEnv::new(host.clone(), &opts.limits), &opts);
    let out = host.borrow().out_string();
    match outcome.error {
        Some(e) => Err(format!("{out}{e}")),
        None => Ok(out),
    }
}

#[test]
fn buke_blocks_are_true() {
    let api = common::engine_api();
    let mut failures = Vec::new();
    for (name, text) in notes() {
        let (blocks, _) = split(&text);
        for (i, (line, info, code)) in blocks.iter().enumerate() {
            let Some(kind) = info.strip_prefix("buke") else { continue };
            let result = match kind.trim() {
                "run" => run(code).and_then(|got| match blocks.get(i + 1).filter(|b| b.1 == "text") {
                    Some((_, _, want)) if *want == got => Ok(()),
                    Some((_, _, want)) => Err(format!("expected\n{want}got\n{got}")),
                    None => Err("a `buke run` block needs a `text` block with its output".into()),
                }),
                "compile" => load_buke_source(code, "wiki.buke", None).map(|_| ()),
                "script" => buke::compile(code, "wiki.buke", &api).map(|_| ()).map_err(|e| e.to_string()),
                "mod" => {
                    let opts = buke::CompileOptions { mod_id: Some("my_mod".into()) };
                    buke::compile_with(code, "wiki.buke", &api, &opts).map(|_| ()).map_err(|e| e.to_string())
                }
                other => Err(format!("unknown kind `{other}`")),
            };
            if let Err(e) = result {
                failures.push(format!("{}:{line} ({info})\n{e}", name.display()));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
