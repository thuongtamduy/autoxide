#!/usr/bin/env bash
# Chuẩn bị máy mới (phiên agent trên cloud, container dùng xong bỏ) để chạy được `./gate.sh --quick`
# ngay: toolchain Rust đúng bản ghim và các công cụ ngoài mà gate cần. Xem .claude/CLOUD-SESSIONS.md.
#
#   scripts/cloud-setup.sh           toolchain + công cụ (cargo-deny, gitleaks, cargo-nextest, cargo-semver-checks) + lịch sử git đầy đủ
#   scripts/cloud-setup.sh --warm    thêm `cargo fetch` và build sẵn `xtask` (làm nóng cache; vài chục giây)
#   scripts/cloud-setup.sh --prebuild  thêm build sẵn test của cả workspace (~13 phút, ~12 GB): KHÔNG đặt trong setup script
#                                    của môi trường (có giới hạn thời gian), chạy nền sau khi phiên mở
#   scripts/cloud-setup.sh --prebuild-bg  thêm biên dịch NỀN đúng hai thứ gate nhẹ (GATE_LOCAL=off) cần: clippy cả
#                                    workspace và binary `autoxide`; script thoát ngay. Hook SessionStart dùng cờ này
#
#   scripts/cloud-setup.sh --prebuild-budget=GIÂY  dựng chính hai thứ đó NGAY (không nền) nhưng dừng khi cả script chạy
#                                    đủ GIÂY; phần đã dựng xong được giữ. Setup script của môi trường dùng cờ này để
#                                    `target/` vào snapshot mà không vượt giới hạn thời gian
#
# Chạy lại nhiều lần được: thứ đã có đúng phiên bản thì bỏ qua. Không cần secret, chỉ cần mạng tới
# static.rust-lang.org và github.com. Hỏng bước nào thì thoát với thông báo nói rõ bước đó.
#
# Chuỗi cung ứng: mỗi công cụ ghim phiên bản VÀ SHA-256 của file tải về; sai
# checksum thì dừng, không cài. Nâng phiên bản: đổi ba dòng (phiên bản, URL, SHA-256) của công cụ đó
# — phiên bản phải khớp phiên bản CI dùng (`.github/workflows/gate.yml`, `audit.yml`; gitleaks ở
# `gate.sh`/`ci.yml`) — và lấy SHA-256 từ file checksum của nhà phát hành nếu có.
#
# Phiên bản Rust KHÔNG viết ở đây: đọc từ rust-toolchain.toml (nguồn duy nhất).

set -euo pipefail

WARM=0
PREBUILD=0
PREBUILD_BG=0
PREBUILD_BUDGET=0
for arg in "$@"; do
  case "$arg" in
    --warm) WARM=1 ;;
    --prebuild) PREBUILD=1 ;;
    --prebuild-bg) PREBUILD_BG=1 ;;
    --prebuild-budget=*)
      PREBUILD_BUDGET="${arg#*=}"
      case "$PREBUILD_BUDGET" in '' | *[!0-9]*)
        echo "--prebuild-budget cần số giây, vd --prebuild-budget=240" >&2
        exit 2
        ;;
      esac
      ;;
    *)
      echo "usage: scripts/cloud-setup.sh [--warm] [--prebuild] [--prebuild-bg] [--prebuild-budget=GIÂY]" >&2
      exit 2
      ;;
  esac
done

cd "$(dirname "$0")/.."

# --- Phiên bản công cụ (giữ khớp CI) ----------------------------------------------------------------
# Binary dựng sẵn (không `cargo install`: biên dịch cargo-deny mất nhiều phút). x86_64 Linux.
CARGO_DENY_VERSION="0.22.0"
CARGO_DENY_URL="https://github.com/EmbarkStudios/cargo-deny/releases/download/${CARGO_DENY_VERSION}/cargo-deny-${CARGO_DENY_VERSION}-x86_64-unknown-linux-musl.tar.gz"
CARGO_DENY_SHA256="98c56e6a408bfa5c3c60744b6015aaa6aa08f743fdeb88386d06fca035bb1786" # khớp file .sha256 của nhà phát hành

