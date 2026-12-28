//! Mỗi lệnh trong lô ghi đồng bộ (`POST /api/v1/kernel/sync/batch`) có một dòng nhật ký request của riêng nó, như field
//! GraphQL: đường dẫn mẫu của route, trạng thái, mã lỗi, `Idempotency-Key` của lệnh, và lần cấp quyền hỗ trợ đã dùng để
//! vào. Lệnh bị từ chối trước khi xác thực, hay không gửi được, ghi theo người gọi lô. Cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use autoxide_kernel::access::{AccessPath, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::unstable::sync::SyncResource;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const WRITE: Permission = Permission::new("ledger.write", "Write entries.");

/// Write one entry; `closed` is refused.
#[endpoint(post, path = "/entries/{name}", permission = "ledger.write",
    params(("name" = String, Path, description = "Which entry.")),
    responses(
        (status = 200, description = "Written.", body = Data<bool>),
        (status = 409, description = "It is closed; code `ledger.closed`.", body = autoxide_kernel::response::Problem),
    ))]
async fn write(Path(name): Path<String>) -> Result<Data<bool>, Error> {
    if name == "closed" {
        return Err(Error::conflict("ledger.closed", "The entry is closed."));
    }
    Ok(Data { data: true })
}

struct Ledger;

impl Module for Ledger {
    fn manifest(&self) -> Manifest {
        Manifest::new("ledger", "").permissions([WRITE]).unstable(|unstable| {
            unstable.sync_resources([SyncResource::new("entries", "/entries", WRITE, "Entries.")])
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![write])
    }
}

/// Nhật ký ghi bất đồng bộ: hỏi lại tới khi có ít nhất `count` dòng khớp `query`.
async fn logged(app: &TestApp, query: &str, count: usize) -> Vec<Value> {
    let mut rows = Vec::new();
    for _ in 0..100 {
        let path = format!("/api/v1/kernel/devtools/requests?{query}");
        let page = app.get(&path).token("admin").send().await.unwrap();
        assert_eq!(page.status_code(), StatusCode::OK, "{}", page.text());
        rows = page.json()["data"].as_array().unwrap().clone();
        if rows.len() >= count {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(rows.len(), count, "`{query}`: {rows:?}");
    rows
}

#[tokio::test]
async fn moi_lenh_trong_lo_mot_dong_nhat_ky() {
    TestDatabase::run(async |test| {
        let grant = Uuid::from_u128(0x6b);
        let support = Principal::new(Uuid::from_u128(7), ["ledger.write".to_owned()])
            .with_access(AccessPath::Support(grant));
        let app = TestApp::builder(test)
            .user("admin", 1, &["kernel.devtools.read"])
            .user("nobody", 3, &[])
            .principal("support", support)
            .module(Ledger)
            .build()
            .await
            .unwrap();
        let batch = async |token: &str, keys: [&str; 2]| {
            let operations: Vec<Value> = ["open", "closed"]
                .iter()
                .zip(keys)
                .map(|(name, key)| {
                    json!({"id": name, "method": "POST", "path": format!("/api/v1/ledger/entries/{name}"),
                           "idempotency_key": key})
                })
                .collect();
            let answer = app
                .post("/api/v1/kernel/sync/batch")
                .token(token)
                .json(json!({ "operations": operations }))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        };
        batch("support", ["key-open", "key-closed"]).await;
        // Hai lệnh và chính request lô, mới trước.
        let rows = logged(&app, &format!("access_id={grant}"), 3).await;
        assert!(rows.iter().all(|row| row["access"] == "support" && row["method"] == "POST"));
        let of = |key: &str| {
            let row = rows.iter().find(|row| row["idempotency_key"] == key).unwrap();
            (row["path"].as_str().unwrap(), row["status"].as_u64().unwrap(), row["code"].as_str())
        };
        assert_eq!(of("key-open"), ("/api/v1/ledger/entries/{name}", 200, None));
        assert_eq!(of("key-closed"), ("/api/v1/ledger/entries/{name}", 409, Some("ledger.closed")));
        assert_eq!(
            rows.iter().filter(|row| row["path"] == "/api/v1/kernel/sync/batch").count(),
            1,
            "{rows:?}"
        );

        // Lệnh bị lớp permission từ chối cũng có dòng.
        batch("nobody", ["n1", "n2"]).await;
        let refused = logged(&app, "path=/api/v1/ledger/entries/{name}&status=403", 2).await;
        assert!(refused.iter().all(|row| row["code"] == "permission_denied"
            && row["user_id"] == Uuid::from_u128(3).to_string()));
    })
    .await
    .unwrap();
}

/// Lệnh bị giới hạn theo địa chỉ từ chối (trước khi xác thực) và lệnh không gửi được (key, `if_match` không thành header)
/// cũng có đúng một dòng, theo người gọi lô và lần cấp hỗ trợ của họ; đường dẫn là mẫu của route, không phải đường dẫn thô.
#[tokio::test]
async fn lenh_bi_tu_choi_truoc_khi_xac_thuc_cung_co_dong() {
    TestDatabase::run(async |test| {
        let grant = Uuid::from_u128(0x6c);
        let support = Principal::new(Uuid::from_u128(7), ["ledger.write".to_owned()])
            .with_access(AccessPath::Support(grant));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_BURST", "2")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "1")
            .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
            .user("admin", 1, &["kernel.devtools.read"])
            .principal("support", support)
            .module(Ledger)
            .build()
            .await
            .unwrap();
        let write = |id: &str, key: &str, version: Value| {
            json!({"id": id, "method": "POST", "path": format!("/api/v1/ledger/entries/{id}"),
                   "idempotency_key": key, "if_match": version})
        };
        let operations = json!([
            write("bad-key", "k\u{1}", Value::Null),
            write("bad-version", "k-version", json!("\u{1}")),
            write("open", "k-open", Value::Null),
            write("over", "k-over", Value::Null),
        ]);
        let answer = app
            .post("/api/v1/kernel/sync/batch")
            .token("support")
            .header("x-forwarded-for", "192.0.2.9")
            .json(json!({ "operations": operations }))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        // Bốn lệnh và request lô. Hỏi nhật ký từ địa chỉ khác, không vướng giới hạn của địa chỉ trên.
        let rows = logged(&app, &format!("access_id={grant}"), 5).await;
        let mut found: Vec<(u64, &str, Option<&str>)> = rows
            .iter()
            .filter(|row| row["path"] == "/api/v1/ledger/entries/{name}")
            .map(|row| {
                assert_eq!(row["user_id"], Uuid::from_u128(7).to_string());
                (
                    row["status"].as_u64().unwrap(),
                    row["code"].as_str().unwrap_or_default(),
                    row["idempotency_key"].as_str(),
                )
            })
            .collect();
        found.sort_unstable();
        assert_eq!(
            found,
            [
                (200, "", Some("k-open")),
                (412, "precondition_failed", Some("k-version")),
                (422, "validation_failed", None),
                (429, "rate_limited", Some("k-over")),
            ]
        );
    })
    .await
    .unwrap();
}
