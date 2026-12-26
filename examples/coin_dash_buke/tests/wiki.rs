//! Keeps `docs/buke` (the notes AI agents write Büke from) true: every `buke` code block is
//! compiled, the runnable ones are run and compared, and every `[[link]]` must exist.
//!
//! A block is marked by the words after its fence: `buke run` (standalone; a `text` block after it
//! is the expected output), `buke compile` (standalone, not run), `buke script` (game script),
//! `buke mod`, and `buke error: TEXT` (must fail with TEXT in the message).

use std::fs;
use std::path::{Path, PathBuf};

use coin_dash_buke::*;
use efeengine_core::efevm::ApiIndex;
use efeengine_core::prelude::*;
use efescript::pack::pack_dir;
use efescript::prelude::CaptureHost;
use efescript::run_buke::{BukeEnv, BukeRunOptions, load_buke_source, run_buke};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn notes() -> Vec<(String, String)> {
    let mut out: Vec<_> = fs::read_dir(root().join("docs/buke"))
        .expect("docs/buke")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .map(|p| (p.file_stem().unwrap().to_string_lossy().into_owned(), fs::read_to_string(&p).unwrap()))
        .collect();
    out.sort();
    assert!(!out.is_empty());
    out
}

/// `(line, words after the fence, text)` of every code block.
fn blocks(note: &str) -> Vec<(usize, &str, String)> {
    let mut out = Vec::new();
    let mut open: Option<(usize, &str, String)> = None;
    for (i, line) in note.lines().enumerate() {
        match (line.strip_prefix("```"), open.as_mut()) {
            (Some(info), None) => open = Some((i + 1, info.trim(), String::new())),
            (Some(_), Some(_)) => out.extend(open.take()),
            (None, Some((_, _, text))) => {
                text.push_str(line);
                text.push('\n');
            }
            (None, None) => {}
        }
    }
    assert!(open.is_none(), "a code block is not closed");
    out
}

/// The note without its code blocks.
fn outside_blocks(note: &str) -> String {
    let mut inside = false;
    let mut out = String::new();
    for line in note.lines() {
        if line.starts_with("```") {
            inside = !inside;
        } else if !inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// What scripts of this game can call: the engine, the game and the `dash_core` mod.
fn game_api() -> ApiIndex {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    setup(&mut e);
    efeengine_shaders::ensure_mod_bridge(&mut e).expect("shader API");
    let game = e.api_index();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("mods/dash_core");
    let packed = pack_dir(&dir, &[&game]).expect("pack dash_core");
    ApiIndex::merge(&[&game, &packed.api]).expect("merge the indices")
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
fn links_exist() {
    let notes = notes();
    for (name, text) in &notes {
        // `[[meta.shader]]` in a `toml` block is a table, not a link.
        let text = outside_blocks(text);
        for link in text.split("[[").skip(1).filter_map(|r| r.split_once("]]")).map(|(l, _)| l) {
            // `SKILL.md` explains the notation with these two.
            let known = link == "note" || link == "link" || notes.iter().any(|(n, _)| n == link);
            assert!(known, "{name}.md links to [[{link}]], which does not exist");
        }
    }
}

/// The shaders (`wgsl` blocks) are packed the way the shader of a mod is, which also validates them.
#[test]
fn shader_blocks_compile() {
    let mut count = 0;
    for (name, text) in notes() {
        for (line, _, code) in blocks(&text).into_iter().filter(|b| b.1 == "wgsl") {
            let mut assets = std::collections::BTreeMap::from([("shaders/note.wesl".to_string(), code.into_bytes())]);
            if let Err(e) = efeengine_shader_build::compile_mod_assets(&mut assets) {
                panic!("{name}.md:{line}\n{e}");
            }
            assert!(assets.contains_key("shaders/note.wgsl"), "{name}.md:{line} was not packed");
            count += 1;
        }
    }
    assert!(count > 0, "no shader blocks found");
}

#[test]
fn code_blocks_are_true() {
    let api = game_api();
    let mut count = 0;
    let mut failures = Vec::new();
    for (name, text) in notes() {
        let blocks = blocks(&text);
        for (i, (line, info, code)) in blocks.iter().enumerate() {
            let Some(kind) = info.strip_prefix("buke") else { continue };
            count += 1;
            let kind = kind.trim();
            let result = match kind {
                "run" => {
                    let want = blocks.get(i + 1).filter(|b| b.1 == "text").map(|b| b.2.as_str());
                    run(code).and_then(|got| match want {
                        Some(w) if w != got => Err(format!("expected\n{w}got\n{got}")),
                        Some(_) => Ok(()),
                        None => Err("a `buke run` block needs a `text` block with its output".into()),
                    })
                }
                "compile" => load_buke_source(code, "wiki.buke", None).map(|_| ()),
                "script" => buke::compile(code, "wiki.buke", &api).map(|_| ()).map_err(|e| e.to_string()),
                "mod" => {
                    let opts = buke::CompileOptions { mod_id: Some("my_mod".into()) };
                    buke::compile_with(code, "wiki.buke", &api, &opts).map(|_| ()).map_err(|e| e.to_string())
                }
                _ => match kind.strip_prefix("error:").map(str::trim) {
                    Some(want) => match load_buke_source(code, "wiki.buke", None) {
                        Err(e) if e.contains(want) => Ok(()),
                        Err(e) => Err(format!("fails with another message:\n{e}")),
                        Ok(_) => Err("compiles, but should not".into()),
                    },
                    None => Err(format!("unknown kind `{kind}`")),
                },
            };
            if let Err(e) = result {
                failures.push(format!("{name}.md:{line} ({info})\n{e}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    assert!(count >= 15, "only {count} blocks found");
}
