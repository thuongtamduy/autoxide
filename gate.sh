#!/usr/bin/env bash
# Gate của Autoxide: định nghĩa "xong". Hai mức:
#
#   ./gate.sh --quick   gate nhanh, trước mỗi commit lúc đang làm một bước: như dưới đây
#                       nhưng chỉ chạy test của crate bị sửa (kể từ lần gate nhanh xanh gần
#                       nhất, chưa có thì so với origin/main) và crate phụ thuộc vào chúng, chỉ
#                       trên SQLite, không cần Docker. Test chạy bằng nextest khi có (từ 0.9.85; cài mà cũ
#                       hơn thì đỏ), không thì bộ chạy `cargo xtask`.
#   ./gate.sh           gate đầy đủ, cả hai database. CI chạy nó theo từng phần; trên máy, trước khi phát hành, chỉ
#                       chạy `--only lint` và `--only sqlite` (skill `ship`).
#   ./gate.sh --pr      gate của pull request trên CI: như gate đầy đủ nhưng chỉ chạy test
#                       của crate bị sửa so với GATE_BASE (mặc định origin/main) và crate phụ thuộc
#                       vào chúng, trên cả SQLite và Postgres, không chạy doc-test. Push lên main
#                       vẫn chạy gate đầy đủ.
#
#   --only lint|sqlite|postgres   đi kèm gate đầy đủ hoặc `--pr`: chỉ chạy một phần, để CI chạy ba
#                       phần trên ba máy cùng lúc. Ba phần cộng lại đúng bằng
#                       gate không có cờ này:
#                         lint      bước 1–6 (fmt, clippy, xtask check, api-diff, sdk --check, deny,
#                                   gitleaks);
#                         sqlite    bước 7 (kèm doc-test ở gate đầy đủ);
#                         postgres  bước 8.
#                       Không có `--only` thì chạy cả ba, như cũ.
#   --only example      module ở repo riêng: `examples/external-module/check.sh` — workspace
#                       Cargo riêng gồm một module và binary ghép nó với module chính thức; fmt, clippy, test trên
#                       SQLite và (khi có GATE_POSTGRES_URL) Postgres — cộng `cargo autoxide check` trên module
#                       đó; rồi sinh repo bằng `cargo autoxide new` vào thư mục tạm, `cargo autoxide check` và lint +
#                       test nó trên SQLite. CI chạy job riêng song song. Gate đầy đủ không có `--only` cũng chạy phần này; gate
#                       nhanh chỉ chạy khi `examples/`, `crates/cli` hay `xtask/src/scaffold.rs` đổi so với origin/main (nó build
#                       lại cả core ở workspace riêng).
#   --only build        đi kèm gate đầy đủ hoặc `--pr`: build mọi chương trình test MỘT lần thành archive
#                       của nextest ở GATE_ARCHIVE_DIR, kèm file `filter`
#                       (filterset chọn test: `all()` ở gate đầy đủ, crate bị ảnh hưởng ở `--pr`; `--pr` ghi thêm
#                       `tests.json` — các test được chọn — để CI chọn số máy chạy test). Gate đầy
#                       đủ chạy luôn doc-test ở đây (chúng cần trình biên dịch). Không chạy test nào khác.
#   --archive DIR       đi kèm `--only sqlite|postgres`: chạy test từ archive trong DIR (do `--only build`
#                       làm, có thể ở máy khác) bằng nextest thay vì build rồi chạy bằng `cargo xtask`;
#                       không biên dịch gì. `lint` + `build` + `sqlite --archive` + `postgres --archive`
#                       cộng lại đúng bằng gate không có cờ. Trên Postgres tối đa 16 test chạy cùng lúc,
#                       như `cargo xtask test-all`.
#   --shard k/n         đi kèm gate đầy đủ hoặc `--pr`: bước test (7, 8) chỉ chạy phần thứ k trong n
#                       phần của mọi test (`cargo xtask … --shard`); n phần cộng lại đúng bằng mọi
#                       test, doc-test chạy ở phần 1. CI chạy mỗi phần trên một máy.
#
# CI trên GitHub (.github/workflows/ci.yml): pull request chạy `--pr`; push develop (chỉ SQLite), push main và mỗi đêm
# chạy gate đầy đủ, mỗi lần tách thành nhiều job: `--only lint`, `--only build` (archive test), rồi
# `--only sqlite|postgres --archive … --shard k/n` chạy song song;
# gate trên máy vẫn là định nghĩa "xong", CI là lưới thứ hai.
#
# Thay đổi không chạm Rust: `scripts/rust-changed.sh` in `false` khi mọi file đã đổi nằm
# trong danh sách cho phép `scripts/rust-free-paths.txt` (tài liệu, SDK TypeScript, changelog, quyết định…). Khi đó
# `--pr` và `--quick` bỏ clippy (bước 2) — kết quả của nó không thể khác ở base. `--quick` bỏ thêm fmt, api-diff và
# cargo deny (đầu vào của chúng không bao giờ nằm trong danh sách: luật `rust-free-paths` của `cargo xtask check`) và
# in danh sách bước đã bỏ; vẫn chạy `cargo xtask check`, SDK, gitleaks (và test-affected khi GATE_LOCAL=on). Mốc của
# `--quick`: origin/develop (xem BASE_REF), của `--pr`: origin/main. File nào Rust đọc lúc chạy thì không bao giờ nằm
# trong danh sách: luật kiểm bằng bảng `READERS` (xtask/src/affected/readers.rs) và dò `include_str!`. Trên CI,
# pull request như vậy còn bỏ phần nặng của job `build tests`, các shard test và `external module example` (gate.yml);
# job vẫn báo xong cùng tên. Gate đầy đủ (push lên main, tag, chạy tay) không bao giờ bỏ.
#
# Cả hai chạy ở mức ưu tiên CPU thấp (`renice`) để máy vẫn dùng được trong lúc build.
#
# Theo thứ tự (dừng ở bước đỏ đầu tiên). Số là nhóm; thứ tự chạy thật: các kiểm rẻ 1, 3 (ranh giới) và SDK của 4 chạy ĐẦU
# TIÊN (fail nhanh), rồi ví dụ module khi cần, rồi clippy, kiểm file sinh (`cargo xtask regen --check`), api-diff, 5, 6, 7, 8.
#   1. định dạng            cargo fmt --check
#   2. lint                 cargo clippy, cảnh báo tính là lỗi (`--pr`/`--quick` bỏ khi thay đổi không chạm Rust);
#                           thêm kernel dựng không feature (chỉ chặn `unused_imports`);
#                           thêm clippy riêng binary `-p autoxide` (không bật feature `testing` của kernel; gate nhanh:
#                           bỏ khi bản dựng binary không thấy token nào đổi — `cargo xtask release-clippy
#                           --needed-since`), và (gate đầy đủ) `cargo check --lib` mọi module một mình
#                           (không `testing`, không `host`);
#                           rustdoc của các crate trên website tài liệu, link hỏng là lỗi (đo trên máy 4 nhân: ~12 giây
#                           vì dùng lại metadata của clippy; phải tự check lại từng crate thì hơn 2 phút)
#   3. ranh giới workspace  cargo xtask check
#      chữ ký ổn định       cargo xtask stable-signatures: phần ổn định (`xtask/stable-surface.txt`) của kernel / testkit /
#                           `autoxide` / `autoxide-files` / `autoxide-notifications` / `autoxide-address` không lộ kiểu thử nghiệm (`unstable::`) hay kiểu của thư viện
#                           bọc, và không có mục `pub` mới ngoài danh sách, không nhắc tới module khác; chạy nền song song với
#                           clippy, kết quả in sau clippy; khi có Rust đổi (gate nhanh: bỏ khi chỉ module khác `files` đổi, hay khi file `.rs` thường
#                           của kernel / testkit / `autoxide` / host / `files` chỉ đổi thân hàm hay comment — `cargo xtask stable-signatures
#                           --needed-since`); CI: job riêng
#   4. hợp đồng API         cargo xtask api-diff: phá vỡ /api/v1 so với tag phát hành gần nhất — còn 0.x chỉ báo,
#                           từ 1.x tự chặn;
#                           cargo xtask sdk --check: SDK TypeScript và Python khớp docs/openapi.json;
#                           có Node thì `tsc --noEmit` trên SDK và ví dụ của docs/guides (gate nhanh: khi chúng đổi);
#                           có uv thì `mypy --strict` và test của SDK Python (gate nhanh: khi chúng đổi)
#   5. thư viện             cargo deny check (license, lỗ hổng, nguồn)
#   6. secret               gitleaks: toàn bộ lịch sử đi tới được từ HEAD (không quét nhánh khác), thay đổi chưa commit và file mới chưa track
#   7. test trên SQLite
#   8. test trên Postgres   (tự dựng một container Docker dùng xong bỏ)
#   Bước 7 và 8 chạy các file test song song (`cargo xtask test-all`); trên Postgres giới
#   hạn tổng số test chạy cùng lúc để không vượt số kết nối của máy chủ.
#   Bước 7 và 8 chạy thêm test lưu file trên S3: gate dựng một máy chủ S3 giả lập
#   (moto) trong Docker, dùng xong bỏ.
#
# Cần có: toolchain Rust (rustup tự cài đúng bản ghim), cargo-deny, Docker (gitleaks cài
# sẵn trên máy thì dùng nó, không thì chạy image Docker ghim phiên bản).
# Cần mạng ở lần chạy đầu (tải thư viện, image Postgres) và mỗi lần cargo-deny
# cập nhật danh sách lỗ hổng.
#
# Biến môi trường (đều không bắt buộc):
#   GATE_POSTGRES_URL    dùng Postgres có sẵn thay vì dựng container, dạng
#                        postgres://user:password@host:port/postgres — người dùng
#                        phải có quyền CREATE DATABASE. CI dùng biến này.
#   GATE_POSTGRES_IMAGE  image cho container (mặc định là bản Postgres được hỗ
#                        trợ, xem docs/STACK.md).
#   GATE_S3_ENDPOINT     dùng dịch vụ tương thích S3 có sẵn thay vì dựng container,
#                        dạng http://host:port — phải có sẵn bucket `autoxide-test` (hoặc
#                        TEST_S3_BUCKET) và nhận TEST_S3_ACCESS_KEY_ID /
#                        TEST_S3_SECRET_ACCESS_KEY (mặc định `test` / `test`).
#   GATE_S3_IMAGE        image cho container S3 giả lập (mặc định motoserver/moto).
#   GATE_GITLEAKS_IMAGE  image gitleaks khi máy không cài gitleaks (mặc định: dòng `FROM` của
#                        .github/gitleaks/Dockerfile, ghim theo digest, cùng image với CI).
#   GATE_BASE            với --pr: so với ref này để biết crate nào bị sửa (mặc định origin/main); với --pr và
#                        --quick: thay đổi kể từ chỗ rẽ nhánh với ref này có chạm Rust không (bỏ clippy; --quick
#                        mặc định origin/develop, chưa có thì origin/main).
#   GATE_ARCHIVE_DIR     với --only build: thư mục ghi archive test và file filter (mặc định
#                        target/gate-archive).
#   GATE_DEPS_OPT_LEVEL  với --only build: mức tối ưu (0|1|2|3) của THƯ VIỆN NGOÀI trong archive test. Mặc định
#                        `0` trên GitHub Actions (build một lần, chạy một lần: build từ đầu nhanh hơn ~23%), còn lại để nguyên `opt-level = 1` của Cargo.toml
#                        (máy dev chạy test nhiều lần). Rỗng: không đổi.
#   GATE_DEBUG           với --only build: mức debuginfo (0|1|2|line-tables-only…) của code workspace trong archive test.
#                        Mặc định `0` trên GitHub Actions (nhanh hơn, archive nhỏ hơn), còn lại để nguyên `line-tables-only`
#                        của Cargo.toml. Rỗng: không đổi.
#   GATE_LOCAL           `on` (mặc định) | `off` — công tắc của gate nhanh. `off` cùng `--quick`:
#                        chạy fmt, xtask check, SDK, clippy, api-diff, cargo deny, gitleaks rồi báo xanh (như gate
#                        nhanh: thay đổi không chạm Rust thì chỉ xtask check, SDK, gitleaks); KHÔNG kiểm file sinh, không test — CI trên pull request kiểm
#                        phần đó. Clippy giữ lại: vài phút, bắt lỗi biên dịch và lint. Không
#                        ảnh hưởng gate đầy đủ, `--pr` hay `--only`. Giá trị khác `on`/`off` là lỗi.
#   GATE_TARGET_MAX_GB   trần dung lượng của target/ (mặc định 40): vượt thì gate dọn trước khi build
#                        (cache incremental trước, vẫn vượt thì `cargo clean`). 0: không dọn.
#
# RAM: kernel đổi thì đỉnh gần 8 GB cả máy (đo trên máy 4 nhân), vì `stable-signatures` chạy cùng lúc với clippy. Máy
# 8 GB: `CARGO_BUILD_JOBS=2 ./gate.sh --quick` (đo 5,5 GB, chậm hơn). Hết RAM thì clippy hay bước nền chết và gate đỏ ở bước đó.
#
# Gate build không incremental (CARGO_INCREMENTAL=0, như CI): cache incremental chỉ giúp sửa rồi
# build lại một crate trong lúc làm, còn gate build lại nhiều crate và cache đó phình theo mỗi nhánh.
# Lệnh cargo gõ tay ở phiên cloud thì bật (scripts/cloud-setup.sh): hai bản nằm cạnh nhau trong target/, không đè nhau.
#
# Gate đỏ thì sửa code. Không nới gate, không tắt lint, không bỏ qua test
# (CLAUDE.md, mục "Gate").

