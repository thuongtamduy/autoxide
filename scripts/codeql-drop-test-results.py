#!/usr/bin/env python3
"""Bỏ khỏi SARIF của CodeQL những kết quả nằm trong khối test viết ngay trong file Rust.

`paths-ignore` của CodeQL chỉ lọc theo đường dẫn file, nên `#[cfg(test)] mod tests { … }` nằm trong file code vẫn bị quét
và báo nhầm (khoá mẫu, URL `http://` của test SSRF…). Script này chạy giữa `analyze` (upload: never) và `upload-sarif`.

Dùng: `codeql-drop-test-results.py <thư mục SARIF vào> <thư mục SARIF ra> [--root <gốc repo>]`.

Nguyên tắc: chỉ bỏ kết quả mà MỌI vị trí chính đều chắc chắn nằm trong một khối `#[cfg(test)]` (hay `#[cfg(all(test, …))]`)
đứng ngay trước `mod`, `fn` hay `impl` có thân `{ … }`. Mọi trường hợp không chắc (file không phải `.rs`, không đọc được,
ngoặc không khớp, đường dẫn ra ngoài gốc repo, kết quả không có vị trí) thì GIỮ: lỗi mở theo hướng báo, không theo hướng
giấu. Chỉ thư viện chuẩn.
"""
from __future__ import annotations

import argparse
import bisect
import json
import re
import sys
from pathlib import Path
from urllib.parse import unquote, urlparse

IDENT = re.compile(r"[A-Za-z0-9_]")
RAW_STRING_OPEN = re.compile(r"[bc]?r(#*)\"")
# `#[cfg(test)]` và `#[cfg(all(test, …))]`; `not(test)` / `any(test, …)` cố ý không khớp (không chắc là code test).
TEST_ATTRIBUTE = re.compile(r"#\s*\[\s*cfg\s*\(\s*(?:test|all\s*\(\s*test\s*(?:,[^\]]*?)?\))\s*\)\s*\]")
ITEM_HEAD = re.compile(
    r"(?:pub(?:\s*\([^)]*\))?\s+|async\s+|const\s+|unsafe\s+|default\s+|extern\s+)*(?:mod\s+\w+|fn\s+\w+|impl\b)"
)


def mask(source: str) -> str:
    """Thay nội dung comment, chuỗi và ký tự bằng dấu cách (giữ xuống dòng) để độ dài và vị trí không đổi.

    Nhờ vậy dấu `{` `}` trong chuỗi, chuỗi raw `r#"…"#`, `'{'` hay comment không làm lệch khớp ngoặc.
    """
    out = list(source)
    n = len(source)

    def blank(start: int, end: int) -> None:
        for k in range(start, min(end, n)):
            if out[k] != "\n":
                out[k] = " "

    i = 0
    while i < n:
        c = source[i]
        nxt = source[i + 1] if i + 1 < n else ""
        if c == "/" and nxt == "/":
            end = source.find("\n", i)
            end = n if end < 0 else end
            blank(i, end)
            i = end
        elif c == "/" and nxt == "*":
            depth, j = 1, i + 2
            while j < n and depth:
                if source.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif source.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(i, j)
            i = j
        elif c in "rbc" and (i == 0 or not IDENT.match(source[i - 1])) and (m := RAW_STRING_OPEN.match(source, i)):
            closing = '"' + m.group(1)
            end = source.find(closing, m.end())
            end = n if end < 0 else end + len(closing)
            blank(m.end(), end)
            i = end
        elif c == '"':
            j = i + 1
            while j < n and source[j] != '"':
                j += 2 if source[j] == "\\" else 1
            blank(i + 1, j)
            i = j + 1
        elif c == "'":
            if nxt == "\\":
                # `'\n'`, `'\''`, `'\u{1F600}'`: đóng ở dấu `'` kế tiếp sau ký tự thoát.
                end = source.find("'", i + 3)
                if end < 0:
                    i += 1
                else:
                    blank(i + 1, end)
                    i = end + 1
            elif i + 2 < n and source[i + 2] == "'" and nxt != "'":
                blank(i + 1, i + 2)  # ký tự đơn như `'{'`
                i += 3
            else:
                i += 1  # lifetime `'a`
        else:
            i += 1
    return "".join(out)


def matching_brace(masked: str, open_index: int) -> int | None:
    """Vị trí `}` khớp với `{` ở `open_index` (trên văn bản đã mask), hoặc None nếu không khớp."""
    depth = 0
    for k in range(open_index, len(masked)):
        if masked[k] == "{":
            depth += 1
        elif masked[k] == "}":
            depth -= 1
            if depth == 0:
                return k
    return None


