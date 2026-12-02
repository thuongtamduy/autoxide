#!/usr/bin/env python3
"""Test của scripts/mutants-report.py (thư viện chuẩn, `unittest`). Chạy: `python3 scripts/test-mutants-report.py`;
workflow `mutants.yml` chạy nó ở job `plan` trước khi dựng matrix."""
import contextlib
import importlib.util
import io
import json
import os
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("mutants_report", HERE / "mutants-report.py")
assert SPEC is not None and SPEC.loader is not None
report = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(report)

CONFIG = {
    "units": [
        {"name": "alpha", "package": "a", "files": ["a/**"], "shards": 2},
        {"name": "beta", "package": "b", "files": ["b/**"], "shards": 1},
    ],
    "baseline": {"alpha": 1, "beta": None},
}


def shard(root: Path, unit: str, index: int, summaries: list[str], expected: int | None = None) -> None:
    """Một artifact `mutants-<unit>-<index>` với các kết quả `summaries` (mỗi cái một mutant)."""
    out = root / f"mutants-{unit}-{index}" / "mutants.out"
    out.mkdir(parents=True)
    outcomes = [{"scenario": "Baseline", "summary": "Success"}]
    for number, summary in enumerate(summaries):
        name = f"{unit}.rs:{index}:{number}"
        outcomes.append({"scenario": {"Mutant": {"name": name}}, "summary": summary})
    (out / "outcomes.json").write_text(json.dumps({"outcomes": outcomes}))
    count = len(summaries) if expected is None else expected
    (out / "mutants.json").write_text(json.dumps([{}] * count))


class MutantsReport(unittest.TestCase):
    def setUp(self) -> None:
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)
        self.results = self.root / "results"
        self.results.mkdir()
        self.config = self.root / "mutation.json"
        self.config.write_text(json.dumps(CONFIG))
        os.environ.pop("GITHUB_STEP_SUMMARY", None)

    def tearDown(self) -> None:
        self.dir.cleanup()

    def run_report(self, *extra: str) -> tuple[int, str]:
        output = io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(io.StringIO()):
            code = report.main([str(self.results), str(self.config), *extra])
        return code, output.getvalue()

    def test_du_shard_va_dat_nguong(self) -> None:
        shard(self.results, "alpha", 0, ["CaughtMutant", "MissedMutant"])
        shard(self.results, "alpha", 1, ["CaughtMutant", "Timeout"])
        shard(self.results, "beta", 0, ["MissedMutant", "Unviable"])
        code, text = self.run_report()
        self.assertEqual(code, 0, text)
        self.assertIn("| alpha | 2 | 1 | 1 | 0 | 1 | đạt |", text)
        self.assertIn("| beta | 0 | 1 | 0 | 1 | — | chưa có ngưỡng |", text)

    def test_tung_toi_nguong_thi_do(self) -> None:
        shard(self.results, "alpha", 0, ["MissedMutant", "MissedMutant"])
        shard(self.results, "alpha", 1, [])
        shard(self.results, "beta", 0, [])
        code, text = self.run_report()
        self.assertEqual(code, 1)
        self.assertIn("TỆ ĐI (+1)", text)

    def test_thieu_shard_hay_do_dang_thi_do(self) -> None:
        shard(self.results, "alpha", 0, ["CaughtMutant"])
        shard(self.results, "alpha", 1, ["CaughtMutant"], expected=3)
        shard(self.results, "beta", 0, [])
        code, text = self.run_report()
        self.assertEqual(code, 1)
        self.assertIn("THIẾU SHARD (1/2 đủ kết quả); dở dang: 1 (1/3 mutant)", text)

    def test_chay_tay_mot_nhom_chi_phan_nhom_do(self) -> None:
        # Chạy tay `unit=beta`: alpha không có artifact nào, không được báo THIẾU SHARD.
        shard(self.results, "beta", 0, ["MissedMutant"])
        code, text = self.run_report("--only", "beta")
        self.assertEqual(code, 0, text)
        self.assertIn("| alpha | — | — | — | — | 1 | không chạy |", text)
        self.assertNotIn("THIẾU SHARD", text)
        self.assertIn('"beta": 1', text)
        self.assertNotIn('"alpha"', text)

    def test_chay_tay_mot_nhom_van_phan_nhom_do(self) -> None:
        # Nhóm được chạy mà thiếu shard vẫn đỏ.
        shard(self.results, "alpha", 0, ["CaughtMutant"])
        code, text = self.run_report("--only", "alpha")
        self.assertEqual(code, 1)
        self.assertIn("THIẾU SHARD (1/2", text)
        self.assertIn("| beta | — | — | — | — | — | không chạy |", text)

    def test_only_rong_la_moi_nhom(self) -> None:
        # Input `unit` rỗng của workflow (chạy theo lịch): như không có `--only`.
        shard(self.results, "alpha", 0, [])
        code, text = self.run_report("--only", "")
        self.assertEqual(code, 1)
        self.assertIn("| beta | 0 | 0 | 0 | 0 | — | THIẾU SHARD", text)

    def test_only_sai_ten_thi_bao_loi(self) -> None:
        code, _ = self.run_report("--only", "gamma")
        self.assertEqual(code, 2)


if __name__ == "__main__":
    unittest.main()