set -euo pipefail
cd "$(dirname "$0")"

QUICK=0
PR=0
ONLY=""
SHARD=()
ARCHIVE=""
usage() {
  echo "usage: ./gate.sh [--quick | --pr] [--only lint|example|build|sqlite|postgres] [--archive DIR] [--shard k/n]" >&2
  exit 2
}
while [ $# -gt 0 ]; do
  case "$1" in
    --quick) QUICK=1 ;;
    --pr) PR=1 ;;
    --only)
      [ $# -ge 2 ] || usage
      ONLY="$2"
      shift
      ;;
    --archive)
      [ $# -ge 2 ] || usage
      ARCHIVE="$2"
      shift
      ;;
    --shard)
      [ $# -ge 2 ] || usage
      [[ "$2" =~ ^[1-9][0-9]*/[1-9][0-9]*$ ]] || usage
      SHARD=(--shard "$2")
      shift
      ;;
    *) usage ;;
  esac
  shift
done
[ "$QUICK" = 1 ] && [ "$PR" = 1 ] && usage
case "$ONLY" in
  "" | lint | example | build | sqlite | postgres) ;;
  *) usage ;;
esac
# Archive chỉ để chạy test của một database; `build` thì không chia phần.
if [ -n "$ARCHIVE" ]; then
  case "$ONLY" in sqlite | postgres) ;; *) usage ;; esac
