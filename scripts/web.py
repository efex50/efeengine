#!/usr/bin/env python3
"""Build / serve / publish an example as a wasm web app (stdlib only).

Usage:
  scripts/web.py build <example> [--release]
  scripts/web.py serve <example> [--release] [--port N]   (default port 8080)
  scripts/web.py dist  <example>                          (release build, publish-ready)

Release builds make two variants, pkg/mt (wasm threads) and pkg/st (without), debug builds only
pkg/mt; --single-threaded or --threads-only picks one (docs/WEB_VARIANTS.md).

Output: dist/<example>/ . Set WASM_BINDGEN to use a specific wasm-bindgen binary.
"""
import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WASM_TARGET = "wasm32-unknown-unknown"
# A nightly pinned in RUSTUP_TOOLCHAIN (as CI does), else the installed `nightly`.
_PIN = re.match(r"nightly-\d{4}-\d{2}-\d{2}", os.environ.get("RUSTUP_TOOLCHAIN", ""))
NIGHTLY = _PIN.group(0) if _PIN else "nightly"
ASSET_MANIFEST = "asset-manifest.json"
BUILD_HASH_PLACEHOLDER = "__EFE_BUILD_HASH__"
CONTENT_DIRS = ("assets", "scenes", "prefabs")
# Replaces all of .cargo/config.toml's flags: its shared-memory linker arguments must not apply.
ST_RUSTFLAGS = "-Ctarget-feature=-atomics,+bulk-memory"
VARIANTS = ("mt", "st")
# Not precached: the workers (the browser fetches them itself; a host that damages the fallback must
# not stop sw.js from installing), the manifest itself, and host configuration that is not served.
NOT_PRECACHED = ("sw.js", "coi-serviceworker.min.js", ASSET_MANIFEST, "_headers")


class WebError(Exception):
    pass


def log(msg):
    print(f"==> {msg}", flush=True)


def list_examples():
    d = ROOT / "examples"
    return sorted(p.name for p in d.iterdir() if (p / "Cargo.toml").is_file()) if d.is_dir() else []


def package_name(example):
    """Name from the [package] table of examples/<example>/Cargo.toml."""
    section = None
    for line in (ROOT / "examples" / example / "Cargo.toml").read_text(encoding="utf-8").splitlines():
        s = line.strip()
        if s.startswith("["):
            section = s
            continue
        m = re.match(r'name\s*=\s*"([^"]+)"', s)
        if section == "[package]" and m:
            return m.group(1)
    raise WebError(f"could not read package name from examples/{example}/Cargo.toml")


def wanted_wasm_bindgen():
    lines = (ROOT / "Cargo.lock").read_text(encoding="utf-8").splitlines()
    for i, line in enumerate(lines):
        if line.strip() == 'name = "wasm-bindgen"' and i + 1 < len(lines):
            m = re.match(r'version\s*=\s*"([^"]+)"', lines[i + 1].strip())
            if m:
                return m.group(1)
    raise WebError("wasm-bindgen not found in Cargo.lock")


def wasm_bindgen_status():
    """Return (path_or_None, have_version_or_None, want_version, install_hint)."""
    want = wanted_wasm_bindgen()
    hint = f"cargo install wasm-bindgen-cli --version {want} --locked"
    wb = os.environ.get("WASM_BINDGEN", "wasm-bindgen")
    path = shutil.which(wb)
    if not path:
        return None, None, want, hint
    try:
        out = subprocess.run([path, "--version"], capture_output=True, text=True).stdout.split()
        have = out[1] if len(out) > 1 else ""
    except OSError:
        have = ""
    return path, have, want, hint


def rust_status():
    """List of (problem, hint) for the nightly toolchain / rust-src / wasm target."""
    problems = []
    if not shutil.which("cargo"):
        return [("cargo not found", "install rustup: https://rustup.rs")]
    r = subprocess.run(["cargo", f"+{NIGHTLY}", "--version"], capture_output=True, text=True)
    if r.returncode != 0:
        return [("nightly toolchain missing",
                 f"rustup toolchain install {NIGHTLY} --component rust-src --target {WASM_TARGET}")]
    sysroot = Path(subprocess.run(["rustc", f"+{NIGHTLY}", "--print", "sysroot"],
                                  capture_output=True, text=True).stdout.strip())
    if not (sysroot / "lib/rustlib/src/rust/library/Cargo.lock").is_file():
        problems.append(("rust-src missing for nightly", f"rustup component add rust-src --toolchain {NIGHTLY}"))
    if not (sysroot / "lib/rustlib" / WASM_TARGET).is_dir():
        problems.append((f"{WASM_TARGET} target missing for nightly",
                         f"rustup target add {WASM_TARGET} --toolchain {NIGHTLY}"))
    return problems


