#!/usr/bin/env python3
"""Đếm câu SQL mỗi request của các đường nóng trên máy chủ thật (PostgreSQL + pg_stat_statements).

Gọi từ `scripts/loadtest.sh` (LOADTEST_ONLY=queries): máy chủ đã chạy ở AUTOXIDE_PROCESS_ROLE=api (không có worker làm
lẫn số), dữ liệu mẫu đã có. Mỗi đường gửi N request tuần tự, rồi `sum(calls) / N` của pg_stat_statements (bỏ BEGIN /
COMMIT / ROLLBACK / SAVEPOINT). Để thấy N+1, mỗi danh sách đo hai lần: trang 5 dòng và trang 50 dòng — số câu phải bằng
nhau. Dòng nhật ký request (ghi theo lô nền) cũng vào số đếm: cột riêng.

    load-queries.py <base url> <database url> <access token> <api key> <refresh token> <user id> <password>

Chỉ dùng thư viện chuẩn của Python và lệnh `psql`.
"""

import json
import subprocess
import sys
import time
import urllib.request
import uuid

BASE, DATABASE, TOKEN, API_KEY, REFRESH, USER, PASSWORD = sys.argv[1:8]
N = 20


def psql(sql):
    return subprocess.run(["psql", DATABASE, "-tAc", sql], check=True, capture_output=True, text=True).stdout


def call(method, path, body=None, token=TOKEN, key=False, headers=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(BASE + path, data=data, method=method)
    request.add_header("content-type", "application/json")
    request.add_header("autoxide-tenant", "default")
    if token:
        request.add_header("authorization", f"Bearer {token}")
    if key:
        request.add_header("idempotency-key", str(uuid.uuid4()))
    for name, value in (headers or {}).items():
        request.add_header(name, value)
    with urllib.request.urlopen(request) as response:
        text = response.read()
        return json.loads(text) if text else None


def statements():
    """Câu (đã chuẩn hoá) và số lần gọi, bỏ câu điều khiển transaction và câu của chính pg_stat_statements."""
    rows = psql(
        "SELECT calls, left(regexp_replace(query, '\\s+', ' ', 'g'), 160) FROM pg_stat_statements "
        "WHERE dbid = (SELECT oid FROM pg_database WHERE datname = current_database()) "
        "AND query !~* '^\\s*(begin|commit|rollback|savepoint|release|start transaction|set |show )' "
        "AND query !~* 'pg_stat_statements'"
    )
    out = {}
    for line in rows.splitlines():
        calls, _, query = line.partition("|")
        if calls.strip():
            out[query] = out.get(query, 0) + int(calls)
    return out


def measure(name, send):
    send()  # nóng: cache, pool, lần chuẩn bị câu đầu tiên
    time.sleep(1.5)  # để lô nhật ký request của lần nóng đã ghi xong
    psql("SELECT pg_stat_statements_reset()")
    for i in range(N):
        send(i)
    time.sleep(1.5)  # để lô nhật ký request của các lần đo ghi xong
    counts = statements()
    log = sum(c for q, c in counts.items() if "kernel_request_log" in q)
    total = sum(counts.values())
    top = sorted(counts.items(), key=lambda item: -item[1])[:8]
    print(f"| {name:<44} | {(total - log) / N:5.1f} | {log / N:4.1f} |")
    detail.append((name, [(c / N, q) for c, q in ((c, q) for q, c in top)]))


detail = []
refresh = [REFRESH]


def do_refresh(*_):
    data = call("POST", "/api/v1/auth/refresh", {"refresh_token": refresh[0]}, token=None)["data"]
    refresh[0] = data["refresh_token"]


units = call("GET", "/api/v1/organizations/units?limit=1")["data"]
root = units[0]["id"]

print(f"\nCâu SQL mỗi request (PostgreSQL, {N} request tuần tự mỗi đường, không tính BEGIN / COMMIT):\n")
print("| Đường                                        | Câu  | Log  |")
print("| -------------------------------------------- | ---: | ---: |")
# Quản trị viên đã bật MFA (role `admin` đòi): bước mật khẩu, trả 202 `mfa_token` — bước mã không đo ở đây.
measure("POST /auth/login", lambda *_: call("POST", "/api/v1/auth/login",
        {"email": "admin@example.com", "password": PASSWORD}, token=None))
measure("POST /auth/refresh", do_refresh)
measure("GET /auth/me (access token)", lambda *_: call("GET", "/api/v1/auth/me"))
measure("GET /auth/me (API key)", lambda *_: call("GET", "/api/v1/auth/me", token=API_KEY))
for path in ["/auth/users", "/organizations/units", "/webhooks", "/notifications/me/inbox", "/audit"]:
    for limit in (5, 50):
        measure(f"GET {path}?limit={limit}", lambda *_, p=path, n=limit: call("GET", f"/api/v1{p}?limit={n}"))
measure("POST /organizations/units (Idempotency-Key)", lambda i=0: call(
    "POST", "/api/v1/organizations/units",
    {"parent_id": root, "unit_type": "store", "name": f"Q {uuid.uuid4()}"}, key=True))
key = str(uuid.uuid4())
call("POST", "/api/v1/organizations/units", {"parent_id": root, "unit_type": "store", "name": "Replay"},
     headers={"idempotency-key": key})
measure("POST /organizations/units (gọi lại cùng key)", lambda *_: call(
    "POST", "/api/v1/organizations/units", {"parent_id": root, "unit_type": "store", "name": "Replay"},
    headers={"idempotency-key": key}))
measure("PATCH /auth/users/{id} (ghi + event)", lambda *_: call("PATCH", f"/api/v1/auth/users/{USER}", {"name": "Robert"}))
mcp = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "auth.whoami", "arguments": {}}}
measure("MCP tools/call auth.whoami", lambda *_: call("POST", "/mcp", mcp,
        headers={"accept": "application/json, text/event-stream"}))
mcp_list = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "auth.list_users", "arguments": {"limit": 50}}}
measure("MCP tools/call auth.list_users (50)", lambda *_: call("POST", "/mcp", mcp_list,
        headers={"accept": "application/json, text/event-stream"}))
for first in (5, 50):
    query = {"query": f"{{ auth_list_users(first: {first}) {{ nodes {{ id email }} }} }}"}
    measure(f"GraphQL auth_list_users(first: {first})", lambda *_, q=query: call("POST", "/api/v1/graphql", q))

print("\nCâu chạy nhiều nhất của mỗi đường (lần / request):")
for name, rows in detail:
    print(f"\n{name}")
    for per, query in rows:
        print(f"  {per:5.2f}  {query}")
