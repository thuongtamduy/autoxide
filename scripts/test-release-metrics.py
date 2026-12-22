#!/usr/bin/env python3
"""Test của scripts/release-metrics.py (thư viện chuẩn, `unittest`). Chạy: `python3 scripts/test-release-metrics.py`;
job `workflows` của `ci.yml` chạy nó."""
import importlib.util
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("metrics", HERE / "release-metrics.py")
assert SPEC is not None and SPEC.loader is not None
metrics = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(metrics)

# Mới nhất đứng đầu, như `gh run list`: lần của `develop` chạy sau lần của `main` trên cùng commit.
RUNS = [
    {"databaseId": 2, "headBranch": "develop", "status": "completed"},
    {"databaseId": 1, "headBranch": "main", "status": "completed"},
]
JOBS = {
    "1": [{"name": "upgrade from the previous release (sqlite)", "conclusion": "success"}],
    "2": [{"name": "upgrade from the previous release (sqlite)", "conclusion": "skipped"}],
}


def fake_gh(*args: str):
    if args[:2] == ("run", "list"):
        branch = args[args.index("--branch") + 1] if "--branch" in args else None
        return [run for run in RUNS if branch in (None, run["headBranch"])]
    return {"jobs": JOBS[args[2]]}


class Upgrade(unittest.TestCase):
    def test_lay_lan_chay_cua_main(self):
        metrics.gh_json = fake_gh
        self.assertEqual(metrics.upgrade("o/r", "abc"), ("1/1 job nâng cấp thành công (ngưỡng 100%)", True))


if __name__ == "__main__":
    unittest.main()
