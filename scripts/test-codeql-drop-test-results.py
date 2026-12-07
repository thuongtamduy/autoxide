#!/usr/bin/env python3
"""Test của scripts/codeql-drop-test-results.py (thư viện chuẩn, `unittest`). Chạy: `python3 scripts/test-codeql-drop-test-results.py`;
workflow `codeql.yml` chạy nó trước bước lọc SARIF."""
import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SPEC = importlib.util.spec_from_file_location("drop", HERE / "codeql-drop-test-results.py")
assert SPEC is not None and SPEC.loader is not None
drop = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(drop)


def line_of(source: str, needle: str) -> int:
    for number, line in enumerate(source.splitlines(), 1):
        if needle in line:
            return number
    raise AssertionError(f"không thấy {needle!r}")


def result(uri: str, line: int, end: int | None = None) -> dict:
    region = {"startLine": line} | ({"endLine": end} if end else {})
    return {
        "ruleId": "rust/x",
        "locations": [{"physicalLocation": {"artifactLocation": {"uri": uri}, "region": region}}],
    }


def sarif(*results: dict) -> dict:
    return {"version": "2.1.0", "runs": [{"tool": {"driver": {"name": "CodeQL"}}, "results": list(results)}]}


TRICKY = '''fn real_before() { let a = 1; }

#[cfg(test)]
mod tests {
    use super::*;
    const OPEN: &str = "{ not a block";
    const RAW: &str = r#"{{"k":"}"}"#;
    const BRACE: char = '{';
    const QUOTE: char = '\\'';
    // comment with { brace
    /* block { comment /* nested } */ still { */
    fn lifetimes<'a>(x: &'a str) -> &'a str { x }
    #[test]
    fn t() { let s = "}"; }
}

fn real_after() { let b = 2; }

#[cfg(all(test, feature = "x"))]
fn only_for_tests() {
    let t = 1;
}

#[cfg(not(test))]
fn real_not_test() { let c = 3; }

#[cfg(test)]
mod external;

#[cfg(test)]
use std::{fmt, io};

fn real_end() { let d = 4; }
'''


class Ranges(unittest.TestCase):
    def test_tricky_block_is_matched_exactly(self):
        ranges = drop.test_ranges(TRICKY)
        start, end = line_of(TRICKY, "#[cfg(test)]"), line_of(TRICKY, "fn t()") + 1
        self.assertIn((start, end), ranges)
        # `all(test, …)` trên một fn cũng là khối test; `not(test)`, `mod external;` và `use` thì không.
        only = line_of(TRICKY, "fn only_for_tests")
        self.assertIn((only - 1, only + 2), ranges)
        self.assertEqual(len(ranges), 2, ranges)

    def test_unbalanced_block_is_not_a_range(self):
        self.assertEqual(drop.test_ranges("#[cfg(test)]\nmod tests {\n fn a() {\n}\n"), [])

    def test_other_attributes_between(self):
        source = "#[cfg(test)]\n#[allow(clippy::x)]\npub(crate) mod m {\n let a = 1;\n}\n"
        self.assertEqual(drop.test_ranges(source), [(1, 5)])


