#!/usr/bin/env bash
# Đo hiệu năng và chịu tải qua API THẬT: binary release, `autoxide serve` thật,
# TCP thật, đăng nhập thật (access token, API key), database thật. Xem docs/BENCHMARKS.md.
#
#   scripts/loadtest.sh                                   # SQLite (file tạm)
#   LOADTEST_DATABASE_URL=postgres://u:p@host:5432/db scripts/loadtest.sh   # database PHẢI trống
#
# Cần: cargo, curl, python3, oha (`cargo install oha --locked`).
# Biến (không bắt buộc): LOADTEST_DURATION (mặc định 10s), LOADTEST_CONNECTIONS (64),
# LOADTEST_RAMP ("1 16 64 256 1024"), LOADTEST_PORT (18080), LOADTEST_BINARY (binary có sẵn,
# không build).
#
# Chế độ chạy dài (soak): LOADTEST_SOAK=15m chạy hỗn hợp đọc / ghi / file / MCP liên tục
# trong thời gian đó, đo bộ nhớ (RSS), số file đang mở của máy chủ và số kết nối
# PostgreSQL mỗi 30 giây, rồi kết luận có rò rỉ hay không — thay cho các bài đo ngắn.
#
# Chế độ nhiều khách: LOADTEST_TENANCY=multi chạy máy chủ ở AUTOXIDE_TENANCY_MODE=multi
# với 100 khách trên database chính và 10 khách có database SQLite riêng, rồi thêm bài đo đọc /
# list / ghi của người dùng một khách chung và một khách riêng (chọn khách bằng credential).
# LOADTEST_TENANTS (100) và LOADTEST_DEDICATED (10) đổi số khách.
#
# Rate limit theo API key: LOADTEST_RATE_LIMIT_STORE=memory|database bật giới hạn theo
# API key (1 000 000 request/phút để không có 429, burst LOADTEST_RATE_LIMIT_BURST, mặc định 30 như
# cấu hình mặc định — lô của `database` là burst / 4) để đo chi phí đếm mỗi request.
# LOADTEST_ONLY=api_key chỉ chạy bài GET /auth/me bằng API key (so nhanh trước / sau).
# LOADTEST_ONLY=idempotency chỉ chạy cùng lệnh ghi có và không có `Idempotency-Key` (giá của key).
# LOADTEST_ONLY=events đo tốc độ giao event (bên nhận audit) so với tốc độ ghi, xem khối `events` bên dưới.
# LOADTEST_ONLY=find chỉ chạy tìm xuyên module (`GET /kernel/find`) ở 50 kết nối, và đọc thường trong lúc tìm.
# LOADTEST_ONLY=queries (chỉ PostgreSQL, cần `shared_preload_libraries = 'pg_stat_statements'`) đếm câu SQL mỗi request
# của các đường nóng bằng `scripts/load-queries.py` — đăng nhập, refresh, xác thực, danh sách, tạo có idempotency,
# ghi có event, MCP, GraphQL — trên máy chủ chạy lại ở AUTOXIDE_PROCESS_ROLE=api (không worker làm lẫn số).
#
# Bộ dữ liệu cỡ thật: LOADTEST_DATASET=small|full|large sinh dữ liệu của mọi module bằng `scripts/bench-seed.sh`
# (binary build với `--features bench-seed`) trước các bài đo, để danh sách và tìm chạy trên dữ liệu cỡ thật
# (BENCH_SCALE, BENCH_NEIGHBOURS chuyển thẳng cho script đó). LOADTEST_ONLY=modules đo đường nóng của mọi module
# (list có lọc / trang sau, đọc một bản ghi, ghi, MCP, GraphQL); LOADTEST_ONLY=plans in kế hoạch truy vấn (EXPLAIN) của
# các list chính trên database đo.
#
# Đo hằng tuần trên CI (`.github/workflows/load.yml`): LOADTEST_ONLY=hot chỉ chạy các đường nóng (đăng nhập,
# list có pagination, tạo bản ghi, MCP tools/call, đọc có xác thực) và LOADTEST_JSON_OUT=<file> ghi thêm mỗi bài
# một dòng JSON (name, connections, rps, p50/p95/p99 tính bằng mili giây, tỉ lệ 2xx, CPU ms của máy chủ mỗi request) cho `scripts/load-compare.py`
# so với `docs/quality/load-baseline.json`. Số liệu CI là số của runner chung, nhiễu: dùng ngưỡng rộng, không so tuyệt đối.
#
# Máy tạo tải và máy chủ chạy chung một máy nên tranh CPU: số đo là cận dưới, dùng để so
# trước / sau một thay đổi trên cùng máy.

set -euo pipefail
cd "$(dirname "$0")/.."

DURATION="${LOADTEST_DURATION:-10s}"
CONNECTIONS="${LOADTEST_CONNECTIONS:-64}"
RAMP="${LOADTEST_RAMP:-1 16 64 256 1024}"
PORT="${LOADTEST_PORT:-18080}"
BASE="http://127.0.0.1:${PORT}"
PASSWORD="correct horse battery staple"

for tool in cargo curl python3 oha; do
  command -v "$tool" >/dev/null || { echo "loadtest: '$tool' not found" >&2; exit 1; }
done

# LOADTEST_BINARY: đo một binary có sẵn (vd bản trước một thay đổi, để so trước / sau trên
# cùng máy) thay vì build mới.
if [ -n "${LOADTEST_BINARY:-}" ]; then
  BINARY="$LOADTEST_BINARY"
else
  if [ -n "${LOADTEST_DATASET:-}" ]; then
    cargo build --release --locked -q -p autoxide --features bench-seed
  else
    cargo build --release --locked -q -p autoxide
  fi
  BINARY="$PWD/target/release/autoxide"
fi
REPO="$PWD"
# LOADTEST_SEEDED=<thư mục>: đo lại trên database đã gieo sẵn (một lần gieo `large` mất hàng chục phút) — thư mục
# làm việc của lần gieo trước (có `bench-ids.json`, file SQLite nếu có); cần cùng LOADTEST_DATABASE_URL và
# AUTOXIDE_SECRET_KEY như lúc gieo (mã băm người nhận thư dùng khoá đó). Không migrate, không tạo lại dữ liệu, không xoá.
SEEDED="${LOADTEST_SEEDED:-}"
WORK="${SEEDED:-$(mktemp -d)}"
SERVER=""
cleanup() {
  [ -n "$SERVER" ] && kill "$SERVER" 2>/dev/null && wait "$SERVER" 2>/dev/null
  [ -n "$SEEDED" ] || rm -rf "$WORK"
}
trap cleanup EXIT
cd "$WORK"