GITLEAKS_VERSION="8.30.1"
GITLEAKS_URL="https://github.com/gitleaks/gitleaks/releases/download/v${GITLEAKS_VERSION}/gitleaks_${GITLEAKS_VERSION}_linux_x64.tar.gz"
GITLEAKS_SHA256="551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb" # khớp gitleaks_${GITLEAKS_VERSION}_checksums.txt

NEXTEST_VERSION="0.9.152"
NEXTEST_URL="https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-${NEXTEST_VERSION}/cargo-nextest-${NEXTEST_VERSION}-x86_64-unknown-linux-gnu.tar.gz"
NEXTEST_SHA256="d039b43c3e0958441b6ad0a39c8884d018b3d2e8fb9928f209074b1100b5e17a" # nhà phát hành không công bố checksum: giá trị đo lúc ghim

SEMVER_CHECKS_VERSION="0.51.0" # khớp `.github/workflows/ci.yml` và docs/STACK.md
SEMVER_CHECKS_URL="https://github.com/obi1kenobi/cargo-semver-checks/releases/download/v${SEMVER_CHECKS_VERSION}/cargo-semver-checks-x86_64-unknown-linux-musl.tar.gz"
SEMVER_CHECKS_SHA256="396c8508d973c83de52660943a057e971b586f7511c3ba695762373452b43d5b" # nhà phát hành không công bố checksum: giá trị đo lúc ghim

# Nơi đặt binary: `~/.cargo/bin` đã nằm trong PATH cùng cargo, không cần quyền root.
BIN_DIR="${CARGO_HOME:-$HOME/.cargo}/bin"

# Khoá của biên dịch nền (bước 9): lần gọi sau (vd resume phiên) thấy khoá đang giữ thì không gọi cargo, để hook không
# đứng chờ khoá `target/`.
PREBUILD_LOCK=/tmp/autoxide-prebuild.lock

log() { printf 'cloud-setup: %s\n' "$*"; }
die() {
  printf 'cloud-setup: LỖI — %s\n' "$*" >&2
  exit 1
}

[ "$(uname -s)-$(uname -m)" = "Linux-x86_64" ] ||
  die "script này ghim binary Linux x86_64; máy này là $(uname -s)-$(uname -m). Cài công cụ theo tay (xem .claude/CLOUD-SESSIONS.md)."
for tool in curl tar sha256sum; do
  command -v "$tool" >/dev/null 2>&1 || die "thiếu '$tool'."
done
command -v rustup >/dev/null 2>&1 || die "thiếu rustup. Cài từ https://rustup.rs rồi chạy lại."

# --- 1. Toolchain Rust -------------------------------------------------------------------------------
channel="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml | head -n 1)"
[ -n "$channel" ] || die "không đọc được channel từ rust-toolchain.toml."
if rustup toolchain list | grep -q "^${channel}-" && rustup component list --toolchain "$channel" --installed 2>/dev/null | grep -q '^clippy'; then
  log "toolchain $channel: đã có"
else
  log "toolchain $channel: đang cài (đọc rust-toolchain.toml)"
  rustup toolchain install || die "không cài được toolchain $channel (kiểm tra mạng tới static.rust-lang.org)."
fi

# --- 2. Công cụ ngoài ---------------------------------------------------------------------------------
# install_tool <lệnh> <phiên bản> <url> <sha256> <đường dẫn file trong archive, `*` khớp một thư mục>
install_tool() {
  local name="$1" version="$2" url="$3" sha="$4" member="$5" work
  if command -v "$name" >/dev/null 2>&1 && "$name" --version 2>/dev/null | grep -qF "$version"; then
    log "$name $version: đã có"
    return 0
  fi
  log "$name $version: đang tải"
  work="$(mktemp -d)"
  # Dọn thư mục tạm kể cả khi một bước hỏng.
  # shellcheck disable=SC2064
  trap "rm -rf '$work'" RETURN
  curl --fail --silent --show-error --location --retry 3 --output "$work/archive.tgz" "$url" ||
    die "không tải được $name $version từ $url (kiểm tra mạng tới github.com)."
  echo "$sha  $work/archive.tgz" | sha256sum --check --status ||
    die "SHA-256 của $name $version không khớp giá trị ghim — KHÔNG cài. Nếu vừa nâng phiên bản thì cập nhật SHA-256 trong script."
  mkdir "$work/x"
  tar -xzf "$work/archive.tgz" -C "$work/x" --wildcards "$member" ||
    die "không giải nén được $member từ archive của $name."
  mkdir -p "$BIN_DIR"
  install -m 0755 "$work"/x/$member "$BIN_DIR/$name"
  "$BIN_DIR/$name" --version >/dev/null 2>&1 || die "$name vừa cài nhưng không chạy được."
  log "$name $version: đã cài vào $BIN_DIR"
}

