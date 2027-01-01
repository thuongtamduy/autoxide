#!/usr/bin/env python3
"""Phần nào của gate đã xanh trên đúng cây mã (tree) này ở một lần chạy CI khác, nên lần chạy này không chạy lại.

Job `plan` của ci.yml gọi ở push `main` và push `develop`; in ra hai dòng cho `$GITHUB_OUTPUT`:

    gate=true|false      `false`: bỏ cả gate (chỉ push `develop`)
    reuse=<danh sách>    phần của gate.yml không chạy lại: `example`, `sqlite`, `postgres` (chỉ push `main`)

Bằng chứng là một lần chạy ci.yml kết thúc `success` trên HEAD hay một commit tổ tiên có CÙNG tree (git: tree giống nhau
là mọi file giống nhau, kể cả workflow và chính script này). Job bị bỏ qua, job lạ tên, hay thiếu một shard thì không
tính. Pull request chạy trên bản gộp tạm với nhánh đích, nên chỉ tính khi bản gộp đó chắc chắn là cùng tree (xem
`merged_pull_request`) và PR đã chạy MỌI test (gate.yml gắn đuôi vào tên shard khi không phải vậy).

Phần từng đỏ trên cùng tree sau khi bằng chứng bắt đầu thì chạy lại, và Re-run không dùng lại gì.

Chỗ nào không chắc, hay lỗi khi hỏi GitHub: chạy đủ. Tắt hẳn mà không cần commit: biến repo `CI_REUSE` = `off` (Settings →
Variables). Test: scripts/test-ci-reuse.py.
"""
import json
import os
import re
import subprocess
import sys
import time
import tomllib
from datetime import datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
# Đủ để đi qua một merge commit tới đầu nhánh của nó; tree trùng ở xa hơn không đáng tìm.
ANCESTORS = 200
# Kết quả còn phụ thuộc thứ ngoài cây mã (image `postgres:19-alpine`, máy của GitHub, lỗ hổng mới công bố). Ba ngày đủ cho
# một nhánh lô chờ qua cuối tuần; lượt đêm vẫn kiểm đủ mỗi ngày. Tính từ lúc lần chạy được TẠO: chạy lại không làm trẻ ra.
MAX_AGE = timedelta(days=3)
# Mọi lần hỏi GitHub cộng lại; quá thì chạy đủ. Ngắn hơn hẳn `timeout-minutes` của job `plan`, để `gh` treo không làm nó đỏ.
TIME_LIMIT = 120.0
# Tên job của gate (đầu tên: shard có số và có thể có đuôi) -> phần mà job đó kiểm.
GATE_JOBS = {
    "gate / lint": "lint",
    "gate / build tests": "doc-tests",
    "gate / sqlite ": "sqlite",
    "gate / postgres ": "postgres",
    "gate / api coverage": "coverage",
    "gate / external module example": "example",
}
deadline = time.monotonic() + TIME_LIMIT


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout.strip()


def gh_json(path: str):
    left = max(deadline - time.monotonic(), 0)
    return json.loads(subprocess.run(["gh", "api", path], check=True, capture_output=True, text=True, timeout=left).stdout)


def everything(path: str, field: str) -> list[dict]:
    """Cả danh sách trong một trang; dài hơn thì báo lỗi (chạy đủ), vì phần thiếu có thể là một job đỏ."""
    page = gh_json(f"{path}&per_page=100")
    if page["total_count"] > len(page[field]):
        raise ValueError(f"{path}: {page['total_count']} entries do not fit one page")
    return page[field]


def runs_everything(event: str, branch: str) -> bool:
    """Lần chạy đó có dựng ví dụ module ngoài không; ở bản nhanh job ấy vẫn báo `success` mà không làm gì."""
    script = HERE / "ci-full-run.sh"
    out = subprocess.run([script, event, f"refs/heads/{branch}"], check=True, capture_output=True, text=True).stdout
    return out.strip() == "true"


def all_shards(database: str, green: set[str]) -> bool:
    """Đủ shard 1..n của một database. Tên có đuôi (PR chỉ chọn một phần test) không khớp."""
    found: dict[int, set[int]] = {}
    for name in green:
        if match := re.fullmatch(rf"gate / {database} (\d+)/(\d+)", name):
            found.setdefault(int(match[2]), set()).add(int(match[1]))
    return any(parts == set(range(1, total + 1)) for total, parts in found.items())