class Filtering(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / "src").mkdir()
        (self.root / "src" / "lib.rs").write_text(TRICKY, encoding="utf-8")

    def run_filter(self, *results: dict) -> tuple[int, list]:
        document = sarif(*results)
        dropped = drop.filter_document(document, self.root)
        return dropped, document["runs"][0]["results"]

    def test_drops_test_keeps_real_code_around_it(self):
        inside = line_of(TRICKY, "const RAW")
        before, after = line_of(TRICKY, "real_before"), line_of(TRICKY, "real_after")
        end_line = line_of(TRICKY, "real_end")
        dropped, kept = self.run_filter(
            result("src/lib.rs", inside),
            result("src/lib.rs", before),
            result("src/lib.rs", after),
            result("src/lib.rs", end_line),
            result("src/lib.rs", line_of(TRICKY, "let t = 1")),
            result("src/lib.rs", line_of(TRICKY, "real_not_test")),
        )
        self.assertEqual(dropped, 2)
        self.assertEqual([r["locations"][0]["physicalLocation"]["region"]["startLine"] for r in kept],
                         [before, after, end_line, line_of(TRICKY, "real_not_test")])

    def test_region_spanning_out_of_block_is_kept(self):
        inside = line_of(TRICKY, "const RAW")
        dropped, kept = self.run_filter(result("src/lib.rs", inside, line_of(TRICKY, "real_after")))
        self.assertEqual((dropped, len(kept)), (0, 1))

    def test_unsure_cases_are_kept(self):
        inside = line_of(TRICKY, "const RAW")
        no_location = {"ruleId": "rust/x"}
        for item in (
            result("src/missing.rs", inside),  # không đọc được
            result("../outside.rs", inside),  # ra ngoài gốc repo
            result("src/lib.js", inside),  # không phải .rs
            result("https://example.com/lib.rs", inside),  # lược đồ lạ
            no_location,
        ):
            with self.subTest(item=item):
                dropped, kept = self.run_filter(item)
                self.assertEqual((dropped, len(kept)), (0, 1))

    def test_all_locations_must_be_in_test(self):
        inside, before = line_of(TRICKY, "const RAW"), line_of(TRICKY, "real_before")
        mixed = result("src/lib.rs", inside)
        mixed["locations"] += result("src/lib.rs", before)["locations"]
        dropped, kept = self.run_filter(mixed)
        self.assertEqual((dropped, len(kept)), (0, 1))

    def test_file_uri_is_resolved(self):
        inside = line_of(TRICKY, "const RAW")
        dropped, _ = self.run_filter(result((self.root / "src" / "lib.rs").as_uri(), inside))
        self.assertEqual(dropped, 1)

    def test_command_line_writes_filtered_copy(self):
        source, target = self.root / "in", self.root / "out"
        source.mkdir()
        inside = line_of(TRICKY, "const RAW")
        (source / "rust.sarif").write_text(
            json.dumps(sarif(result("src/lib.rs", inside), result("src/lib.rs", 1))), encoding="utf-8"
        )
        argv, sys.argv = sys.argv, ["x", str(source), str(target), "--root", str(self.root)]
        try:
            with contextlib.redirect_stdout(io.StringIO()) as out:
                self.assertEqual(drop.main(), 0)
        finally:
            sys.argv = argv
        written = json.loads((target / "rust.sarif").read_text(encoding="utf-8"))
        self.assertEqual(len(written["runs"][0]["results"]), 1)
        self.assertIn("bỏ 1 kết quả", out.getvalue())

    def test_empty_input_dir_fails(self):
        argv, sys.argv = sys.argv, ["x", str(self.root / "src"), str(self.root / "o")]
        try:
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(drop.main(), 1)
        finally:
            sys.argv = argv


class RealRepo(unittest.TestCase):
    """Ba cảnh báo nhầm thật của CodeQL: nằm trong module test của file code, phải bị bỏ; code thật kế bên được giữ."""

    CASES = [
        ("modules/auth/src/token.rs", "b\"0123456789abcdef0123456789abcdef\","),
        ("crates/kernel/src/security/net.rs", 'tenant.get("http://169.254.169.254/latest/meta-data/")'),
        ("crates/app/src/modules.rs", '"{} is enabled",'),
    ]

    def test_three_known_false_positives(self):
        for path, needle in self.CASES:
            with self.subTest(path=path):
                file = ROOT / path
                if not file.exists():
                    self.skipTest(f"{path} không có trong bản checkout này")
                source = file.read_text(encoding="utf-8")
                hit = line_of(source, needle)
                first_test = min(start for start, _ in drop.test_ranges(source))
                document = sarif(result(path, hit), result(path, first_test - 1))
                self.assertEqual(drop.filter_document(document, ROOT), 1)
                kept = document["runs"][0]["results"][0]["locations"][0]["physicalLocation"]["region"]["startLine"]
                self.assertEqual(kept, first_test - 1)


if __name__ == "__main__":
    unittest.main()
