#!/usr/bin/env python3
"""Build and run Android APKs (stdlib only).

Used by build.py (`build <ex> android`, `run <ex> android`, `android-setup`, `doctor`).
"""
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path
from xml.sax.saxutils import escape as xml_escape

import web
from android_icons import generate_icons, normalize_hex_color
from android_tools import (  # noqa: F401  (build.py calls setup and doctor_lines)
    ABIS, ANDROID_ORIENTATIONS, API_LEVEL, AndroidError, BUILD_TOOLS_VERSION, COMPILE_SDK,
    CONTAINER_IMAGE, DEBUG_KEY_ALIAS, DEBUG_KEY_PASS, DEFAULT_ABI, DEFAULT_ICON_BG, NDK_PINNED,
    ORIENTATION_MAP, ROOT, VOLUMES, base_env, container_cli, doctor_lines, find_adb, format_missing,
    format_size, log, parse_abis, probe_tools, run, rust_toolchain, setup, target_dir, warn,
)


def read_cargo_toml(path):
    text = path.read_text(encoding="utf-8")
    try:
        import tomllib
        return tomllib.loads(text)
    except ImportError:
        data, section = {"lib": {}, "features": {}}, None
        for raw in text.splitlines():
            line = raw.split("#", 1)[0].strip()
            if line.startswith("[") and line.endswith("]"):
                section = line[1:-1].strip()
            elif "=" in line:
                key, val = [s.strip() for s in line.split("=", 1)]
                if section == "lib" and key == "crate-type":
                    data["lib"]["crate-type"] = re.findall(r'"([^"]+)"', val)
                elif section == "features":
                    data["features"][key] = True
        return data


def example_cargo_info(example):
    """Return (package_name, has_cdylib, has_fallback_feature)."""
    pkg = web.package_name(example)
    data = read_cargo_toml(ROOT / "examples" / example / "Cargo.toml")
    return pkg, "cdylib" in data.get("lib", {}).get("crate-type", []), "fallback" in data.get("features", {})


def validate_example(example):
    if example not in web.list_examples():
        raise AndroidError(f"unknown example '{example}' (available: {' '.join(web.list_examples()) or 'none'})")
    info = example_cargo_info(example)
    if not info[1]:
        raise AndroidError(f"example '{example}' has no cdylib target in examples/{example}/Cargo.toml")
    return info


def valid_application_id(app_id):
    parts = app_id.split(".")
    return len(parts) >= 2 and all(
        p and p[0].isascii() and p[0].isalpha() and all(c.isascii() and (c.isalnum() or c == "_") for c in p)
        for p in parts
    )


def _child_text(parent, tag):
    el = parent.find(tag) if parent is not None else None
    return el.text.strip() if el is not None and el.text is not None else None


def read_project_android(example):
    """Read Android metadata from examples/<example>/*.efproj using xml.etree."""
    example_dir, pkg = ROOT / "examples" / example, web.package_name(example)
    meta = {
        "name": example, "package": pkg, "application_id": f"com.efeengine.{pkg}",
        "version_code": 1, "version_name": "0.1.0", "orientation": "any",
        "internet": False, "background_color": DEFAULT_ICON_BG, "icon": None, "efproj": None,
    }
    efprojs = sorted(p for p in example_dir.glob("*.efproj") if p.is_file())
    if not efprojs:
        return meta
    path = meta["efproj"] = efprojs[0]
    try:
        root = ET.parse(path).getroot()
    except ET.ParseError as e:
        raise AndroidError(f"{path}: invalid XML: {e}")
    if name := _child_text(root.find("PropertyGroup"), "Name"):
        meta["name"] = name
    pwa = root.find("Pwa")
    if ori := _child_text(pwa, "Orientation"):
        meta["orientation"] = ori
    if bg := _child_text(pwa, "BackgroundColor"):
        meta["background_color"] = normalize_hex_color(bg)
    if icon := _child_text(pwa, "Icon"):
        if icon.startswith(("/", "\\")) or ".." in Path(icon).parts:
            raise AndroidError(f"{path}: <Pwa><Icon> must stay inside the project folder")
        meta["icon"] = example_dir / icon
    android = root.find("Android")
    if android is None:
        return meta
    seen = set()
    for child in android:
        tag, val = child.tag, (child.text or "").strip()
        if child.attrib or len(child):
            raise AndroidError(f"{path}: unexpected attribute or nested element in <{tag}>")
        if tag in seen:
            raise AndroidError(f"{path}: <{tag}> appears twice in <Android>")
        if not val:
            raise AndroidError(f"{path}: <Android><{tag}> must not be empty")
        seen.add(tag)
        if tag == "ApplicationId" and valid_application_id(val):
            meta["application_id"] = val
        elif tag == "VersionCode" and val.isdigit() and int(val) >= 1:
            meta["version_code"] = int(val)
        elif tag == "VersionName":
            meta["version_name"] = val
        elif tag == "Orientation" and val in ANDROID_ORIENTATIONS:
            meta["orientation"] = val
        elif tag == "Internet" and val in ("true", "false"):
            meta["internet"] = val == "true"
        else:
            known = ("ApplicationId", "VersionCode", "VersionName", "Orientation", "Internet")
            msg = f"unknown element <{tag}> in <Android>" if tag not in known else f"invalid value `{val}` for <Android><{tag}>"
            raise AndroidError(f"{path}: {msg}")
    return meta


