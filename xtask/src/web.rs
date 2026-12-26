//! Web build: cargo → wasm-bindgen → dist/<example>/, in two variants (docs/WEB_VARIANTS.md):
//! `pkg/mt/` with wasm threads (nightly build-std, shared memory) and `pkg/st/` without.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::project::{Example, Project, WASM_TARGET};
use crate::toolchain;
use crate::util::{cargo_nightly, color, dry_run, root, run, show, step};

/// The flags of the single-threaded variant. `CARGO_ENCODED_RUSTFLAGS` replaces all of
/// `.cargo/config.toml`'s flags: its shared-memory linker arguments must not apply.
const ST_RUSTFLAGS: &str = "-Ctarget-feature=-atomics,+bulk-memory";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Variant {
    Mt,
    St,
}

impl Variant {
    pub fn name(self) -> &'static str {
        match self {
            Variant::Mt => "mt",
            Variant::St => "st",
        }
    }
}

/// Release builds make both variants, debug builds only `mt`; either flag picks one.
pub fn variants(release: bool, single_threaded: bool, threads_only: bool) -> Result<&'static [Variant]> {
    Ok(match (single_threaded, threads_only) {
        (true, true) => bail!("--single-threaded and --threads-only exclude each other"),
        (true, false) => &[Variant::St],
        (false, false) if release => &[Variant::Mt, Variant::St],
        _ => &[Variant::Mt],
    })
}

/// Build `ex` for the web and assemble `dist/<example>/`. Returns the output directory.
pub fn build(project: &Project, ex: &Example, release: bool, variants: &[Variant]) -> Result<PathBuf> {
    let out = root().join("dist").join(&ex.dir);
    let crate_name = ex.crate_name();
    let profile = if release { "release" } else { "debug" };

    let wasm_bindgen = if dry_run() {
        PathBuf::from(std::env::var_os("WASM_BINDGEN").unwrap_or_else(|| "wasm-bindgen".into()))
    } else {
        toolchain::require_web()?
    };

    let target_dirs: Vec<_> = variants.iter().map(|&v| (v, target_dir(project, v))).collect();
    cargo_builds(ex, release, &target_dirs)?;

    let wasm = |dir: &Path| dir.join(WASM_TARGET).join(profile).join(format!("{crate_name}.wasm"));
    if !dry_run() {
        if let Some((_, dir)) = target_dirs.iter().find(|(_, dir)| !wasm(dir).is_file()) {
            bail!("expected wasm not found: {}", wasm(dir).display());
        }
        if out.exists() {
            fs::remove_dir_all(&out).with_context(|| format!("removing {}", out.display()))?;
        }
        fs::create_dir_all(out.join("pkg"))?;
    }

    for (variant, dir) in &target_dirs {
        let pkg = out.join("pkg").join(variant.name());
        step(format!("wasm-bindgen --target web ({})", variant.name()));
        let mut wb = Command::new(&wasm_bindgen);
        wb.args(["--target", "web", "--out-dir"]).arg(&pkg).args(["--out-name", &crate_name]).arg(wasm(dir));
        run(wb)?;
        if *variant == Variant::St && !dry_run() {
            step("checking the single-threaded module");
            crate::wasm_check::single_threaded(&pkg.join(format!("{crate_name}_bg.wasm")))?;
        }
    }

    step(format!("assembling {}", out.display()));
    if dry_run() {
        println!("[dry-run] copy templates/web (+ examples/{}/web overrides) into {}", ex.dir, out.display());
        crate::api::copy_into_dist(project, ex, &out);
        crate::content::package(project, ex, &out)?;
        crate::mods::pack_into(project, ex, &crate::mods::game_index_path(project, ex), &out.join("mods"))?;
        return Ok(out);
    }
    copy_template(&root().join("templates/web"), &out, &crate_name, &ex.dir)?;
    crate::api::copy_into_dist(project, ex, &out);
    crate::content::package(project, ex, &out)?;
    // After the content, so that files in examples/<ex>/web/ win.
    copy_overrides(&root().join("examples").join(&ex.dir).join("web"), &out)?;
    crate::mods::pack_into(project, ex, &crate::mods::game_index_path(project, ex), &out.join("mods"))?;
    crate::branding::apply(&root().join("examples").join(&ex.dir), &out, &ex.dir)?;
    crate::branding::handle_mod_files(&out)?;
    // Last: it hashes everything emitted above.
    crate::pwa::finalize(&out)?;
    Ok(out)
}

/// Separate directories, so that the variants build at the same time and keep their caches.
fn target_dir(project: &Project, variant: Variant) -> PathBuf {
    match variant {
        Variant::Mt => project.target_dir.clone(),
        Variant::St => project.target_dir.join("web-st"),
    }
}

