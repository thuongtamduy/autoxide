#!/usr/bin/env bash
# In `true` khi lần chạy CI này phải chạy ĐỦ mọi job (mức 3), `false` khi là bản nhanh (mức 1 và 2).
# Dùng chung cho job `plan` của ci.yml và job `external module example` của gate.yml.
#
#   scripts/ci-full-run.sh <event> <ref>     vd: scripts/ci-full-run.sh push refs/heads/develop
#
# Bản nhanh (chủ dự án, 10/12/2026): mọi pull request (kể cả PR lô và PR phát hành — release.yml chạy gate đầy đủ
# riêng) và push `develop`. Còn lại chạy đủ: push `main` (bản phát hành dùng lại CI xanh của commit trên `main`),
# lịch hằng đêm, tag, chạy tay. Bản nhanh bỏ các job chỉ cần trước phát hành: dựng image, ví dụ module ngoài, test
# nâng cấp, MCP OAuth, chữ ký phần ổn định, MSRV.
#
# Việc "chạy đủ MỌI JOB" tách khỏi việc "chạy trên những database nào": quyết định đó nằm ở ci.yml / gate.yml.
set -euo pipefail

event="${1:?usage: scripts/ci-full-run.sh <event> <ref>}"
ref="${2:-}"

if [ "$event" = pull_request ] || { [ "$event" = push ] && [ "$ref" = refs/heads/develop ]; }; then
  echo false
else
  echo true
fi