# --------------------------------------------------------------- SDL3 src ----
def sdl3_src_info(dry=False):
    """Find the locked sdl3-src crate's (version, SDL_dir) via cargo metadata."""
    if dry:
        return "locked", Path("<sdl3-src>/SDL")

    def query():
        cmd = ["cargo", "metadata", "--format-version", "1", "--locked",
               "--manifest-path", "crates/core/Cargo.toml", "--features", "static"]
        r = subprocess.run(cmd, capture_output=True, text=True, cwd=ROOT, env=base_env())
        if r.returncode != 0:
            raise AndroidError("cargo metadata failed:\n" + r.stderr)
        for pkg in json.loads(r.stdout)["packages"]:
            if pkg["name"] == "sdl3-src":
                return pkg["version"], Path(pkg["manifest_path"]).parent / "SDL"
        raise AndroidError("sdl3-src not found in cargo metadata")

    ver, sdl_dir = query()
    if not (sdl_dir / "CMakeLists.txt").is_file():
        log("sdl3-src source missing; running cargo fetch")
        run(["cargo", "fetch", "--locked"], cwd=ROOT)
        ver, sdl_dir = query()
    if not (sdl_dir / "CMakeLists.txt").is_file():
        raise AndroidError(f"sdl3-src SDL directory not found at {sdl_dir}")
    return ver, sdl_dir


# ------------------------------------------------------------ signing -------
def _resolve_signing(tools, release, dry):
    ks, ks_pass = os.environ.get("EFE_ANDROID_KEYSTORE"), os.environ.get("EFE_ANDROID_KEYSTORE_PASS")
    alias, key_pass = os.environ.get("EFE_ANDROID_KEY_ALIAS"), os.environ.get("EFE_ANDROID_KEY_PASS")
    if ks:
        missing = [n for n, v in (("EFE_ANDROID_KEYSTORE_PASS", ks_pass), ("EFE_ANDROID_KEY_ALIAS", alias)) if not v]
        if missing:
            raise AndroidError(f"EFE_ANDROID_KEYSTORE is set, but missing: {', '.join(missing)}")
        if not dry and not Path(ks).is_file():
            raise AndroidError(f"release keystore not found: {ks}")
        return Path(ks), alias, ks_pass, key_pass or ks_pass
    if release:
        warn("EFE_ANDROID_KEYSTORE is not set; signing the --release APK with the debug key")
    debug_ks = Path.home() / ".android/debug.keystore"
    if not dry and not debug_ks.is_file():
        debug_ks.parent.mkdir(parents=True, exist_ok=True)
        log(f"creating debug keystore at {debug_ks}")
        run([tools["jdk"] / "bin/keytool", "-genkeypair", "-keystore", debug_ks, "-alias", DEBUG_KEY_ALIAS,
             "-keyalg", "RSA", "-keysize", "2048", "-validity", "10000", "-dname", "CN=Android Debug,O=Android,C=US",
             "-storepass:env", "EFE_DEBUG_KS_PASS", "-keypass:env", "EFE_DEBUG_KS_PASS"],
            env={"EFE_DEBUG_KS_PASS": DEBUG_KEY_PASS},
            show_cmd=f"keytool -genkeypair -keystore {debug_ks} -alias {DEBUG_KEY_ALIAS}")
    return debug_ks, DEBUG_KEY_ALIAS, DEBUG_KEY_PASS, DEBUG_KEY_PASS