fn cargo_command(ex: &Example, release: bool, variant: Variant, target_dir: &Path) -> Command {
    let mut cmd = cargo_nightly();
    cmd.args(["build", "--lib", "-p", &ex.package, "--target", WASM_TARGET]);
    match variant {
        Variant::Mt => drop(cmd.args(["-Z", "build-std=panic_abort,std"])),
        Variant::St => {
            cmd.arg("--target-dir").arg(target_dir).env("CARGO_ENCODED_RUSTFLAGS", ST_RUSTFLAGS);
        }
    }
    if release {
        cmd.arg("--release");
    }
    cmd
}

/// Builds every variant, at the same time when there are two: the first one writes to the terminal,
/// the output of the other is shown when it is done.
fn cargo_builds(ex: &Example, release: bool, targets: &[(Variant, PathBuf)]) -> Result<()> {
    let profile = if release { "release" } else { "debug" };
    for (variant, _) in targets {
        step(format!("cargo build ({profile}, {}) {} for {WASM_TARGET}", variant.name(), ex.package));
    }
    let commands = targets.iter().map(|(v, dir)| cargo_command(ex, release, *v, dir));
    let mut commands: Vec<Command> = commands.collect();
    if dry_run() || commands.len() < 2 {
        for (cmd, (variant, _)) in commands.into_iter().zip(targets) {
            if dry_run() && *variant == Variant::St {
                println!("[dry-run] CARGO_ENCODED_RUSTFLAGS={ST_RUSTFLAGS} {}", show(&cmd));
            } else {
                run(cmd)?;
            }
        }
        return Ok(());
    }
    let mut background = commands.pop().expect("two variants");
    background.current_dir(root());
    if color() {
        background.env("CARGO_TERM_COLOR", "always");
    }
    let shown = show(&background);
    std::thread::scope(|scope| {
        let other = scope.spawn(move || background.output());
        let first = commands.pop().map_or(Ok(()), run);
        let other = other.join().expect("the build thread does not panic").with_context(|| format!("could not start: {shown}"))?;
        step(format!("output of the {} build", targets[1].0.name()));
        std::io::Write::write_all(&mut std::io::stderr(), &other.stderr)?;
        first?;
        if !other.status.success() {
            bail!("command failed: {shown}");
        }
        Ok(())
    })
}

/// Copy templates/web (and its subdirectories, e.g. icons/) into `out`, replacing
/// {{CRATE}} / {{TITLE}} in text files.
fn copy_template(tpl: &Path, out: &Path, crate_name: &str, title: &str) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(tpl).with_context(|| format!("reading {}", tpl.display()))?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name();
        if name == "README.md" {
            continue;
        }
        let dest = out.join(&name);
        if e.file_type()?.is_dir() {
            fs::create_dir_all(&dest)?;
            copy_template(&e.path(), &dest, crate_name, title)?;
            continue;
        }
        let data = fs::read(e.path())?;
        match String::from_utf8(data) {
            Ok(text) => fs::write(&dest, text.replace("{{CRATE}}", crate_name).replace("{{TITLE}}", title))?,
            Err(bin) => fs::write(&dest, bin.into_bytes())?,
        }
    }
    Ok(())
}

/// Copy examples/<ex>/web/** over the template (except a pkg/ dir).
fn copy_overrides(dir: &Path, out: &Path) -> Result<()> {
    fn walk(base: &Path, dir: &Path, out: &Path) -> Result<()> {
        for e in fs::read_dir(dir)? {
            let e = e?;
            let path = e.path();
            let rel = path.strip_prefix(base)?;
            if rel.starts_with("pkg") {
                continue;
            }
            if e.file_type()?.is_dir() {
                walk(base, &path, out)?;
            } else {
                let dest = out.join(rel);
                fs::create_dir_all(dest.parent().unwrap_or(out))?;
                fs::copy(&path, &dest)?;
                println!("    override: {}", rel.display());
            }
        }
        Ok(())
    }
    if dir.is_dir() { walk(dir, dir, out) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_copy_includes_the_pwa_files() {
        let out = std::env::temp_dir().join(format!("xtask-web-tpl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&out);
        fs::create_dir_all(&out).unwrap();
        let tpl = root().join("templates/web");
        copy_template(&tpl, &out, "my_game", "my-game").unwrap();
        let manifest = fs::read_to_string(out.join("manifest.webmanifest")).unwrap();
        assert!(manifest.contains("\"name\": \"my-game\""), "{manifest}");
        for icon in ["icon-192.png", "icon-512.png", "icon-maskable-512.png", "apple-touch-icon.png"] {
            let rel = format!("icons/{icon}");
            assert_eq!(fs::read(out.join(&rel)).unwrap(), fs::read(tpl.join(&rel)).unwrap(), "{rel}");
        }
        assert!(out.join("sw.js").is_file() && !out.join("README.md").exists());
        for name in ["isolation.js", "coi-serviceworker.min.js", "coi-serviceworker.LICENSE.txt"] {
            assert_eq!(fs::read(out.join(name)).unwrap(), fs::read(tpl.join(name)).unwrap(), "{name}");
        }
        fs::remove_dir_all(&out).unwrap();
    }
}
