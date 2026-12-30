#!/usr/bin/env python3
"""Dựng website tài liệu có phiên bản.

    scripts/build-docs-site.py <version> <out-dir> [--repo OWNER/REPO] [--ref GIT_REF]

Tạo một cuốn mdBook tiếng Anh từ các file Markdown sẵn có và chạy `mdbook build`; kết quả ở <out-dir>/<version>/en/.
Tài liệu cho người ngoài chỉ có tiếng Anh: `README.md` và mọi `docs/**/*.md`, trừ tài liệu nội bộ (tiếng Việt: quyết định,
stack, quy trình phát hành) trong `INTERNAL`.
Với `--api` còn dựng rustdoc của các crate người viết module dùng (`autoxide-kernel`, `autoxide-testkit`, `autoxide`,
`autoxide-files`, `autoxide-notifications`, `autoxide-address`) vào
<out-dir>/<version>/api/, cạnh `en/`; cần `cargo` và lỗi link hỏng trong doc làm dựng thất bại.
`scripts/build-docs-site.py --check-api` (một mình) chỉ chạy bước rustdoc đó trong thư mục build thường: gate và CI kiểm
link doc bằng nó.
Chỉ dùng thư viện chuẩn của Python; cần `mdbook` trong PATH.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SKIP_DIRS = {"target", "node_modules", ".git", "examples", "sdk", "fuzz", ".github", "changelog.d"}
# Tài liệu nội bộ (tiếng Việt) dưới docs/: không lên site.
INTERNAL = {"docs/DECISIONS.md", "docs/STACK.md", "docs/RELEASING.md"}
TITLE = "Autoxide documentation"
# Các crate một module ở repo riêng dùng; feature mặc định, không gồm thư viện phụ thuộc.
API_CRATES = ["autoxide-kernel", "autoxide-testkit", "autoxide", "autoxide-files", "autoxide-notifications", "autoxide-address"]
API_LANDING = """<!doctype html>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Autoxide Rust API %(version)s</title>
<style>
  :root { color-scheme: light dark; }
  body { font: 16px/1.5 system-ui, sans-serif; max-width: 42rem; margin: 2rem auto; padding: 0 1rem; }
  code { font-size: .95em; }
</style>
<h1>Autoxide Rust API <small>%(version)s</small></h1>
<p>Reference for the crates a module in its own repository uses. They come from a git tag, not from crates.io,
so this is the equivalent of docs.rs. Generated with the default features, without dependencies.</p>
<ul>
  <li><a href="autoxide_kernel/"><code>autoxide_kernel</code></a>: what every module builds on (declare a module,
    store data, serve endpoints, events, jobs, MCP).</li>
  <li><a href="autoxide_testkit/"><code>autoxide_testkit</code></a>: <code>TestDatabase</code>, <code>TestApp</code>
    and the request builders, for tests.</li>
  <li><a href="autoxide/"><code>autoxide</code></a>: the server as a library; its only public item is
    <code>Autoxide</code>.</li>
  <li><a href="autoxide_files/"><code>autoxide_files</code></a>: the <code>files</code> module's Rust
    <code>api</code>, for modules that read uploaded files, attach files to their records or show public files.</li>
  <li><a href="autoxide_notifications/"><code>autoxide_notifications</code></a>: the <code>notifications</code>
    module's Rust <code>api</code>, for modules that notify people.</li>
  <li><a href="autoxide_address/"><code>autoxide_address</code></a>: the <code>address</code> module's Rust
    <code>api</code>, for modules that take addresses.</li>