# -------------------------------------------------------------- build -------
def _build_sdl3(tools, sdl_dir, sdl_out, abi, dry):
    lib = sdl_out / "libSDL3.so"
    if not dry and lib.is_file():
        log(f"SDL3 ({abi}): cached at {lib}")
        return lib
    log(f"SDL3 ({abi}): building shared library into {sdl_out}")
    if not dry:
        sdl_out.mkdir(parents=True, exist_ok=True)
    run([tools["cmake"], "-S", sdl_dir, "-B", sdl_out, "-G", "Ninja",
         f"-DCMAKE_MAKE_PROGRAM={tools['ninja']}",
         f"-DCMAKE_TOOLCHAIN_FILE={tools['ndk'] / 'build/cmake/android.toolchain.cmake'}",
         f"-DANDROID_ABI={abi}", f"-DANDROID_PLATFORM=android-{API_LEVEL}",
         "-DCMAKE_BUILD_TYPE=Release", "-DSDL_SHARED=ON", "-DSDL_STATIC=OFF", "-DSDL_TEST_LIBRARY=OFF"], dry=dry)
    run([tools["ninja"], "-C", sdl_out], dry=dry)
    if not dry and not lib.is_file():
        raise AndroidError(f"expected SDL3 library not found: {lib}")
    return lib


def _stage_assets(example, stage_assets, base_target, dry):
    if dry:
        print(f"[dry-run] copy examples/{example}/{{assets,scenes,prefabs}} into {stage_assets}")
        print(f"[dry-run] pack mods (if any) via cargo xtask mods {example} into {stage_assets / 'mods'}")
        return
    src = ROOT / "examples" / example
    stage_assets.mkdir(parents=True, exist_ok=True)
    web.copy_content(src, stage_assets)
    mods_dir = src / "mods"
    if mods_dir.is_dir() and any((p / "mod.toml").is_file() for p in mods_dir.iterdir() if p.is_dir()):
        log(f"mods: running cargo xtask mods {example}")
        run(["cargo", "xtask", "mods", example], cwd=ROOT, env={"CARGO_TARGET_DIR": str(base_target)})
        packed_dir = base_target / "mods" / example
        efmods = sorted(packed_dir.glob("*.efmod")) if packed_dir.is_dir() else []
        if not efmods:
            raise AndroidError(f"no .efmod packages found in {packed_dir} after cargo xtask mods {example}")
        (stage_assets / "mods").mkdir(parents=True, exist_ok=True)
        for f in efmods:
            shutil.copyfile(f, stage_assets / "mods" / f.name)
        log(f"mods: bundled {len(efmods)} package(s)")
    index = base_target / "efapi" / f"{example}.efapi"
    web.assemble_scripts(src / "scripts", stage_assets, index if index.is_file() else None)


def _check_sdl_main(nm, libgame, abi):
    r = subprocess.run([str(nm), "-D", "--defined-only", str(libgame)], capture_output=True, text=True, env=base_env())
    if r.returncode != 0:
        warn(f"llvm-nm failed on {libgame}: {r.stderr.strip()}")
    elif not any(line.split()[-1:] == ["SDL_main"] for line in r.stdout.splitlines()):
        warn(f"libgame.so ({abi}) does not export SDL_main yet (the APK will not start until the runtime exports it)")


