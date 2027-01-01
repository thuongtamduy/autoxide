#!/usr/bin/env python3
"""Test của scripts/ci-reuse.py (thư viện chuẩn, `unittest`): dựng repo git tạm, giả API của GitHub. Chạy:
`python3 scripts/test-ci-reuse.py`; job `workflows` của `ci.yml` chạy nó."""
import importlib.util
import os
import subprocess
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from datetime import datetime, timedelta, timezone
from io import StringIO
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("reuse", HERE / "ci-reuse.py")
assert SPEC is not None and SPEC.loader is not None
reuse = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(reuse)

REPO = "o/r"
COMMON = ["plan", "gate / lint", "gate / build tests", "gate / external module example", "ci-ok"]
SQLITE = [f"gate / sqlite {k}/4" for k in range(1, 5)]
# Chạy đủ (chạy tay `databases` = all, push `main`, lượt đêm).
FULL = COMMON + SQLITE + [f"gate / postgres {k}/6" for k in range(1, 7)] + [
    "gate / api coverage", "gate (SQLite and PostgreSQL)"]
# Chạy tay mặc định, push `develop`.
SQLITE_ONLY = COMMON + SQLITE + ["gate / api coverage", "gate (SQLite only, NO PostgreSQL)"]
# PR phát hành: mọi test, không đo độ phủ; job ví dụ báo xong mà không làm gì.
PR_ALL = COMMON + SQLITE + [f"gate / postgres {k}/8" for k in range(1, 9)] + ["gate (SQLite and PostgreSQL)"]
PR_SOME = [f"{name} (affected crates only)" if "sqlite" in name or "postgres" in name else name for name in PR_ALL]


LOCK = '[[package]]\nname = "autoxide"\nversion = "{own}"\n\n[[package]]\nname = "serde"\nversion = "{serde}"\nsource = "registry"\n'


def days_ago(days: float) -> str:
    return (datetime.now(timezone.utc) - timedelta(days=days)).strftime("%Y-%m-%dT%H:%M:%SZ")


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout.strip()


