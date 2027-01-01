#!/usr/bin/env python3
"""Writes docs/gamewiki/reference/rust from the public items of the engine crates.

    python3 docs/gamewiki/tools/gen_rust_reference.py            # build the JSON and write the pages
    python3 docs/gamewiki/tools/gen_rust_reference.py --check    # fail if the pages are out of date

The items and their documentation come from `rustdoc --output-format json` (nightly), the
signatures from the source text the JSON points to. Do not edit the pages by hand: change the
doc comment in the source and run this again.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
OUT = ROOT / "docs/gamewiki/reference/rust"
TARGET = ROOT / "target/rustdoc-json"
FORMAT = 61

# folder of the pages, package, library, extra cargo arguments
CRATES = [
    ("core", "efeengine-core", "efeengine_core", []),
    ("macros", "efeengine-macros", "efeengine_macros", []),
    ("ecs", "efecs", "hecs", []),
    ("ui", "efeengine-ui", "efeengine_ui", ["--features", "fallback,editor"]),
    ("ui-core", "efeui-core", "efeui_core", []),
    ("world-ui", "efeengine-world-ui", "efeengine_world_ui", []),
    ("particles", "efeengine-particles", "efeengine_particles", []),
    ("text2d", "efeengine-text2d", "efeengine_text2d", []),
    ("render3d", "efeengine-render3d", "efeengine_render3d", ["--features", "shader-mods"]),
    ("physics2d", "efeengine-physics2d", "efeengine_physics2d", []),
    ("physics3d", "efeengine-physics3d", "efeengine_physics3d", []),
    ("navigation", "efeengine-navigation", "efeengine_navigation", ["--features", "scripts,draw2d,draw3d,physics2d,physics3d,scene3d"]),
    ("shaders", "efeengine-shaders", "efeengine_shaders", ["--features", "mods"]),
    ("sprite-shaders", "efeengine-sprite-shaders", "efeengine_sprite_shaders", []),
    ("audio", "efeengine-audio", "efeengine_audio", []),
    ("video", "efeengine-video", "efeengine_video", []),
    ("multiplayer", "efeengine-multiplayer", "efeengine_multiplayer", ["--features", "websocket"]),
    ("storage", "efeengine-storage", "efeengine_storage", []),
    ("platform", "efeengine-platform", "efeengine_platform", ["--features", "websocket"]),
    ("project", "efeengine-project", "efeengine_project", []),
    ("efemod", "efemod", "efemod", ["--features", "write"]),
    ("efe-guest", "efe-guest", "efe_guest", []),
    ("efe-native", "efe-native", "efe_native", []),
    ("efe-native-abi", "efe-native-abi", "efe_native_abi", []),
    ("efe-native-macros", "efe-native-macros", "efe_native_macros", []),
    ("efe-native-host", "efe-native-host", "efe_native_host", []),
    ("net-protocol", "efe-net-protocol", "efe_net_protocol", []),
    ("net-physics", "efeengine-net-physics", "efeengine_net_physics", ["--features", "dim2,dim3"]),
]
# For crates without a doc comment of their own.
ABOUT = {
    "core": "Engine, world, systems, input, time, scenes, windows, 2D rendering, script and mod host.",
    "macros": "`#[main]`, component, script type and network system macros (use them through the other crates).",
    "ecs": "The ECS (a fork of `hecs`), reached as `efeengine_core::hecs` and `efeengine_core::ecs`.",
}
# Traits that say nothing about how a type is used.
DULL = {
    "Send", "Sync", "Unpin", "Freeze", "UnwindSafe", "RefUnwindSafe", "UnsafeUnpin", "StructuralPartialEq", "Any", "Borrow", "BorrowMut",
    "Into", "TryInto", "TryFrom", "ToOwned", "CloneToUninit", "Eq", "PartialEq", "Debug", "Clone", "Hash", "PartialOrd", "Ord",
}
SOURCES = {}


def build(package, extra):
    command = ["cargo", "rustdoc", "-q", "-p", package, "--lib", "--target-dir", str(TARGET), *extra,
               "--", "-Z", "unstable-options", "--output-format", "json", "--cap-lints", "allow"]
    env = dict(os.environ, CARGO_BUILD_JOBS=str(max(1, (os.cpu_count() or 2) - 1)))
    subprocess.run(command, cwd=ROOT, check=True, env=env)


def source(span):
    """The text a span covers."""
    if not span:
        return ""
    path = ROOT / span["filename"]
    if path not in SOURCES:
        SOURCES[path] = path.read_text().splitlines() if path.is_file() else []
    lines = SOURCES[path]
    (l0, c0), (l1, c1) = span["begin"], span["end"]
    part = lines[l0 - 1:l1]
    if not part:
        return ""
    part = part[:]
    part[-1] = part[-1][:c1 - 1]
    part[0] = part[0][c0 - 1:]
    return "\n".join(part)


def squash(text):
    """One line, without comments and attributes."""
    text = re.sub(r"//[^\n]*", "", text)
    text = re.sub(r"#\[[^\]]*\]", "", text)
    text = re.sub(r"\s+", " ", text).strip()
    return text.replace("( ", "(").replace(", )", ")").replace(" )", ")").replace("< ", "<")


def type_text(t):
    """A type of the JSON as Rust, for items made by macros (their source is the macro call)."""
    if t is None:
        return "()"
    kind, body = ("infer", None) if isinstance(t, str) else next(iter(t.items()))
    if kind == "resolved_path":
        return body["path"].split("::")[-1] + arguments(body["args"])
    if kind in ("primitive", "generic"):
        return body
    if kind == "borrowed_ref":
        life = f"{body['lifetime']} " if body["lifetime"] else ""
        return f"&{life}{'mut ' if body['is_mutable'] else ''}{type_text(body['type'])}"
    if kind == "tuple":
        return "(" + ", ".join(map(type_text, body)) + ("," if len(body) == 1 else "") + ")"
    if kind == "slice":
        return f"[{type_text(body)}]"
    if kind == "array":
        return f"[{type_text(body['type'])}; {body['len']}]"
    if kind == "impl_trait":
        return "impl " + bounds(body)
    if kind == "dyn_trait":
        return "dyn " + " + ".join(b["trait"]["path"].split("::")[-1] + arguments(b["trait"]["args"]) for b in body["traits"])
    if kind == "qualified_path":
        return f"{type_text(body['self_type'])}::{body['name']}"
    return "_"


def arguments(args):
    if not args:
        return ""
    if "parenthesized" in args:
        p = args["parenthesized"]
        out = f" -> {type_text(p['output'])}" if p["output"] else ""
        return "(" + ", ".join(map(type_text, p["inputs"])) + ")" + out
    if "angle_bracketed" in args:
        a = args["angle_bracketed"]
        parts = [type_text(x["type"]) if "type" in x else x.get("lifetime") or "_" for x in a["args"]]
        for c in a["constraints"]:
            term = c["binding"].get("equality", {}).get("type")
            parts.append(f"{c['name']} = {type_text(term)}" if term else c["name"])
        return f"<{', '.join(parts)}>" if parts else ""
    return ""


def bounds(list_):
    parts = []
    for b in list_:
        if "trait_bound" in b:
            t = b["trait_bound"]
            parts.append(("?" if t["modifier"] == "maybe" else "") + t["trait"]["path"].split("::")[-1] + arguments(t["trait"]["args"]))
        elif "outlives" in b:
            parts.append(b["outlives"])
    return " + ".join(parts)


def json_signature(item):
    f = item["inner"]["function"]
    generics = []
    for g in f["generics"]["params"]:
        if "type" in g["kind"] and not g["kind"]["type"]["is_synthetic"]:
            limit = bounds(g["kind"]["type"]["bounds"])
            generics.append(g["name"] + (f": {limit}" if limit else ""))
    inputs = []
    for name, t in f["sig"]["inputs"]:
        text = type_text(t)
        plain = {"Self": "self", "&Self": "&self", "&mut Self": "&mut self"}.get(text)
        inputs.append(plain if name == "self" and plain else f"{name}: {text}")
    out = f["sig"]["output"]
    return (("const " if f["header"]["is_const"] else "") + f"fn {item['name']}" + (f"<{', '.join(generics)}>" if generics else "")
            + f"({', '.join(inputs)})" + (f" -> {type_text(out)}" if out else ""))


def signature(item):
    """A function up to its body."""
    text = squash(source(item["span"]))
    cut = text.find("{")
    text = (text if cut < 0 else text[:cut]).strip().rstrip(";")
    if not re.search(rf"\bfn {re.escape(item['name'])}\b", text):
        return json_signature(item)
    return re.sub(r"^pub ", "", text)


def member(item):
    """A field or variant."""
    text = squash(source(item["span"])).removeprefix("pub ")
    if re.match(rf"(r#)?{re.escape(item['name'])}\b", text):
        return text
    body = item["inner"].get("struct_field")
    return f"{item['name']}: {type_text(body)}" if body else item["name"]


def docs(item, brief=False):
    text = item.get("docs") or ""
    text = re.sub(r"\[(`[^`\]]+`)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"\[(`[^`\]]+`)\](\[[^\]]*\])?", r"\1", text)
    text = re.sub(r"\[([^\]\[]+)\]\((?:crate|Self|super|self|[A-Za-z_]+::)[^)]*\)", r"\1", text)
    if brief:
        return " ".join(text.split("\n\n")[0].split())
    # headings inside a doc comment must not break the page's outline
    out, fenced = [], False
    for line in text.strip().splitlines():
        if line.lstrip().startswith("```"):
            fenced = not fenced
        elif not fenced and (m := re.match(r"#+ (.*)", line)):
            line = f"**{m[1]}**"
        out.append(line)
    return "\n".join(out)


class Crate:
    def __init__(self, folder, package, lib):
        self.folder, self.package, self.lib = folder, package, lib
        data = json.loads((TARGET / f"doc/{lib}.json").read_text())
        if data["format_version"] != FORMAT:
            sys.exit(f"rustdoc JSON format {data['format_version']}, this script knows {FORMAT}: check it against the changes, then update FORMAT")
        self.index, self.root = data["index"], data["root"]
        self.externals = data["paths"]
        self.paths = defaultdict(list)
        self.reexports = set()
        self.walk(self.root, [lib], set())

    def get(self, i):
        return self.index.get(str(i))

    def walk(self, module_id, path, seen):
        if (module_id, tuple(path)) in seen or len(path) > 8:
            return
        seen.add((module_id, tuple(path)))
        for i in self.get(module_id)["inner"]["module"]["items"]:
            item = self.get(i)
            if item is None:
                continue
            kind, body = next(iter(item["inner"].items()))
            if kind == "use":
                target = self.get(body["id"]) if body["id"] is not None else None
                if target is None or target["crate_id"] != 0:
                    if len(path) <= 2:
                        self.reexports.add(("::".join(path), body["source"], body["is_glob"]))
                    continue
                target_kind = next(iter(target["inner"]))
                if target_kind == "module":
                    self.walk(body["id"], path if body["is_glob"] else [*path, body["name"]], seen)
                elif body["is_glob"] and target_kind == "enum":
                    continue
                else:
                    self.paths[body["id"]].append([*path, body["name"]])
            elif item["visibility"] == "public":
                if kind == "module":
                    self.walk(i, [*path, item["name"]], seen)
                else:
                    self.paths[i].append([*path, item["name"]])

    def best_path(self, i):
        def rank(p):
            return (self.folder == "core" and p[1] == "engine", p[1] == "prelude", len(p), p)
        return "::".join(min(self.paths[i], key=rank))

    def in_prelude(self, i):
        return any(len(p) > 1 and p[1] == "prelude" for p in self.paths[i])

    def page(self, item):
        """Items are grouped by the source file (or folder) they are written in."""
        parts = Path(item["span"]["filename"]).parts if item["span"] else ()
        parts = list(parts[parts.index("src") + 1:]) if "src" in parts else ["lib.rs"]
        if self.folder == "core" and parts[0] == "engine" and len(parts) > 1:
            parts = parts[1:]
        name = parts[0].removesuffix(".rs")
        return "root" if name in ("lib", "mod") else name

    # ---- rendering ----

    def methods(self, impls, own):
        """(inherent functions by source page, interesting traits) of a type."""
        groups, traits = defaultdict(list), []
        for i in impls:
            block = self.get(i)
            if block is None:
                continue
            body = block["inner"]["impl"]
            if body["trait"] is None:
                for f in body["items"]:
                    f = self.get(f)
                    if f and f["visibility"] == "public":
                        groups[self.page(f)].append(f)
            elif not body["blanket_impl"] and not body["is_synthetic"] and not body["is_negative"]:
                name = body["trait"]["path"].split("::")[-1]
                if name not in DULL:
                    head = squash(source(block["span"])).split("{")[0].strip()
                    m = re.match(r"(?:unsafe )?impl(?:<.*?>)? (.+?) for ", head)
                    traits.append(m[1] if m else name)
        order = sorted(groups, key=lambda g: (g != own, g))
        return [(g, groups[g]) for g in order], sorted(set(traits))

    def function_lines(self, f, out):
        kind = next(iter(f["inner"]))
        text = signature(f) if kind == "function" else squash(source(f["span"])).removeprefix("pub ")
        if not re.search(rf"\b{re.escape(f['name'])}\b", text[:80 + len(f["name"])]):  # made by a macro
            text = f"const {f['name']}: {type_text(f['inner'].get('assoc_const', {}).get('type', 'infer'))}"
        out.append(f"- `{text}`")
        out.extend(f"  {line}".rstrip() for line in docs(f).splitlines())

    def render(self, i, own):
        item = self.get(i)
        kind, body = next(iter(item["inner"].items()))
        path = self.best_path(i)
        label = {"assoc_const": "constant", "type_alias": "type", "proc_macro": "macro"}.get(kind, kind)
        out = [f"## {path.split('::')[-1]}", ""]
        place = f"{label} `{path}`" + (", in the prelude" if self.in_prelude(i) else "")
        out += [place, ""]
        if item["deprecation"]:
            out += ["**Deprecated.**", ""]
        text = docs(item)
        if text:
            out += [text, ""]
        if kind == "function":
            out[4:4] = ["```rust", signature(item), "```", ""]
        elif kind in ("constant", "static", "type_alias"):
            out[4:4] = ["```rust", squash(source(item["span"])), "```", ""]
        elif kind == "macro":
            out[4:4] = ["```rust", body.strip(), "```", ""]
        elif kind == "proc_macro":
            shown = {"attr": f"#[{item['name']}]", "derive": f"#[derive({item['name']})]"}.get(body["kind"], f"{item['name']}!(..)")
            out[4:4] = [f"`{shown}`", ""]
        elif kind == "trait":
            head = squash(source(item["span"])).split("{")[0].strip()
            out[4:4] = ["```rust", head, "```", ""]
            required = [self.get(x) for x in body["items"]]
            for title, has in (("Required", False), ("Provided", True)):
                part = [f for f in required if f and (("function" in f["inner"] and f["inner"]["function"]["has_body"]) == has)]
                if part:
                    out += [f"**{title}**", ""]
                    for f in part:
                        self.function_lines(f, out)
                    out.append("")
        elif kind in ("struct", "enum", "union"):
            generics = body["generics"]["params"]
            if generics:
                head = re.split(r"[{(;]", squash(source(item["span"])))[0].strip()
                out[4:4] = [f"`{head}`", ""]
            if kind == "enum":
                members = [self.get(v) for v in body["variants"]]
                title = "Variants"
            else:
                shape = body["kind"] if kind == "struct" else {"plain": {"fields": body["fields"]}}
                ids = [] if shape == "unit" else shape["tuple"] if "tuple" in shape else shape["plain"]["fields"]
                members = [self.get(f) for f in ids if f is not None]
                title = "Fields"
            members = [m for m in members if m and (kind == "enum" or m["visibility"] == "public")]
            if members:
                out += [f"**{title}**", ""]
                for m in members:
                    text = member(m)
                    note = docs(m, brief=True)
                    out.append(f"- `{text}`" + (f": {note}" if note else ""))
                out.append("")
            groups, traits = self.methods(body["impls"], own)
            for page, functions in groups:
                out += ["**Methods**" if page == own else f"**Methods: {page}**", ""]
                for f in functions:
                    self.function_lines(f, out)
                out.append("")
            if traits:
                out += ["Implements " + ", ".join(f"`{t}`" for t in traits) + ".", ""]
        return out

    def pages(self):
        groups = defaultdict(list)
        for i in self.paths:
            item = self.get(i)
            hidden = any("doc(hidden)" in str(a) or "Hidden" in str(a) for a in item["attrs"])
            if not hidden:
                groups[self.page(item)].append(i)
        note = f"Generated by `docs/gamewiki/tools/gen_rust_reference.py` from `{self.package}`. Do not edit."
        result, rows = {}, []
        for page, ids in sorted(groups.items()):
            ids.sort(key=lambda i: (not self.in_prelude(i), self.get(i)["name"].lower(), self.get(i)["name"]))
            names = [self.get(i)["name"] for i in ids]
            out = [f"# {self.lib}: {page}", "", note, "", "Contents: " + ", ".join(f"`{n}`" for n in names), ""]
            for i in ids:
                out += self.render(i, page)
            result[f"{self.folder}/{page}.md"] = "\n".join(out).rstrip() + "\n"
            rows.append((page, names))
        root = self.get(self.root)
        out = [f"# {self.package}", "", note, "", f"In Rust: `use {self.lib}::...`", ""]
        if text := docs(root, brief=True):
            out += [text, ""]
        out += ["| Page | Items |", "|---|---|"]
        out += [f"| [{p}]({p}.md) | " + ", ".join(f"`{n}`" for n in names) + " |" for p, names in rows]
        if self.reexports:
            out += ["", "Re-exported from other crates:", ""]
            out += [f"- `{where}`: `{what}{'::*' if glob else ''}`" for where, what, glob in sorted(self.reexports)]
        result[f"{self.folder}/index.md"] = "\n".join(out).rstrip() + "\n"
        return result, sum(len(n) for _, n in rows), docs(root, brief=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="write nothing, fail if a page is out of date")
    parser.add_argument("--no-build", action="store_true", help="use the JSON of the last run")
    args = parser.parse_args()
    files, rows = {}, []
    for folder, package, lib, extra in CRATES:
        if not args.no_build:
            print(f"rustdoc {package}", flush=True)
            build(package, extra)
        pages, count, about = Crate(folder, package, lib).pages()
        files.update(pages)
        rows.append(f"| [{folder}]({folder}/index.md) | `{lib}` | {count} | {ABOUT.get(folder, about)} |")
    files["index.md"] = "\n".join([
        "# Rust API reference", "",
        "Generated by `docs/gamewiki/tools/gen_rust_reference.py`. Do not edit.", "",
        "Every public item of the engine crates with its signature and documentation, as built for desktop",
        "Linux: items that exist only on the web or on Android are missing. Pages are grouped by source file.",
        "Search here instead of reading a page from top to bottom, for example `grep -rn 'fn spawn' reference/rust`.", "",
        "| Pages | Library | Items | What it is |", "|---|---|---|---|", *rows]) + "\n"
    if args.check:
        have = {str(p.relative_to(OUT)): p.read_text() for p in OUT.rglob("*.md")}
        stale = sorted(k for k in files.keys() | have.keys() if files.get(k) != have.get(k))
        if stale:
            sys.exit("out of date, run gen_rust_reference.py:\n" + "\n".join(stale))
        print(f"{len(files)} pages are up to date")
        return
    if OUT.exists():
        shutil.rmtree(OUT)
    for name, text in files.items():
        path = OUT / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    print(f"{len(files)} pages in {OUT.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