def _render_manifest(meta, release, has_icon):
    tpl = (ROOT / "templates/android/AndroidManifest.xml").read_text(encoding="utf-8")
    perms = '  <uses-permission android:name="android.permission.INTERNET" />\n' if meta["internet"] else ""
    return (tpl.replace("{{APPLICATION_ID}}", meta["application_id"])
               .replace("{{VERSION_CODE}}", str(meta["version_code"]))
               .replace("{{VERSION_NAME}}", xml_escape(meta["version_name"]))
               .replace("{{PERMISSIONS}}", perms)
               .replace("{{LABEL}}", xml_escape(meta["name"]))
               .replace("{{ICON_ATTRS}}", '\n      android:icon="@mipmap/ic_launcher"' if has_icon else "")
               .replace("{{DEBUGGABLE_ATTR}}", "" if release else '\n      android:debuggable="true"')
               .replace("{{SCREEN_ORIENTATION}}", ORIENTATION_MAP.get(meta["orientation"], "fullUser")))


def _append_stored(apk_path, apk_stage, assets_stage):
    with zipfile.ZipFile(apk_path, "a", compression=zipfile.ZIP_STORED) as zf:
        for base, prefix in ((apk_stage, ""), (assets_stage, "assets/")):
            if base.is_dir():
                for f in sorted(p for p in base.rglob("*") if p.is_file()):
                    zf.write(f, arcname=prefix + f.relative_to(base).as_posix(), compress_type=zipfile.ZIP_STORED)


def _dry_tools(tools):
    defaults = {
        "jdk": Path("<JAVA_HOME>"), "sdk": Path("<ANDROID_HOME>"), "ndk": Path("<ANDROID_NDK_HOME>"),
        "ndk_bin": Path("<ANDROID_NDK_HOME>/toolchains/llvm/prebuilt/linux-x86_64/bin"),
        "build_tools": Path(f"<ANDROID_HOME>/build-tools/{BUILD_TOOLS_VERSION}"),
        "android_jar": Path(f"<ANDROID_HOME>/platforms/android-{COMPILE_SDK}/android.jar"),
        "cmake": "cmake", "ninja": "ninja",
    }
    return {k: tools[k] or v for k, v in defaults.items()}