def proven(run: dict, jobs: list[dict]) -> set[str]:
    """Các phần mà một lần chạy xanh đã thật sự chạy."""
    green = {job["name"] for job in jobs if job["conclusion"] == "success"}
    if not all_shards("sqlite", green):
        # PR chỉ chọn một phần test thì lint của nó cũng có thể đã bỏ clippy: không tính phần nào.
        return set()
    parts = {"sqlite"}
    if all_shards("postgres", green):
        parts.add("postgres")
    if "gate / lint" in green:
        parts.add("lint")
    if "gate / api coverage" in green:
        parts.add("coverage")
    # Doc-test chạy trong job dựng test, trừ ở pull request.
    if run["event"] != "pull_request" and "gate / build tests" in green:
        parts.add("doc-tests")
    # Tên job gộp nói lần chạy có PostgreSQL: chạy tay chỉ SQLite thì ví dụ cũng chỉ thử SQLite.
    if (
        "gate / external module example" in green
        and "gate (SQLite and PostgreSQL)" in green
        and runs_everything(run["event"], run["head_branch"])
    ):
        parts.add("example")
    return parts


def merged_pull_request(commit: str, head: str, on_main: bool) -> bool:
    """Lần chạy PR của `commit` có chắc đã chạy đúng tree của `head` không.

    PR chạy trên bản gộp tạm của đầu PR với `main` lúc đó. `head` là merge commit trên `main` gộp `commit`, và `main` trước
    khi gộp (cha thứ nhất) đã nằm trong `commit`, thì mọi `main` trước đó cũng vậy: bản gộp tạm chính là tree của `commit`.
    PR vào nhánh khác `main` đã bị loại bằng đuôi tên shard (gate.yml).
    """
    parents = git("rev-list", "--parents", "-n", "1", head).split()[1:]
    if not on_main or len(parents) != 2 or parents[1] != commit:
        return False
    return subprocess.run(["git", "merge-base", "--is-ancestor", parents[0], commit], check=False).returncode == 0


def red(jobs: list[dict]) -> dict[str, str]:
    """Phần nào có job đỏ thật, và lúc đỏ. Job bị huỷ hay bỏ qua không nói gì về mã."""
    found: dict[str, str] = {}
    for job in jobs:
        if job["conclusion"] in ("failure", "timed_out"):
            for prefix, part in GATE_JOBS.items():
                if job["name"].startswith(prefix):
                    found[part] = max(found.get(part, ""), job["completed_at"])
    return found


def evidence(repo: str, head: str, on_main: bool, own_run: str) -> dict[str, str]:
    """Các phần đã xanh trên tree của `head`, kèm link lần chạy làm chứng.

    Một phần từng đỏ trên cùng tree chỉ được tính khi bằng chứng bắt đầu SAU lúc đỏ: test lúc xanh lúc đỏ mà bỏ đi nhờ
    một lần xanh cũ thì bản phát hành được gắn tag dù lần chạy mới nhất của phần đó đỏ.
    """
    tree = git("rev-parse", f"{head}^{{tree}}")
    history = (line.split() for line in git("log", f"-{ANCESTORS}", "--format=%H %T", head).splitlines())
    green: dict[str, tuple[str, str]] = {}
    failed: dict[str, str] = {}
    for commit in [commit for commit, its_tree in history if its_tree == tree]:
        for run in everything(f"repos/{repo}/actions/workflows/ci.yml/runs?head_sha={commit}", "workflow_runs"):
            if run["head_sha"] != commit or str(run["id"]) == own_run:
                continue
            # PR từ fork: tên nhánh và code là của người ngoài, không dùng làm chứng.
            if (run["head_repository"] or {}).get("full_name") != repo:
                continue
            if run["event"] == "pull_request" and not merged_pull_request(commit, head, on_main):
                continue
            jobs = everything(f"repos/{repo}/actions/runs/{run['id']}/jobs?filter=latest", "jobs")
            for part, when in red(jobs).items():
                failed[part] = max(failed.get(part, ""), when)
            age = datetime.now(timezone.utc) - datetime.fromisoformat(run["created_at"])
            if run["conclusion"] != "success" or age > MAX_AGE:
                continue
            for part in proven(run, jobs):
                began = min(job["started_at"] for job in jobs
                            if job["conclusion"] == "success" and job["name"].startswith("gate / "))
                green[part] = max(green.get(part, ("", "")), (began, f"{run['html_url']} ({run['event']})"))
    return {part: link for part, (began, link) in green.items() if began > failed.get(part, "")}