fi
[ "$ONLY" = build ] && [ ${#SHARD[@]} -gt 0 ] && usage
# Gate nhanh vốn chỉ có SQLite và đã nhanh: không chia.
[ "$QUICK" = 1 ] && [ -n "$ONLY" ] && usage
[ "$QUICK" = 1 ] && [ ${#SHARD[@]} -gt 0 ] && usage
# Công tắc gate nhanh: `GATE_LOCAL=off ./gate.sh --quick` chỉ chạy các kiểm rẻ.
LIGHT=0
case "${GATE_LOCAL:-on}" in
  on) ;;
  off) [ "$QUICK" = 1 ] && LIGHT=1 ;;
  *) echo "gate: GATE_LOCAL must be 'on' or 'off', got '${GATE_LOCAL}'" >&2; exit 2 ;;
esac
# Phần `part` có được chạy không (không có `--only` thì mọi phần đều chạy).
runs() { [ -z "$ONLY" ] || [ "$ONLY" = "$1" ]; }
# Mốc để biết thay đổi có chạm Rust không (và SDK, ví dụ module ngoài có đổi không): GATE_BASE nếu đặt; `--pr`:
# origin/main; gate nhanh: origin/develop (nhánh việc tách từ đó, CI đã kiểm mỗi lần push), chưa có thì origin/main.
# Trước đây gate nhanh luôn so với origin/main: máy cloud thường chỉ fetch develop (ref không có → coi như chạm Rust),
# và giữa hai lô develop thường đã khác main ở Rust — nên commit chỉ sửa tài liệu vẫn chạy clippy từ đầu (~20 phút).
BASE_REF="${GATE_BASE:-origin/main}"
if [ -z "${GATE_BASE:-}" ] && [ "$QUICK" = 1 ] && git rev-parse --verify --quiet origin/develop >/dev/null; then
  BASE_REF=origin/develop
fi

# Ưu tiên CPU thấp cho cả script và mọi tiến trình con (cargo, rustc, test): việc khác trên máy
# được chạy trước, gate dùng phần CPU còn thừa. Không có `renice` thì chạy bình thường.
renice -n 10 -p $$ >/dev/null 2>&1 || true

POSTGRES_IMAGE="${GATE_POSTGRES_IMAGE:-postgres:19-alpine}"
S3_IMAGE="${GATE_S3_IMAGE:-motoserver/moto:5.2.5}"
# Image gitleaks ghim theo digest ở một chỗ, CI đọc cùng dòng này: máy và CI không lệch phiên bản.
GITLEAKS_IMAGE="${GATE_GITLEAKS_IMAGE:-$(sed -n 's/^FROM //p' .github/gitleaks/Dockerfile)}"
CONTAINER=""
S3_CONTAINER=""

step() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }
fail() {
  printf '\033[31mgate: %s\033[0m\n' "$*" >&2
  exit 1
}

STABLE_PID=""
STABLE_LOG=""

# Mọi tiến trình con cháu của `$1`, mỗi dòng một pid.
descendants() {
  local child
  for child in $(pgrep -P "$1" 2>/dev/null); do
    echo "$child"
    descendants "$child"
  done
}

cleanup() {
  # Tín hiệu tới giữa lúc dọn thì bash chết ngay trong trap, bước nền (nhóm riêng, không nhận Ctrl-C) sẽ sót lại.
  trap '' INT TERM HUP
  local container foreground stable_group=""
  # Chỉ dừng nhóm khi bước nền còn chạy: xong rồi thì số pid có thể đã cấp cho tiến trình khác. Hỏi trước khi dừng gì.
  if [ -n "$STABLE_PID" ] && jobs -pr | grep -qx "$STABLE_PID"; then stable_group="$STABLE_PID"; fi
  # Gate nhận SIGTERM / SIGHUP giữa một bước: bash thoát ngay mà không dừng lệnh đang chạy (Ctrl-C thì terminal gửi cho cả
  # nhóm). Để nguyên thì cargo và rustc chạy tiếp, giữ khoá `target/`. Lúc thoát thường danh sách chỉ có
  # subshell của chính `$(…)` này, đã xong.
  foreground="$(descendants $$ || true)"
  # shellcheck disable=SC2086
  [ -z "$foreground" ] || kill -TERM $foreground 2>/dev/null || true
  # Gate dừng giữa chừng (bước khác đỏ, Ctrl-C): dừng cả nhóm tiến trình của bước chạy nền (xtask, cargo, rustdoc), không
  # để nó giữ khoá `target/rustdoc-json` sau khi gate đã thoát.
  if [ -n "$stable_group" ]; then
    kill -TERM -- "-$stable_group" 2>/dev/null || true
    wait "$stable_group" 2>/dev/null || true
  fi
  [ -z "$STABLE_LOG" ] || rm -f "$STABLE_LOG" || true
  for container in "$CONTAINER" "$S3_CONTAINER"; do
    if [ -n "$container" ]; then
      docker rm --force --volumes "$container" >/dev/null 2>&1 || true
    fi
  done
}
# Chạy cleanup dù gate xanh, đỏ hay bị Ctrl-C.
trap cleanup EXIT
# Bấm Ctrl-C hai lần: lần hai có thể tới trước dòng đầu của cleanup. Bắt SIGINT thì lần hai chỉ xếp hàng; dọn xong gate vẫn
# kết thúc bằng chính SIGINT. SIGTERM / SIGHUP không bắt: bash sẽ chờ lệnh đang chạy (cargo) xong mới chạy trap.
interrupted() {
  cleanup
  trap - EXIT INT
  kill -INT $$
}
trap interrupted INT

require() {
  command -v "$1" >/dev/null 2>&1 || fail "'$1' not found. $2"
}

# Kiểm mọi công cụ cần cho lần chạy này NGAY ĐẦU và báo hết một lần: trước đây thiếu gitleaks/Docker chỉ lộ ra sau
# khi clippy đã chạy xong, và thiếu hai thứ thì phải chạy lại hai lần mới biết.
MISSING=()
need() {
  command -v "$1" >/dev/null 2>&1 || MISSING+=("  - $1: $2")
}
need cargo "install Rust from https://rustup.rs"
if [ "$ONLY" = build ] || [ -n "$ARCHIVE" ]; then
  need cargo-nextest "cargo install cargo-nextest --locked (or a release binary: https://nexte.st)"
fi
if runs lint; then
  need cargo-deny "cargo install cargo-deny --locked (or a release binary: https://github.com/EmbarkStudios/cargo-deny/releases)"
  if ! command -v gitleaks >/dev/null 2>&1; then
    need docker "the secret scan runs gitleaks in Docker; install Docker or gitleaks (https://github.com/gitleaks/gitleaks)"
  fi