def body_open(masked: str, start: int) -> int | None:
    """Vị trí `{` mở thân của item bắt đầu ở `start`; None nếu không có thân (`mod tests;`) hay không rõ."""
    depth = 0
    for k in range(start, len(masked)):
        ch = masked[k]
        if ch in "([":
            depth += 1
        elif ch in ")]":
            depth -= 1
        elif depth == 0 and ch == ";":
            return None
        elif depth == 0 and ch == "{":
            return k
    return None


def skip_attributes(masked: str, pos: int) -> int:
    """Bỏ khoảng trắng và các `#[…]` khác đứng giữa `#[cfg(test)]` và item."""
    n = len(masked)
    while True:
        while pos < n and masked[pos].isspace():
            pos += 1
        if masked.startswith("#", pos) and masked[pos + 1 : pos + 3].lstrip().startswith("["):
            depth, k = 0, masked.index("[", pos)
            while k < n:
                depth += masked[k] == "["
                depth -= masked[k] == "]"
                k += 1
                if depth == 0:
                    break
            if depth != 0:
                return n
            pos = k
        else:
            return pos


def test_ranges(source: str) -> list[tuple[int, int]]:
    """Các đoạn dòng (bắt đầu, kết thúc; tính từ 1, gồm cả hai đầu) của khối test có thân trong file."""
    masked = mask(source)
    newlines = [k for k, ch in enumerate(masked) if ch == "\n"]

    def line_of(offset: int) -> int:
        return bisect.bisect_left(newlines, offset) + 1

    ranges: list[tuple[int, int]] = []
    for attribute in TEST_ATTRIBUTE.finditer(masked):
        head = ITEM_HEAD.match(masked, skip_attributes(masked, attribute.end()))
        if head is None:
            continue
        opening = body_open(masked, head.start())
        closing = None if opening is None else matching_brace(masked, opening)
        if closing is not None:
            ranges.append((line_of(attribute.start()), line_of(closing)))
    return ranges


def resolve(uri: str, root: Path) -> Path | None:
    """Đường dẫn file thật của `uri` trong SARIF, hoặc None nếu ra ngoài gốc repo."""
    parsed = urlparse(uri)
    if parsed.scheme not in ("", "file"):
        return None
    path = Path(unquote(parsed.path))
    candidate = path if path.is_absolute() else root / path
    try:
        resolved = candidate.resolve()
        resolved.relative_to(root.resolve())
    except (OSError, ValueError):
        return None
    return resolved


class Filter:
    def __init__(self, root: Path) -> None:
        self.root = root
        self.cache: dict[Path, list[tuple[int, int]] | None] = {}

    def ranges(self, path: Path) -> list[tuple[int, int]] | None:
        if path not in self.cache:
            try:
                self.cache[path] = test_ranges(path.read_text(encoding="utf-8"))
            except (OSError, UnicodeDecodeError):
                self.cache[path] = None
        return self.cache[path]

    def in_test_block(self, location: dict) -> bool:
        physical = location.get("physicalLocation") or {}
        uri = (physical.get("artifactLocation") or {}).get("uri")
        region = physical.get("region") or {}
        first = region.get("startLine")
        if not isinstance(uri, str) or not uri.endswith(".rs") or not isinstance(first, int):
            return False
        last = region.get("endLine", first)
        path = resolve(uri, self.root)
        ranges = self.ranges(path) if path is not None else None
        if not ranges or not isinstance(last, int):
            return False
        return any(start <= first and last <= end for start, end in ranges)

    def is_test_result(self, result: dict) -> bool:
        locations = result.get("locations")
        return bool(locations) and all(self.in_test_block(location) for location in locations)


def filter_document(document: dict, root: Path) -> int:
    """Bỏ kết quả test khỏi mọi run của `document` (sửa tại chỗ); trả về số kết quả đã bỏ."""
    dropper = Filter(root)
    dropped = 0
    for run in document.get("runs") or []:
        results = run.get("results")
        if not isinstance(results, list):
            continue
        kept = [result for result in results if not dropper.is_test_result(result)]
        dropped += len(results) - len(kept)
        run["results"] = kept
    return dropped


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("input", type=Path, help="thư mục chứa *.sarif của analyze")
    parser.add_argument("output", type=Path, help="thư mục ghi SARIF đã lọc")
    parser.add_argument("--root", type=Path, default=Path.cwd(), help="gốc repo (mặc định: thư mục hiện tại)")
    args = parser.parse_args()

    files = sorted(args.input.glob("*.sarif"))
    if not files:
        print(f"error: không có file .sarif nào trong {args.input}", file=sys.stderr)
        return 1
    args.output.mkdir(parents=True, exist_ok=True)
    for file in files:
        document = json.loads(file.read_text(encoding="utf-8"))
        dropped = filter_document(document, args.root)
        (args.output / file.name).write_text(json.dumps(document), encoding="utf-8")
        print(f"{file.name}: bỏ {dropped} kết quả nằm trong khối test")
    return 0


if __name__ == "__main__":
    sys.exit(main())