</ul>
<h2>What is stable</h2>
<p>Only the items listed in the table
<a href="../en/docs/COMPATIBILITY.html#rust-api-for-modules">Rust API for modules</a> keep their shape within
a major release. Everything else shown here may change in a minor release.</p>
<p>Items under <code>autoxide_kernel::unstable::</code> (feature <code>unstable</code>) may change between minor
releases. That feature is off by default, so they are not part of this reference: read their source at the same tag.</p>
<p>Guide: <a href="../en/docs/MODULE_GUIDE.html">Writing a module</a>.</p>
"""


def documents():
    """Đường dẫn (tính từ gốc repo) của mọi tài liệu cho người ngoài."""
    found = [Path("README.md")]
    for md in sorted((ROOT / "docs").rglob("*.md")):
        rel = md.relative_to(ROOT)
        if not (SKIP_DIRS & set(rel.parts)) and rel.as_posix() not in INTERNAL:
            found.append(rel)
    return found


def first_heading(path: Path) -> str:
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.startswith("# "):
            return line[2:].strip()
    return path.stem


def stage(work: Path):
    """Chép tài liệu vào work/src, giữ bố cục repo để liên kết tương đối vẫn đúng."""
    src = work / "src"
    shutil.rmtree(work, ignore_errors=True)
    src.mkdir(parents=True)
    chosen = documents()
    for rel in chosen:
        (src / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(ROOT / rel, src / rel)
    return src, chosen


LINK = re.compile(r"(\]\()([^)\s#]+)((?:#[^)\s]*)?)(\))")


def fix_links(src: Path, repo: str, ref: str):
    """Liên kết tương đối tới file không có trên site (mã nguồn, workflow, tài liệu nội bộ) trỏ sang GitHub theo đúng tag."""
    for md in src.rglob("*.md"):
        text = md.read_text(encoding="utf-8")

        def repl(m):
            target = m.group(2)
            if re.match(r"^[a-z][a-z0-9+.-]*:", target) or target.startswith("/"):
                return m.group(0)
            resolved = (md.parent / target).resolve()
            try:
                relative = resolved.relative_to(src.resolve())
            except ValueError:
                relative = None
            if relative is not None and resolved.exists():
                return m.group(0)
            # Đường dẫn tính từ gốc repo.
            repo_rel = (md.relative_to(src).parent / target)
            normalized = Path(*[p for p in repo_rel.parts if p != "."])
            parts = []
            for p in normalized.parts:
                if p == "..":
                    if parts:
                        parts.pop()
                else:
                    parts.append(p)
            kind = "tree" if (ROOT / Path(*parts)).is_dir() else "blob"
            return f"{m.group(1)}https://github.com/{repo}/{kind}/{ref}/{'/'.join(parts)}{m.group(3)}{m.group(4)}"

        new = LINK.sub(repl, text)
        if new != text:
            md.write_text(new, encoding="utf-8")


def reference_pages(src: Path):
    """Tham chiếu API (từ docs/openapi.json) và tool MCP (docs/mcp-tools.json): Markdown sinh cùng lần dựng."""
    out = src / "reference"
    out.mkdir(exist_ok=True)
    spec = json.loads((ROOT / "docs/openapi.json").read_text(encoding="utf-8"))
    by_tag = {}
    for path, item in sorted(spec["paths"].items()):
        for method, op in item.items():
            if not isinstance(op, dict) or "responses" not in op:
                continue
            tag = (op.get("tags") or ["other"])[0]
            by_tag.setdefault(tag, []).append((path, method.upper(), op))
    lines = [
        "# REST API reference",
        "",
        f"Generated from `docs/openapi.json` (OpenAPI {spec['openapi']}, version {spec['info']['version']}). "
        "The full machine-readable contract is served at `/api/v1/openapi.json`.",
        "",
    ]
    for tag in sorted(by_tag):
        lines += [f"## {tag}", ""]
        for path, method, op in by_tag[tag]:
            dep = " (deprecated)" if op.get("deprecated") else ""
            lines.append(f"- **`{method} {path}`**{dep}: {op.get('summary', '').strip()}")
        lines.append("")
    (out / "api.md").write_text("\n".join(lines), encoding="utf-8")
    tools = json.loads((ROOT / "docs/mcp-tools.json").read_text(encoding="utf-8"))["tools"]
    lines = [
        "# MCP tools",
        "",
        "Generated from `docs/mcp-tools.json`.",
        "",
    ]
    for tool in sorted(tools, key=lambda t: t["name"]):
        flags = tool.get("annotations", {})
        mark = "read-only" if flags.get("read_only") else ("destructive" if flags.get("destructive") else "changes data")
        lines.append(f"- **`{tool['name']}`** ({mark}): {tool.get('description', '').strip().splitlines()[0]}")
    lines.append("")
    (out / "mcp-tools.md").write_text("\n".join(lines), encoding="utf-8")
    return ["reference/api.md", "reference/mcp-tools.md"]


def rustdoc(**env):
    """rustdoc của `API_CRATES`; link hỏng trong doc (`rustdoc::broken_intra_doc_links`) là lỗi."""
    env = dict(os.environ, RUSTDOCFLAGS="-D rustdoc::broken_intra_doc_links", **env)
    cmd = ["cargo", "doc", "--locked", "--no-deps", "--lib"]
    for name in API_CRATES:
        cmd += ["-p", name]
    subprocess.run(cmd, cwd=ROOT, env=env, check=True)


def api_docs(version: str, out: Path, work: Path):
    """rustdoc của `API_CRATES` vào out/api."""
    target = work / "api-target"
    rustdoc(CARGO_TARGET_DIR=str(target))
    dest = out / "api"
    shutil.rmtree(dest, ignore_errors=True)
    shutil.copytree(target / "doc", dest, ignore=shutil.ignore_patterns(".lock"))
    (dest / "index.html").write_text(API_LANDING % {"version": version}, encoding="utf-8")
    shutil.rmtree(target)


def api_page(src: Path):
    """Trang trong mục Reference của sách trỏ sang rustdoc (cùng thư mục phiên bản: en/reference → ../../api)."""
    (src / "reference/rust-api.md").write_text(
        "# Rust API reference\n\n"
        "Generated by rustdoc for the crates a module in its own repository uses: "
        "[`autoxide_kernel`](../../api/autoxide_kernel/index.html), "
        "[`autoxide_testkit`](../../api/autoxide_testkit/index.html), "
        "[`autoxide`](../../api/autoxide/index.html), "
        "[`autoxide_files`](../../api/autoxide_files/index.html), "
        "[`autoxide_notifications`](../../api/autoxide_notifications/index.html), "
        "[`autoxide_address`](../../api/autoxide_address/index.html). "
        "What is stable: [Rust API for modules](../docs/COMPATIBILITY.md#rust-api-for-modules).\n",
        encoding="utf-8",
    )
    return ["reference/rust-api.md"]


def summary(src: Path, chosen, extra):
    """SUMMARY.md: README trước, rồi tài liệu theo thư mục, rồi tham chiếu sinh tự động."""
    groups = {}
    top = []
    for rel in chosen:
        name = rel.name
        if name.startswith("README") and len(rel.parts) == 1:
            continue
        (groups.setdefault(rel.parent.as_posix(), []) if len(rel.parts) > 1 else top).append(rel)
    readme = Path("README.md")
    lines = ["# Summary", "", f"[{first_heading(src / readme)}]({readme.as_posix()})", ""]
    sections = [("Project", top)] + [("Documents: " + k, v) for k, v in sorted(groups.items())]
    for title, items in sections:
        if not items:
            continue
        lines += [f"# {title}", ""]
        for rel in sorted(items):
            lines.append(f"- [{first_heading(src / rel)}]({rel.as_posix()})")
        lines.append("")
    lines += ["# Reference", ""]
    for rel in extra:
        lines.append(f"- [{first_heading(src / rel)}]({rel})")
    (src / "SUMMARY.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


def build(version: str, out: Path, repo: str, ref: str, api: bool):
    work = out.parent / ".work-en"
    src, chosen = stage(work)
    extra = reference_pages(src)
    if api:
        extra += api_page(src)
    fix_links(src, repo, ref)
    summary(src, chosen, extra)
    shutil.copy(ROOT / "docs/site/version-switcher.js", work / "version-switcher.js")
    (work / "book.toml").write_text(
        f"""[book]