def check_toolchain():
    for problem, hint in rust_status():
        raise WebError(f"{problem}. Install with: {hint}")
    path, have, want, hint = wasm_bindgen_status()
    if path is None:
        raise WebError(f"wasm-bindgen CLI not found ({os.environ.get('WASM_BINDGEN', 'wasm-bindgen')}). Install with:\n  {hint}")
    if have != want:
        raise WebError(f"wasm-bindgen CLI version '{have}' != Cargo.lock version '{want}'. Install with:\n  {hint}")
    return path


def run(cmd, dry=False, **kw):
    if dry:
        print("[dry-run] " + " ".join(subprocess.list2cmdline([c]) if " " in c else c for c in cmd), flush=True)
        return
    r = subprocess.run(cmd, **kw)
    if r.returncode != 0:
        raise WebError(f"command failed ({r.returncode}): {' '.join(cmd)}")


def target_dir():
    env = os.environ.get("CARGO_TARGET_DIR")
    if env:
        return Path(env)
    r = subprocess.run(["cargo", f"+{NIGHTLY}", "metadata", "--format-version", "1", "--no-deps"],
                       capture_output=True, text=True, cwd=ROOT)
    if r.returncode != 0:
        raise WebError("cargo metadata failed:\n" + r.stderr)
    return Path(json.loads(r.stdout)["target_directory"])


def variants_for(release, single_threaded=False, threads_only=False):
    if single_threaded and threads_only:
        raise WebError("--single-threaded and --threads-only exclude each other")
    if single_threaded:
        return ("st",)
    return VARIANTS if release and not threads_only else ("mt",)


def cargo_command(pkg, release, variant, directory):
    """(command, extra environment) of one variant's cargo build."""
    cmd = ["cargo", f"+{NIGHTLY}", "build", "--lib", "-p", pkg, "--target", WASM_TARGET]
    env = {}
    if variant == "mt":
        cmd += ["-Z", "build-std=panic_abort,std"]
    else:
        cmd += ["--target-dir", str(directory)]
        env["CARGO_ENCODED_RUSTFLAGS"] = ST_RUSTFLAGS
    return cmd + (["--release"] if release else []), env


def cargo_builds(commands, dry):
    """Run the variants' builds, at the same time when there are two: the first one writes to the
    terminal, the output of the other is shown when it is done."""
    if dry or len(commands) < 2:
        for cmd, env in commands:
            if dry:
                print("[dry-run] " + " ".join([f"{k}={v}" for k, v in env.items()] + cmd), flush=True)
            else:
                run(cmd, cwd=ROOT, env={**os.environ, **env})
        return
    (first, first_env), (other, other_env) = commands
    with tempfile.TemporaryFile() as output:
        background = subprocess.Popen(other, cwd=ROOT, env={**os.environ, **other_env},
                                      stdout=output, stderr=subprocess.STDOUT)
        try:
            run(first, cwd=ROOT, env={**os.environ, **first_env})
        finally:
            background.wait()
            output.seek(0)
            log("output of the st build")
            sys.stdout.flush()
            sys.stdout.buffer.write(output.read())
            sys.stdout.flush()
    if background.returncode != 0:
        raise WebError(f"command failed ({background.returncode}): {' '.join(other)}")


