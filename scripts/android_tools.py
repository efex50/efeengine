#!/usr/bin/env python3
"""Android tool probing, `doctor` lines and `android-setup` (stdlib only); shared by android.py."""
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ABIS = {"arm64-v8a": "aarch64-linux-android", "x86_64": "x86_64-linux-android"}
DEFAULT_ABI, API_LEVEL, COMPILE_SDK = "arm64-v8a", 26, 36
BUILD_TOOLS_VERSION, NDK_PINNED = "36.0.0", "28.2.13676358"
CMDLINE_TOOLS_ZIP = "commandlinetools-linux-17093898_latest.zip"
CMDLINE_TOOLS_URL = f"https://dl.google.com/android/repository/{CMDLINE_TOOLS_ZIP}"
CMDLINE_TOOLS_SHA256 = "c71a5ad028f8cd0ed744b0876beb0007f93d082a7ba3e215685bb2b6420da9d3"
TEMURIN_API_URL = "https://api.adoptium.net/v3/assets/latest/21/hotspot?os=linux&architecture={arch}&image_type=jdk"
CONTAINER_IMAGE = "localhost/efeengine-android"
VOLUMES = (("efeengine-android-cargo", "/cargo"), ("efeengine-android-target", "/target"), ("efeengine-android-home", "/android-home"))
DEBUG_KEY_ALIAS, DEBUG_KEY_PASS, DEFAULT_ICON_BG = "androiddebugkey", "android", "#1a1a2e"
ANDROID_ORIENTATIONS = ("any", "landscape", "portrait")
ORIENTATION_MAP = {
    "any": "fullUser", "natural": "unspecified",
    "landscape": "sensorLandscape", "landscape-primary": "landscape", "landscape-secondary": "reverseLandscape",
    "portrait": "sensorPortrait", "portrait-primary": "portrait", "portrait-secondary": "reversePortrait",
}


class AndroidError(Exception):
    pass


def log(msg):
    print(f"==> {msg}", flush=True)


def warn(msg):
    print(f"warning: {msg}", file=sys.stderr, flush=True)


def base_env(extra=None):
    env = dict(os.environ)
    env["LC_ALL"] = "C"
    if extra:
        env.update(extra)
    return env


def run(cmd, dry=False, env=None, show_cmd=None, **kw):
    shown = show_cmd if show_cmd is not None else subprocess.list2cmdline([str(c) for c in cmd])
    if dry:
        print(f"[dry-run] {shown}", flush=True)
        return None
    try:
        r = subprocess.run([str(c) for c in cmd], env=base_env(env), **kw)
    except FileNotFoundError:
        raise AndroidError(f"command not found: {cmd[0]}")
    except KeyboardInterrupt:
        raise AndroidError("interrupted")
    if r.returncode != 0:
        raise AndroidError(f"command failed ({r.returncode}): {shown}")
    return r


def format_size(n):
    if n < 1024:
        return f"{n} B"
    return f"{n / 1024:.1f} KiB" if n < 1024 * 1024 else f"{n / (1024 * 1024):.2f} MiB"


def rust_toolchain():
    f = ROOT / "rust-toolchain"
    return f.read_text(encoding="utf-8").strip() if f.is_file() else "nightly"


def target_dir():
    if env := os.environ.get("CARGO_TARGET_DIR"):
        p = Path(env)
        return p if p.is_absolute() else (ROOT / p)
    r = subprocess.run(["cargo", "metadata", "--format-version", "1", "--no-deps"],
                       capture_output=True, text=True, cwd=ROOT, env=base_env())
    if r.returncode != 0:
        raise AndroidError("cargo metadata failed:\n" + r.stderr)
    return Path(json.loads(r.stdout)["target_directory"])


def parse_abis(value):
    if not value:
        return [DEFAULT_ABI]
    if value == "all":
        return list(ABIS.keys())
    if value not in ABIS:
        raise AndroidError(f"unknown ABI '{value}' (expected arm64-v8a, x86_64 or all)")
    return [value]


# ----------------------------------------------------------- tool probing ----
def _has_jdk(path):
    return bool(path) and (jc := Path(path) / "bin/javac").is_file() and os.access(jc, os.X_OK)