install_tool cargo-deny "$CARGO_DENY_VERSION" "$CARGO_DENY_URL" "$CARGO_DENY_SHA256" '*/cargo-deny'
install_tool gitleaks "$GITLEAKS_VERSION" "$GITLEAKS_URL" "$GITLEAKS_SHA256" 'gitleaks'
install_tool cargo-nextest "$NEXTEST_VERSION" "$NEXTEST_URL" "$NEXTEST_SHA256" 'cargo-nextest'
install_tool cargo-semver-checks "$SEMVER_CHECKS_VERSION" "$SEMVER_CHECKS_URL" "$SEMVER_CHECKS_SHA256" 'cargo-semver-checks'

# --- 3. Lịch sử git đầy đủ và tag ------------------------------------------------------------------------
# Máy cloud clone nông (shallow); `cargo xtask api-diff` (bước của gate) cần tag phát hành gần nhất và
# gitleaks quét cả lịch sử. Đã đủ lịch sử thì bỏ qua.
if [ "$(git rev-parse --is-shallow-repository 2>/dev/null)" = true ]; then
  log "git: clone nông, đang lấy đủ lịch sử và tag"
  git fetch --unshallow --tags --quiet || die "git fetch --unshallow hỏng (kiểm tra mạng và quyền đọc remote)."
else
  log "git: đã đủ lịch sử"
fi

# --- 4. Làm nóng cache (tuỳ chọn) ----------------------------------------------------------------------
if [ "$WARM" = 1 ] && command -v flock >/dev/null 2>&1 && ! flock -n "$PREBUILD_LOCK" true 2>/dev/null; then
  log "bỏ qua --warm: biên dịch nền đang chạy (nó đã fetch và dựng xtask)"
elif [ "$WARM" = 1 ]; then
  log "cargo fetch --locked"
  cargo fetch --locked || die "cargo fetch hỏng (kiểm tra mạng tới crates.io)."
  log "build trước xtask"
  cargo build -p xtask --locked || die "build xtask hỏng."
fi