def build(example, release=False, abis=None, dry=False):
    """Build dist/android/<example>.apk using tools on this machine. Returns the APK path."""
    pkg, _cdylib, has_fallback = validate_example(example)
    abis = parse_abis(abis) if isinstance(abis, str) or abis is None else list(abis)
    crate, meta = pkg.replace("-", "_"), read_project_android(example)
    tools, missing = probe_tools(abis)
    if not dry and missing:
        raise AndroidError(format_missing(missing))
    if dry:
        tools = _dry_tools(tools)

    sdl_ver, sdl_dir = sdl3_src_info(dry=dry)
    base_target = Path("<target-dir>") if dry else target_dir()
    profile = "release" if release else "debug"
    stage = base_target / "android/stage" / example
    apk_stage, cls_stage, res_stage, java_stage, assets_stage = (stage / n for n in ("apk", "cls", "res", "java", "assets"))
    if not dry:
        shutil.rmtree(stage, ignore_errors=True)
        for d in (apk_stage, cls_stage, res_stage, java_stage, assets_stage):
            d.mkdir(parents=True)

    tc, bt = tools["ndk_bin"], tools["build_tools"]
    feat_args = ["--no-default-features", "--features", "fallback"] if has_fallback else []
    log(f"android build: {example} ({meta['application_id']}, {profile}, {', '.join(abis)})")
    for abi in abis:
        triple = ABIS[abi]
        sdl_out = base_target / "android" / f"sdl-{sdl_ver}-{abi}"
        sdl_lib = _build_sdl3(tools, sdl_dir, sdl_out, abi, dry)
        cc, cxx, ar, low = tc / f"{triple}{API_LEVEL}-clang", tc / f"{triple}{API_LEVEL}-clang++", tc / "llvm-ar", triple.replace("-", "_")
        cenv = {
            "ANDROID_HOME": str(tools["sdk"]), "ANDROID_NDK_HOME": str(tools["ndk"]),
            "ANDROID_NDK_ROOT": str(tools["ndk"]), "ANDROID_PLATFORM": f"android-{API_LEVEL}",
            f"CMAKE_TOOLCHAIN_FILE_{low}": str(tools["ndk"] / "build/cmake/android.toolchain.cmake"),
            f"CC_{low}": str(cc), f"CXX_{low}": str(cxx), f"AR_{low}": str(ar),
            f"CARGO_TARGET_{low.upper()}_LINKER": str(cc), f"CARGO_TARGET_{low.upper()}_RUSTFLAGS": f"-L {sdl_out}",
        }
        if not release:
            # with debug assertions wgpu validates every call and embeds the WGSL source in the SPIR-V
            # (the emulator's SwiftShader crashes on that)
            for name, value in (("OPT_LEVEL", "2"), ("DEBUG", "0"), ("DEBUG_ASSERTIONS", "false")):
                name = f"CARGO_PROFILE_DEV_{name}"
                cenv[name] = os.environ.get(name, value)
        log(f"cargo build ({profile}, {abi}): {pkg}")
        run(["cargo", "build", "--lib", "-p", pkg, "--target", triple] + feat_args + (["--release"] if release else []),
            dry=dry, cwd=ROOT, env=cenv)
        built_so, lib_out = base_target / triple / profile / f"lib{crate}.so", apk_stage / "lib" / abi
        if not dry:
            if not built_so.is_file():
                raise AndroidError(f"expected shared library not found: {built_so}")
            lib_out.mkdir(parents=True, exist_ok=True)
        run([tc / "llvm-strip", "-o", lib_out / "libSDL3.so", sdl_lib], dry=dry)
        run([tc / "llvm-strip", "-o", lib_out / "libgame.so", built_so], dry=dry)
        if not dry:
            _check_sdl_main(tc / "llvm-nm", lib_out / "libgame.so", abi)

    pkg_dir = java_stage.joinpath(*meta["application_id"].split("."))
    main_java = pkg_dir / "MainActivity.java"
    if dry:
        java_sources = [sdl_dir / "android-project/app/src/main/java/**/*.java", main_java]
    else:
        pkg_dir.mkdir(parents=True, exist_ok=True)
        main_java.write_text((ROOT / "templates/android/MainActivity.java").read_text(encoding="utf-8")
                             .replace("{{APPLICATION_ID}}", meta["application_id"]), encoding="utf-8")
        sdl_java = sorted((sdl_dir / "android-project/app/src/main/java").rglob("*.java"))
        if not sdl_java:
            raise AndroidError(f"no SDL3 Java sources found under {sdl_dir}")
        java_sources = sdl_java + [main_java]

    log("compiling Java sources")
    run([tools["jdk"] / "bin/javac", "--release", "17", "-cp", tools["android_jar"], "-d", cls_stage] + java_sources, dry=dry)
    class_files = [cls_stage / "**/*.class"] if dry else sorted(cls_stage.rglob("*.class"))
    if not dry and not class_files:
        raise AndroidError("javac produced no .class files")
    jdk_env = {"JAVA_HOME": str(tools["jdk"]), "PATH": f"{tools['jdk'] / 'bin'}:{os.environ.get('PATH', '')}"}
    log("dexing with d8")
    run([bt / "d8", "--release" if release else "--debug", "--min-api", str(API_LEVEL),
         "--lib", tools["android_jar"], "--output", apk_stage] + class_files, dry=dry, env=jdk_env)

    has_icon, manifest_path = False, stage / "AndroidManifest.xml"
    if not dry:
        tpl_res = ROOT / "templates/android/res"
        for f in sorted(tpl_res.rglob("*")):
            if f.is_file() and f.relative_to(tpl_res).as_posix() != "mipmap-anydpi-v26/ic_launcher.xml":
                dest = res_stage / f.relative_to(tpl_res)
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(f, dest)
        if meta["icon"] is not None:
            if not meta["icon"].is_file():
                raise AndroidError(f"icon listed in {meta['efproj']} not found: {meta['icon']}")
            generate_icons(meta["icon"], res_stage, meta["background_color"])
            has_icon = True
        manifest_path.write_text(_render_manifest(meta, release, has_icon), encoding="utf-8")

    log("compiling and linking resources with aapt2")
    res_zip, base_apk, aligned_apk = stage / "res.zip", stage / "base.apk", stage / "aligned.apk"
    run([bt / "aapt2", "compile", "--dir", res_stage, "-o", res_zip], dry=dry)
    run([bt / "aapt2", "link", "-o", base_apk, "--manifest", manifest_path, "-I", tools["android_jar"], res_zip], dry=dry)
    _stage_assets(example, assets_stage, base_target, dry)
    if dry:
        print(f"[dry-run] append {apk_stage} and {assets_stage} into {base_apk} (ZIP_STORED)")
    else:
        log("packaging lib/, classes.dex and assets/ (uncompressed)")
        _append_stored(base_apk, apk_stage, assets_stage)
    log("aligning APK (16 KiB page alignment)")
    run([bt / "zipalign", "-f", "-P", "16", "4", base_apk, aligned_apk], dry=dry)

    ks_path, alias, ks_pass, key_pass = _resolve_signing(tools, release, dry)
    out_dir = ROOT / "dist/android"
    out_apk, signed_tmp = out_dir / f"{example}.apk", out_dir / f".{example}.apk.tmp"
    if not dry:
        out_dir.mkdir(parents=True, exist_ok=True)
    log(f"signing APK -> {out_apk}")
    run([bt / "apksigner", "sign", "--ks", ks_path, "--ks-key-alias", alias,
         "--ks-pass", "env:EFE_SIGN_KS_PASS", "--key-pass", "env:EFE_SIGN_KEY_PASS",
         "--v4-signing-enabled", "false", "--out", signed_tmp, aligned_apk],
        dry=dry, env={**jdk_env, "EFE_SIGN_KS_PASS": ks_pass, "EFE_SIGN_KEY_PASS": key_pass},
        show_cmd=f"apksigner sign --ks {ks_path} --ks-key-alias {alias} --out {out_apk} {aligned_apk}")
    if not dry:
        os.replace(signed_tmp, out_apk)
        sz = out_apk.stat().st_size
        print(f"Built: {out_apk} ({format_size(sz)}, {sz} bytes)")
    return out_apk


