#!/usr/bin/env bash
# Sinh bộ dữ liệu cỡ thật cho bài đo. CHỈ dùng cho database đo, không bao giờ cho
# dữ liệu thật: các lệnh từ chối chạy khi khách đã có dữ liệu.
#
#   scripts/bench-seed.sh small     # 50 người dùng, ~1 000 dòng mỗi bảng lớn
#   scripts/bench-seed.sh full      # 5 000 người dùng, ~100 000 dòng mỗi bảng lớn
#   scripts/bench-seed.sh large     # 100 000 người dùng, 1–2 triệu dòng ở các bảng lớn, thêm khách hàng xóm
#
# Mỗi module gieo bảng của chính nó (`autoxide task <module>.bench_seed`), theo lô, cùng cách trên SQLite và
# PostgreSQL. Số dòng của từng bảng ghi trong docs/BENCHMARKS.md (mục "Datasets").
#
# Chạy trong thư mục làm việc của máy chủ đo, với cùng biến môi trường (DATABASE_URL, nơi lưu
# file…) như `autoxide serve`; database đã migrate (`autoxide migrate up`). ID các bản ghi ghi vào
# `bench-ids.json` của thư mục hiện tại.
#
# Biến (không bắt buộc): BENCH_BINARY (binary đã build với `--features bench-seed`; không đặt thì
# build), BENCH_TENANT (slug khách đo, mặc định `default`), BENCH_SCALE (phần trăm số dòng, mặc định 100: CI
# chạy `large` ở cỡ nhỏ hơn cho vừa đĩa và thời gian của runner), BENCH_NEIGHBOURS (số khách hàng xóm của `large`,
# mặc định 3; mỗi khách 1/4 số dòng của khách đo — cần AUTOXIDE_TENANCY_MODE=multi, không thì bỏ qua).

set -euo pipefail

SIZE="${1:-small}"
# Số dòng của khách đo: người dùng, đơn vị tổ chức, audit, hộp thư, lần gửi webhook, idempotency key, file, thư,
# lần đồng ý, đơn vị hành chính. Module mẫu `notes` không có trong binary: `cargo bench -p autoxide-notes` tự gieo.
case "$SIZE" in
  small) counts=(50 100 1000 1000 1000 1000 500 1000 1000 1000) ;;
  full) counts=(5000 1000 100000 100000 100000 100000 50000 100000 100000 10000) ;;
  large) counts=(100000 10000 2000000 1000000 1000000 1000000 500000 1000000 1000000 100000) ;;
  *) echo "bench-seed: size must be 'small', 'full' or 'large', not '$SIZE'" >&2; exit 64 ;;
esac
SCALE="${BENCH_SCALE:-100}"
NEIGHBOURS=0
if [ "$SIZE" = large ]; then
  NEIGHBOURS="${BENCH_NEIGHBOURS:-3}"
  if [ "$NEIGHBOURS" -gt 0 ] && [ "${AUTOXIDE_TENANCY_MODE:-single}" != multi ]; then
    echo "bench-seed: no neighbour tenants (AUTOXIDE_TENANCY_MODE is not 'multi')" >&2
    NEIGHBOURS=0
  fi
fi

if [ -n "${BENCH_BINARY:-}" ]; then
  BINARY="$BENCH_BINARY"
else
  ROOT="$(cd "$(dirname "$0")/.." && pwd)"
  cargo build --release --locked -q -p autoxide --features bench-seed --manifest-path "$ROOT/Cargo.toml"
  BINARY="$ROOT/target/release/autoxide"
fi

# seed <khách> <file ID> <phần (1 = cả, 4 = một phần tư)>
seed_tenant() {
  local tenant="$1" ids="$2" part="$3" i=0 task count started
  rm -f "$ids"
  for task in auth organizations audit notifications webhooks idempotency files mail privacy address; do
    count=$(( counts[i] * SCALE / 100 / part ))
    i=$((i + 1))
    [ "$count" -lt 1 ] && count=1
    # Bảng đơn vị hành chính dùng chung mọi khách (không có tenant_id): gieo một lần.
    [ "$task" = address ] && [ "$part" -ne 1 ] && continue
    started=$(date +%s)
    # Lệnh in cảnh báo cấu hình (chưa đặt SMTP…) ra stderr: giữ vào file, chỉ in khi lệnh hỏng.
    if ! "$BINARY" task "$task.bench_seed" confirm=yes-this-is-a-benchmark-database "ids=$ids" "tenant=$tenant" \
      "count=$count" 2>bench-seed.err; then
      echo "bench-seed: $task.bench_seed failed for tenant $tenant:" >&2
      tail -20 bench-seed.err >&2
      exit 1
    fi
    echo "  ($tenant $task: $(( $(date +%s) - started )) s)"
  done
}

started_all=$(date +%s)
seed_tenant "${BENCH_TENANT:-default}" "$PWD/bench-ids.json" 1
for n in $(seq 1 "$NEIGHBOURS"); do
  "$BINARY" tenant create --slug "bench-n$n" --name "Neighbour $n" >/dev/null 2>bench-seed.err \
    || { echo "bench-seed: cannot create tenant bench-n$n:" >&2; tail -20 bench-seed.err >&2; exit 1; }
  seed_tenant "bench-n$n" "$PWD/bench-ids-n$n.json" 4
done

# Thống kê cho bộ lập kế hoạch: PostgreSQL chỉ có sau autovacuum (vài phút sau một đợt ghi lớn); đo ngay khi chưa có thì
# kế hoạch sai (đo trên CI: lọc `content_type` của `GET /files` p95 465 ms thay vì ~35 ms). SQLite: máy chủ chạy
# `PRAGMA optimize` lúc mở.
case "${DATABASE_URL:-}" in
  postgres*) psql "$DATABASE_URL" -qc 'ANALYZE' ;;
esac

# Dung lượng database sau khi gieo (SQLite: file chính + WAL).
size="?"
case "${DATABASE_URL:-}" in
  postgres*) size="$(psql "$DATABASE_URL" -tAc 'select pg_size_pretty(pg_database_size(current_database()))' 2>/dev/null || echo '?')" ;;
  sqlite:*)
    file="${DATABASE_URL#sqlite://}"
    file="${file%%\?*}"
    size="$(du -ch "$file"* 2>/dev/null | tail -1 | cut -f1)"
    ;;
esac
echo "bench-seed $SIZE (scale $SCALE%, $NEIGHBOURS neighbours): $(( $(date +%s) - started_all )) s, database $size"