# --- 6. PostgreSQL cục bộ cho test (chỉ máy cloud) ------------------------------------------------------
# Core chỉ hỗ trợ PostgreSQL 19 (docs/STACK.md); máy cloud chỉ có sẵn bản 16 và không có Docker daemon. Thiếu bản 19 thì cài
# từ kho của dự án PostgreSQL (khoá ký kiểm theo vân tay ghim ở đây), bật cụm `19/main` ở cổng 5432, đặt mật khẩu cho role
# `postgres` (chỉ nghe loopback trong container dùng xong bỏ), để chạy bài test trên Postgres ngay.
# Không đủ quyền hay mạng chặn thì bỏ qua, không làm hỏng script.
POSTGRES_VERSION=19
PGDG_KEY_FINGERPRINT=B97B0AFCAA1A47F044F244A07FCC7D46ACCC4CF8
POSTGRES_TEST_URL="postgres://postgres:autoxide@127.0.0.1:5432/postgres"
install_postgres() {
  [ "$(id -u)" = 0 ] || return 1
  local key=/usr/share/postgresql-common/pgdg/apt.postgresql.org.asc codename
  codename="$(. /etc/os-release && echo "$VERSION_CODENAME")"
  mkdir -p "$(dirname "$key")"
  curl -fsS --max-time 30 -o "$key" https://www.postgresql.org/media/keys/ACCC4CF8.asc || return 1
  # Đúng một khoá chính, đúng vân tay: file có thêm khoá lạ thì apt cũng sẽ tin khoá đó.
  [ "$(gpg --show-keys --with-colons "$key" 2>/dev/null | awk -F: '$1 == "pub" {n = 1; next} n && $1 == "fpr" {print $10; n = 0}')" = "$PGDG_KEY_FINGERPRINT" ] || return 1
  echo "deb [signed-by=$key] https://apt.postgresql.org/pub/repos/apt $codename-pgdg main" > /etc/apt/sources.list.d/pgdg.list
  apt-get update -q >/dev/null 2>&1 || true # kho khác lỗi thì vẫn thử cài
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends "postgresql-$POSTGRES_VERSION" >/dev/null 2>&1
}
cluster_is() { pg_lsclusters --no-header 2>/dev/null | awk -v v="$1" -v s="$2" '$1 == v && $2 == "main" && (s == "" || $4 == s) {found=1} END {exit !found}'; }
if [ "${CLAUDE_CODE_REMOTE:-}" = true ] && command -v pg_lsclusters >/dev/null 2>&1 && command -v pg_ctlcluster >/dev/null 2>&1; then
  pg_version="$POSTGRES_VERSION"
  # Cụm bản 16 của máy (bản cũ của script này từng bật) giữ cổng 5432: không dùng nữa thì tắt.
  if cluster_is 16 online; then pg_ctlcluster 16 main stop >/dev/null 2>&1 || true; fi
  if [ ! -x "/usr/lib/postgresql/$pg_version/bin/postgres" ] && ! install_postgres; then
    log "postgres $pg_version: không cài được (cần root, mạng tới www.postgresql.org và apt.postgresql.org), bỏ qua"
  elif ! cluster_is "$pg_version" "" && ! pg_createcluster "$pg_version" main -p 5432 >/dev/null 2>&1; then
    log "postgres $pg_version: không tạo được cụm 'main', bỏ qua"
  elif cluster_is "$pg_version" online || pg_ctlcluster "$pg_version" main start >/dev/null 2>&1; then
    # `su` chạy được khi script chạy bằng root (máy cloud); không thì chỉ báo.
    if su postgres -c "psql -qtAc \"alter user postgres password 'autoxide'\"" >/dev/null 2>&1 &&
      PGPASSWORD=autoxide psql -h 127.0.0.1 -U postgres -qtAc 'select 1' >/dev/null 2>&1; then
      # Bộ test đủ chạy song song mở nhiều pool: mặc định 100 kết nối của cụm hết chỗ ("too many clients"), như
      # gate.sh thì nâng lên 800 (chỉ khi đang thấp hơn; cần khởi động lại cụm).
      pg_max="$(su postgres -c "psql -qtAc 'show max_connections'" 2>/dev/null || echo 0)"
      if [ "${pg_max:-0}" -lt 800 ] 2>/dev/null &&
        su postgres -c "psql -qtAc 'alter system set max_connections = 800'" >/dev/null 2>&1; then
        pg_ctlcluster "$pg_version" main restart >/dev/null 2>&1 || log "postgres: không khởi động lại được để nâng max_connections"
      fi
      log "postgres $pg_version: đang chạy. Chạy test trên Postgres: export TEST_DATABASE_URL=$POSTGRES_TEST_URL"
    else
      log "postgres $pg_version: đã bật nhưng không đặt được mật khẩu / kết nối qua 127.0.0.1 (xem .claude/CLOUD-SESSIONS.md)"
    fi
  else
    log "postgres $pg_version: không bật được cụm (xem .claude/CLOUD-SESSIONS.md)"
  fi
fi

