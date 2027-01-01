#!/usr/bin/env python3
"""Test của scripts/ci-reuse.py (thư viện chuẩn, `unittest`): dựng repo git tạm, giả API của GitHub. Chạy:
`python3 scripts/test-ci-reuse.py`; job `workflows` của `ci.yml` chạy nó."""
import importlib.util
import os
import subprocess
import tempfile
import time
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

    def ran(self, event: str, sha: str, green: list[str], skipped: tuple = (), failed: tuple = (), ago: float = 0.1,
            **changes):
        """Một lần chạy tạo cách đây `ago` ngày, xong sau ~1 giờ; `failed`: job đỏ."""
        number = len(self.runs) + 1
        run = {"id": number, "event": event, "head_sha": sha, "head_branch": "batch", "conclusion": "success",
               "head_repository": {"full_name": REPO}, "html_url": f"run/{number}", "created_at": days_ago(ago)}
        self.runs.append(run | changes)
        times = {"started_at": days_ago(ago), "completed_at": days_ago(ago - 0.04)}
        self.jobs[number] = [times | {"name": name, "conclusion": "success"} for name in green
                             if name not in skipped + failed]
        self.jobs[number] += [times | {"name": name, "conclusion": "skipped"} for name in skipped]
        self.jobs[number] += [times | {"name": name, "conclusion": "failure"} for name in failed]

    def gh(self, path: str):
        if "/workflows/ci.yml/runs?" in path:
            runs = [run for run in self.runs if f"head_sha={run['head_sha']}&" in path]
            return {"total_count": len(runs), "workflow_runs": runs}
        jobs = self.jobs[int(path.split("/runs/")[1].split("/")[0])]
        return {"total_count": len(jobs), "jobs": jobs}

    def plan(self, branch: str, event: str = "push", coverage: str = "true", gh=None, switch: str = "",
             attempt: str = "1") -> str:
        env = {"GITHUB_EVENT_NAME": event, "GITHUB_REF": f"refs/heads/{branch}", "GITHUB_REPOSITORY": REPO,
               "GITHUB_RUN_ID": "99", "API_COVERAGE_GATE": coverage, "CI_REUSE": switch,
               "GITHUB_RUN_ATTEMPT": attempt, "GITHUB_STEP_SUMMARY": ""}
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
        self.ran("workflow_dispatch", self.batch, FULL, ago=3.1)
        self.assertEqual(self.plan("main"), self.ALL)
        self.ran("workflow_dispatch", self.batch, FULL, ago=2.9)
        self.assertEqual(self.plan("main"), "gate=true reuse=example,postgres,sqlite")

    def test_cong_tac_tat(self):
        self.ran("workflow_dispatch", self.batch, FULL)
        self.assertEqual(self.plan("main", switch="off"), self.ALL)
        self.assertEqual(self.plan("develop", switch="off"), self.ALL)

    def test_doi_thu_vien_hay_toolchain_thi_vi_du_van_chay_de_ghi_cache(self):
        manifest = '[package]\nversion = "{}"\n'
        changes = [("Cargo.lock", LOCK.format(own="2", serde="2"), True), ("rust-toolchain.toml", "x", True),
                   ("example/.cargo/config.toml", "x", True), ("Cargo.toml", manifest.format(1), True),
                   ("Cargo.toml", manifest.format(2), False), ("Cargo.toml", manifest.format(2) + 'x = "1"', True)]
        for name, content, runs in changes:
            git("checkout", "-q", "batch")
            Path(name).parent.mkdir(parents=True, exist_ok=True)
            Path(name).write_text(content)
            batch = self.commit(f"bump {name.replace(chr(47), chr(45))}")
            git("checkout", "-q", "main")
            git("merge", "-q", "--no-ff", "-m", "merge", "batch")
            git("update-ref", "refs/remotes/origin/main", "HEAD")
            self.ran("workflow_dispatch", batch, FULL)
            self.assertEqual(self.plan("main"), f"gate=true reuse={'' if runs else 'example,'}postgres,sqlite", content)

    def test_phan_do_sau_bang_chung_thi_chay_lai(self):
        self.ran("workflow_dispatch", self.batch, FULL, ago=0.5)
        # Lần push `main` bị job canh huỷ vì một shard đỏ.
        self.ran("push", self.merge, [], failed=("gate / postgres 3/6",), ago=0.3, conclusion="cancelled")
        self.assertEqual(self.plan("main"), "gate=true reuse=example,sqlite")
        self.assertEqual(self.plan("develop"), "gate=false reuse=")
        # Xanh lại ở một lần chạy bắt đầu sau lúc đỏ.
        self.ran("workflow_dispatch", self.batch, FULL, ago=0.1)
        self.assertEqual(self.plan("main"), "gate=true reuse=example,postgres,sqlite")

    def test_moi_phan_do_deu_chan_phan_cua_no(self):
        reused = {"gate / sqlite 2/4": "example,postgres", "gate / sqlite 1/2 (affected crates only)": "example,postgres",
                  "gate / api coverage": "example,postgres", "gate / external module example": "postgres,sqlite"}
        for job in (*reused, "gate / lint", "gate / build tests"):
            self.runs.clear()
            self.ran("workflow_dispatch", self.batch, FULL, ago=0.5)
            # Hai lần chạy chồng nhau: job đỏ bắt đầu trước bằng chứng nhưng đỏ sau khi bằng chứng bắt đầu.
            self.ran("push", self.merge, [], failed=(job,), ago=0.51, conclusion="failure")
            self.assertEqual(self.plan("main"), f"gate=true reuse={reused.get(job, 'example,postgres,sqlite')}", job)
            develop = "gate=false reuse=" if job == "gate / external module example" else self.ALL
            self.assertEqual(self.plan("develop"), develop, job)

    def test_lan_chay_bi_huy_khong_co_job_do_thi_bo_qua(self):
        self.ran("workflow_dispatch", self.batch, FULL, ago=0.5)
        self.ran("push", self.merge, COMMON, ago=0.3, conclusion="cancelled")
        self.assertEqual(self.plan("main"), "gate=true reuse=example,postgres,sqlite")

    def test_re_run_khong_dung_lai(self):
        self.ran("workflow_dispatch", self.batch, FULL)
        self.assertEqual(self.plan("main", attempt="2"), self.ALL)
        self.assertEqual(self.plan("develop", attempt="2"), self.ALL)

    def test_danh_sach_khong_vua_mot_trang_thi_chay_du(self):
        self.ran("workflow_dispatch", self.batch, FULL)
        self.assertEqual(self.plan("main", gh=lambda path: self.gh(path) | {"total_count": 101}), self.ALL)

    def test_gh_treo_thi_chay_du(self):
        Path("bin").mkdir()
        Path("bin/gh").write_text("#!/bin/sh\nexec sleep 30\n")
        Path("bin/gh").chmod(0o755)
        with mock.patch.dict(os.environ, {"PATH": f"{os.getcwd()}/bin:{os.environ['PATH']}"}), \
                mock.patch.object(reuse, "deadline", time.monotonic() + 1):
            self.assertEqual(self.plan("main", gh=reuse.gh_json), self.ALL)
            with self.assertRaises(subprocess.TimeoutExpired):
                reuse.gh_json("anything")
        # Job `plan` có 5 phút.
        self.assertLess(reuse.TIME_LIMIT, 180)

    def test_develop_can_do_phu(self):
        self.ran("workflow_dispatch", self.batch, FULL, skipped=("gate / api coverage",))
        self.assertEqual(self.plan("develop"), self.ALL)
        self.assertEqual(self.plan("develop", coverage=""), "gate=false reuse=")

    def test_pr_chi_lam_chung_cho_merge_commit_cua_no_tren_main(self):
        self.ran("pull_request", self.batch, PR_ALL)
        self.assertEqual(self.plan("main"), "gate=true reuse=postgres")
        # HEAD không (còn) nằm trên `main`.
        git("update-ref", "refs/remotes/origin/main", f"{self.merge}^1")
        self.assertEqual(self.plan("main"), self.ALL)
        # PR mà đầu nhánh không phải cha thứ hai của HEAD: không biết nó đã gộp thử với gì.
        git("update-ref", "refs/remotes/origin/main", self.merge)
        self.runs.clear()
        self.ran("pull_request", self.merge, PR_ALL)
        self.assertEqual(self.plan("main"), self.ALL)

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
        suffix = "${{ needs.build.outputs.complete != 'true' && ' (affected crates only)' || '' }}"
        self.assertIn("\n    name: ${{ matrix.target.name }}" + suffix + "\n", gate)
        # Tên shard `sqlite k/n` do xtask đặt.
        shards = (HERE.parent / "xtask/src/test_shards.rs").read_text()
        self.assertIn('let shard = format!("{k}/{n}");', shards)
        self.assertIn('"name": format!("{part} {shard}")', shards)
        self.assertIn('entry("sqlite", k, sqlite)', shards)
        self.assertIn('entry("postgres", k, postgres)', shards)
        ci = (HERE.parent / ".github/workflows/ci.yml").read_text()
        self.assertIn("'SQLite and PostgreSQL' }})", ci)
        self.assertIn("\n    name: gate\n", ci)


if __name__ == "__main__":
    unittest.main()
