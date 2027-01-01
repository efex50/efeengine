#!/usr/bin/env python3
"""Make the documentation package: AGENTS.md, docs/ and the wiki as one zip.

Files keep their repository paths. Left out: docs/reports, docs/archive and the tools. A Markdown
file outside docs/ is packed too when a packed page links to it. A link to anything else is turned
into plain text, and a broken link stops the script.

    python3 scripts/pack_docs.py [-o OUT.zip]
"""

import argparse
import hashlib
import posixpath
import re
import subprocess
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
START = ["AGENTS.md", "LICENSE"]
SKIP = ("docs/reports/", "docs/archive/", "docs/gamewiki/tools/")
# Repository-only files: the package has its own start page.
NOT_PACKED = {"README.md", "CLAUDE.md", "ROADMAP.md", "structure.md", "ui-roadmap.md", "mod-update-roadmap.md"}
CODE = re.compile(r"(^```.*?^```[^\n]*$|`[^`\n]*`)", re.S | re.M)
# The text may hold one code span, which CODE has replaced by a NUL-marked number.
LINK = re.compile(r"(?<!!)\[([^\]\n]*)\]\(([^)\s]+)\)")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def links(text, page, on_link):
    """Calls on_link(label, target path, hidden code spans) for every relative link outside code."""
    code = []

    def hide(m):
        code.append(m.group(0))
        return f"\0{len(code) - 1}\0"

    def link(m):
        label, url = m.groups()
        if re.match(r"[a-z]+:|#", url):
            return m.group(0)
        target = posixpath.normpath(posixpath.join(posixpath.dirname(page), url.split("#")[0]))
        return on_link(label, target, code) or m.group(0)

    text = LINK.sub(link, CODE.sub(hide, text))
    return re.sub("\0(\\d+)\0", lambda m: code[int(m.group(1))], text)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("-o", "--out", type=Path, default=ROOT / "target/docs/efeengine-docs.zip")
    out = ap.parse_args().out

    tracked = set(git("ls-files").splitlines())
    todo = START + sorted(f for f in tracked if f.startswith("docs/") and not f.startswith(SKIP))
    pages, broken = {}, []
    while todo:
        page = todo.pop(0)
        if page in pages:
            continue
        data = (ROOT / page).read_bytes()
        if page.endswith(".md"):

            def find(label, target, code, page=page):
                # rustdoc paths such as `super::Sprite` are not files
                if "::" in target or "@" in target:
                    return None
                if not (ROOT / target).exists():
                    broken.append(f"{page}: {target}")
                elif target in tracked and target.endswith(".md") and target not in NOT_PACKED and not target.startswith(SKIP):
                    todo.append(target)

            links(data.decode(), page, find)
        pages[page] = data
    if broken:
        sys.exit("broken links:\n  " + "\n  ".join(sorted(set(broken))))

    plain = 0
    for page, data in pages.items():
        if not page.endswith(".md"):
            continue

        def fix(label, target, code):
            nonlocal plain
            if target in pages or any(p.startswith(target + "/") for p in pages):
                return None
            plain += 1
            if "::" in target or "@" in target:
                return label
            shown = re.sub("\0(\\d+)\0", lambda m: code[int(m.group(1))], label).strip("`")
            return f"{label} (in the repository)" if target.endswith(shown) and "/" in shown else f"{label} (`{target}` in the repository)"

        pages[page] = links(data.decode(), page, fix).encode()

    commit, date = git("rev-parse", "--short=12", "HEAD"), git("log", "-1", "--format=%cs")
    pages["VERSION.txt"] = f"efeengine documentation\ndescribes commit {commit} ({date})\n".encode()

    out.parent.mkdir(parents=True, exist_ok=True)
    stamp = tuple(int(x) for x in date.split("-")) + (0, 0, 0)
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for page in sorted(pages, key=lambda p: (p != "AGENTS.md", p)):
            info = zipfile.ZipInfo(page, stamp)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            z.writestr(info, pages[page])
    size = out.stat().st_size
    print(f"{out}: {len(pages)} files, {size / 1024:.0f} KiB, {plain} links made plain")
    print(f"sha256 {hashlib.sha256(out.read_bytes()).hexdigest()}")


if __name__ == "__main__":
    main()