fi
if [ ${#MISSING[@]} -gt 0 ]; then
  fail "missing tools for this run:
$(printf '%s\n' "${MISSING[@]}")"
fi

export CARGO_INCREMENTAL=0

# --- test không được ghi file vào cây mã nguồn ---------------------------------------------------------
# Test chạy trong thư mục của crate: đường dẫn tương đối mặc định (thư mục dữ liệu, file mật khẩu tự
# sinh…) rơi vào cây mã nguồn rồi bị commit nhầm. Chụp danh sách file chưa theo dõi (không tính file
# trong .gitignore) trước khi chạy test; trước khi báo xanh, file mới xuất hiện thì đỏ.
untracked() { git ls-files --others --exclude-standard 2>/dev/null | sort; }
UNTRACKED_BEFORE="$(untracked)"
tree_unchanged() {
  local added
  added="$(comm -13 <(printf '%s\n' "$UNTRACKED_BEFORE") <(untracked) | sed '/^$/d')"
  [ -z "$added" ] || fail "the run left new files in the source tree (a test wrote to a relative path; give it a temporary directory):
$added"
}

# --- dọn target/ khi quá trần ---------------------------------------------
# Cargo không bao giờ tự xoá bản build cũ: mỗi nhánh, mỗi Cargo.lock khác nhau để lại một bộ file.
target_gb() { du -s --block-size=1G target 2>/dev/null | cut -f1 || echo 0; }
TARGET_MAX_GB="${GATE_TARGET_MAX_GB:-40}"
if [ "$TARGET_MAX_GB" != 0 ] && [ -d target ] && [ "$(target_gb)" -gt "$TARGET_MAX_GB" ]; then
  step "target/ is over ${TARGET_MAX_GB} GB: removing the incremental cache"
  rm -rf target/*/incremental
  if [ "$(target_gb)" -gt "$TARGET_MAX_GB" ]; then
    step "target/ is still over ${TARGET_MAX_GB} GB: cargo clean (the next build starts from scratch)"
    cargo clean
  fi
fi

# --- Kiểm rẻ chạy ĐẦU TIÊN (fail nhanh) ---------------------------------
# Định dạng, ranh giới workspace và SDK chỉ mất vài giây: lỗi ở đây phải lộ ra ngay, không sau ~10 phút
# clippy / ví dụ module. Thuộc nhóm `lint`; số thứ tự ở chú thích đầu file là nhóm, không phải thứ tự chạy.
# `--pr` / `--quick`: thay đổi không chạm Rust (mọi file nằm trong scripts/rust-free-paths.txt) thì clippy và kiểm file
# sinh cho đúng kết quả như ở base — bỏ, vì trên máy mới nó là cả một lần biên dịch workspace.
tsc_needed() {
  [ "$QUICK" = 1 ] || return 0
  git rev-parse --verify --quiet "$BASE_REF" >/dev/null || return 0
  # Không tìm được điểm rẽ nhánh (clone nông): chạy tsc thay vì lặng lẽ bỏ.
  local base changed
  base="$(git merge-base "$BASE_REF" HEAD 2>/dev/null)" || return 0
  # Gom ra biến rồi mới kiểm: `… | grep -q .` dưới `pipefail` thành sai khi grep thoát sớm và git nhận SIGPIPE.
  changed="$(
    git diff --name-only "$base" -- \
      sdk/typescript docs/openapi.json docs/guides xtask/src/sdk.rs gate.sh
    git status --porcelain -- sdk/typescript docs/openapi.json docs/guides
  )"
  [ -n "$changed" ]
}
# Như `tsc_needed`, cho SDK Python.
python_sdk_needed() {
  [ "$QUICK" = 1 ] || return 0
  git rev-parse --verify --quiet "$BASE_REF" >/dev/null || return 0
  local base changed
  base="$(git merge-base "$BASE_REF" HEAD 2>/dev/null)" || return 0
  changed="$(
    git diff --name-only "$base" -- sdk/python docs/openapi.json xtask/src/sdk.rs 'xtask/src/sdk_python*' gate.sh
    git status --porcelain -- sdk/python docs/openapi.json 'xtask/src/sdk_python*'
  )"
  [ -n "$changed" ]
}
# mypy kiểm SDK Python; cùng bản với job `sdk-python` của .github/workflows/ci.yml.
PYTHON_SDK_MYPY="2.4.1"
TSC=""
MYPY=""
RUST_CHANGED=true
if runs lint && { [ "$QUICK" = 1 ] || [ "$PR" = 1 ]; }; then
  RUST_CHANGED="$(scripts/rust-changed.sh "$BASE_REF")"
fi
CLIPPY="clippy"
[ "$RUST_CHANGED" = true ] || CLIPPY="clippy skipped (no Rust-relevant change)"
# Gate nhanh mà mọi file đã đổi nằm trong scripts/rust-free-paths.txt (tài liệu, changelog, SDK…): bỏ thêm các bước
# không biên dịch nhưng chỉ đọc file Rust / manifest / hợp đồng — fmt, api-diff, cargo deny. Kết quả của chúng không
# thể khác ở mốc: `cargo xtask check` (luật `rust-free-paths`) chặn danh sách chứa đầu vào của ba bước này
# (`SKIPPED_STEP_INPUTS` trong xtask/src/rust_free.rs). Vẫn chạy: `cargo xtask check` (luật tài liệu, changelog, cặp
# tiếng Anh / tiếng Việt, chính danh sách), SDK, gitleaks; gate nhanh `on` còn chạy test-affected (không crate nào
# đổi thì không build gì). `--pr`, gate đầy đủ và CI không đổi.
DOCS_ONLY=0
SKIPPED=()
if [ "$QUICK" = 1 ] && [ "$RUST_CHANGED" = false ]; then
  DOCS_ONLY=1
fi
skip() {
  step "$1: skipped, only files in scripts/rust-free-paths.txt changed since $BASE_REF"
  SKIPPED+=("$1")
}
if runs lint; then
  if [ "$DOCS_ONLY" = 1 ]; then
    skip "format (cargo fmt)"
  else
    step "format (cargo fmt)"
    cargo fmt --all --check
  fi

  step "workspace boundaries (cargo xtask check)"
  cargo xtask check

  # Kiểu TypeScript của SDK sinh từ docs/openapi.json; không cần Node.
  step "TypeScript SDK matches the contract (cargo xtask sdk --check)"
  cargo xtask sdk --check

  # `sdk --check` chỉ so SDK với docs/openapi.json: kiểu SDK sinh ra mà hỏng (hay ví dụ TypeScript trong docs/guides
  # gọi sai SDK) vẫn lọt tới CI. Có Node thì kiểm kiểu như job `sdk` của CI: tách ví dụ của docs/guides rồi
  # `tsc --noEmit`. Gate nhanh chỉ chạy khi SDK, hợp đồng hay hướng dẫn đổi so với origin/main;
  # không có Node thì bỏ và nói rõ (CI vẫn chạy). Bản TypeScript thấp nhất cam kết hỗ trợ chỉ kiểm trên CI (cần tải
  # gói). Xoá ví dụ tách lần trước (ví dụ của khối đã xoá khỏi hướng dẫn không được nằm lại); cài lại node_modules khi
  # package-lock.json đổi so với lần cài (dấu băm ghi trong node_modules).
  if tsc_needed; then
    if command -v npm >/dev/null 2>&1; then
      step "TypeScript SDK and guide examples type-check (tsc --noEmit)"
      rm -rf sdk/typescript/examples/guides
      cargo xtask sdk --extract-examples sdk/typescript/examples/guides
      (
        cd sdk/typescript
        lock_hash="$(git hash-object package-lock.json)"
        if [ ! -d node_modules ] || [ "$(cat node_modules/.autoxide-lock-hash 2>/dev/null)" != "$lock_hash" ]; then
          npm ci --no-audit --no-fund
          printf '%s\n' "$lock_hash" >node_modules/.autoxide-lock-hash
        fi
        npx tsc --noEmit
      )
      TSC=", tsc"
    else
      step "TypeScript SDK and guide examples type-check: skipped, Node.js is not installed (CI runs it)"
    fi
  fi

  # SDK Python: kiểu (`mypy --strict`, Python 3.11) và test của client (`unittest`, thư viện chuẩn), như job `sdk-python`
  # của CI (CI chạy thêm test trên Python 3.11 và 3.14, và dựng wheel). Gate nhanh chỉ chạy khi SDK, hợp đồng hay bộ
  # sinh đổi so với origin/main; không có `uv` thì bỏ và nói rõ (CI vẫn chạy).
  if python_sdk_needed; then
    if command -v uvx >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1; then
      step "Python SDK type-check and tests (mypy --strict, unittest)"
      (
        cd sdk/python
        uvx --quiet "mypy==$PYTHON_SDK_MYPY" --strict
        PYTHONPATH=src python3 -m unittest discover -s tests
      )
      MYPY=", mypy"
    else
      step "Python SDK type-check and tests: skipped, uv is not installed (CI runs it)"
    fi
  fi
fi

# --- Module ở repo riêng: phần riêng (`--only example`) -----------------------------------------------
# `examples/external-module` là workspace Cargo riêng: build lại cả core với bộ
# feature của người ngoài, nên không nằm trong lint hay test của workspace gốc. Thư mục build riêng
# (`examples/external-module/target`) trừ khi CARGO_TARGET_DIR đã đặt.
example_needed() {
  [ "$LIGHT" = 0 ] || return 1
  [ "$QUICK" = 1 ] || return 0
  git rev-parse --verify --quiet "$BASE_REF" >/dev/null || return 0
  git diff --name-only "$(git merge-base "$BASE_REF" HEAD)" -- examples crates/cli xtask/src/scaffold.rs | grep -q .
}
if runs example && example_needed; then
  # Lệnh `cargo autoxide` (crates/cli) dựng một lần; kiểm cả `bookmarks` lẫn khuôn `hello` của `new-module --minimal`.
  step "module outside the repository: rules (cargo autoxide check)"
  # Làm mới lock của ví dụ theo lock của core (như check.sh) trước mọi lệnh `--locked`: lock cũ sau khi nâng thư viện
  # làm bước này đỏ; file bị gitignore nên trên CI chưa có. Lock chép sang chưa có crate `acme-*` của ví dụ: để cargo
  # thêm chúng và bỏ phần thừa (giữ nguyên phiên bản thư viện) trước, nếu không `--locked` từ chối.
  cp Cargo.lock examples/external-module/Cargo.lock
  cargo metadata -q --format-version 1 --manifest-path examples/external-module/Cargo.toml >/dev/null
  cargo build -q -p autoxide-cli
  cargo_autoxide="${CARGO_TARGET_DIR:-$PWD/target}/debug/cargo-autoxide"
  # Luật `mcp-parity` cần máy chủ của ví dụ đã dựng; bỏ qua lặng lẽ (không thấy máy chủ, module chưa đăng ký) là đỏ.
  example_report="$("$cargo_autoxide" check examples/external-module)" || { echo "$example_report"; exit 1; }
  echo "$example_report"
  grep -qF 'mcp-parity: compared REST with MCP for `bookmarks`' <<<"$example_report"
  step "module outside the repository: examples/external-module/check.sh"
  POSTGRES_URL="${GATE_POSTGRES_URL:-}" ./examples/external-module/check.sh
  # Repo `cargo autoxide new` sinh ra (từ khuôn NHÚNG trong binary, không đọc examples/): sinh vào thư mục tạm, trỏ
  # core vào bản checkout này, chạy `cargo autoxide check`, rồi định dạng, lint và test trên SQLite. Dùng chung thư mục
  # build với ví dụ nên chỉ biên dịch lại module đổi tên và binary; Postgres khi có GATE_POSTGRES_URL (CI).
  step "module outside the repository: generated repository (cargo autoxide new)"
  scaffold_dir="$(mktemp -d)"
  example_target="${CARGO_TARGET_DIR:-$PWD/examples/external-module/target}"
  # Cùng hồ sơ build với `check.sh` của ví dụ (trên CI: thư viện không tối ưu), để dùng lại bản đã biên dịch.
  EXAMPLE_PROFILE=()
  if [ -n "${GITHUB_ACTIONS:-}" ]; then
    EXAMPLE_PROFILE=(--config 'profile.dev.package."*".opt-level=0')
  fi
  "$cargo_autoxide" new reading_lists --dir "$scaffold_dir/acme" --core-path . >/dev/null
  # Lock và thư mục build của ví dụ: lệnh kiểm dựng module và máy chủ, dùng lại core đã dựng thay vì dựng lại từ đầu.
  cp Cargo.lock "$scaffold_dir/acme/Cargo.lock"
  cargo metadata -q --format-version 1 --manifest-path "$scaffold_dir/acme/Cargo.toml" >/dev/null
  CARGO_TARGET_DIR="$example_target" "$cargo_autoxide" check "$scaffold_dir/acme"
  (
    cd "$scaffold_dir/acme"
    export CARGO_TARGET_DIR="$example_target"
    cargo fmt --check -p acme-reading_lists -p acme-server
    cargo clippy --workspace --all-targets ${EXAMPLE_PROFILE[@]+"${EXAMPLE_PROFILE[@]}"} -- -D warnings
    env -u TEST_DATABASE_URL cargo test --workspace ${EXAMPLE_PROFILE[@]+"${EXAMPLE_PROFILE[@]}"}
    # Luật số một cho repo người dùng nhận: chạy lại cùng chương trình test (đã biên dịch) trên Postgres khi có.
    if [ -n "${GATE_POSTGRES_URL:-}" ]; then
      TEST_DATABASE_URL="$GATE_POSTGRES_URL" cargo test --workspace ${EXAMPLE_PROFILE[@]+"${EXAMPLE_PROFILE[@]}"} -- --test-threads=4
    fi
  )
  rm -rf "$scaffold_dir"
fi
if [ "$ONLY" = example ]; then
  printf '\n\033[32mgate --only example: green — module outside the repository\033[0m\n'
  exit 0
fi

if runs lint; then

# --- Phần còn lại của lint: lâu hơn (biên dịch) hoặc cần mạng ---------------------------------------------

# Chữ ký và phạm vi của phần ổn định trong kernel, testkit, `autoxide`, `autoxide-files`, `autoxide-notifications` và `autoxide-address`: dựng rustdoc JSON với feature mặc
# định ở target dir riêng (lần đầu ~2 phút, sau đó chỉ dựng lại khi kernel/testkit đổi). Trên CI là job riêng
# `stable-signatures` (ci.yml), không nằm trong job lint.
# Gate nhanh: bỏ khi thay đổi không thể đổi kết quả, xtask quyết và in lý do (`--needed-since`,
# xtask/src/stable_signatures/modules.rs): chỉ chạm module khác `files` (hay crate ngoài cây phụ thuộc của kernel /
# testkit / `autoxide` / `files` / xtask) — phần ổn định không bao giờ nhắc tới module khác (luật trong chính bước này);
# hay file `.rs` thường (không phải lib.rs / mod.rs / main.rs / build.rs) của kernel / testkit / `autoxide` / host /
# `files` chỉ đổi thân hàm hay
# comment — so "khung" (mọi token trừ comment và thân hàm) ở mốc và hiện tại, xtask/src/stable_signatures/skeleton.rs.
# Không chắc (file mới / xoá, Cargo.toml, proc-macro, xtask, `impl` trong thân hàm…) thì chạy. Gate đầy đủ, `--pr` và
# CI vẫn luôn chạy.
#
# Chạy NỀN, song song với clippy và bước link tài liệu: nó có target dir riêng nên không tranh khoá với chúng, và cả hai bên
# phần lớn thời gian chỉ dùng một nhân (kernel là một crate lớn, rustc phân tích nó gần như tuần tự). Output giữ trong file
# tạm, in ra ở `stable_signatures_finish` (trước bước kiểm file sinh), nên lỗi clippy vẫn hiện trước; đỏ thì gate đỏ ở đó.
# Gọi thẳng binary, không qua `cargo xtask`: `cargo run` phải chờ khoá `target/` mà clippy đang giữ. Đường dẫn hỏi cargo,
# không đoán `target/debug/xtask`: thư mục build đổi được bằng cấu hình cargo của máy, khi đó file ở chỗ đoán là bản cũ
# còn sót và gate sẽ kiểm bằng luật cũ.
stable_signatures_start() {
  local xtask
  xtask="$(cargo build --quiet --package xtask --message-format=json-render-diagnostics |
    sed -n 's/.*"executable":"\([^"]*\)".*/\1/p')" || fail "cargo build -p xtask failed (see above)"
  [ -x "$xtask" ] || fail "cargo build -p xtask did not report an executable"
  STABLE_LOG="$(mktemp)"
  # `set -m`: tiến trình nền có nhóm riêng, để `cleanup` dừng được cả cây con của nó.
  set -m
  "$xtask" stable-signatures >"$STABLE_LOG" 2>&1 </dev/null &
  STABLE_PID=$!
  set +m
}
stable_signatures_finish() {
  [ -n "$STABLE_PID" ] || return 0
  step "stable API signatures (cargo xtask stable-signatures, started with clippy)"
  local status=0
  wait "$STABLE_PID" || status=$?
  STABLE_PID=""
  cat "$STABLE_LOG"
  [ "$status" -eq 0 ] || fail "cargo xtask stable-signatures failed (exit $status, see above)"
}
if [ "$RUST_CHANGED" = true ] && [ -z "${GITHUB_ACTIONS:-}" ]; then
  if [ "$QUICK" = 1 ] && [ "$(cargo xtask stable-signatures --needed-since "$BASE_REF")" = false ]; then
    step "stable API signatures (cargo xtask stable-signatures): skipped, its result cannot differ from $BASE_REF (reason above)"
    SKIPPED+=("stable API signatures (cargo xtask stable-signatures): no change to what it reads (reason above)")
  else
    step "stable API signatures (cargo xtask stable-signatures): running in the background, result below"
    stable_signatures_start
  fi
fi

if [ "$RUST_CHANGED" = true ]; then
  step "lint (cargo clippy)"
  CLIPPY_FLAGS=(-D warnings)
  cargo clippy --workspace --all-targets --locked -- "${CLIPPY_FLAGS[@]}"
  # Kernel dựng không feature: clippy cả workspace luôn gộp `unstable` / `host` (testkit, module, binary) nên không
  # thấy `pub use` chỉ dành cho một hạng. Chỉ chặn `unused_imports`: bản dựng này có hàng trăm cảnh báo dead code đúng
  # bản chất (phần chỉ hạng thử nghiệm / nội bộ gọi tới), nên không dùng được `-D warnings`.
  step "lint (kernel without features: no unused imports)"
  cargo rustc -p autoxide-kernel --lib --locked --profile check --no-default-features -- -A warnings -D unused_imports
  # Clippy `--workspace` luôn bật feature `testing` của kernel (testkit là thành viên workspace và khai nó), nên
  # code của binary hay module gọi API chỉ có khi `testing` vẫn qua bước trên. Dựng riêng binary như khi phát hành
  # (không dev-dependency, không `--all-targets`) để `testing` tắt thật.
  # Gate nhanh: bỏ khi bản dựng binary không thấy token nào đổi so với mốc (chỉ comment / khoảng trắng, mã trong `cfg` sai
  # ở bản binary như `cfg(test)` hay `feature = "testing"`, file không vào bản binary) — kết quả của nó khi đó như ở mốc
  # (`cargo xtask release-clippy --needed-since`, lý lẽ ở xtask/src/release_clippy.rs). Không chắc thì chạy; gate đầy
  # đủ, `--pr` và CI luôn chạy.
  if [ "$QUICK" = 1 ] && [ "$(cargo xtask release-clippy --needed-since "$BASE_REF")" = false ]; then
    step "lint (cargo clippy -p autoxide): skipped, the binary build sees the same code as at $BASE_REF (reason above)"
    SKIPPED+=("lint (cargo clippy -p autoxide): no code the binary build compiles changed (reason above)")
  else
    step "lint (cargo clippy -p autoxide, release features: kernel \`testing\` off)"
    cargo clippy -p autoxide --locked -- -D warnings
  fi
  # Bước trên vẫn bật `host` của kernel (binary kéo `autoxide-host`). Mọi module dựng chung một lệnh, không binary, không
  # test kit, không dev-dependency (`cargo check --lib`): feature của kernel chỉ còn phần các module bật (`unstable`),
  # nên module gọi mục chỉ test kit (`testing`) hay binary (`host`) được dùng thì đỏ thật — như `cargo autoxide check`
  # làm với module ở repo khác. Feature `unstable` vẫn gộp giữa các module (luật `unstable-feature` kiểm từng
  # module có khai nó). Gate nhanh bỏ bước này (luật `tenant-context` của `cargo xtask check` báo sớm các lời gọi đó).
  if [ "$QUICK" != 1 ]; then
    step "lint (cargo check --lib of the modules without the binary and test kit: kernel \`testing\` and \`host\` off)"
    MODULE_PACKAGES=()
    for manifest in modules/*/Cargo.toml; do
      MODULE_PACKAGES+=(-p "$(sed -n 's/^name = "\(.*\)"$/\1/p' "$manifest" | head -n 1)")
    done
    cargo check --lib --locked "${MODULE_PACKAGES[@]}"
  fi
  # Link hỏng trong doc của các crate đưa lên website (bộ crate và cờ: một chỗ, scripts/build-docs-site.py). Không có bước
  # này thì chỉ workflow Docs site thấy, sau khi đã gộp.
  # Hai biến dưới là đúng thứ `cargo clippy` đặt cho cargo: nhờ chúng `cargo doc` nhận metadata của kernel và module mà
  # clippy cả workspace vừa dựng, thay vì check lại từng crate (~100 giây khi kernel đổi). rustdoc không đi qua wrapper nên
  # phép kiểm link không đổi. Cargo tự so feature, cờ và mã nguồn: không khớp (clippy đổi cách truyền cờ) thì nó check
  # lại bằng clippy với `-D warnings`: chậm như trước, và chặt hơn chứ không lỏng hơn. Clippy cài tách khỏi toolchain (không qua rustup) thì không đặt biến, cũng chỉ chậm hơn.
  step "API documentation: links (scripts/build-docs-site.py --check-api)"
  clippy_driver="$(rustc --print sysroot)/bin/clippy-driver"
  CLIPPY_METADATA=()
  if [ -x "$clippy_driver" ]; then
    CLIPPY_METADATA=(
      "RUSTC_WORKSPACE_WRAPPER=$clippy_driver"
      "CLIPPY_ARGS=$(printf '%s__CLIPPY_HACKERY__' "${CLIPPY_FLAGS[@]}")"
    )
  fi
  env ${CLIPPY_METADATA[@]+"${CLIPPY_METADATA[@]}"} python3 -I scripts/build-docs-site.py --check-api
else
  skip "lint (cargo clippy, stable API signatures, generated files)"
fi

stable_signatures_finish

# File sinh tự động khớp code (openapi.json, mcp-tools.json, .env.example): trước đây chỉ lộ ra ở bài test, sau cả
# vòng gate. `--test-build`: dùng binary `autoxide` của bản build test cả workspace (`cargo test --no-run
# --workspace`, đúng lệnh bước test sau đó chạy — bước test dùng lại, không biên dịch lại; xem xtask/src/regen.rs),
# nên chỉ chạy khi có Rust đổi, và đứng sau clippy để lỗi biên dịch hiện ra bằng thông báo của clippy trước. Lệch thì thông báo ghi `cargo xtask regen`.
# Trên CI bỏ qua: job lint chỉ có cache của clippy, nên bước này dựng thêm cả workspace (~8 phút trên máy 4 nhân) vào
# job dài nhất; các bài test giữ tài liệu khớp code vẫn chạy ở các shard test và in cùng lệnh `cargo xtask regen`.
if [ "$RUST_CHANGED" = true ] && [ "$LIGHT" = 0 ] && [ -z "${GITHUB_ACTIONS:-}" ]; then
  step "generated files match the code (cargo xtask regen --check --test-build)"
  cargo xtask regen --check --test-build
fi

if [ "$DOCS_ONLY" = 1 ]; then
  skip "api contract (cargo xtask api-diff)"
  # Lỗ hổng mới công bố không do thay đổi này gây ra: CI (push develop, mỗi đêm) vẫn chạy cargo deny.
  skip "dependencies (cargo deny)"
else
  # So với tag phát hành gần nhất (tổ tiên của HEAD); cần lịch sử và tag.
  step "api contract (cargo xtask api-diff)"
  cargo xtask api-diff

  step "dependencies (cargo deny)"
  # -D ...-not-detected / -not-encountered: ngoại lệ trong deny.toml không còn cần
  # thì thành lỗi, để ngoại lệ tự hết hạn.
  cargo deny check -D advisory-not-detected -D license-not-encountered
fi

# --- 6: secret --------------------------------------------------------------------

gitleaks_run() {
  if command -v gitleaks >/dev/null 2>&1; then
    gitleaks "$@"
  else
    require docker "Install gitleaks (https://github.com/gitleaks/gitleaks) or Docker."
    docker info >/dev/null 2>&1 || fail "Docker is installed but not running (or not accessible to this user)."
    docker run --rm --volume "$PWD:/repo" --workdir /repo "$GITLEAKS_IMAGE" "$@"
  fi
}

step "secrets (gitleaks)"
# Giữ trong gate dù CI cũng quét (job `secrets` của ci.yml): gate bắt secret trên máy,
# trước khi nó rời máy. Quét toàn bộ lịch sử đi tới được từ HEAD (secret đã commit rồi xoá vẫn nằm
# trong git), rồi thay đổi đã stage và chưa stage (bắt trước khi commit). `--log-opts=HEAD` vì mặc định
# gitleaks quét MỌI ref đã fetch: nhánh của phiên khác sẽ làm gate của máy này đỏ.
leaks=(--no-banner --redact --config .gitleaks.toml)
gitleaks_run git . "${leaks[@]}" --log-opts=HEAD
gitleaks_run git . "${leaks[@]}" --pre-commit --staged
gitleaks_run git . "${leaks[@]}" --pre-commit
# File MỚI chưa `git add` (không bị gitignore) không nằm trong lịch sử cũng không trong `--pre-commit` (chỉ file đã
# track): chạy gate rồi mới `git add` + commit thì chuỗi mẫu lọt. `gitleaks dir` chỉ nhận một đường dẫn, nên chép
# các file đó (giữ đường dẫn tương đối, để allowlist theo path của .gitleaks.toml còn đúng) vào một thư mục tạm
# trong `.git` (nằm trong thư mục repo nên Docker cũng thấy) rồi quét thư mục đó.
untracked_dir="$(git rev-parse --git-dir)/gitleaks-untracked"
rm -rf "$untracked_dir" && mkdir -p "$untracked_dir"
git ls-files --others --exclude-standard -z | tar --null -T - -cf - 2>/dev/null | tar -xf - -C "$untracked_dir"
untracked_status=0
gitleaks_run dir "$untracked_dir" "${leaks[@]}" || untracked_status=$?
rm -rf "$untracked_dir"
[ "$untracked_status" -eq 0 ] || exit "$untracked_status"

fi

if [ "$ONLY" = lint ]; then
  tree_unchanged
  printf '\n\033[32mgate%s --only lint: green — fmt, %s, boundaries, api contract, dependencies, secrets\033[0m\n' "$([ "$PR" = 1 ] && echo ' --pr')" "$CLIPPY"
  exit 0
fi

# --- Build test một lần thành archive -----------------------------

if [ "$ONLY" = build ]; then
  ARCHIVE_DIR="${GATE_ARCHIVE_DIR:-target/gate-archive}"
  mkdir -p "$ARCHIVE_DIR"
  # Thư viện ngoài tối ưu nhẹ (opt-level 1) làm test chạy nhanh hơn nhưng build lâu hơn; archive của
  # CI chạy mỗi test đúng một lần nên chọn build nhanh. `--config` đè `[profile.dev.package."*"]`;
  # argon2 và blake2 vẫn giữ mức riêng của chúng trong Cargo.toml. Doc-test dùng cùng cấu hình để khỏi build lại.
  deps_opt="${GATE_DEPS_OPT_LEVEL-${GITHUB_ACTIONS:+0}}"
  PROFILE_ARGS=()
  if [ -n "$deps_opt" ]; then
    PROFILE_ARGS=(--config "profile.dev.package.\"*\".opt-level=$deps_opt")
  fi
  # Archive của CI chạy mỗi test đúng một lần và không ai mở debugger: bỏ luôn bảng dòng (`line-tables-only` của
  # Cargo.toml) cho code của workspace — ít việc cho codegen và linker, archive nhỏ hơn nên mỗi shard tải nhanh hơn.
  # Panic vẫn báo file:dòng (đọc từ `Location`, không từ debuginfo); chỉ backtrace mất số dòng.
  debug_level="${GATE_DEBUG-${GITHUB_ACTIONS:+0}}"
  if [ -n "$debug_level" ]; then
    PROFILE_ARGS+=(--config "profile.dev.debug=$debug_level")
  fi
  step "build every test program into a nextest archive ($ARCHIVE_DIR)"
  cargo nextest archive --workspace --locked ${PROFILE_ARGS[@]+"${PROFILE_ARGS[@]}"} --archive-file "$ARCHIVE_DIR/tests.tar.zst"
  if [ "$PR" = 1 ]; then
    BASE="${GATE_BASE:-origin/main}"
    step "tests to run: crates changed since $BASE and their dependents (cargo xtask test-filter)"
    cargo xtask test-filter --base "$BASE" > "$ARCHIVE_DIR/filter"
    # Danh sách test được chọn (JSON của nextest): CI tính số máy chạy test từ đây (`cargo xtask test-shards`). Cùng cấu hình build nên cargo không biên dịch lại gì, chỉ hỏi từng chương trình test.
    step "tests selected by the filter (cargo nextest list)"
    cargo nextest list --workspace --locked ${PROFILE_ARGS[@]+"${PROFILE_ARGS[@]}"} \
      --filterset "$(cat "$ARCHIVE_DIR/filter")" --message-format json > "$ARCHIVE_DIR/tests.json"
  else
    echo "all()" > "$ARCHIVE_DIR/filter"
    # Doc-test cần trình biên dịch nên chạy ở đây, không ở máy chạy archive; như bước 7 của gate
    # một máy, trên SQLite.
    step "doc tests"
    env -u TEST_DATABASE_URL cargo test --workspace --locked ${PROFILE_ARGS[@]+"${PROFILE_ARGS[@]}"} --doc
  fi
  printf 'filter: %s\n' "$(cat "$ARCHIVE_DIR/filter")"
  tree_unchanged
  printf '\n\033[32mgate%s --only build: green — test archive built%s\033[0m\n' \
    "$([ "$PR" = 1 ] && echo ' --pr')" "$([ "$PR" = 1 ] || echo ', doc tests')"
  exit 0
fi

# Chạy test từ archive bằng nextest, không biên dịch gì. Gọi thẳng `cargo-nextest` (không qua `cargo`):
# máy chạy không cần toolchain ghim trong rust-toolchain.toml. Archive giải nén vào chính thư mục
# repo: test dùng `env!("CARGO_BIN_EXE_autoxide")` (đường dẫn ghi lúc build, `target/debug/autoxide`).
# Mỗi test chạy trong tiến trình riêng (nextest). `$1`: số test chạy cùng lúc; phần còn lại: tham số cho `env`.
run_archive() {
  local threads="$1" filter partition=()
  shift
  filter="$(cat "$ARCHIVE/filter")"
  if [ ${#SHARD[@]} -gt 0 ]; then
    partition=(--partition "count:${SHARD[1]}")
  fi
  env "$@" cargo-nextest nextest run \
    --archive-file "$ARCHIVE/tests.tar.zst" \
    --workspace-remap "$PWD" --extract-to "$PWD" --extract-overwrite \
    --filterset "$filter" "${partition[@]}" \
    --test-threads "$threads" --no-fail-fast --no-tests pass
}

# --- Gate nhanh: test của crate bị ảnh hưởng, chỉ SQLite ---------------------------

if [ "$DOCS_ONLY" = 1 ]; then
  printf '\nSkipped (only files in scripts/rust-free-paths.txt changed since %s; their results cannot differ there):\n' "$BASE_REF"
  printf '  - %s\n' "${SKIPPED[@]}"
elif [ ${#SKIPPED[@]} -gt 0 ]; then
  printf '\nSkipped (their results cannot differ from %s):\n' "$BASE_REF"
  printf '  - %s\n' "${SKIPPED[@]}"
fi
if [ "$LIGHT" = 1 ] && [ "$DOCS_ONLY" = 1 ]; then
  tree_unchanged
  printf '\n\033[32mgate --quick (GATE_LOCAL=off, documentation only): green — boundaries, SDK%s%s, secrets\033[0m\n' "$TSC" "$MYPY"
  exit 0
fi
if [ "$LIGHT" = 1 ]; then
  tree_unchanged
  printf '\n\033[32mgate --quick (GATE_LOCAL=off): green — fmt, %s, boundaries, SDK%s%s, api contract, dependencies, secrets\033[0m\n' "$CLIPPY" "$TSC" "$MYPY"
  printf 'NOT checked on this machine: generated files, every test. CI on the pull request is the check: do not merge before it is green.\n'
  exit 0
fi
if [ "$QUICK" = 1 ]; then
  step "tests on SQLite, changed crates only (cargo xtask test-affected)"
  cargo xtask test-affected
  tree_unchanged
  if [ "$DOCS_ONLY" = 1 ]; then
    printf '\n\033[32mgate --quick (documentation only): green — boundaries, SDK%s%s, secrets, tests of crates changed since the last green run\033[0m\n' "$TSC" "$MYPY"
    exit 0
  fi
  printf '\n\033[32mgate --quick: green — fmt, %s, boundaries, api contract, dependencies, secrets, tests of changed crates on SQLite\033[0m\n' "$CLIPPY"
  printf 'Not checked: PostgreSQL, S3, crates you did not touch. Run ./gate.sh before merging into main.\n'
  exit 0
fi

# --- S3 cho test lưu file (dùng ở bước 7 và 8) -------------------------------------

start_s3() {
  require docker "Install Docker, or point GATE_S3_ENDPOINT at an existing S3-compatible service."
  docker info >/dev/null 2>&1 || fail "Docker is installed but not running (or not accessible to this user)."
  S3_CONTAINER="autoxide-gate-s3-$$"
  docker run --detach --name "$S3_CONTAINER" --publish 127.0.0.1::5000 "$S3_IMAGE" >/dev/null
  local port
  port="$(docker port "$S3_CONTAINER" 5000/tcp | head -n 1 | sed 's/.*://')"
  S3_ENDPOINT="http://127.0.0.1:${port}"
  local attempt
  for attempt in $(seq 1 60); do
    # Máy chủ giả lập nhận request không ký: tạo bucket là đủ để biết nó đã sẵn sàng.
    if curl --silent --fail --request PUT "$S3_ENDPOINT/autoxide-test" >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.5
  done
  docker logs "$S3_CONTAINER" >&2 || true
  fail "S3 container did not become ready within 30 seconds."
}

S3_ENDPOINT="${GATE_S3_ENDPOINT:-}"
if [ -z "$S3_ENDPOINT" ]; then
  require curl "Install curl."
  step "S3 for file storage tests ($S3_IMAGE in Docker)"
  start_s3
fi
export TEST_S3_ENDPOINT="$S3_ENDPOINT"

# --- 7: SQLite ------------------------------------------------------------------

BASE="${GATE_BASE:-origin/main}"

# `env -u`: bỏ biến nếu người chạy lỡ đặt sẵn, để bước này chắc chắn là SQLite.
if ! runs sqlite; then
  :
elif [ -n "$ARCHIVE" ]; then
  step "tests on SQLite, from the archive in $ARCHIVE (nextest)"
  # Mỗi nhân hai test: nhiều test chờ I/O (file, S3); `cargo xtask` cũng cho tới 4 chương trình
  # × 4 thread chạy cùng lúc trên máy 4 nhân.
  run_archive $(( $(nproc 2>/dev/null || echo 4) * 2 )) -u TEST_DATABASE_URL
elif [ "$PR" = 1 ]; then
  step "tests on SQLite, crates changed since $BASE only (cargo xtask test-affected)"
  env -u TEST_DATABASE_URL cargo xtask test-affected --base "$BASE" --keep-env "${SHARD[@]}"
else
  step "tests on SQLite"
  env -u TEST_DATABASE_URL cargo xtask test-all --doc "${SHARD[@]}"
fi

if [ "$ONLY" = sqlite ]; then
  tree_unchanged
  printf '\n\033[32mgate%s --only sqlite: green — tests on SQLite\033[0m\n' "$([ "$PR" = 1 ] && echo ' --pr')"
  exit 0
fi

# --- 8: Postgres ----------------------------------------------------------------

start_postgres() {
  require docker "Install Docker, or point GATE_POSTGRES_URL at an existing Postgres."
  docker info >/dev/null 2>&1 || fail "Docker is installed but not running (or not accessible to this user)."

  # Mật khẩu ngẫu nhiên cho mỗi lần chạy: không có secret nào nằm trong repo.
  local password
  password="$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"
  CONTAINER="autoxide-gate-$$"

  # -p 127.0.0.1::5432  chỉ mở trên máy này, port do Docker chọn (không đụng port đang dùng).
  # fsync=off ...       database test dùng xong bỏ: đổi độ bền lấy tốc độ.
  # max_connections     test chạy song song, mỗi test một pool nhỏ.
  docker run --detach --name "$CONTAINER" \
    --env POSTGRES_PASSWORD="$password" \
    --publish 127.0.0.1::5432 \
    "$POSTGRES_IMAGE" \
    -c fsync=off -c synchronous_commit=off -c full_page_writes=off \
    -c max_connections=800 >/dev/null

  # Image khởi động một máy chủ tạm (chỉ nghe unix socket) để khởi tạo rồi mới
  # chạy máy chủ thật; hỏi qua TCP (-h 127.0.0.1) để chỉ nhận máy chủ thật.
  local attempt
  for attempt in $(seq 1 120); do
    if docker exec "$CONTAINER" pg_isready --quiet -h 127.0.0.1 -U postgres 2>/dev/null; then
      local port
      port="$(docker port "$CONTAINER" 5432/tcp | head -n 1 | sed 's/.*://')"
      POSTGRES_URL="postgres://postgres:${password}@127.0.0.1:${port}/postgres"
      return 0
    fi
    sleep 0.5
  done
  docker logs "$CONTAINER" >&2 || true
  fail "Postgres container did not become ready within 60 seconds."
}

POSTGRES_URL="${GATE_POSTGRES_URL:-}"
if [ -n "$POSTGRES_URL" ]; then
  step "tests on Postgres (GATE_POSTGRES_URL)"
else
  step "tests on Postgres ($POSTGRES_IMAGE in Docker)"
  start_postgres
fi
if [ -n "$ARCHIVE" ]; then
  # 16: như POSTGRES_CONCURRENT_TESTS của `cargo xtask test-all` — dưới trần 800 kết nối.
  run_archive 16 TEST_DATABASE_URL="$POSTGRES_URL"
  tree_unchanged
  printf '\n\033[32mgate%s --only postgres --archive: green — tests on Postgres\033[0m\n' "$([ "$PR" = 1 ] && echo ' --pr')"
  exit 0
fi
if [ "$PR" = 1 ]; then
  TEST_DATABASE_URL="$POSTGRES_URL" cargo xtask test-affected --base "$BASE" --keep-env "${SHARD[@]}"
  if [ "$ONLY" = postgres ]; then
    tree_unchanged
    printf '\n\033[32mgate --pr --only postgres: green — tests of crates changed since %s on Postgres\033[0m\n' "$BASE"
    exit 0
  fi
  tree_unchanged
  printf '\n\033[32mgate --pr: green — fmt, clippy, boundaries, api contract, dependencies, secrets, tests of crates changed since %s on SQLite and Postgres\033[0m\n' "$BASE"
  printf 'Not checked: doc tests, crates the change does not reach. The push to main runs the full gate.\n'
  exit 0
fi
TEST_DATABASE_URL="$POSTGRES_URL" cargo xtask test-all "${SHARD[@]}"
if [ "$ONLY" = postgres ]; then
  tree_unchanged
  printf '\n\033[32mgate --only postgres: green — tests on Postgres (files also on S3)\033[0m\n'
  exit 0
fi

tree_unchanged
printf '\n\033[32mgate: green — fmt, clippy, boundaries, api contract, dependencies, secrets, tests on SQLite and Postgres (files also on S3)\033[0m\n'
