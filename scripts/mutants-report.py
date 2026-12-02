#!/usr/bin/env python3
"""Gộp kết quả mutation testing của các shard và so với ngưỡng (71-G9).

    scripts/mutants-report.py <thư mục chứa các mutants-<nhóm>-<k> đã tải về> [docs/quality/mutation.json] [--only <nhóm>]

Mỗi thư mục con là một artifact `mutants.out` của một shard (có `outcomes.json`). Chỉ dùng thư viện chuẩn.
Ghi báo cáo Markdown ra stdout (và vào $GITHUB_STEP_SUMMARY nếu có). Thoát mã 1 khi: một nhóm thiếu shard
(job bị huỷ / quá giờ, kết quả dở dang — không được tính là đạt), hoặc số mutant sống vượt ngưỡng `baseline`. Ngưỡng `null`
(chưa đo) không làm đỏ, nhưng in số đo để điền vào file cấu hình.

`--only <nhóm>` (lần chạy tay một nhóm, input `unit` của workflow): chỉ phán nhóm đó; nhóm khác không chạy nên
không bị báo THIẾU SHARD (hiện "không chạy"). Tên nhóm không có trong cấu hình thì thoát mã 2.
Test: scripts/test-mutants-report.py.
"""
import json
import os
import sys
from pathlib import Path


def main(argv: list[str]) -> int:
    args = list(argv)
    only = None
    if "--only" in args:
        at = args.index("--only")
        if at + 1 >= len(args):
            print("--only needs a unit name", file=sys.stderr)
            return 2
        only = args[at + 1] or None
        del args[at:at + 2]
    results_dir = Path(args[0])
    config_path = Path(args[1] if len(args) > 1 else "docs/quality/mutation.json")
    config = json.loads(config_path.read_text())
    if only is not None and only not in {unit["name"] for unit in config["units"]}:
        print(f"unit `{only}` is not in {config_path}", file=sys.stderr)
        return 2
    totals = {}
    for unit in config["units"]:
        totals[unit["name"]] = {
            "shards": set(),
            "incomplete": [],
            "missed": [],
            "caught": 0,
            "timeout": 0,
            "unviable": 0,
        }
    for outcomes_file in sorted(results_dir.glob("**/outcomes.json")):
        # Tên thư mục artifact: mutants-<nhóm>-<k>
        parts = outcomes_file.relative_to(results_dir).parts
        label = next((p for p in parts if p.startswith("mutants-")), None)
        if label is None:
            continue
        unit, _, shard = label.removeprefix("mutants-").rpartition("-")
        if unit not in totals:
            continue
        # Shard bị huỷ / quá giờ vẫn upload được `mutants.out` dở dang: `outcomes.json` chỉ có phần đã chạy xong, đếm
        # nó là báo xanh sai. Shard chỉ được tính khi số kết quả (không kể baseline) bằng số mutant của shard đó.
        try:
            outcomes = json.loads(outcomes_file.read_text())["outcomes"]
            expected = len(json.loads((outcomes_file.parent / "mutants.json").read_text()))
        except (OSError, ValueError, KeyError):
            totals[unit]["incomplete"].append(f"{shard} (không đọc được kết quả)")
            continue
        results = [outcome for outcome in outcomes if outcome["scenario"] != "Baseline"]
        if len(results) != expected:
            totals[unit]["incomplete"].append(f"{shard} ({len(results)}/{expected} mutant)")
            continue
        totals[unit]["shards"].add(shard)
        for outcome in results:
            summary = outcome["summary"]
            name = outcome["scenario"]["Mutant"]["name"]
            if summary == "MissedMutant":
                totals[unit]["missed"].append(name)
            elif summary == "CaughtMutant":
                totals[unit]["caught"] += 1
            elif summary == "Timeout":
                totals[unit]["timeout"] += 1
            elif summary == "Unviable":
                totals[unit]["unviable"] += 1

    failed = False
    lines = ["## Mutation testing", "", "| Nhóm | Bị bắt | Sống | Quá giờ | Không biên dịch | Ngưỡng sống | Kết luận |",
             "| ---- | -----: | ---: | ------: | --------------: | ----------: | -------- |"]
    measured = {}
    for unit in config["units"]:
        name = unit["name"]
        data = totals[name]
        missed = len(data["missed"])
        measured[name] = missed
        limit = config["baseline"].get(name)
        if only is not None and name != only:
            # Lần chạy tay một nhóm: nhóm khác không chạy, không phán.
            del measured[name]
            shown = "—" if limit is None else str(limit)
            lines.append(f"| {name} | — | — | — | — | {shown} | không chạy |")
            continue
        if len(data["shards"]) < unit["shards"]:
            verdict = f"THIẾU SHARD ({len(data['shards'])}/{unit['shards']} đủ kết quả)"
            if data["incomplete"]:
                verdict += "; dở dang: " + ", ".join(sorted(data["incomplete"]))
            failed = True
        elif limit is None:
            verdict = "chưa có ngưỡng"
        elif missed > limit:
            verdict = f"TỆ ĐI (+{missed - limit})"
            failed = True
        elif missed < limit:
            verdict = "tốt lên: hạ ngưỡng"
        else:
            verdict = "đạt"
        shown = "—" if limit is None else str(limit)
        lines.append(f"| {name} | {data['caught']} | {missed} | {data['timeout']} | {data['unviable']} | {shown} | {verdict} |")

    lines += ["", "Số mutant sống đo được (dán vào `baseline` của `docs/quality/mutation.json` nếu thấp hơn ngưỡng hiện có):",
              "", "```json", json.dumps(measured, indent=2), "```", ""]
    for unit in config["units"]:
        missed = totals[unit["name"]]["missed"]
        if missed:
            lines += [f"<details><summary>Mutant sống: {unit['name']} ({len(missed)})</summary>", ""]
            lines += [f"- `{name}`" for name in sorted(missed)]
            lines += ["", "</details>", ""]
    report = "\n".join(lines)
    print(report)
    summary_path = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary_path:
        with open(summary_path, "a", encoding="utf-8") as handle:
            handle.write(report + "\n")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
