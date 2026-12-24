//! Game content of the web build (docs/PWA_PLAN.md P2.1): `examples/<example>/{assets,scenes,
//! prefabs}` are copied into `dist/<example>/`, and `scripts/*.efa` are assembled into
//! `dist/<example>/scripts/*.efvm`. Runs before the PWA step, so `asset-manifest.json` lists it
//! all. `scripts/web.py` does the same.
//!
//! * Dot files and `*.py` (asset generators) are not copied.
//! * Only program roots are assembled: a script another script `use`s is part of that module.
//! * With the exported API index (`target/efapi/<example>.efapi`) a script that does not assemble
//!   fails the build. Without it, scripts that need the index are skipped with a warning.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::project::{Example, Project};
use crate::util::{dry_run, root, step, warn};

const CONTENT_DIRS: [&str; 3] = ["assets", "scenes", "prefabs"];

/// Copies the content folders of the example at `example` into `out`. Missing folders are fine.
pub fn copy_content(example: &Path, out: &Path) -> Result<()> {
    for name in CONTENT_DIRS {
        let from = example.join(name);
        if from.is_dir() {
            let count = copy_tree(&from, &out.join(name))?;
            step(format!("content: {name}/ ({count} file(s))"));
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<usize> {
    let mut count = 0;
    for e in fs::read_dir(from).with_context(|| format!("reading {}", from.display()))? {
        let e = e?;
        let path = e.path();
        let name = e.file_name();
        if name.to_string_lossy().starts_with('.') || path.extension().is_some_and(|x| x == "py") {
            continue;
        }
        let dest = to.join(&name);
        if path.is_dir() {
            count += copy_tree(&path, &dest)?;
        } else {
            fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
            fs::copy(&path, &dest).with_context(|| format!("copying to {}", dest.display()))?;
            count += 1;
        }
    }
    Ok(count)
}

/// `scripts/*.efa` that no sibling `use`s, sorted. A missing folder is no scripts.
fn script_roots(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(vec![]);
    }
    let mut all = vec![];
    for e in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = e?.path();
        if path.is_file() && path.extension().is_some_and(|x| x == "efa") {
            all.push(path);
        }
    }
    all.sort();
    let mut used = BTreeSet::new();
    for path in &all {
        let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        used.extend(text.lines().filter_map(used_file).map(str::to_string));
    }
    all.retain(|p| p.file_name().and_then(|n| n.to_str()).is_none_or(|n| !used.contains(n)));
    Ok(all)
}

/// The file of a `use "file.efa"` line.
fn used_file(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix("use")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let file = rest.trim_start().strip_prefix('"')?.split('"').next()?;
    Some(file.strip_prefix("./").unwrap_or(file))
}

/// Assembles the script roots of `scripts` into `out/scripts/*.efvm`. `index` is the game's API
/// index if it was exported; `fragments` gives the extra indices of a `; needs-mod:` script.
fn assemble_scripts(
    scripts: &Path,
    out: &Path,
    index: Option<&Path>,
    fragments: &dyn Fn(&Path, &str) -> Result<Vec<efescript::pack::ApiIndex>>,
) -> Result<()> {
    let roots = script_roots(scripts)?;
    if roots.is_empty() {
        return Ok(());
    }
    let game = index.map(|p| efescript::pack::read_api_input(p).map_err(anyhow::Error::msg)).transpose()?;
    let dest = out.join("scripts");
    step(format!("assembling {} script(s) into {}", roots.len(), dest.display()));
    for src in &roots {
        let text = fs::read_to_string(src).with_context(|| format!("reading {}", src.display()))?;
        let merged = match (crate::api::needs_mod(&text), index, &game) {
            (Some(m), Some(path), Some(game)) => {
                let frags = fragments(path, &m).with_context(|| format!("{} needs mod `{m}`", src.display()))?;
                let mut parts = vec![game];
                parts.extend(frags.iter());
                Some(
                    efescript::pack::ApiIndex::merge(&parts)
                        .map_err(|e| anyhow::anyhow!("{}: merging the API of mod `{m}`: {e}", src.display()))?,
                )
            }
            _ => None,
        };
        let api = merged.as_ref().or(game.as_ref());
        let opts = efescript::asm::AsmOptions { api, ..Default::default() };
        let (files, root_name) = efescript::asm::FsSource::for_file(&src.display().to_string());
        match efescript::asm::assemble_program(&root_name, &files, &opts) {
            Ok(module) => {
                fs::create_dir_all(&dest).with_context(|| format!("creating {}", dest.display()))?;
                let name = Path::new(src.file_name().unwrap_or_default()).with_extension("efvm");
                let path = dest.join(name);
                fs::write(&path, module.encode()).with_context(|| format!("writing {}", path.display()))?;
            }
            Err(d) if api.is_some() => bail!("{} does not assemble:\n{d}", src.display()),
            Err(d) => warn(format!("{} skipped (no API index to assemble against):\n{d}", src.display())),
        }
    }
    Ok(())
}

/// The whole content step for `ex`. Call it after the API index export.
pub fn package(project: &Project, ex: &Example, out: &Path) -> Result<()> {
    let example = root().join("examples").join(&ex.dir);
    let scripts = example.join("scripts");
    if dry_run() {
        println!("[dry-run] copy examples/{}/{{assets,scenes,prefabs}} into {}", ex.dir, out.display());
        if !script_roots(&scripts)?.is_empty() {
            println!("[dry-run] assemble examples/{}/scripts/*.efa into {}", ex.dir, out.join("scripts").display());
        }
        return Ok(());
    }
    copy_content(&example, out)?;
    let index = crate::mods::game_index_path(project, ex);
    assemble_scripts(&scripts, out, index.is_file().then_some(index.as_path()), &|index, name| {
        crate::mods::fragments_for(ex, index, name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the system temp dir, removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str, files: &[(&str, &str)]) -> Dir {
            let dir = std::env::temp_dir().join(format!("xtask-content-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            for (name, text) in files {
                let p = dir.join(name);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, text).unwrap();
            }
            Dir(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn no_mods(_: &Path, name: &str) -> Result<Vec<efescript::pack::ApiIndex>> {
        bail!("no mod {name}")
    }

    #[test]
    fn content_lands_in_dist_and_in_the_asset_manifest() {
        let ex = Dir::new(
            "ex",
            &[
                ("assets/tiles.png", "png"),
                ("assets/sfx/coin.ogg", "ogg"),
                ("assets/make_assets.py", "print()"),
                ("assets/.hidden", "x"),
                ("scenes/level_1.ron", "()"),
                ("prefabs/Crate.ron", "()"),
                ("src/lib.rs", ""),
            ],
        );
        let out = Dir::new("out", &[("index.html", "page")]);
        copy_content(&ex.0, &out.0).unwrap();
        crate::pwa::finalize(&out.0).unwrap();
        let manifest = fs::read_to_string(out.0.join("asset-manifest.json")).unwrap();
        for file in ["assets/tiles.png", "assets/sfx/coin.ogg", "scenes/level_1.ron", "prefabs/Crate.ron"] {
            assert!(out.0.join(file).is_file(), "{file} not copied");
            assert!(manifest.contains(&format!("\"{file}\"")), "{file} not listed: {manifest}");
        }
        for file in ["assets/make_assets.py", "assets/.hidden", "src/lib.rs"] {
            assert!(!out.0.join(file).exists(), "{file} copied");
        }
    }

    #[test]
    fn missing_content_and_scripts_are_skipped() {
        let ex = Dir::new("empty", &[("src/lib.rs", ""), ("scripts/main.buke", "")]);
        let out = Dir::new("empty-out", &[]);
        copy_content(&ex.0, &out.0).unwrap();
        assemble_scripts(&ex.0.join("scripts"), &out.0, None, &no_mods).unwrap();
        assemble_scripts(&ex.0.join("nothing"), &out.0, None, &no_mods).unwrap();
        assert_eq!(fs::read_dir(&out.0).unwrap().count(), 0);
    }

    #[test]
    fn used_scripts_are_not_roots() {
        let ex = Dir::new(
            "roots",
            &[("main.efa", "use \"./lib.efa\" as l\n  use \"other.efa\"\n"), ("lib.efa", ""), ("other.efa", "")],
        );
        assert_eq!(script_roots(&ex.0).unwrap(), vec![ex.0.join("main.efa")]);
        assert_eq!(used_file("user \"a.efa\""), None);
    }

    #[test]
    fn scripts_are_assembled_and_unresolvable_ones_skipped_without_an_index() {
        let ex = Dir::new(
            "asm",
            &[
                ("scripts/ok.efa", "export fn one() -> i64 {\n    reg r\n    const.i64 r, 1\n    ret r\n}\n"),
                ("scripts/needs_api.efa", "import game.nothing\n"),
            ],
        );
        let out = Dir::new("asm-out", &[]);
        assemble_scripts(&ex.0.join("scripts"), &out.0, None, &no_mods).unwrap();
        assert!(fs::metadata(out.0.join("scripts/ok.efvm")).unwrap().len() > 0);
        assert!(!out.0.join("scripts/needs_api.efvm").exists());
    }
}
