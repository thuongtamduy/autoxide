#!/usr/bin/env python3
"""Dựng website tài liệu có phiên bản.

    scripts/build-docs-site.py <version> <out-dir> [--repo OWNER/REPO] [--ref GIT_REF]

Tạo một cuốn mdBook tiếng Anh từ các file Markdown sẵn có và chạy `mdbook build`; kết quả ở <out-dir>/<version>/en/.
Tài liệu cho người ngoài chỉ có tiếng Anh: `README.md` và mọi `docs/**/*.md`, trừ tài liệu nội bộ (tiếng Việt: quyết định,
stack, quy trình phát hành) trong `INTERNAL`.
Chỉ dùng thư viện chuẩn của Python; cần `mdbook` trong PATH.
"""
import argparse
import json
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


def build(version: str, out: Path, repo: str, ref: str):
    work = out.parent / ".work-en"
    src, chosen = stage(work)
    extra = reference_pages(src)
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
    shutil.rmtree(work)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("version")
    parser.add_argument("out")
    parser.add_argument("--repo", default="thuongtamduy/autoxide")
    parser.add_argument("--ref", default=None)
    args = parser.parse_args()
    ref = args.ref or ("v" + args.version.lstrip("v") if re.match(r"^v?\d", args.version) else "main")
    out = Path(args.out) / args.version
    out.mkdir(parents=True, exist_ok=True)
    build(args.version, out, args.repo, ref)
    print(f"built {args.version} into {out}")


if __name__ == "__main__":
    sys.exit(main())
