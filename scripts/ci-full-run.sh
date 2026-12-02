#!/usr/bin/env bash
# In `true` khi lần chạy CI này phải chạy ĐỦ mọi job, `false` khi là pull request thường chạy bản nhanh
# (D-20261202-ci-fast-pr). Dùng chung cho job `plan` của ci.yml và các job nặng của gate.yml.
#
#   scripts/ci-full-run.sh <event> <mốc của PR: sha hay ref> [nhãn PR, cách nhau bằng dấu phẩy]
#
# Chạy đủ khi: không phải pull request (push `main`, chạy tay, tag — bản phát hành dùng lại CI xanh của commit trên
# `main`, D-20261121-auto-release); PR phát hành (đổi `version` của `[workspace.package]` trong Cargo.toml gốc); hay PR
# mang nhãn `full-ci` (người hay agent muốn kiểm đủ trước khi merge). Còn lại là PR thường: bỏ các job chỉ cần trước phát
# hành — push `main` vẫn chạy chúng ngay sau khi merge.
set -euo pipefail

event="${1:?usage: scripts/ci-full-run.sh <event> <base> [labels]}"
base="${2:-}"
labels="${3:-}"

if [ "$event" != pull_request ]; then
  echo true
  exit 0
fi
case ",$labels," in *,full-ci,*)
  echo true
  exit 0
  ;;
esac
version() { sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' | head -n 1; }
# Không đọc được mốc (vd clone nông) thì chạy đủ: sai về phía an toàn.
before="$(git show "$base:Cargo.toml" 2>/dev/null | version)" || before=""
after="$(version <Cargo.toml)"
if [ -z "$before" ] || [ "$before" != "$after" ]; then
  echo true
else
  echo false
fi