def build(example, release=False, dry=False, variants=None):
    """Build the example for wasm and assemble dist/<example>. Returns the output dir."""
    if example not in list_examples():
        raise WebError(f"unknown example '{example}' (available: {' '.join(list_examples()) or 'none'})")
    pkg = package_name(example)
    crate = pkg.replace("-", "_")
    out = ROOT / "dist" / example
    profile = "release" if release else "debug"

    if dry:
        wb = os.environ.get("WASM_BINDGEN", "wasm-bindgen")
    else:
        wb = check_toolchain()

    variants = variants or variants_for(release)
    base = None if dry else target_dir()
    # Separate directories, so that the variants build at the same time and keep their caches.
    dirs = {v: Path("<target-dir>") if dry else base for v in variants}
    if "st" in dirs:
        dirs["st"] = dirs["st"] / "web-st"
    for v in variants:
        log(f"cargo build ({profile}, {v}) {pkg} for {WASM_TARGET}")
    cargo_builds([cargo_command(pkg, release, v, dirs[v]) for v in variants], dry)
    wasms = {v: dirs[v] / WASM_TARGET / profile / f"{crate}.wasm" for v in variants}

    if not dry:
        for wasm in wasms.values():
            if not wasm.is_file():
                raise WebError(f"expected wasm not found: {wasm}")
        if out.exists():
            shutil.rmtree(out)
        (out / "pkg").mkdir(parents=True)
    for v in variants:
        log(f"wasm-bindgen --target web ({v})")
        run([wb, "--target", "web", "--out-dir", str(out / "pkg" / v), "--out-name", crate, str(wasms[v])], dry)
        if v == "st" and not dry:
            log("checking the single-threaded module")
            run(["cargo", "run", "-q", "-p", "xtask", "--", "wasm-check", str(out / "pkg" / v / f"{crate}_bg.wasm")], cwd=ROOT)

    if dry:
        print(f"[dry-run] assemble {out} from templates/web")
        print(f"[dry-run] copy examples/{example}/{{{','.join(CONTENT_DIRS)}}} into {out}")
        if script_roots(ROOT / "examples" / example / "scripts"):
            print(f"[dry-run] assemble examples/{example}/scripts/*.efa into {out / 'scripts'}")
        return out

    log(f"assembling {out}")
    copy_template(ROOT / "templates" / "web", out, crate, example)

    src = ROOT / "examples" / example
    copy_content(src, out)
    index = target_dir() / "efapi" / f"{example}.efapi"
    assemble_scripts(src / "scripts", out, index if index.is_file() else None)

    # After the content, so that files in examples/<example>/web/ win.
    ov = src / "web"
    if ov.is_dir():
        for f in sorted(ov.rglob("*")):
            rel = f.relative_to(ov)
            if f.is_file() and rel.parts[0] != "pkg":
                (out / rel).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(f, out / rel)
                print(f"    override: {rel.as_posix()}")
    pack_mods(example, src, out)
    brand(example, src, out)
    # Last: it hashes everything emitted above.
    finalize_pwa(out)
    return out


def pack_mods(example, example_dir, out):
    """Pack examples/<example>/mods/*/ into out/mods/*.efmod with xtask. It runs the native game for
    its API index, so an example with mods needs what a native build needs (SDL3)."""
    if not any(example_dir.glob("mods/*/mod.toml")):
        return
    run(["cargo", "run", "-q", "-p", "xtask", "--", "mods", example], cwd=ROOT)
    packed = sorted((target_dir() / "mods" / example).glob("*.efmod"))
    if not packed:
        raise WebError(f"no packed mods of {example} found")
    (out / "mods").mkdir(exist_ok=True)
    for f in packed:
        shutil.copyfile(f, out / "mods" / f.name)
    log(f"mods: {len(packed)} package(s)")


def brand(example, example_dir, out):
    """Apply the example's .efproj (web manifest, meta tags, icons) and register the mod files of a
    build with mods. One implementation, in xtask (xtask/src/branding.rs), so both frontends give
    the same bytes."""
    if any(example_dir.glob("*.efproj")) or (out / "mods").is_dir():
        run(["cargo", "run", "-q", "-p", "xtask", "--", "pwa-meta", example, str(out)], cwd=ROOT)


def copy_template(tpl, out, crate, title):
    """Copy templates/web (with subdirectories) to out, filling {{CRATE}} / {{TITLE}} in text files."""
    for f in sorted(tpl.rglob("*")):
        rel = f.relative_to(tpl)
        if not f.is_file() or f.name == "README.md":
            continue
        dest = out / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        data = f.read_bytes()
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError:
            dest.write_bytes(data)
            continue
        text = text.replace("{{CRATE}}", crate).replace("{{TITLE}}", title)
        dest.write_text(text, encoding="utf-8", newline="")


def copy_content(example_dir, out):
    """Copy assets/, scenes/ and prefabs/ (same as xtask/src/content.rs); no dot files or *.py."""
    for name in CONTENT_DIRS:
        src = example_dir / name
        if not src.is_dir():
            continue
        count = 0
        for f in sorted(src.rglob("*")):
            rel = f.relative_to(src)
            if not f.is_file() or f.suffix == ".py" or any(p.startswith(".") for p in rel.parts):
                continue
            dest = out / name / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(f, dest)
            count += 1
        log(f"content: {name}/ ({count} file(s))")


def script_roots(scripts):
    """scripts/*.efa that no sibling `use`s: a used file is part of the module that uses it."""
    if not scripts.is_dir():
        return []
    files = sorted(f for f in scripts.glob("*.efa") if f.is_file())
    used = set()
    for f in files:
        for m in re.finditer(r'^\s*use[ \t]+"(?:\./)?([^"\n]*)"', f.read_text(encoding="utf-8"), re.MULTILINE):
            used.add(m.group(1))
    return [f for f in files if f.name not in used]