# --- 7. CARGO_INCREMENTAL=1 cho lệnh gõ tay, và đĩa (chỉ máy cloud) ----------------------------------------
# Lệnh cargo gõ tay (vòng `cargo check` / `cargo test` khi sửa code) bật incremental: sửa thân một hàm kernel thì dựng
# lại nhanh hơn nhiều, đổi lại `target/` to thêm (docs/DECISIONS.md, mục "Gate trên máy"). `./gate.sh`, CI và các bước
# dựng trước của script này (8, 9) vẫn tự đặt 0: chúng dựng đúng thứ gate dùng.
# Hook SessionStart được nền tảng cho `CLAUDE_ENV_FILE`: ghi biến vào đó thì mọi lệnh Bash sau đó có nó, kể cả đè giá trị
# môi trường đã đặt sẵn. Không có biến (chạy ngoài hook) thì chỉ nhắc.
if [ "${CLAUDE_CODE_REMOTE:-}" = true ]; then
  if [ -n "${CLAUDE_ENV_FILE:-}" ]; then
    # Dòng gán CUỐI cùng mới có hiệu lực: file của phiên resume còn dòng cũ thì ghi nối đè lên.
    if [ "$(grep -s 'CARGO_INCREMENTAL' "$CLAUDE_ENV_FILE" | tail -n 1)" = 'export CARGO_INCREMENTAL=1' ]; then
      log "CARGO_INCREMENTAL=1: CLAUDE_ENV_FILE đã có"
    elif echo 'export CARGO_INCREMENTAL=1' >>"$CLAUDE_ENV_FILE" 2>/dev/null; then
      log "CARGO_INCREMENTAL=1: đã ghi vào CLAUDE_ENV_FILE cho các lệnh cargo gõ tay (gate vẫn dùng 0)"
    else
      log "không ghi được CLAUDE_ENV_FILE: tự đặt 'export CARGO_INCREMENTAL=1' trước khi gõ cargo"
    fi
  else
    log "nhắc: chạy cargo tay thì đặt 'export CARGO_INCREMENTAL=1' (gate tự đặt 0; xem .claude/CLOUD-SESSIONS.md)"
  fi
  # Một phiên sửa code giữ cùng lúc bản của gate và bản incremental: đo 25 GB sau một vòng, tới ~31 GB khi sửa nhiều.
  # Tính cả phần `target/` đã có (chỉ đo khi đĩa trống đã xuống thấp, vì `du` trên target/ lớn mất vài giây).
  disk_free_gb="$(df -Pk . 2>/dev/null | awk 'NR==2 {print int($4 / 1048576)}' || true)"
  if [ -n "$disk_free_gb" ] && [ "$disk_free_gb" -lt 35 ]; then
    target_gb="$(du -sk target 2>/dev/null | awk '{print int($1 / 1048576)}' || true)"
    if [ $((disk_free_gb + ${target_gb:-0})) -lt 35 ]; then
      log "CẢNH BÁO: đĩa trống ${disk_free_gb} GB, target/ ${target_gb:-0} GB (tổng < 35 GB): không đủ cho bản incremental cạnh bản của gate. Đặt 'export CARGO_INCREMENTAL=0' cho phiên này; thiếu chỗ thì 'rm -rf target/*/incremental'."
    fi
  fi
fi

# --- 8. Build trước test (chỉ khi có --prebuild; để cuối vì lâu) -------------------------------------------
if [ "$PREBUILD" = 1 ]; then
  # Build trước test của cả workspace: đúng lệnh và đúng cấu hình (CARGO_INCREMENTAL=0) mà
  # `./gate.sh --quick` dùng, nên lần gate đầu chỉ còn dựng phần đã sửa.
  # Tốn ~13 phút (máy 4 CPU) và ~12 GB đĩa: bỏ qua khi đĩa trống dưới 25 GB, không làm hỏng script.
  free_gb="$(df -Pk . 2>/dev/null | awk 'NR==2 {print int($4 / 1048576)}' || true)"
  if [ "${free_gb:-0}" -lt 25 ]; then
    log "bỏ qua build test trước: đĩa trống ${free_gb} GB (< 25 GB)"
  else
    log "build trước test của workspace (~13 phút trên máy 4 CPU, ~12 GB đĩa)"
    CARGO_INCREMENTAL=0 cargo test --workspace --locked --no-run ||
      log "build test trước lỗi, bỏ qua (gate sẽ dựng lại khi chạy)"
  fi
fi