def find_jdk():
    cands = [Path(os.environ["JAVA_HOME"])] if os.environ.get("JAVA_HOME") else []
    if (ad := Path.home() / "Android").is_dir():
        cands += sorted(ad.glob("jdk*"), reverse=True)
    for base in ("/opt", "/usr/lib/jvm"):
        if (b := Path(base)).is_dir():
            for pat in ("android-jdk*", "java-21*", "java-17*", "default*"):
                cands += sorted(b.glob(pat), reverse=True)
    for exe in ("javac", "java"):
        if p := shutil.which(exe):
            cands.append(Path(p).resolve().parent.parent)
    return next((c.resolve() for c in cands if _has_jdk(c)), None)


def find_sdk():
    cands = [Path(os.environ[v]) for v in ("ANDROID_HOME", "ANDROID_SDK_ROOT") if os.environ.get(v)]
    cands += [Path.home() / "Android/Sdk", Path("/opt/android-sdk"), Path("/opt/android/sdk"), Path.home() / "Library/Android/sdk"]
    return next((c.resolve() for c in cands if c.is_dir()), None)


def find_ndk(sdk):
    for var in ("ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "ANDROID_NDK"):
        if (val := os.environ.get(var)) and Path(val).is_dir():
            return Path(val).resolve()
    if sdk and (sdk / "ndk").is_dir():
        dirs = [p for p in (sdk / "ndk").iterdir() if p.is_dir() and (p / "build/cmake/android.toolchain.cmake").is_file()]
        if dirs:
            dirs.sort(key=lambda p: tuple(int(x) for x in re.findall(r"\d+", p.name)) or (0,), reverse=True)
            return dirs[0].resolve()
    return None


def ndk_toolchain_bin(ndk):
    prebuilt = (ndk / "toolchains/llvm/prebuilt") if ndk else None
    if not prebuilt or not prebuilt.is_dir():
        return None
    pref = prebuilt / {"Linux": "linux-x86_64", "Darwin": "darwin-x86_64"}.get(platform.system(), "linux-x86_64") / "bin"
    return pref if pref.is_dir() else next((d / "bin" for d in sorted(prebuilt.iterdir()) if (d / "bin").is_dir()), None)


def find_adb(sdk=None):
    if p := shutil.which("adb"):
        return Path(p)
    sdk = find_sdk() if sdk is None else sdk
    cand = (sdk / "platform-tools/adb") if sdk else None
    return cand if cand and cand.is_file() and os.access(cand, os.X_OK) else None


def container_cli():
    return os.environ.get("EFE_CONTAINER", "podman")


def probe_tools(abis=None):
    """Discover Android build tools. Returns (tools_dict, missing_list[(label, hint)])."""
    want_abis = list(ABIS.keys()) if abis is None else list(abis)
    sdk = find_sdk()
    ndk = find_ndk(sdk)
    tools = {
        "jdk": find_jdk(), "sdk": sdk, "ndk": ndk, "ndk_bin": None,
        "build_tools": None, "android_jar": None,
        "cmake": shutil.which("cmake"), "ninja": shutil.which("ninja"),
        "adb": find_adb(sdk), "container": shutil.which(container_cli()),
    }
    missing = []
    if not tools["jdk"]:
        missing.append(("JDK with javac (JAVA_HOME)", "export JAVA_HOME=/path/to/jdk-21 (must have bin/javac), or run ./build.py android-setup"))
    elif not (tools["jdk"] / "bin/keytool").is_file():
        missing.append((f"keytool in {tools['jdk'] / 'bin'}", "install a full JDK 21 (not a JRE) and set JAVA_HOME"))
    if not sdk:
        missing.append(("Android SDK (ANDROID_HOME)", "export ANDROID_HOME=~/Android/Sdk, or run ./build.py android-setup"))
    else:
        bt = sdk / "build-tools" / BUILD_TOOLS_VERSION
        if bt.is_dir() and all((bt / t).is_file() for t in ("aapt2", "d8", "zipalign", "apksigner")):
            tools["build_tools"] = bt
        else:
            missing.append((f"Android build-tools {BUILD_TOOLS_VERSION}", f'sdkmanager "build-tools;{BUILD_TOOLS_VERSION}" (or ./build.py android-setup)'))
        jar = sdk / "platforms" / f"android-{COMPILE_SDK}" / "android.jar"
        if jar.is_file():
            tools["android_jar"] = jar
        else:
            missing.append((f"Android platform android-{COMPILE_SDK}", f'sdkmanager "platforms;android-{COMPILE_SDK}" (or ./build.py android-setup)'))
    if not ndk:
        missing.append((f"Android NDK (ANDROID_NDK_HOME, e.g. {NDK_PINNED})", f"export ANDROID_NDK_HOME=$ANDROID_HOME/ndk/{NDK_PINNED} or run ./build.py android-setup"))
    else:
        tc = tools["ndk_bin"] = ndk_toolchain_bin(ndk)
        if not (ndk / "build/cmake/android.toolchain.cmake").is_file() or not tc:
            missing.append((f"Android NDK toolchain under {ndk}", f"reinstall NDK {NDK_PINNED} with ./build.py android-setup"))
        else:
            for abi in want_abis:
                if not (cc := tc / f"{ABIS[abi]}{API_LEVEL}-clang").is_file():
                    missing.append((f"NDK clang for {abi} ({cc.name})", f"reinstall NDK {NDK_PINNED}"))
            for t in ("llvm-ar", "llvm-strip", "llvm-nm", "llvm-readelf"):
                if not (tc / t).is_file():
                    missing.append((f"NDK tool {t}", f"reinstall NDK {NDK_PINNED}"))
    for name, pkg in (("cmake", "cmake"), ("ninja", "ninja-build")):
        if not tools[name]:
            missing.append((name, f"dnf install {pkg} / apt install {pkg}"))
    if not shutil.which("cargo") or not shutil.which("rustup"):
        missing.append(("cargo / rustup", "install rustup: https://rustup.rs"))
    else:
        tc_name = rust_toolchain()
        r = subprocess.run(["rustup", "target", "list", "--installed", "--toolchain", tc_name],
                           capture_output=True, text=True, env=base_env())
        if r.returncode != 0:
            missing.append((f"rustup toolchain '{tc_name}'", f"rustup toolchain install {tc_name}"))
        else:
            have = set(r.stdout.splitlines())
            for abi in want_abis:
                if ABIS[abi] not in have:
                    missing.append((f"Rust target {ABIS[abi]} ({tc_name})", f"rustup target add {ABIS[abi]} --toolchain {tc_name}"))
    return tools, missing


def format_missing(missing):
    body = "\n".join(f"  - {label}\n      fix: {hint}" for label, hint in missing)
    return f"missing Android build prerequisites:\n{body}\nOr build inside a container with: ./build.py build <example> android --podman"


def doctor_lines():
    """Return (kind, message, hint) rows for `./build.py doctor` (never fails doctor)."""
    tools, missing = probe_tools(list(ABIS.keys()))
    lines = [("ok", f"{lbl}: {val}", "") for lbl, val in (
        ("Android JDK", tools["jdk"]), ("Android SDK", tools["sdk"]), ("Android NDK", tools["ndk"]),
        (f"Android build-tools {BUILD_TOOLS_VERSION}", "found" if tools["build_tools"] else None),
        (f"Android platform android-{COMPILE_SDK}", "found" if tools["android_jar"] else None),
        ("cmake", tools["cmake"]), ("ninja", tools["ninja"]),
    ) if val]
    lines += [("miss", label, hint) for label, hint in missing]
    lines.append(("ok", f"adb: {tools['adb']}", "") if tools["adb"] else
                 ("note", "adb not found (only needed for `./build.py run <ex> android`)", 'sdkmanager "platform-tools" (or ./build.py android-setup)'))
    cli = container_cli()
    lines.append(("ok", f"container runtime ({cli}): {tools['container']}", "") if tools["container"] else
                 ("note", f"{cli} not found (optional, for --podman)", "dnf install podman / apt install podman"))
    return lines


# --------------------------------------------------------------- setup ------
def _download_checked(url, dest, expected_sha256, dry=False):
    if dry:
        print(f"[dry-run] download {url} -> {dest} (sha256 {expected_sha256})")
        return
    h = hashlib.sha256()
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "efeengine-build/1.0"}), timeout=120) as resp, open(dest, "wb") as out:
        while chunk := resp.read(1024 * 1024):
            h.update(chunk)
            out.write(chunk)
    if h.hexdigest().lower() != expected_sha256.lower():
        dest.unlink(missing_ok=True)
        raise AndroidError(f"checksum mismatch for {url}: expected {expected_sha256}, got {h.hexdigest()}")