export DATABASE_URL="${LOADTEST_DATABASE_URL:-sqlite://data/autoxide.sqlite}"
export AUTOXIDE_HTTP_ADDRESS="127.0.0.1:${PORT}"
# Đo máy chủ, không đo bộ giới hạn request: tắt rate limiting (mặc định 600 request mỗi
# phút mỗi địa chỉ — một máy tạo tải sẽ bị chặn ngay).
export AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE=0
# Backup định kỳ chạy ngay lần khởi động đầu (chưa có bản nào) và chép mọi bảng trong lúc đo: trên dữ liệu lớn ghi
# chậm đi 25–35%. Tắt để đo máy chủ, không đo backup.
export AUTOXIDE_BACKUP_INTERVAL_HOURS=0
# 60 thông báo nền tảng tới cùng một admin: bỏ giới hạn 20 tin mỗi giờ cho một người nhận.
export AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR=10000
# Cả giới hạn theo API key: không thì bài đo API key chỉ đo câu trả lời 429.
export AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE=0
# Một máy tạo tải = một địa chỉ: giới hạn 256 kết nối mỗi địa chỉ làm bậc 1024 kết nối của bài tăng dần chỉ đo
# việc từ chối kết nối. Tắt để đo máy chủ.
export AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP=0
if [ -n "${LOADTEST_RATE_LIMIT_STORE:-}" ]; then
  export AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE=1000000
  export AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST="${LOADTEST_RATE_LIMIT_BURST:-30}"
  export AUTOXIDE_HTTP_RATE_LIMIT_STORE="$LOADTEST_RATE_LIMIT_STORE"
fi
export AUTOXIDE_LOG_LEVEL=warn
export AUTOXIDE_AUTH_TOKEN_SECRET="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
export AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS=86400
export AUTOXIDE_FILES_MAX_BYTES=1048576
TENANCY="${LOADTEST_TENANCY:-single}"
# Bộ `large` có khách hàng xóm (mỗi khách 1/4 dữ liệu của khách đo): cần chế độ nhiều khách để tạo chúng, và để mọi
# list thật sự phải lọc theo khách trên bảng chung.
if [ "$TENANCY" = multi ] || [ "${LOADTEST_DATASET:-}" = large ]; then
  export AUTOXIDE_TENANCY_MODE=multi
  export AUTOXIDE_SECRET_KEY="${AUTOXIDE_SECRET_KEY:-$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')}"
fi

if [ -z "$SEEDED" ]; then
"$BINARY" migrate up >/dev/null
printf '%s' "$PASSWORD" | "$BINARY" user create --email admin@example.com --name Admin \
  --admin --password-stdin >/dev/null
fi
if [ "$TENANCY" = multi ]; then
  # Khách chung: dữ liệu nằm cùng database chính. Khách riêng: mỗi khách một file SQLite.
  # Lệnh CLI in cảnh báo cấu hình (chưa đặt SMTP…) ra stderr: bỏ đi cho bảng kết quả gọn.
  for i in $(seq 1 "${LOADTEST_TENANTS:-100}"); do
    "$BINARY" tenant create --slug "s$i" --name "Shared $i" >/dev/null 2>&1
  done
  mkdir -p dedicated
  for i in $(seq 1 "${LOADTEST_DEDICATED:-10}"); do
    printf '%s' "sqlite://$PWD/dedicated/d$i.sqlite?mode=rwc" \
      | "$BINARY" placement add "d$i" --kind dedicated --url - >/dev/null 2>&1
  done
  "$BINARY" migrate up --all >/dev/null 2>&1
  for i in $(seq 1 "${LOADTEST_DEDICATED:-10}"); do
    "$BINARY" tenant create --slug "d$i" --name "Dedicated $i" --placement "d$i" >/dev/null 2>&1
  done
  for slug in s1 s2 d1; do
    printf '%s' "$PASSWORD" | "$BINARY" user create --tenant "$slug" --email "admin@$slug.example" \
      --name Admin --admin --password-stdin >/dev/null 2>&1
  done
fi
if [ -n "${LOADTEST_DATASET:-}" ] && [ -z "$SEEDED" ]; then
  echo "Sinh bộ dữ liệu '$LOADTEST_DATASET'…"
  BENCH_BINARY="$BINARY" "$REPO/scripts/bench-seed.sh" "$LOADTEST_DATASET"
fi
"$BINARY" serve >serve.log 2>&1 &
SERVER=$!
# Chờ sẵn sàng tới 2 phút: trên bộ dữ liệu `full`, SQLite lập thống kê lúc mở (vài giây).
for _ in $(seq 1 1200); do curl -sf "$BASE/health/ready" >/dev/null && break; sleep 0.1; done
curl -sf "$BASE/health/ready" >/dev/null || { echo "loadtest: server not ready; log:" >&2; tail -20 serve.log >&2; exit 1; }

