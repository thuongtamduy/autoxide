#!/usr/bin/env bash
# Thử đường cài của README (Quickstart) trên một image đã dựng: tạo .env, `up -d --wait` với deploy/compose.quickstart.yml,
# `autoxide initial-password` để đọc mật khẩu admin sinh ra (image distroless không có `cat`), đăng nhập, rồi gọi
# `GET /api/v1/auth/me` có xác thực. Đỏ khi một bước hỏng.
#
#   docker build -t autoxide:ci . && scripts/quickstart-check.sh autoxide:ci
#
# Cần: docker (có compose), curl, openssl, python3, cổng 8080 trống. Dùng project Compose riêng, xoá khi xong: không chạm
# bản cài `autoxide` có sẵn trên máy.
set -euo pipefail

image="${1:?usage: scripts/quickstart-check.sh <image>}"
port=8080
root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
compose=(docker compose -p autoxide-quickstart-check --env-file "$work/.env" -f "$root/deploy/compose.quickstart.yml")
cleanup() { "${compose[@]}" down -v >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT

printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\nAUTOXIDE_IMAGE=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" "$image" > "$work/.env"
# Như README: `--wait` chờ tới khi `upgrade` xong và `autoxide` khoẻ (HEALTHCHECK của image). `--no-build`: thử đúng image
# được đưa vào, thiếu thì báo lỗi chứ không dựng lại. Lỗi thì in log để biết vì sao.
"${compose[@]}" up -d --no-build --wait || { "${compose[@]}" logs; echo "quickstart did not come up" >&2; exit 1; }
curl -sf "http://127.0.0.1:$port/health/ready" >/dev/null || { "${compose[@]}" logs; echo "server not ready" >&2; exit 1; }
# Dòng 1 email, dòng 2 mật khẩu.
creds="$("${compose[@]}" exec -T autoxide autoxide initial-password)"
email="$(printf '%s\n' "$creds" | sed -n 1p)"
password="$(printf '%s\n' "$creds" | sed -n 2p)"
# Mật khẩu đi qua biến môi trường của Python và stdin của curl, không qua đối số dòng lệnh (`ps` thấy được đối số).
token="$(EMAIL="$email" PASSWORD="$password" python3 -I -c 'import json,os; print(json.dumps({"email": os.environ["EMAIL"], "password": os.environ["PASSWORD"]}))' \
  | curl -sf "http://127.0.0.1:$port/api/v1/auth/login" -H 'content-type: application/json' -d @- \
  | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["data"]["access_token"])')"
curl -sf "http://127.0.0.1:$port/api/v1/auth/me" -H "authorization: Bearer $token" >/dev/null
echo "quickstart: first authenticated request answered"
