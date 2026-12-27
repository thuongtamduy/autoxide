#!/usr/bin/env bash
# Chạy test như thể máy đang ở một mốc giờ khác (UTC), để tìm test chỉ xanh vào giờ này, ngày này, năm này:
#
#   scripts/test-at.sh "2027-12-31 23:59:30" --workspace --no-fail-fast
#
# Phần sau mốc giờ là tham số của `cargo nextest run`. Cần libfaketime (`apt-get install libfaketime`; chỗ khác thì
# chỉ file .so qua FAKETIME_LIB). Mỗi bài test là một tiến trình bắt đầu đúng ở mốc đó.
#
# Vì sao dời giờ của cả tiến trình mà không chỉ đồng hồ của testkit: giờ SQLite tự lấy và giờ nằm trong UUIDv7 phải đi
# cùng, không thì hàng chục bài đỏ chỉ vì hai đồng hồ lệch nhau. Cũng vì thế chỉ chạy SQLite: giờ của máy chủ
# PostgreSQL không dời theo.
set -euo pipefail

if [ "${1:-}" = "--inside" ]; then
    # Cargo gọi lại script này để chạy từng chương trình test. Đồng hồ đơn điệu giữ nguyên: chỉ ngày giờ dời, thời gian
    # chờ (timeout, sleep) vẫn thật.
    shift
    export LD_PRELOAD="$FAKETIME_LIB" FAKETIME="@$TEST_AT" FAKETIME_DONT_FAKE_MONOTONIC=1 TZ=UTC
    # rustc treo ngay lúc khởi động khi bị nạp libfaketime: bài test nào dựng crate thì rustc chạy ngoài giờ giả.
    RUSTC_WRAPPER="$(dirname "$0")/test-at-rustc.sh"
    export RUSTC_WRAPPER
    exec "$@"
fi

if [ $# -lt 2 ]; then
    echo "usage: scripts/test-at.sh \"YYYY-MM-DD HH:MM:SS\" <cargo nextest run arguments>" >&2
    exit 2
fi
export TEST_AT="$1"
shift
if [ -z "${FAKETIME_LIB:-}" ]; then
    FAKETIME_LIB="$(ls /usr/lib/*/faketime/libfaketimeMT.so.1 2>/dev/null | head -n 1 || true)"
fi
if [ ! -f "$FAKETIME_LIB" ]; then
    echo "libfaketime not found: install it (apt-get install libfaketime) or set FAKETIME_LIB" >&2
    exit 1
fi
export FAKETIME_LIB
unset TEST_DATABASE_URL
host="$(rustc -vV | sed -n 's/^host: //p' | tr 'a-z-' 'A-Z_')"
export "CARGO_TARGET_${host}_RUNNER=$(realpath "$0") --inside"
# Testkit dọn file bị bỏ lại theo tuổi, mà dấu giờ của file luôn là giờ thật: giờ bị dời thì nó xoá nhầm file đang dùng.
# Nên lượt này không dọn, và có thư mục tạm riêng để xoá cả khi xong.
export TEST_KEEP_LEFTOVERS=1
TMPDIR="$(mktemp -d)"
export TMPDIR
trap 'rm -rf "$TMPDIR"' EXIT
cargo nextest run "$@"