# --- 9a. Dựng trước có hạn giờ (chỉ khi có --prebuild-budget) --------------------------------------------------
# Cho setup script của môi trường: snapshot lưu cả `target/`, nên dựng được bao nhiêu thì các phiên sau có sẵn bấy nhiêu.
# Dừng (SIGTERM) khi cả script đã chạy đủ số giây cho phép; cargo giữ mọi crate đã dựng xong (mỗi crate ghi fingerprint khi
# xong), lần sau chỉ dựng phần còn thiếu. Cùng lệnh và CARGO_INCREMENTAL=0 với gate.sh.
if [ "$PREBUILD_BUDGET" -gt 0 ]; then
  left=$((PREBUILD_BUDGET - SECONDS))
  if [ "$left" -lt 20 ]; then
    log "bỏ qua dựng trước: còn ${left} giây trong hạn ${PREBUILD_BUDGET} giây"
  else
    log "dựng trước clippy + binary autoxide, tối đa ${left} giây"
    if CARGO_INCREMENTAL=0 timeout "$left" cargo clippy --workspace --all-targets --locked --quiet -- -D warnings &&
      CARGO_INCREMENTAL=0 timeout "$((PREBUILD_BUDGET - SECONDS > 1 ? PREBUILD_BUDGET - SECONDS : 1))" \
        cargo build --locked --quiet -p autoxide --bin autoxide; then
      log "dựng trước: xong trọn"
    else
      log "dựng trước: dừng ở giây ${SECONDS} (hết hạn hay lỗi); phần đã dựng được giữ, hook làm nốt"
    fi
  fi
fi

# --- 9. Biên dịch nền cho gate (chỉ khi có --prebuild-bg) -----------------------------------------------------
# Hook SessionStart gọi cờ này ở MỌI phiên cloud, kể cả phiên mở từ snapshot (setup script của môi trường không chạy
# lại ở các phiên đó, nên tiến trình nền khởi động từ setup script chỉ có ở phiên dựng snapshot). Dựng đúng hai thứ gate nhẹ cần, cùng lệnh và cùng CARGO_INCREMENTAL=0 với
# gate.sh, nên lần gate đầu chỉ dựng phần đã sửa: `cargo clippy --workspace --all-targets` và binary `autoxide`
# (`cargo xtask regen --check`). `target/` đã nóng thì hai lệnh xong trong vài giây.
# Cái giá: cargo khoá `target/` suốt lúc dựng (vài phút trên máy lạnh); lệnh cargo gõ trong lúc đó chờ khoá rồi
# dùng lại kết quả, không dựng hai lần. `flock` giữ cho chỉ một bản chạy (resume phiên gọi lại hook).
if [ "$PREBUILD_BG" = 1 ]; then
  PREBUILD_LOG=/tmp/autoxide-prebuild.log
  free_gb="$(df -Pk . 2>/dev/null | awk 'NR==2 {print int($4 / 1048576)}' || true)"
  if ! command -v flock >/dev/null 2>&1 || ! command -v setsid >/dev/null 2>&1; then
    log "bỏ qua biên dịch nền: thiếu flock hay setsid"
  elif [ "${free_gb:-0}" -lt 15 ]; then
    log "bỏ qua biên dịch nền: đĩa trống ${free_gb:-?} GB (< 15 GB)"
  elif ! flock -n "$PREBUILD_LOCK" true; then
    log "biên dịch nền: đang chạy từ trước, log: $PREBUILD_LOG"
  else
    # setsid + chuyển hết stdin/stdout/stderr: tiến trình tách khỏi hook, hook không chờ nó. Ghi nối (>>) để bản
    # thứ hai lỡ khởi động (flock -n thoát ngay) không xoá log của bản đang chạy.
    # shellcheck disable=SC2016
    setsid nohup flock -n "$PREBUILD_LOCK" bash -c '
      export CARGO_INCREMENTAL=0
      echo "biên dịch nền bắt đầu: $(date -u +%FT%TZ)"
      nice -n 10 cargo clippy --workspace --all-targets --locked -- -D warnings &&
        nice -n 10 cargo build --locked -p autoxide --bin autoxide &&
        echo "biên dịch nền xong: $(date -u +%FT%TZ)" ||
        echo "biên dịch nền lỗi (gate sẽ báo lại khi chạy): $(date -u +%FT%TZ)"
    ' >>"$PREBUILD_LOG" 2>&1 </dev/null &
    log "biên dịch nền đã bắt đầu (clippy + binary autoxide), log: $PREBUILD_LOG; lệnh cargo gõ lúc này sẽ chờ tới khi xong"
  fi
fi

log "xong. Chạy ./gate.sh --quick"