def assemble_scripts(scripts, out, index):
    """scripts/*.efa -> out/scripts/*.efvm with `efescript build`. `index` is the API index that
    `cargo xtask api-export <example>` wrote, or None."""
    roots = script_roots(scripts)
    if not roots:
        return
    dest = out / "scripts"
    dest.mkdir(parents=True, exist_ok=True)
    log(f"assembling {len(roots)} script(s) into {dest}")
    if index is None:
        log("no exported API index (cargo xtask api-export <example>): scripts that need it are skipped")
    for src in roots:
        cmd = ["cargo", "run", "-q", "-p", "efescript", "--bin", "efescript", "--",
               "build", str(src), "-o", str(dest / (src.stem + ".efvm"))]
        if index is not None:
            cmd += ["--api", str(index)]
        if subprocess.run(cmd, cwd=ROOT).returncode == 0:
            continue
        # xtask also merges mod APIs for `; needs-mod:` scripts; this script does not.
        needs_mod = re.search(r"^\s*;\s*needs-mod:", src.read_text(encoding="utf-8"), re.MULTILINE)
        if index is None or needs_mod:
            print(f"warning: {src.name} skipped (use `cargo xtask` to assemble it)", file=sys.stderr)
        else:
            raise WebError(f"{src} does not assemble against {index} (re-export it if it is stale)")
    if not any(dest.iterdir()):
        dest.rmdir()


def finalize_pwa(out):
    """Write out/asset-manifest.json and stamp BUILD_HASH into out/sw.js (same as xtask/src/pwa.rs)."""
    files, sizes = {}, {}
    for f in out.rglob("*"):
        rel = f.relative_to(out).as_posix()
        if f.is_file() and rel not in NOT_PRECACHED:
            data = f.read_bytes()
            files[rel], sizes[rel] = hashlib.sha256(data).hexdigest(), len(data)
    files, sizes = dict(sorted(files.items())), dict(sorted(sizes.items()))
    entries = "".join(f"{p}\0{h}\n" for p, h in files.items())
    build_hash = hashlib.sha256(entries.encode("utf-8")).hexdigest()
    variants = {v: [p for p in files if p.startswith(f"pkg/{v}/")] for v in VARIANTS}
    variants = {v: paths for v, paths in variants.items() if paths}
    manifest = {"build_hash": build_hash, "files": files, "sizes": sizes, "variants": variants}
    manifest = json.dumps(manifest, indent=2, ensure_ascii=False) + "\n"
    (out / ASSET_MANIFEST).write_text(manifest, encoding="utf-8", newline="")
    sw = out / "sw.js"
    if sw.is_file():
        text = sw.read_text(encoding="utf-8").replace(BUILD_HASH_PLACEHOLDER, build_hash)
        sw.write_text(text, encoding="utf-8", newline="")
    log(f"PWA: {ASSET_MANIFEST} ({len(files)} files), build {build_hash[:12]}")
    return build_hash


def serve(out, port, dry=False):
    log(f"serving on http://localhost:{port}/")
    cmd = [sys.executable, "-I", str(ROOT / "scripts" / "serve.py"), str(out), "--port", str(port)]
    if dry:
        print("[dry-run] " + " ".join(cmd))
        return
    try:
        subprocess.run(cmd)
    except KeyboardInterrupt:
        pass


def main(argv=None):
    p = argparse.ArgumentParser(prog="web.py", description="Build / serve / publish an example as a wasm web app.")
    p.add_argument("command", choices=["build", "serve", "dist"])
    p.add_argument("example")
    p.add_argument("--release", action="store_true")
    p.add_argument("--port", type=int, default=8080)
    only = p.add_mutually_exclusive_group()
    only.add_argument("--single-threaded", action="store_true", help="build only pkg/st (no wasm threads)")
    only.add_argument("--threads-only", action="store_true", help="build only pkg/mt")
    p.add_argument("--dry-run", action="store_true")
    a = p.parse_args(argv)
    try:
        release = a.release or a.command == "dist"
        out = build(a.example, release, a.dry_run, variants_for(release, a.single_threaded, a.threads_only))
        if a.command == "build":
            print(f"Built: {out}")
        elif a.command == "dist":
            print(f"Publish-ready folder: {out}")
        else:
            serve(out, a.port, a.dry_run)
    except WebError as e:
        print(f"web.py: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