class Reuse(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(directory.name)
        git("init", "-q", "-b", "main", ".")
        git("config", "user.name", "Tester")
        git("config", "user.email", "tester@example.invalid")
        Path("Cargo.lock").write_text(LOCK.format(own="1", serde="1"))
        self.commit("base")
        git("checkout", "-q", "-b", "batch")
        # Như PR phát hành: chỉ phiên bản của crate trong workspace đổi.
        Path("Cargo.lock").write_text(LOCK.format(own="2", serde="1"))
        self.batch = self.commit("work")
        git("checkout", "-q", "main")
        git("merge", "-q", "--no-ff", "-m", "merge", "batch")
        self.merge = git("rev-parse", "HEAD")
        git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.runs: list[dict] = []
        self.jobs: dict[int, list[dict]] = {}

    def commit(self, name: str) -> str:
        Path(name).write_text(name)
        git("add", "-A")
        git("commit", "-q", "-m", name)
        return git("rev-parse", "HEAD")

    def ran(self, event: str, sha: str, green: list[str], skipped: tuple = (), **changes):
        number = len(self.runs) + 1
        run = {"id": number, "event": event, "head_sha": sha, "head_branch": "batch", "conclusion": "success",
               "head_repository": {"full_name": REPO}, "html_url": f"run/{number}", "created_at": days_ago(0.1)}
        self.runs.append(run | changes)
        self.jobs[number] = [{"name": name, "conclusion": "success"} for name in green if name not in skipped]
        self.jobs[number] += [{"name": name, "conclusion": "skipped"} for name in skipped]

    def gh(self, path: str):
        if "/workflows/ci.yml/runs?" in path:
            return {"workflow_runs": [run for run in self.runs if f"head_sha={run['head_sha']}&" in path]}
        return {"jobs": self.jobs[int(path.split("/runs/")[1].split("/")[0])]}

    def plan(self, branch: str, event: str = "push", coverage: str = "true", gh=None, switch: str = "") -> str:
        env = {"GITHUB_EVENT_NAME": event, "GITHUB_REF": f"refs/heads/{branch}", "GITHUB_REPOSITORY": REPO,
               "GITHUB_RUN_ID": "99", "API_COVERAGE_GATE": coverage, "CI_REUSE": switch, "GITHUB_STEP_SUMMARY": ""}
        out = StringIO()
        with mock.patch.dict(os.environ, env), mock.patch.object(reuse, "gh_json", gh or self.gh), \
                redirect_stdout(out), redirect_stderr(StringIO()):
            self.assertEqual(reuse.main(), 0)
        return out.getvalue().replace("\n", " ").strip()

    ALL = "gate=true reuse="

    def test_khong_co_bang_chung_thi_chay_du(self):
        self.assertEqual(self.plan("main"), self.ALL)
        self.assertEqual(self.plan("develop"), self.ALL)

    def test_lan_chay_tay_du_tren_cung_tree(self):
        self.ran("workflow_dispatch", self.batch, FULL)
        self.assertEqual(self.plan("main"), "gate=true reuse=example,postgres,sqlite")
        self.assertEqual(self.plan("develop"), "gate=false reuse=")

    def test_pr_chay_moi_test_khong_thay_do_phu_va_vi_du(self):
        self.ran("pull_request", self.batch, PR_ALL, skipped=("gate / api coverage",))
        self.assertEqual(self.plan("main"), "gate=true reuse=postgres")
        self.assertEqual(self.plan("main", coverage=""), "gate=true reuse=postgres,sqlite")
        # PR không chạy doc-test: `develop` chạy như thường.
        self.assertEqual(self.plan("develop"), self.ALL)
        self.assertEqual(self.plan("develop", coverage=""), self.ALL)

    def test_pr_chi_chay_mot_phan_test_thi_khong_tinh(self):
        self.ran("pull_request", self.batch, PR_SOME)
        self.assertEqual(self.plan("main"), self.ALL)
        self.assertEqual(self.plan("develop"), self.ALL)

    def test_gop_bang_chung_cua_nhieu_lan_chay(self):
        self.ran("pull_request", self.batch, PR_ALL)
        self.ran("workflow_dispatch", self.batch, SQLITE_ONLY)
        # Ví dụ của lần chạy tay chỉ thử SQLite: vẫn phải chạy.
        self.assertEqual(self.plan("main"), "gate=true reuse=postgres,sqlite")

    def test_thieu_mot_shard_hay_lint_thi_khong_tinh(self):
        self.ran("workflow_dispatch", self.batch, FULL, skipped=("gate / postgres 3/6", "gate / lint"))
        self.assertEqual(self.plan("main"), "gate=true reuse=example,sqlite")
        self.assertEqual(self.plan("develop"), self.ALL)

    def test_lan_chay_khong_xanh_cua_fork_hay_cua_chinh_no(self):
        self.ran("workflow_dispatch", self.batch, FULL, conclusion="cancelled")
        self.ran("workflow_dispatch", self.batch, FULL, conclusion="failure")
        self.ran("pull_request", self.batch, PR_ALL, head_repository={"full_name": "x/r"})
        self.ran("pull_request", self.batch, PR_ALL, head_repository=None)
        self.ran("push", self.merge, FULL, id=99)
        self.jobs[99] = self.jobs[5]
        self.assertEqual(self.plan("main"), self.ALL)

    def test_lan_chay_mot_database(self):
        self.ran("workflow_dispatch", self.batch, SQLITE_ONLY)
        self.assertEqual(self.plan("main"), "gate=true reuse=sqlite")
        self.assertEqual(self.plan("develop"), "gate=false reuse=")

    def test_lan_chay_qua_cu(self):
        self.ran("workflow_dispatch", self.batch, FULL, created_at=days_ago(3.1))
        self.assertEqual(self.plan("main"), self.ALL)
        self.ran("workflow_dispatch", self.batch, FULL, created_at=days_ago(2.9))
        self.assertEqual(self.plan("main"), "gate=true reuse=example,postgres,sqlite")

    def test_cong_tac_tat(self):
        self.ran("workflow_dispatch", self.batch, FULL)
        self.assertEqual(self.plan("main", switch="off"), self.ALL)
        self.assertEqual(self.plan("develop", switch="off"), self.ALL)

    def test_doi_thu_vien_hay_toolchain_thi_vi_du_van_chay_de_ghi_cache(self):
        for name, content in (("Cargo.lock", LOCK.format(own="2", serde="2")), ("rust-toolchain.toml", "x")):
            git("checkout", "-q", "batch")
            Path(name).write_text(content)
            batch = self.commit(f"bump {name}")
            git("checkout", "-q", "main")
            git("merge", "-q", "--no-ff", "-m", "merge", "batch")
            git("update-ref", "refs/remotes/origin/main", "HEAD")
            self.ran("workflow_dispatch", batch, FULL)
            self.assertEqual(self.plan("main"), "gate=true reuse=postgres,sqlite", name)

    def test_tree_khac_thi_khong_tinh(self):
        self.ran("workflow_dispatch", self.batch, FULL)
        self.commit("more")
        git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.assertEqual(self.plan("main"), self.ALL)

    def test_pr_tut_sau_main_thi_khong_tinh(self):
        """`main` có commit mà nhánh PR chưa có: bản gộp tạm lúc PR chạy có thể đã khác, dù tree cuối giống đầu PR."""
        git("checkout", "-q", "main")
        self.commit("ahead")
        git("rm", "-q", "ahead")
        git("commit", "-q", "-m", "undo")
        git("checkout", "-q", "batch")
        batch = self.commit("second")
        git("checkout", "-q", "main")
        git("merge", "-q", "--no-ff", "-m", "merge 2", "batch")
        git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.assertEqual(git("rev-parse", "HEAD^{tree}"), git("rev-parse", f"{batch}^{{tree}}"))
        self.ran("pull_request", batch, PR_ALL)
        self.assertEqual(self.plan("main"), self.ALL)
        # Lần chạy tay chạy đúng commit đó, không qua bản gộp tạm.
        self.ran("workflow_dispatch", batch, FULL)
        self.assertEqual(self.plan("main"), "gate=true reuse=example,postgres,sqlite")

    def test_develop_chua_vao_main(self):
        git("update-ref", "refs/remotes/origin/main", f"{self.merge}^1")
        self.ran("pull_request", self.batch, PR_ALL)
        self.assertEqual(self.plan("develop"), self.ALL)
        self.ran("workflow_dispatch", self.batch, SQLITE_ONLY)
        self.assertEqual(self.plan("develop"), "gate=false reuse=")

    def test_su_kien_khac_khong_dung_lai(self):
        self.ran("workflow_dispatch", self.batch, FULL)
        for event in ("schedule", "workflow_dispatch", "pull_request"):
            self.assertEqual(self.plan("main", event=event), self.ALL)
        self.assertEqual(self.plan("claude/x"), self.ALL)

    def test_loi_khi_hoi_github_thi_chay_du(self):
        def broken(_path):
            raise subprocess.CalledProcessError(1, "gh", stderr="HTTP 503")
        self.assertEqual(self.plan("main", gh=broken), self.ALL)
        self.assertEqual(self.plan("main", gh=lambda _path: {"message": "odd"}), self.ALL)

    def test_ten_job_khop_gate_yml(self):
        """Bằng chứng tìm theo tên job: đổi tên ở workflow mà quên script thì đỏ ở đây."""
        gate = (HERE.parent / ".github/workflows/gate.yml").read_text()
        for name in ("lint", "build tests", "external module example", "api coverage"):
            self.assertIn(f"\n    name: {name}\n", gate)
        self.assertIn("' (affected crates only)'", gate)
        ci = (HERE.parent / ".github/workflows/ci.yml").read_text()
        self.assertIn("'SQLite and PostgreSQL' }})", ci)
        self.assertIn("\n    name: gate\n", ci)


if __name__ == "__main__":
    unittest.main()