# -------------------------------------------------------------- podman ------
def build_podman(example, release=False, abis=None, accept_licenses=False, dry=False):
    """Build dist/android/<example>.apk inside the container image."""
    validate_example(example)
    cli = container_cli()
    if not dry and not shutil.which(cli):
        raise AndroidError(f"container tool '{cli}' not found on PATH (install podman or set EFE_CONTAINER)")
    abis_list = parse_abis(abis) if isinstance(abis, str) or abis is None else list(abis)
    abi_arg = "all" if len(abis_list) == len(ABIS) else abis_list[0]
    exists = (not dry) and subprocess.run([cli, "image", "inspect", CONTAINER_IMAGE], capture_output=True, env=base_env()).returncode == 0
    if not exists:
        if not dry:
            log(f"container image {CONTAINER_IMAGE} not found; building it (first use takes several minutes)")
            if not accept_licenses:
                if not sys.stdin.isatty():
                    raise AndroidError(f"building {CONTAINER_IMAGE} installs the Android SDK; re-run with --accept-licenses or in an interactive terminal")
                try:
                    ans = input(f"Accept Google's Android SDK licenses to install platform {COMPILE_SDK}, build-tools {BUILD_TOOLS_VERSION} and NDK {NDK_PINNED} into {CONTAINER_IMAGE}? [y/N] ").strip().lower()
                except EOFError:
                    raise AndroidError("input closed")
                if ans not in ("y", "yes"):
                    raise AndroidError("Android SDK licenses were not accepted")
        cdir = ROOT / "templates/android"
        run([cli, "build", "-t", CONTAINER_IMAGE, "-f", cdir / "Containerfile",
             "--build-arg", f"RUST_TOOLCHAIN={rust_toolchain()}", "--build-arg", "ACCEPT_LICENSES=1", cdir], dry=dry)

    out_dir = ROOT / "dist/android"
    if not dry:
        out_dir.mkdir(parents=True, exist_ok=True)
    cli_name = Path(cli).name
    cmd = [cli, "run", "--rm"]
    cmd += ["--userns=keep-id"] if cli_name == "podman" else (["--user", f"{os.getuid()}:{os.getgid()}"] if os.name == "posix" else [])
    cmd += ["-v", f"{ROOT}:/work:ro,z", "-v", f"{out_dir}:/work/dist/android:rw,z"]
    for vol, mount in VOLUMES:
        cmd += ["-v", f"{vol}:{mount}"]
    pass_env = {}
    if os.environ.get("CARGO_BUILD_JOBS"):
        cmd += ["-e", "CARGO_BUILD_JOBS"]
        pass_env["CARGO_BUILD_JOBS"] = os.environ["CARGO_BUILD_JOBS"]
    if ks := os.environ.get("EFE_ANDROID_KEYSTORE"):
        ks_path = Path(ks).resolve()
        if not dry and not ks_path.is_file():
            raise AndroidError(f"release keystore not found: {ks_path}")
        cmd += ["-v", f"{ks_path}:/keys/release.keystore:ro,z", "-e", "EFE_ANDROID_KEYSTORE=/keys/release.keystore"]
        for var in ("EFE_ANDROID_KEYSTORE_PASS", "EFE_ANDROID_KEY_ALIAS", "EFE_ANDROID_KEY_PASS"):
            if os.environ.get(var):
                cmd += ["-e", var]
    inner = ["python3", "build.py", "build", example, "android", "--abi", abi_arg] + (["--release"] if release else [])
    log(f"building {example} in {cli_name} ({CONTAINER_IMAGE}, abi={abi_arg})")
    run(cmd + [CONTAINER_IMAGE] + inner, dry=dry, env=pass_env)
    return out_dir / f"{example}.apk"