def example_cache_changed(head: str) -> bool:
    """Thứ quyết khoá `rust-cache` của job ví dụ đổi so với `main` liền trước: chỉ `main` ghi cache đó, nên job phải chạy."""
    def external(commit: str):
        lock = tomllib.loads(git("show", f"{commit}:Cargo.lock"))
        # Crate của workspace không có `source`; đổi phiên bản phát hành không đổi khoá cache.
        return sorted((package["name"], package["version"]) for package in lock["package"] if "source" in package)
    files = [f":(glob)**/{name}" for name in ("Cargo.toml", "rust-toolchain.toml", ".cargo/config.toml")]
    diff = git("diff", "--unified=0", "--no-color", "--no-ext-diff", f"{head}^1", head, "--", *files)
    # Dòng đổi mà không phải `version = "…"` của bản phát hành hay tên file. Thừa (comment) chỉ làm chạy thêm.
    changed = re.search(r'^[+-](?!version = "[^"]*"$|\+\+ |-- )', diff, re.MULTILINE)
    return changed is not None or external(head) != external(f"{head}^1")


def decide(event: str, ref: str, parts: set[str], coverage_gate: bool, cache_changed: bool) -> tuple[bool, list[str]]:
    """(có chạy gate không, các phần của gate không chạy lại)."""
    coverage = "coverage" in parts or not coverage_gate
    if event == "push" and ref == "refs/heads/develop":
        # Mọi thứ gate của mức 1 chạy. Chỉ có bằng chứng từ PR thì thiếu doc-test (và độ phủ API): chạy như thường.
        return not ({"lint", "sqlite", "doc-tests"} <= parts and coverage), []
    if event == "push" and ref == "refs/heads/main":
        # Lint và dựng test luôn chạy: hai job đó ghi cache mà mọi nhánh đọc, kiểm phần đổi theo thời gian (lỗ hổng mới
        # công bố) và doc-test, và không dài hơn test nâng cấp là phần luôn chạy.
        reuse = [part for part in ("example", "postgres") if part in parts]
        if cache_changed and "example" in reuse:
            reuse.remove("example")
        # Độ phủ API đo từ chính các shard SQLite.
        if "sqlite" in parts and coverage:
            reuse.append("sqlite")
        return True, sorted(reuse)
    return True, []


def main() -> int:
    event, ref = os.environ["GITHUB_EVENT_NAME"], os.environ["GITHUB_REF"]
    gate, reuse, parts = True, [], {}
    # Chạy lại (Re-run) là để kiểm lại thật: không dùng lại gì.
    again = os.environ.get("GITHUB_RUN_ATTEMPT", "1") != "1"
    if event == "push" and not again and os.environ.get("CI_REUSE") != "off":
        try:
            head = git("rev-parse", "HEAD")
            on_main = head in git("rev-list", "--first-parent", "origin/main").split()
            parts = evidence(os.environ["GITHUB_REPOSITORY"], head, on_main, os.environ["GITHUB_RUN_ID"])
            coverage_gate = os.environ.get("API_COVERAGE_GATE") == "true"
            gate, reuse = decide(event, ref, set(parts), coverage_gate, "example" in parts and example_cache_changed(head))
        except (subprocess.SubprocessError, OSError, ValueError, KeyError, TypeError) as error:
            detail = (getattr(error, "stderr", None) or str(error)).strip().replace("\n", " ")
            print(f"::warning title=CI reuse::could not look for earlier results, running everything: {detail}", file=sys.stderr)
            gate, reuse = True, []
    if not gate or reuse:
        what = ", ".join(reuse) if gate else "the whole gate"
        links = [f"{part}: {link}" for part, link in sorted(parts.items())]
        print(f"::notice title=Already green on this tree::not run again: {what}. Evidence: {'; '.join(links)}", file=sys.stderr)
        if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(summary, "a", encoding="utf-8") as handle:
                handle.write(f"Already green on this exact tree, not run again: **{what}**.\n\n")
                handle.writelines(f"- {link}\n" for link in links)
    print(f"gate={str(gate).lower()}")
    print(f"reuse={','.join(reuse)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