def _install_jdk(dest, dry=False):
    arch = {"x86_64": "x64", "AMD64": "x64", "aarch64": "aarch64", "arm64": "aarch64"}.get(platform.machine())
    if platform.system() != "Linux" or not arch:
        raise AndroidError("automatic JDK download supports Linux x86_64/aarch64 only; install JDK 21 and set JAVA_HOME")
    if dry:
        print(f"[dry-run] download Temurin JDK 21 ({arch}) from Adoptium API into {dest}")
        return dest
    req = urllib.request.Request(TEMURIN_API_URL.format(arch=arch), headers={"User-Agent": "efeengine-build/1.0"})
    pkg = json.loads(urllib.request.urlopen(req, timeout=30).read().decode("utf-8"))[0]["binary"]["package"]
    log(f"downloading {pkg['name']}")
    with tempfile.TemporaryDirectory() as td:
        tar_path, extract = Path(td) / pkg["name"], Path(td) / "jdk"
        _download_checked(pkg["link"], tar_path, pkg["checksum"])
        with tarfile.open(tar_path, "r:gz") as tf:
            try:
                tf.extractall(extract, filter="tar")
            except TypeError:
                tf.extractall(extract)
        top = [p for p in extract.iterdir() if p.is_dir()]
        if len(top) != 1:
            raise AndroidError("unexpected JDK archive layout")
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.rmtree(dest, ignore_errors=True)
        shutil.move(str(top[0]), str(dest))
    return dest