# ---------------------------------------------------------------- run -------
def _connected_devices(adb):
    r = subprocess.run([str(adb), "devices"], capture_output=True, text=True, env=base_env())
    if r.returncode != 0:
        raise AndroidError(f"adb devices failed: {r.stderr.strip()}")
    ready, other = [], []
    for line in r.stdout.splitlines()[1:]:
        parts = line.split()
        if len(parts) >= 2:
            (ready if parts[1] == "device" else other).append(parts[0] if parts[1] == "device" else f"{parts[0]} ({parts[1]})")
    return ready, other


def _device_abi(adb):
    r = subprocess.run([str(adb), "shell", "getprop", "ro.product.cpu.abilist"], capture_output=True, text=True, env=base_env())
    if r.returncode != 0:
        raise AndroidError(f"could not query device ABI: {r.stderr.strip()}")
    raw = [x.strip() for x in r.stdout.strip().split(",") if x.strip()]
    if found := next((a for a in raw if a in ABIS), None):
        return found
    raise AndroidError(f"device ABIs ({', '.join(raw) or 'none'}) do not match supported ABIs ({', '.join(ABIS)})")


def run_app(example, release=False, abi=None, use_podman=False, accept_licenses=False, dry=False):
    adb = find_adb()
    if not adb and not dry:
        raise AndroidError('adb not found on PATH or in $ANDROID_HOME/platform-tools.\nfix: sdkmanager "platform-tools" (or ./build.py android-setup)')
    adb = adb or Path("adb")
    if not dry:
        ready, other = _connected_devices(adb)
        if not ready:
            raise AndroidError("no Android device or emulator attached" + (f" (saw: {', '.join(other)})" if other else ""))
        if len(ready) > 1 and not os.environ.get("ANDROID_SERIAL"):
            raise AndroidError(f"multiple devices attached ({', '.join(ready)}); set ANDROID_SERIAL")
    if abi is None:
        abi = DEFAULT_ABI if dry else _device_abi(adb)
        log(f"device ABI: {abi}")
    apk = build_podman(example, release, abi, accept_licenses, dry) if use_podman else build(example, release, abi, dry)
    app_id = read_project_android(example)["application_id"]
    log(f"installing {apk}")
    run([adb, "install", "-r", apk], dry=dry)
    log(f"starting {app_id}/{app_id}.MainActivity")
    run([adb, "shell", "am", "start", "-S", "-n", f"{app_id}/{app_id}.MainActivity"], dry=dry)
    log("streaming logcat (efeengine and crashes); press Ctrl-C to stop")
    cmd = [str(adb), "logcat", "-v", "brief", "-T", "1", "efeengine:V", "AndroidRuntime:E", "DEBUG:F", "libc:F", "*:S"]
    if dry:
        print("[dry-run] " + subprocess.list2cmdline(cmd))
        return
    try:
        subprocess.run(cmd, env=base_env())
    except KeyboardInterrupt:
        pass