title = "{TITLE} {version}"
language = "en"
src = "src"

[build]
build-dir = "book"
create-missing = false

[output.html]
git-repository-url = "https://github.com/{repo}"
additional-js = ["version-switcher.js"]

[output.html.search]
enable = true
""",
        encoding="utf-8",
    )
    subprocess.run(["mdbook", "build"], cwd=work, check=True)
    dest = out / "en"
    shutil.rmtree(dest, ignore_errors=True)
    shutil.copytree(work / "book", dest)
    if api:
        api_docs(version, out, work)
    shutil.rmtree(work)


def main():
    # Gate chỉ kiểm rustdoc (cùng bộ crate và cờ với website), không dựng sách: không cần mdbook hay thư mục ra.
    if sys.argv[1:] == ["--check-api"]:
        try:
            rustdoc()
        except subprocess.CalledProcessError as error:
            return error.returncode
        return 0
    parser = argparse.ArgumentParser()
    parser.add_argument("version")
    parser.add_argument("out")
    parser.add_argument("--repo", default="thuongtamduy/autoxide")
    parser.add_argument("--ref", default=None)
    parser.add_argument("--api", action="store_true", help="also build the rustdoc of the crates modules use into <version>/api/")
    args = parser.parse_args()
    ref = args.ref or ("v" + args.version.lstrip("v") if re.match(r"^v?\d", args.version) else "main")
    out = Path(args.out) / args.version
    out.mkdir(parents=True, exist_ok=True)
    build(args.version, out, args.repo, ref, args.api)
    print(f"built {args.version} into {out}")


if __name__ == "__main__":
    sys.exit(main())