def setup(accept_licenses=False, dry=False):
    """Install JDK (if missing), cmdline-tools, platform 36, build-tools 36.0.0 and NDK 28.2.13676358."""
    sdk = Path(os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT") or (Path.home() / "Android/Sdk"))
    jdk = find_jdk() or _install_jdk(Path.home() / "Android/jdk-21", dry=dry)
    sdkmanager = sdk / "cmdline-tools/latest/bin/sdkmanager"
    if not sdkmanager.is_file():
        log(f"installing Android command-line tools into {sdk / 'cmdline-tools/latest'}")
        if dry:
            _download_checked(CMDLINE_TOOLS_URL, Path(f"<tmp>/{CMDLINE_TOOLS_ZIP}"), CMDLINE_TOOLS_SHA256, dry=True)
        else:
            with tempfile.TemporaryDirectory() as td:
                zp = Path(td) / CMDLINE_TOOLS_ZIP
                _download_checked(CMDLINE_TOOLS_URL, zp, CMDLINE_TOOLS_SHA256)
                with zipfile.ZipFile(zp) as zf:
                    for info in zf.infolist():
                        out = zf.extract(info, td)
                        if perm := info.external_attr >> 16:
                            os.chmod(out, perm)
                dest = sdk / "cmdline-tools/latest"
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.rmtree(dest, ignore_errors=True)
                shutil.move(str(Path(td) / "cmdline-tools"), str(dest))
    sdk_env = {"JAVA_HOME": str(jdk), "ANDROID_HOME": str(sdk), "ANDROID_SDK_ROOT": str(sdk),
               "PATH": f"{jdk / 'bin'}:{sdk / 'cmdline-tools/latest/bin'}:{os.environ.get('PATH', '')}"}
    if accept_licenses:
        log("accepting Android SDK licenses (--accept-licenses)")
        if dry:
            print(f"[dry-run] yes | {sdkmanager} --sdk_root={sdk} --licenses")
        else:
            proc = subprocess.Popen([str(sdkmanager), f"--sdk_root={sdk}", "--licenses"], stdin=subprocess.PIPE, env=base_env(sdk_env))
            try:
                for _ in range(200):
                    proc.stdin.write(b"y\n")
                proc.stdin.close()
            except OSError:
                pass
            if proc.wait() != 0:
                raise AndroidError("sdkmanager --licenses failed")
    else:
        if not dry and not sys.stdin.isatty():
            raise AndroidError("Android SDK licenses require an interactive terminal (sdkmanager's own prompt), or pass --accept-licenses")
        run([sdkmanager, f"--sdk_root={sdk}", "--licenses"], dry=dry, env=sdk_env)
    pkgs = ["platform-tools", f"platforms;android-{COMPILE_SDK}", f"build-tools;{BUILD_TOOLS_VERSION}", f"ndk;{NDK_PINNED}"]
    log(f"installing {', '.join(pkgs)}")
    run([sdkmanager, f"--sdk_root={sdk}", "--install"] + pkgs, dry=dry, env=sdk_env)
    print(f"\nAndroid SDK setup complete:\n  export JAVA_HOME={jdk}\n  export ANDROID_HOME={sdk}\n"
          f"  export ANDROID_NDK_HOME={sdk / 'ndk' / NDK_PINNED}\n  export PATH=\"$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$PATH\"\n")
