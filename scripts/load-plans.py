#!/usr/bin/env python3
"""Kế hoạch truy vấn (EXPLAIN) của các list chính trên bộ dữ liệu lớn, cả PostgreSQL và SQLite.

Hai bước, vì câu SQL thật chỉ bắt được trên PostgreSQL (`pg_stat_statements`):

    load-plans.py capture <base url> <access token> <postgres url> <bench-ids.json> <statements.json>
        Gọi từng list (máy chủ thật, dữ liệu của `scripts/bench-seed.sh`), lấy các câu SELECT nó chạy trên bảng của
        module, in `EXPLAIN (GENERIC_PLAN)` của chúng và ghi các câu ra <statements.json>.
    load-plans.py sqlite <file .sqlite> <statements.json>
        In `EXPLAIN QUERY PLAN` của cùng các câu trên database SQLite đã gieo cùng bộ dữ liệu (tham số để trống:
        SQLite lập kế hoạch không cần giá trị).

Dòng "QUÉT BẢNG" đánh dấu bước đọc cả bảng lớn (PostgreSQL `Seq Scan`, SQLite `SCAN <bảng>` không có index). Chỉ thư
viện chuẩn của Python và lệnh `psql`. Gọi từ `scripts/loadtest.sh` (`LOADTEST_ONLY=plans`).
"""

import json
import re
import sqlite3
import subprocess
import sys
import urllib.request

# (tên, đường dẫn, bảng của module mà list đọc). `{khoá}` thay bằng ID mẫu trong bench-ids.json.
LISTS = [
    ("auth: users", "/api/v1/auth/users?limit=50", "auth_user"),
    ("auth: users search=garden", "/api/v1/auth/users?limit=50&search=garden", "auth_user"),
    ("organizations: units", "/api/v1/organizations/units?limit=50", "organizations_unit"),
    ("organizations: units of a region", "/api/v1/organizations/units?limit=50&parent_id={organizations.regions}",
     "organizations_unit"),
    ("organizations: group members", "/api/v1/organizations/groups/{organizations.groups}/members?limit=50",
     "organizations_group_member"),
    ("audit: entries", "/api/v1/audit?limit=50", "audit_entry"),
    ("audit: action filter", "/api/v1/audit?limit=50&action=notes.note_updated", "audit_entry"),
    ("audit: actor = admin", "/api/v1/audit?limit=50&actor_user_id={admins}", "audit_entry"),
    ("notifications: inbox", "/api/v1/notifications/me/inbox?limit=50", "notifications_inbox"),
    ("notifications: inbox unread", "/api/v1/notifications/me/inbox?limit=50&unread=true", "notifications_inbox"),
    ("notifications: unread count", "/api/v1/notifications/me/inbox/unread-count", "notifications_inbox"),
    ("webhooks: endpoints", "/api/v1/webhooks?limit=50", "webhooks_"),
    ("webhooks: deliveries of endpoint", "/api/v1/webhooks/{webhooks.endpoints}/deliveries?limit=50",
     "webhooks_delivery"),
    ("webhooks: all deliveries", "/api/v1/webhooks/deliveries?limit=50", "webhooks_delivery"),
    ("webhooks: failed deliveries", "/api/v1/webhooks/deliveries?limit=50&status=failed", "webhooks_delivery"),
    ("files: list", "/api/v1/files?limit=50", "files_file"),
    ("files: content_type=image/", "/api/v1/files?limit=50&content_type=image/", "files_file"),
    ("mail: messages", "/api/v1/mail/messages?limit=50", "mail_messages"),
    ("mail: messages status=bounced", "/api/v1/mail/messages?limit=50&status=bounced", "mail_messages"),
    ("privacy: requests", "/api/v1/privacy/requests?limit=50", "privacy_request"),
    ("privacy: requests status=completed", "/api/v1/privacy/requests?limit=50&status=completed", "privacy_request"),
    ("privacy: consent history of a user", "/api/v1/privacy/users/{admins}/consents/history?limit=50",
     "privacy_consent"),
    ("address: communes of a province", "/api/v1/address/provinces/01/communes?limit=50", "address_unit"),
    ("address: search units", "/api/v1/address/units?q=ha%20noi", "address_unit"),
]


def psql(url, sql):
    return subprocess.run(["psql", url, "-tAc", sql], check=True, capture_output=True, text=True).stdout


def capture(base, token, url, ids_path, out_path):
    ids = json.load(open(ids_path))
    psql(url, "CREATE EXTENSION IF NOT EXISTS pg_stat_statements")
    found = []
    for name, path, table in LISTS:
        path = re.sub(r"\{([a-z_.]+)\}", lambda m: ids[m.group(1)][0], path)
        psql(url, "SELECT pg_stat_statements_reset()")
        request = urllib.request.Request(base + path)
        request.add_header("authorization", f"Bearer {token}")
        urllib.request.urlopen(request).read()
        rows = psql(url, "SELECT query FROM pg_stat_statements WHERE dbid = (SELECT oid FROM pg_database WHERE "
                         f"datname = current_database()) AND query ~* '^\\s*(select|with)' AND query ~ '{table}' "
                         "AND query !~ 'pg_stat_statements'")
        # psql -tA ghi một câu nhiều dòng thành nhiều dòng: tách theo dấu mở đầu câu.
        statements = [s.strip() for s in re.split(r"\n(?=SELECT |WITH )", rows) if s.strip()]
        print(f"\n### {name}  (`GET {path}`)")
        for sql in statements:
            plan = psql(url, f"EXPLAIN (GENERIC_PLAN, COSTS OFF) {sql}")
            flagged = [line for line in plan.splitlines() if "Seq Scan" in line and table in line]
            print(("QUÉT BẢNG: " if flagged else "index: ") + " ".join(plan.split())[:600])
            found.append({"name": name, "sql": sql, "table": table})
    json.dump(found, open(out_path, "w"), indent=1)


def explain_sqlite(path, statements_path):
    connection = sqlite3.connect(path)
    for row in json.load(open(statements_path)):
        # Câu của PostgreSQL: `$1` → `?1`; bỏ ép kiểu `::kiểu` mà SQLite không hiểu.
        sql = re.sub(r"\$(\d+)", r"?\1", row["sql"])
        sql = re.sub(r'::"?[a-z_]+"?(\[\])?', "", sql)
        count = max([int(n) for n in re.findall(r"\?(\d+)", sql)] or [0])
        try:
            plan = connection.execute("EXPLAIN QUERY PLAN " + sql, [None] * count).fetchall()
        except sqlite3.Error as error:
            print(f"{row['name']}: không lập được kế hoạch trên SQLite ({error})")
            continue
        steps = [step[3] for step in plan]
        # Chỉ bảng của list (bảng nhỏ như `auth_role` vài dòng thì quét là bình thường).
        table = row.get("table", "")
        flagged = [s for s in steps if s.startswith("SCAN " + table) and " USING " not in s]
        print(f"{row['name']}: " + ("QUÉT BẢNG: " if flagged else "index: ") + " | ".join(steps)[:600])


if __name__ == "__main__":
    if sys.argv[1] == "capture":
        capture(*sys.argv[2:7])
    elif sys.argv[1] == "sqlite":
        explain_sqlite(*sys.argv[2:4])
    else:
        sys.exit("usage: load-plans.py capture|sqlite …")