json() { python3 -c "import sys,json; print(json.load(sys.stdin)$1)"; }
# Mọi POST đã đăng nhập cần `Idempotency-Key`; khoá mới cho mỗi lần gọi.
new_key() { cat /proc/sys/kernel/random/uuid; }
post() { curl -sf "$BASE$1" -H "authorization: Bearer $TOKEN" -H "idempotency-key: $(new_key)" -H 'content-type: application/json' -d "$2"; }
# Mã TOTP (RFC 6238: SHA-1, 6 chữ số, 30 giây) kế tiếp của tài khoản có file $1 (dòng 1: secret base32, dòng 2: bước
# 30 giây vừa dùng), chỉ thư viện chuẩn của Python. Máy chủ không nhận lại mã của bước đã dùng và nhận lệch một bước: lấy
# bước sau bước vừa dùng, chờ (tối đa 30 giây) khi bước đó còn quá xa; ghi lại bước đã lấy.
totp_code() {
  python3 -c 'import base64,hmac,struct,sys,time
lines=open(sys.argv[1]).read().split(); s=lines[0]; last=int(lines[1]) if len(lines)>1 else 0
step=max(int(time.time())//30, last+1)
while step > int(time.time())//30 + 1: time.sleep(0.25)
key=base64.b32decode(s+"="*(-len(s)%8)); mac=hmac.new(key,struct.pack(">Q",step),"sha1").digest()
o=mac[-1]&15; open(sys.argv[1],"w").write("%s\n%d\n"%(s,step))
print("%06d"%((struct.unpack(">I",mac[o:o+4])[0]&0x7fffffff)%1000000))' "$1"
}
# Đăng nhập quản trị viên $2 ở khách $1 như người thật (role `admin` đòi MFA); in trường $3 của phiên (`access_token`,
# `refresh_token`). Chưa bật MFA: bật TOTP qua REST, giữ secret (và bước vừa dùng) trong thư mục làm việc. Đã bật:
# `/login` (202, `mfa_token`) rồi `/login/mfa`.
admin_sign_in() {
  local slug="$1" email="$2" field="$3" answer token secret file="$WORK/totp-$2"
  answer="$(curl -sf "$BASE/api/v1/auth/login" -H 'content-type: application/json' -H "autoxide-tenant: $slug" \
    -d "{\"email\":\"$email\",\"password\":\"$PASSWORD\"}")"
  if echo "$answer" | grep -q '"mfa_token"'; then
    answer="$(curl -sf "$BASE/api/v1/auth/login/mfa" -H 'content-type: application/json' -H "autoxide-tenant: $slug" \
      -d "{\"mfa_token\":\"$(echo "$answer" | json '["data"]["mfa_token"]')\",\"code\":\"$(totp_code "$file")\"}")"
  else
    token="$(echo "$answer" | json '["data"]["access_token"]')"
    secret="$(curl -sf "$BASE/api/v1/auth/me/mfa/totp" -H "authorization: Bearer $token" -H "idempotency-key: $(new_key)" \
      -H 'content-type: application/json' -d "{\"current_password\":\"$PASSWORD\"}" | json '["data"]["secret"]')"
    # Chưa dùng mã nào: xác nhận bằng mã của bước hiện tại; `totp_code` lo các lần sau.
    printf '%s\n%d\n' "$secret" $(( $(date +%s) / 30 - 1 )) >"$file"
    curl -sf "$BASE/api/v1/auth/me/mfa/totp/confirm" -H "authorization: Bearer $token" -H "idempotency-key: $(new_key)" \
      -H 'content-type: application/json' -d "{\"code\":\"$(totp_code "$file")\"}" >/dev/null
  fi
  echo "$answer" | json "[\"data\"][\"$field\"]"
}

# Chế độ multi: trước khi đăng nhập, request chọn khách bằng header (khách nền tảng tên `default`).
TOKEN="$(admin_sign_in default admin@example.com access_token)"
API_KEY="$(post /api/v1/auth/api-keys "{\"name\":\"loadtest\",\"permissions\":[\"auth.users.read\"],\"current_password\":\"$PASSWORD\"}" \
  | json '["data"]["key"]')"
# Dữ liệu cho list: 120 người dùng (mỗi người tạo một event → audit log có dữ liệu).
# Trên database đã gieo sẵn: người dùng đã có, lấy một người trong bộ gieo.
if [ -z "$SEEDED" ]; then
for i in $(seq 1 120); do
  post /api/v1/auth/users "{\"email\":\"user$i@example.com\",\"name\":\"User $i\"}" >/dev/null
done
BOB="$(post /api/v1/auth/users '{"email":"bob@example.com","name":"Bob"}' | json '["data"]["id"]')"
else
BOB="$(python3 -c "import json; print(json.load(open('bench-ids.json'))['users'][3])")"
fi
head -c 16384 /dev/urandom >file.bin
# Tải file lên qua đường chung: bắt đầu lượt, PUT nội dung tới đích được cấp (link tương đối về chính máy chủ khi lưu
# trên ổ đĩa), hoàn tất. In id của file.
upload_file() {
  local started url id
  started="$(post /api/v1/files/uploads "{\"name\":\"$1\",\"content_type\":\"application/octet-stream\",\"size\":$(stat -c %s "$2")}")"
  id="$(echo "$started" | json '["data"]["id"]')"
  url="$(echo "$started" | json '["data"]["target"]["url"]')"
  case "$url" in /*) url="$BASE$url" ;; esac
  curl -sf -X PUT "$url" --data-binary @"$2" >/dev/null
  curl -sf -X POST "$BASE/api/v1/files/uploads/$id/complete" -H "authorization: Bearer $TOKEN" \
    -H "idempotency-key: $(new_key)" >/dev/null
  echo "$id"
}
FILE="$(upload_file seed.bin file.bin)"
UPLOAD_BODY='{"name":"load.bin","content_type":"application/octet-stream","size":4096}'
sleep 2 # để bộ phát event ghi audit log

AUTH="authorization: Bearer $TOKEN"
MCP_BODY='{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"auth.whoami","arguments":{}}}'

GRAPHQL_BODY='{"query":"{ auth_list_users(first: 50) { nodes { id email name } } }"}'
if [ -z "${LOADTEST_ONLY:-}" ] || [ "${LOADTEST_ONLY:-}" = queries ] || [ "${LOADTEST_ONLY:-}" = idempotency ]; then
  # Dữ liệu cho các danh sách còn lại: 60 đơn vị tổ chức, 60 webhook, 60 thông báo trong hộp của admin.
  ROOT="$(curl -sf "$BASE/api/v1/organizations/units?limit=1" -H "$AUTH" | json '["data"][0]["id"]')"
  post /api/v1/organizations/unit-types '{"code":"store","name":"Store"}' >/dev/null
  for i in $(seq 1 60); do
    post /api/v1/organizations/units "{\"parent_id\":\"$ROOT\",\"unit_type\":\"store\",\"name\":\"Store $i\"}" >/dev/null
    post /api/v1/webhooks "{\"url\":\"https://hooks.example.com/$i\",\"events\":[\"*\"]}" >/dev/null
    # Thông báo của nền tảng (admin ở khách nền tảng): job gửi tới quản trị viên mọi khách, có cả admin này.
    post /api/v1/notifications/platform-notices "{\"category\":\"transactional\",\"title\":\"T $i\",\"body\":\"B $i\"}" >/dev/null
  done
  sleep 3 # để worker giao thông báo vào hộp và ghi audit log
  # Thông báo nền tảng qua hai lượt job (chia theo khách, rồi giao): đợi tới khi đủ 60 tin trong hộp (tối đa 60 giây).
  for _ in $(seq 1 120); do
    INBOX="$(curl -sf "$BASE/api/v1/notifications/me/inbox?limit=100" -H "$AUTH" | json '["data"].__len__()')"
    [ "$INBOX" -ge 60 ] && break
    sleep 0.5
  done
  UNIT_BODY="{\"parent_id\":\"$ROOT\",\"unit_type\":\"store\",\"name\":\"Load\"}"
fi

if [ "${LOADTEST_ONLY:-}" = queries ]; then
  [[ "$DATABASE_URL" == postgres* ]] || { echo "loadtest: LOADTEST_ONLY=queries needs PostgreSQL" >&2; exit 1; }
  psql "$DATABASE_URL" -qc 'CREATE EXTENSION IF NOT EXISTS pg_stat_statements' >/dev/null
  REFRESH="$(admin_sign_in default admin@example.com refresh_token)"
  kill "$SERVER" && wait "$SERVER" 2>/dev/null || true
  AUTOXIDE_PROCESS_ROLE=api "$BINARY" serve >serve.log 2>&1 &
  SERVER=$!
  for _ in $(seq 1 1200); do curl -sf "$BASE/health/ready" >/dev/null && break; sleep 0.1; done
  python3 "$REPO/scripts/load-queries.py" "$BASE" "$DATABASE_URL" "$TOKEN" "$API_KEY" "$REFRESH" "$BOB" "$PASSWORD"
  exit 0
fi

# Thời gian CPU (user + system, đơn vị tick) máy chủ đã dùng: trường 14 và 15 của /proc/<pid>/stat.
server_cpu_ticks() {
  awk '{ print $14 + $15 }' "/proc/$SERVER/stat"
}

# run <tên> <số kết nối> <tham số oha…>
run() {
  local name="$1" connections="$2"
  shift 2
  local cpu_before cpu_after
  cpu_before="$(server_cpu_ticks)"
  # `--unique-key` (chỉ cho đường ghi POST): mỗi request một `Idempotency-Key` khác nhau, việc `oha` không làm được.
  if [ "${1:-}" = --unique-key ]; then
    shift
    python3 "$REPO/scripts/load-write.py" -z "$DURATION" -c "$connections" "$@" >result.json
  else
    oha --no-tui -z "$DURATION" -c "$connections" --output-format json "$@" >result.json
  fi
  cpu_after="$(server_cpu_ticks)"
  python3 - "$name" "$connections" "$((cpu_after - cpu_before))" "$(getconf CLK_TCK)" <<'PY'
import json, os, sys
name, connections = sys.argv[1], sys.argv[2]
cpu_ticks, clk_tck = int(sys.argv[3]), int(sys.argv[4])
r = json.load(open("result.json"))
s, p = r["summary"], r["latencyPercentiles"]
codes = r.get("statusCodeDistribution", {})
# Request đang bay khi hết giờ bị oha cắt: không phải lỗi của máy chủ.
dist = {k: v for k, v in r.get("errorDistribution", {}).items() if k != "aborted due to deadline"}
errors = sum(dist.values())
ok = sum(v for k, v in codes.items() if k.startswith("2"))
total = sum(codes.values()) + errors
ms = lambda v: f"{(v or 0) * 1000:8.2f}"
# CPU của tiến trình máy chủ (user + system, mọi thread) chia cho số request: chi phí thật của một request, ít phụ
# thuộc số kết nối và máy tạo tải hơn request/s.
cpu_ms = 1000 * cpu_ticks / clk_tck / max(total, 1)
out = os.environ.get("LOADTEST_JSON_OUT")
if out:
    with open(out, "a") as handle:
        handle.write(json.dumps({
            "name": name, "connections": int(connections), "rps": s["requestsPerSec"],
            "p50_ms": (p.get("p50") or 0) * 1000, "p95_ms": (p.get("p95") or 0) * 1000,
            "p99_ms": (p.get("p99") or 0) * 1000, "ok_ratio": ok / max(total, 1),
            "cpu_ms_per_request": cpu_ms,
        }) + "\n")
bad = {k: v for k, v in codes.items() if not k.startswith("2")}
note = (f"  non-2xx {bad}" if bad else "") + (f"  errors {dist}" if errors else "")
print(f"| {name:<34} | {connections:>5} | {s['requestsPerSec']:>9.0f} | {ms(p.get('p50'))} | {ms(p.get('p95'))} | {ms(p.get('p99'))} | {cpu_ms:7.3f} | {100 * ok / max(total, 1):6.2f}% |{note}")
PY
}

backend="SQLite"; [[ "$DATABASE_URL" == postgres* ]] && backend="PostgreSQL"

# LOADTEST_ONLY=events: tốc độ giao event so với tốc độ ghi. Ghi `PATCH /auth/users/{id}` (mỗi lần một event) trong
# LOADTEST_DURATION, rồi chờ module `audit` (bên nhận mọi event) ghi đủ: in số event sinh ra, số đã ghi audit lúc hết
# đợt ghi, và tốc độ giao = số event / thời gian từ lúc bắt đầu ghi tới khi audit ghi đủ.
if [ "${LOADTEST_ONLY:-}" = events ]; then
  audit_total() { curl -sf "$BASE/api/v1/audit?limit=1&count=true" -H "$AUTH" | json '["pagination"]["total"]'; }
  now() { date +%s.%N; }
  sleep 3
  before="$(audit_total)"
  started="$(now)"
  oha --no-tui -z "$DURATION" -c "$CONNECTIONS" --output-format json -m PATCH -H "$AUTH" -T application/json \
    -d '{"name":"Robert"}' "$BASE/api/v1/auth/users/$BOB" >result.json
  burst="$(now)"
  produced="$(python3 -c 'import json; c = json.load(open("result.json"))["statusCodeDistribution"]; print(sum(v for k, v in c.items() if k.startswith("2")))')"
  during="$(( $(audit_total) - before ))"
  target="$(( before + produced ))"
  for _ in $(seq 1 3000); do [ "$(audit_total)" -ge "$target" ] && break; sleep 0.2; done
  finished="$(now)"
  python3 - "$backend" "$produced" "$during" "$started" "$burst" "$finished" "$(audit_total)" "$target" <<'PY'
import sys
backend, produced, during = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
started, burst, finished = map(float, sys.argv[4:7])
total, target = int(sys.argv[7]), int(sys.argv[8])
write = burst - started
drain = finished - started
print(f"## Event {backend}: {produced} event sinh trong {write:.1f} s ({produced / write:.0f}/s); "
      f"audit đã ghi {during} lúc hết đợt ghi; ghi đủ sau {drain:.1f} s → giao {produced / drain:.0f} event/s"
      + ("" if total >= target else f"  CHƯA ĐỦ: thiếu {target - total}"))
PY
  exit 0
fi

soak() {
  local duration="$1" pids=() samples=soak.csv
  echo "## Soak $backend — $duration, $(nproc) CPU"
  # Hỗn hợp chạy song song. Ghi có giới hạn tốc độ (-q) để đĩa không đầy sau vài phút.
  oha --no-tui -z "$duration" -c 16 --output-format json -H "$AUTH" "$BASE/api/v1/auth/me" >soak-read.json & pids+=($!)
  oha --no-tui -z "$duration" -c 8 --output-format json -H "$AUTH" "$BASE/api/v1/auth/users?limit=50" >soak-list.json & pids+=($!)
  oha --no-tui -z "$duration" -c 8 --output-format json -m POST -H "$AUTH" -H 'accept: application/json, text/event-stream' -T application/json -d "$MCP_BODY" "$BASE/mcp" >soak-mcp.json & pids+=($!)
  oha --no-tui -z "$duration" -c 8 --output-format json -H "$AUTH" "$BASE/api/v1/files/$FILE/content" >soak-download.json & pids+=($!)
  oha --no-tui -z "$duration" -c 8 -q 200 --output-format json -m PATCH -H "$AUTH" -T application/json -d '{"name":"Robert"}' "$BASE/api/v1/auth/users/$BOB" >soak-write.json & pids+=($!)
  python3 "$REPO/scripts/load-write.py" -z "$duration" -c 4 -q 20 -m POST -H "$AUTH" -T application/json -d "$UPLOAD_BODY" "$BASE/api/v1/files/uploads" >soak-upload.json & pids+=($!)
  echo "seconds,rss_mib,open_fds,db_connections" >"$samples"
  local start=$SECONDS
  while kill -0 "${pids[0]}" 2>/dev/null; do
    local rss fds db=""
    rss=$(awk '/VmRSS/ {printf "%.1f", $2 / 1024}' "/proc/$SERVER/status")
    fds=$(ls "/proc/$SERVER/fd" | wc -l)
    if [[ "$DATABASE_URL" == postgres* ]] && command -v psql >/dev/null; then
      db=$(psql "$DATABASE_URL" -tAc "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database()" 2>/dev/null || true)
    fi
    echo "$((SECONDS - start)),$rss,$fds,$db" >>"$samples"
    sleep 30
  done
  wait "${pids[@]}"
  python3 - "$samples" <<'PY'
import csv, glob, json, sys
rows = list(csv.DictReader(open(sys.argv[1])))
print("\n| Giây | RSS MiB | File mở | Kết nối DB |\n| ---: | ---: | ---: | ---: |")
for r in rows:
    print(f"| {r['seconds']} | {r['rss_mib']} | {r['open_fds']} | {r['db_connections'] or '-'} |")
total = ok = 0
print("\n| Luồng | Request | Request/s | p99 ms | Thành công |\n| --- | ---: | ---: | ---: | ---: |")
for path in sorted(glob.glob("soak-*.json")):
    r = json.load(open(path))
    codes = r.get("statusCodeDistribution", {})
    errors = {k: v for k, v in r.get("errorDistribution", {}).items() if k != "aborted due to deadline"}
    n = sum(codes.values()) + sum(errors.values())
    good = sum(v for k, v in codes.items() if k.startswith("2"))
    total += n; ok += good
    print(f"| {path[5:-5]} | {n} | {r['summary']['requestsPerSec']:.0f} | {r['latencyPercentiles']['p99'] * 1000:.1f} | {100 * good / max(n, 1):.3f}% |")
# Bỏ 2 phút đầu (bộ nhớ đệm, pool đang ấm lên); so nửa sau với nửa đầu của phần còn lại.
steady = [r for r in rows if int(r["seconds"]) >= 120] or rows
half = len(steady) // 2 or 1
first = max(float(r["rss_mib"]) for r in steady[:half])
last = max(float(r["rss_mib"]) for r in steady[half:]) if steady[half:] else first
growth = 100 * (last - first) / first
# File mở cũng so đỉnh nửa sau với đỉnh nửa đầu: số kết nối dao động theo tải là bình
# thường, chỉ tăng dần mãi mới là rò.
fds = [int(r["open_fds"]) for r in steady]
fds_first = max(fds[:half])
fds_last = max(fds[half:]) if fds[half:] else fds_first
print(f"\nTổng {total} request, thành công {100 * ok / max(total, 1):.3f}%. RSS đỉnh nửa đầu {first:.1f} MiB, nửa sau {last:.1f} MiB ({growth:+.1f}%). File mở đỉnh nửa đầu {fds_first}, nửa sau {fds_last}.")
print("Kết luận:", "không thấy rò rỉ" if growth < 10 and fds_last - fds_first < 20 else "CẦN XEM: bộ nhớ hoặc file mở tăng dần")
PY
}

if [ -n "${LOADTEST_SOAK:-}" ]; then
  soak "$LOADTEST_SOAK"
  curl -sf "$BASE/health/ready" >/dev/null && echo "Máy chủ vẫn sẵn sàng sau tải."
  echo "Dòng ERROR trong log máy chủ: $(grep -c 'ERROR' serve.log || true)"
  exit 0
fi
echo "## $backend ($TENANCY) — $(nproc) CPU, ${DURATION} mỗi bài"
echo
echo "| Bài đo                             | Kết nối |  Request/s |   p50 ms |   p95 ms |   p99 ms | CPU ms/req |  Thành công |"
echo "| ---------------------------------- | ----: | --------: | -------: | -------: | -------: | ------: | ------: |"
if [ "${LOADTEST_ONLY:-}" = hot ]; then
  # Đăng nhập chậm có chủ ý (Argon2id): 8 kết nối, tối đa 20 lần/giây — chạy hết công suất thì máy chủ trả 429 để tự bảo vệ,
  # và p95 của một cuộc đăng nhập bình thường mới là thứ cần theo dõi.
  run "login"          8 -q 20 -m POST -H 'autoxide-tenant: default' -T application/json -d "{\"email\":\"admin@example.com\",\"password\":\"$PASSWORD\"}" "$BASE/api/v1/auth/login"
  run "read (auth/me)" "$CONNECTIONS" -H "$AUTH" "$BASE/api/v1/auth/me"
  run "list (page of 50)" "$CONNECTIONS" -H "$AUTH" "$BASE/api/v1/auth/users?limit=50"
  run "start upload (4 KiB)" "$CONNECTIONS" --unique-key -m POST -H "$AUTH" -T application/json -d "$UPLOAD_BODY" "$BASE/api/v1/files/uploads"
  run "mcp tools/call" "$CONNECTIONS" -m POST -H "$AUTH" -H 'accept: application/json, text/event-stream' -T application/json -d "$MCP_BODY" "$BASE/mcp"
  curl -sf "$BASE/health/ready" >/dev/null || { echo "Máy chủ không còn sẵn sàng sau tải" >&2; exit 1; }
  exit 0
fi
if [ "${LOADTEST_ONLY:-}" = modules ] || [ "${LOADTEST_ONLY:-}" = plans ]; then
  # Đường nóng của mọi module trên bộ dữ liệu của `scripts/bench-seed.sh` (LOADTEST_DATASET): list trang đầu, list có
  # lọc, trang sau (cursor của trang đầu), đọc một bản ghi, ghi, MCP tools/call, GraphQL. ID mẫu lấy từ `bench-ids.json`
  # mà lệnh gieo ghi. Tên bài đo là khoá của `docs/quality/load-baseline.json`.
  [ -f bench-ids.json ] || { echo "loadtest: LOADTEST_ONLY=$LOADTEST_ONLY needs LOADTEST_DATASET" >&2; exit 1; }
  ids() { python3 -c "import json,sys; d=json.load(open('bench-ids.json')); print(d$1)"; }
  ADMIN="$(ids '["admins"][0]')"
  USER_ID="$(ids '["users"][7]')"
  AUDIT_ID="$(ids '["audit.entries"][100]')"
  ENDPOINT="$(ids '["webhooks.endpoints"][0]')"
  REGION="$(ids '["organizations.regions"][0]')"
  GROUP="$(ids '["organizations.groups"][0]')"
  REQUEST="$(ids '["privacy.requests"][0]')"
  ADMIN_FILE="$(ids '["files.admin_files"][0]')"
  # URL của trang thứ hai: cursor của trang đầu (`pagination.next_cursor`), mã hoá cho query string.
  next_page() {
    local cursor
    cursor="$(curl -sf "$BASE$1" -H "$AUTH" | python3 -c 'import json,sys,urllib.parse; print(urllib.parse.quote(json.load(sys.stdin)["pagination"]["next_cursor"], safe=""))')"
    echo "$BASE$1&cursor=$cursor"
  }
  if [ "$LOADTEST_ONLY" = plans ]; then
    [[ "$DATABASE_URL" == postgres* ]] || { echo "loadtest: LOADTEST_ONLY=plans needs PostgreSQL" >&2; exit 1; }
    python3 "$REPO/scripts/load-plans.py" capture "$BASE" "$TOKEN" "$DATABASE_URL" "$PWD/bench-ids.json" \
      "${LOADTEST_PLANS_OUT:-$REPO/target/plans-statements.json}"
    exit 0
  fi
  mcp() { echo "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"; }
  MCP_ACCEPT='accept: application/json, text/event-stream'
  STORE="$(ids '["organizations.stores"][0]')"
  C="$CONNECTIONS"
  # Kernel và auth (bảng người dùng cỡ thật).
  run "login"                          8 -q 20 -m POST -H 'autoxide-tenant: default' -T application/json -d "{\"email\":\"admin@example.com\",\"password\":\"$PASSWORD\"}" "$BASE/api/v1/auth/login"
  run "read (auth/me)"                 "$C" -H "$AUTH" "$BASE/api/v1/auth/me"
  run "list (page of 50)"              "$C" -H "$AUTH" "$BASE/api/v1/auth/users?limit=50"
  run "auth: users next page"          "$C" -H "$AUTH" "$(next_page '/api/v1/auth/users?limit=50')"
  run "auth: users search=garden"      "$C" -H "$AUTH" "$BASE/api/v1/auth/users?limit=50&search=garden"
  run "auth: user by id"               "$C" -H "$AUTH" "$BASE/api/v1/auth/users/$USER_ID"
  run "start upload (4 KiB)"           "$C" --unique-key -m POST -H "$AUTH" -T application/json -d "$UPLOAD_BODY" "$BASE/api/v1/files/uploads"
  run "mcp tools/call"                 "$C" -m POST -H "$AUTH" -H "$MCP_ACCEPT" -T application/json -d "$MCP_BODY" "$BASE/mcp"
  run "mcp: auth.list_users (50)"      "$C" -m POST -H "$AUTH" -H "$MCP_ACCEPT" -T application/json -d "$(mcp auth.list_users '{"limit":50}')" "$BASE/mcp"
  run "graphql: auth_list_users (50)"  "$C" -m POST -H "$AUTH" -T application/json -d "$GRAPHQL_BODY" "$BASE/api/v1/graphql"
  run "auth: PATCH user (write + event)" "$C" -m PATCH -H "$AUTH" -T application/json -d '{"name":"Robert"}' "$BASE/api/v1/auth/users/$USER_ID"
  # organizations
  run "organizations: units"           "$C" -H "$AUTH" "$BASE/api/v1/organizations/units?limit=50"
  run "organizations: units next page" "$C" -H "$AUTH" "$(next_page '/api/v1/organizations/units?limit=50')"
  run "organizations: units of a region" "$C" -H "$AUTH" "$BASE/api/v1/organizations/units?limit=50&parent_id=$REGION"
  run "organizations: units type=store" "$C" -H "$AUTH" "$BASE/api/v1/organizations/units?limit=50&type=store"
  run "organizations: group members"   "$C" -H "$AUTH" "$BASE/api/v1/organizations/groups/$GROUP/members?limit=50"
  run "organizations: create unit (key)" "$C" --unique-key -m POST -H "$AUTH" -T application/json -d "{\"parent_id\":\"$STORE\",\"unit_type\":\"team\",\"name\":\"Load\"}" "$BASE/api/v1/organizations/units"
  # audit
  run "audit: entries"                 "$C" -H "$AUTH" "$BASE/api/v1/audit?limit=50"
  run "audit: entries next page"       "$C" -H "$AUTH" "$(next_page '/api/v1/audit?limit=50')"
  run "audit: action filter"           "$C" -H "$AUTH" "$BASE/api/v1/audit?limit=50&action=notes.note_updated"
  run "audit: actor = admin"           "$C" -H "$AUTH" "$BASE/api/v1/audit?limit=50&actor_user_id=$ADMIN"
  run "audit: entry by id"             "$C" -H "$AUTH" "$BASE/api/v1/audit/$AUDIT_ID"
  run "mcp: audit.list_entries (50)"   "$C" -m POST -H "$AUTH" -H "$MCP_ACCEPT" -T application/json -d "$(mcp audit.list_entries '{"limit":50}')" "$BASE/mcp"
  # notifications
  run "notifications: inbox"           "$C" -H "$AUTH" "$BASE/api/v1/notifications/me/inbox?limit=50"
  run "notifications: inbox unread"    "$C" -H "$AUTH" "$BASE/api/v1/notifications/me/inbox?limit=50&unread=true"
  run "notifications: inbox next page" "$C" -H "$AUTH" "$(next_page '/api/v1/notifications/me/inbox?limit=50')"
  run "notifications: unread count"    "$C" -H "$AUTH" "$BASE/api/v1/notifications/me/inbox/unread-count"
  # webhooks
  run "webhooks: endpoints"            "$C" -H "$AUTH" "$BASE/api/v1/webhooks?limit=50"
  run "webhooks: deliveries of endpoint" "$C" -H "$AUTH" "$BASE/api/v1/webhooks/$ENDPOINT/deliveries?limit=50"
  run "webhooks: deliveries next page" "$C" -H "$AUTH" "$(next_page "/api/v1/webhooks/$ENDPOINT/deliveries?limit=50")"
  run "webhooks: all deliveries"       "$C" -H "$AUTH" "$BASE/api/v1/webhooks/deliveries?limit=50"
  run "webhooks: failed deliveries"    "$C" -H "$AUTH" "$BASE/api/v1/webhooks/deliveries?limit=50&status=failed"
  # files
  run "files: list"                    "$C" -H "$AUTH" "$BASE/api/v1/files?limit=50"
  run "files: list next page"          "$C" -H "$AUTH" "$(next_page '/api/v1/files?limit=50')"
  run "files: content_type=image/"     "$C" -H "$AUTH" "$BASE/api/v1/files?limit=50&content_type=image/"
  run "files: file by id"              "$C" -H "$AUTH" "$BASE/api/v1/files/$ADMIN_FILE"
  # mail
  run "mail: messages"                 "$C" -H "$AUTH" "$BASE/api/v1/mail/messages?limit=50"
  run "mail: messages next page"       "$C" -H "$AUTH" "$(next_page '/api/v1/mail/messages?limit=50')"
  run "mail: messages status=bounced"  "$C" -H "$AUTH" "$BASE/api/v1/mail/messages?limit=50&status=bounced"
  run "mail: bounces"                  "$C" -H "$AUTH" "$BASE/api/v1/mail/bounces?limit=50"
  # privacy
  run "privacy: requests"              "$C" -H "$AUTH" "$BASE/api/v1/privacy/requests?limit=50"
  run "privacy: requests status=completed" "$C" -H "$AUTH" "$BASE/api/v1/privacy/requests?limit=50&status=completed"
  run "privacy: request by id"         "$C" -H "$AUTH" "$BASE/api/v1/privacy/requests/$REQUEST"
  run "privacy: consent history of a user" "$C" -H "$AUTH" "$BASE/api/v1/privacy/users/$ADMIN/consents/history?limit=50"
  run "privacy: consents of a user"    "$C" -H "$AUTH" "$BASE/api/v1/privacy/users/$ADMIN/consents"
  # address (bảng dùng chung, lịch sử nhiều phiên bản)
  run "address: communes of a province" "$C" -H "$AUTH" "$BASE/api/v1/address/provinces/01/communes?limit=50"
  run "address: search units"          "$C" -H "$AUTH" "$BASE/api/v1/address/units?q=ha%20noi"
  curl -sf "$BASE/health/ready" >/dev/null || { echo "Máy chủ không còn sẵn sàng sau tải" >&2; exit 1; }
  exit 0
fi
if [ "${LOADTEST_ONLY:-}" = find ]; then
  # Tìm xuyên module (Ctrl K) hỏi nhiều nguồn, mỗi nguồn một kết nối đọc: đo ở 50 kết nối, rồi đọc thường chạy cùng lúc
  # với tìm để thấy tìm có rút cạn pool đọc của request khác không.
  run "find (q=user)" 50 -H "$AUTH" "$BASE/api/v1/kernel/find?q=user"
  oha --no-tui -z "$DURATION" -c 50 --output-format json -H "$AUTH" "$BASE/api/v1/kernel/find?q=user" >/dev/null &
  finding=$!
  run "read (auth/me) trong lúc tìm" 16 -H "$AUTH" "$BASE/api/v1/auth/me"
  wait "$finding"
  exit 0
fi
if [ "${LOADTEST_ONLY:-}" = api_key ]; then
  run "GET /auth/me (API key, ${LOADTEST_RATE_LIMIT_STORE:-off})" "$CONNECTIONS" -H "authorization: Bearer $API_KEY" "$BASE/api/v1/auth/me"
  run "MCP auth.whoami (API key, ${LOADTEST_RATE_LIMIT_STORE:-off})" "$CONNECTIONS" -m POST -H "authorization: Bearer $API_KEY" -H 'accept: application/json, text/event-stream' -T application/json -d "$MCP_BODY" "$BASE/mcp"
  exit 0
fi
if [ "${LOADTEST_ONLY:-}" = idempotency ]; then
  # Giá của `Idempotency-Key`: cùng lệnh ghi có và không có key, rồi tạo mới (key bắt buộc với POST).
  run "PATCH /auth/users/{id} (không key)" "$CONNECTIONS" -m PATCH -H "$AUTH" -T application/json -d '{"name":"Robert"}' "$BASE/api/v1/auth/users/$BOB"
  run "PATCH /auth/users/{id} (Idempotency-Key)" "$CONNECTIONS" --unique-key -m PATCH -H "$AUTH" -T application/json -d '{"name":"Robert"}' "$BASE/api/v1/auth/users/$BOB"
  run "POST /organizations/units (Idempotency-Key)" "$CONNECTIONS" --unique-key -m POST -H "$AUTH" -T application/json -d "$UNIT_BODY" "$BASE/api/v1/organizations/units"
  exit 0
fi
run "GET /health/ready"                   "$CONNECTIONS" "$BASE/health/ready"
run "GET /auth/me (access token)"         "$CONNECTIONS" -H "$AUTH" "$BASE/api/v1/auth/me"
run "GET /auth/me (API key)"              "$CONNECTIONS" -H "authorization: Bearer $API_KEY" "$BASE/api/v1/auth/me"
run "GET /auth/users?limit=50"            "$CONNECTIONS" -H "$AUTH" "$BASE/api/v1/auth/users?limit=50"
run "GET /audit?limit=50"                 "$CONNECTIONS" -H "$AUTH" "$BASE/api/v1/audit?limit=50"
run "GET /organizations/units?limit=50"   "$CONNECTIONS" -H "$AUTH" "$BASE/api/v1/organizations/units?limit=50"
run "GET /webhooks?limit=50"              "$CONNECTIONS" -H "$AUTH" "$BASE/api/v1/webhooks?limit=50"
run "GET /notifications/me/inbox?limit=50" "$CONNECTIONS" -H "$AUTH" "$BASE/api/v1/notifications/me/inbox?limit=50"
run "GraphQL auth_list_users(first: 50)"  "$CONNECTIONS" -m POST -H "$AUTH" -T application/json -d "$GRAPHQL_BODY" "$BASE/api/v1/graphql"
run "GET /files/{id}/content (16 KiB)"    "$CONNECTIONS" -H "$AUTH" "$BASE/api/v1/files/$FILE/content"
run "MCP tools/call auth.whoami"          "$CONNECTIONS" -m POST -H "$AUTH" -H 'accept: application/json, text/event-stream' -T application/json -d "$MCP_BODY" "$BASE/mcp"
run "PATCH /auth/users/{id} (ghi + event)" "$CONNECTIONS" -m PATCH -H "$AUTH" -T application/json -d '{"name":"Robert"}' "$BASE/api/v1/auth/users/$BOB"
run "POST /organizations/units (Idempotency-Key, ghi + event)" "$CONNECTIONS" --unique-key -m POST -H "$AUTH" -T application/json -d "$UNIT_BODY" "$BASE/api/v1/organizations/units"
run "POST /files/uploads (4 KiB, ghi)"    "$CONNECTIONS" --unique-key -m POST -H "$AUTH" -T application/json -d "$UPLOAD_BODY" "$BASE/api/v1/files/uploads"
run "POST /auth/login (Argon2id)"         16 -m POST -H 'autoxide-tenant: default' -T application/json -d "{\"email\":\"admin@example.com\",\"password\":\"$PASSWORD\"}" "$BASE/api/v1/auth/login"


echo
echo "### Tăng dần số kết nối: đọc (GET /auth/me) và ghi (PATCH /auth/users/{id})"
echo
echo "| Bài đo                             | Kết nối |  Request/s |   p50 ms |   p95 ms |   p99 ms | CPU ms/req |  Thành công |"
echo "| ---------------------------------- | ----: | --------: | -------: | -------: | -------: | ------: | ------: |"
for connections in $RAMP; do
  run "đọc" "$connections" -H "$AUTH" "$BASE/api/v1/auth/me"
done
for connections in $RAMP; do
  run "ghi" "$connections" -m PATCH -H "$AUTH" -T application/json -d '{"name":"Robert"}' "$BASE/api/v1/auth/users/$BOB"
done

if [ "$TENANCY" = multi ]; then
  echo
  echo "### Người dùng của một khách (máy chủ có $((${LOADTEST_TENANTS:-100} + ${LOADTEST_DEDICATED:-10} + 1)) khách)"
  echo
  echo "| Bài đo                             | Kết nối |  Request/s |   p50 ms |   p95 ms |   p99 ms | CPU ms/req |  Thành công |"
  echo "| ---------------------------------- | ----: | --------: | -------: | -------: | -------: | ------: | ------: |"
  slugs="s1 d1"
  for slug in $slugs; do
    kind="chung"; [ "$slug" = d1 ] && kind="riêng"
    # Đăng nhập chọn khách bằng header; request sau đó lấy khách từ chính token.
    tenant_token="$(admin_sign_in "$slug" "admin@$slug.example" access_token)"
    for i in $(seq 1 20); do
      curl -sf "$BASE/api/v1/auth/users" -H "authorization: Bearer $tenant_token" \
        -H 'content-type: application/json' -d "{\"email\":\"user$i@$slug.example\",\"name\":\"User $i\"}" >/dev/null
    done
    member="$(curl -sf "$BASE/api/v1/auth/users" -H "authorization: Bearer $tenant_token" \
      -H 'content-type: application/json' -d "{\"email\":\"bob@$slug.example\",\"name\":\"Bob\"}" \
      | json '["data"]["id"]')"
    run "khách $kind: GET /auth/me"        "$CONNECTIONS" -H "authorization: Bearer $tenant_token" "$BASE/api/v1/auth/me"
    run "khách $kind: GET /auth/users"     "$CONNECTIONS" -H "authorization: Bearer $tenant_token" "$BASE/api/v1/auth/users?limit=50"
    run "khách $kind: PATCH /auth/users"   "$CONNECTIONS" -m PATCH -H "authorization: Bearer $tenant_token" -T application/json -d '{"name":"Robert"}' "$BASE/api/v1/auth/users/$member"
  done
fi

# Máy chủ còn khoẻ sau tải, và log không có lỗi.
curl -sf "$BASE/health/ready" >/dev/null && echo && echo "Máy chủ vẫn sẵn sàng sau tải."
errors="$(grep -c 'ERROR' serve.log || true)"
echo "Dòng ERROR trong log máy chủ: $errors"
grep 'ERROR' serve.log | sort | uniq -c | sort -rn | head -5 || true
